"""Client for `ASCENT95 /agent` on a LAN test machine (see platform/win95/src/agent.rs).

usage: python -I emu/agent.py [--host H] [--port P] COMMAND ...
  ping                         check the agent answers (prints its version)
  ls DIR                       list a directory on the test machine
  put LOCAL REMOTE             copy a file there
  get REMOTE LOCAL             copy a file back
  del PATH | mkdir PATH | rmdir PATH
  run [--cd DIR] [--wait MS] COMMAND LINE...   start a program (waits up to MS)
  wait PID MS | kill PID
  deploy LOCALDIR REMOTEDIR    copy every file of a folder (not recursive)
  exit                         stop the agent

The token comes from $ASCENT_AGENT_TOKEN or emu/media/agent_token.txt (not in git);
the host from $ASCENT_AGENT_HOST (default 192.168.1.203).
"""
import os
import socket
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent


def token():
    t = os.environ.get("ASCENT_AGENT_TOKEN")
    if t:
        return t.strip()
    return (HERE / "media" / "agent_token.txt").read_text(encoding="utf-8").strip()


class Agent:
    def __init__(self, host, port):
        self.s = socket.create_connection((host, port), timeout=30)
        self.f = self.s.makefile("rb")
        self.version = self.cmd("TOKEN " + token())

    def line(self):
        l = self.f.readline()
        if not l:
            raise SystemExit("agent closed the connection")
        return l.decode("latin1").rstrip("\r\n")

    def cmd(self, text, data=None):
        self.s.sendall(text.encode("latin1") + b"\n" + (data or b""))
        r = self.line()
        if not r.startswith("OK"):
            raise SystemExit(f"{text.split(' ')[0]}: {r}")
        return r

    def payload(self, text):
        r = self.cmd(text)
        n = int(r.split(" ")[1])
        return self.f.read(n)


def main(argv):
    host = os.environ.get("ASCENT_AGENT_HOST", "192.168.1.203")
    port = 7300
    while argv and argv[0].startswith("--"):
        if argv[0] == "--host":
            host = argv[1]
        elif argv[0] == "--port":
            port = int(argv[1])
        else:
            break
        argv = argv[2:]
    if not argv:
        print(__doc__)
        return 1
    op, args = argv[0], argv[1:]
    a = Agent(host, port)
    if op == "ping":
        print(a.version)
    elif op == "ls":
        sys.stdout.write(a.payload("LS " + args[0]).decode("latin1"))
    elif op == "put":
        data = Path(args[0]).read_bytes()
        a.cmd(f"PUT {len(data)} {args[1]}", data)
        print(f"put {args[0]} -> {args[1]} ({len(data)} bytes)")
    elif op == "get":
        data = a.payload("GET " + args[0])
        Path(args[1]).write_bytes(data)
        print(f"get {args[0]} -> {args[1]} ({len(data)} bytes)")
    elif op in ("del", "mkdir", "rmdir"):
        print(a.cmd(f"{op.upper()} {args[0]}"))
    elif op == "run":
        cd, wait = None, 0
        while args and args[0].startswith("--"):
            if args[0] == "--cd":
                cd = args[1]
            elif args[0] == "--wait":
                wait = int(args[1])
            args = args[2:]
        if cd:
            a.cmd("CD " + cd)
        if wait > 25000:
            a.s.settimeout(wait / 1000 + 30)
        print(a.cmd(f"RUN {wait} " + " ".join(args)))
    elif op == "wait":
        a.s.settimeout(int(args[1]) / 1000 + 30)
        print(a.cmd(f"WAIT {args[0]} {args[1]}"))
    elif op == "kill":
        print(a.cmd("KILL " + args[0]))
    elif op == "deploy":
        src, dst = Path(args[0]), args[1].rstrip("\\")
        for f in sorted(p for p in src.iterdir() if p.is_file()):
            data = f.read_bytes()
            a.cmd(f"PUT {len(data)} {dst}\\{f.name}", data)
            print(f"  {f.name} ({len(data)} bytes)")
    elif op == "exit":
        print(a.cmd("EXIT"))
    else:
        print(__doc__)
        return 1
    try:
        a.s.sendall(b"QUIT\n")
    except OSError:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
