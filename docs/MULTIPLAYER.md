# Multiplayer plan: netplay between classic machines through Ascent Proxies

Status (2026-11-03): the proxy is configless (the game lists, hosts and joins through it;
several machines per proxy; tray icon and firewall rule on Windows). 2-player Anarchy works end to end: `ASCENT95 /play /net` on the Compaq
played a test peer through two Ascent Proxies (see "Net test" and the sections below).
**Games of up to 8 players** (2026-11-03; hub protocol version 2): the hub gives each
joiner a slot and introduces every pair of members, a proxy seat has a peer per other
member, and the game runs a link per pilot; a 4-player game passes on loopback (tests and
`smoke.ps1 -Four`), not yet on real machines. The lobby (`ascent-hub`) runs on the project's
server as a systemd service (still the version 1 build: it must be redeployed
for version 2 proxies); not yet checked from outside the house, and no human-vs-human
match yet. Goal: Carc's P166 + NV1 in New Zealand and a
machine here (the Compaq, an emulated VM) in the same Anarchy match over the internet, with
the period machines speaking nothing but plain IPv4 UDP on their own LAN.

## What Descent 1 had

IPX network games for up to 8 players: Anarchy, Team Anarchy, Robo-Anarchy, and (added in
a later patch) Cooperative. Modem or serial cable for 2 players. No internet play; people
tunnelled IPX through Kali. Each level already carries 8 player start positions.

We don't copy the IPX protocol or try to be compatible with the original. The modes, rules,
scoring and feel are what we keep.

## Shape

```
 P166 / NV1 (Win95)          modern PC (NZ)                          modern PC (here)          Compaq (Win98)
 ASCENT95.EXE  --UDP/LAN-->  Ascent Proxy  <==== direct UDP ====>    Ascent Proxy  <--UDP/LAN--  ASCENT95.EXE
                                   \\         (game traffic)            //
                                    \\--->  lobby: ascent.toastee.ca <---//
                                       (browse, host, join, introduce; relay only as a fallback)
```

- **Game (classic machine).** Talks to exactly one peer: the proxy on its own LAN. It does
  no DNS, no NAT traversal, no TLS, and it never sees the internet. Winsock 1.1 UDP from
  WSOCK32.DLL, loaded at run time as `record.rs` already does (no new imports in the
  allow-list; a machine without TCP/IP just shows multiplayer as unavailable).
- **Ascent Proxy (modern desktop, one per site).** A small Rust program (Windows and Linux).
  It answers LAN discovery, holds the session, and moves the game's packets to and from the
  other proxies. It can do all the modern work: resends across the internet, jitter buffering,
  encryption, logging, statistics, and upgrades, without touching the classic side.
- **Lobby (one, public), "the hub".** On an always-on Linux server behind one forwarded UDP
  port (33742). Proxies reach it by name, `ascent.toastee.ca` (a dynamic DNS record); a proxy
  re-resolves the name whenever the lobby goes quiet. It lists open games (host, level,
  mode, players), lets a proxy host or join one, and introduces the proxies to each other.
  **Game traffic does not go through it** (Toastee, 2026-11-02: "actual connections go
  direct between the proxies"). Relaying through it is only the fallback for a pair whose
  NATs won't let them reach each other.

One site can have several classic machines on one proxy (a LAN party here plus Carc
remotely); the proxy fans out locally.

## Why proxies and not the game straight to the internet

Win95 TCP/IP can reach the internet through a home router, so this is a choice:
- the P166 spends its time on the game, not on N peers, resends and timeouts;
- discovery is a LAN broadcast, no addresses to type on a period keyboard;
- everything that changes with the modern internet (NAT, IPv6, encryption, the hub's
  address) lives in a program we can update anywhere, while the classic build stays put;
- the proxy sees every packet: logs, captures and lag graphs for debugging Carc's runs
  from here.

## Game-side protocol (classic machine <-> proxy)

UDP, one port (proposed 31595, configurable in ASCENT.CFG), little-endian, every packet
`magic u16, kind u8, seq u16, ack u16, ack_bits u32` + payload, below 512 bytes (no IP
fragmentation on any LAN).

- **Discovery.** The game broadcasts `DISCOVER` to 255.255.255.255:31595 and the proxy
  replies. The address that answered last time (ASCENT.CFG `proxy=192.168.1.20`) is
  asked too, and one can be typed in when nothing answers ("The Multiplayer menu").
- **State, unreliable, 20 Hz.** Own ship: position, orientation (compressed), velocity,
  rotational velocity, flags (thrust, cloak, invulnerable, flare). About 48 bytes.
  Remote ships are drawn extrapolated from the last state by velocity (as Descent did) and
  pulled toward the next one, so 200-300 ms of NZ-Canada lag reads as smooth flight.
- **Events, reliable** (seq/ack with resend, ordered per sender): fire (weapon, origin,
  direction, the shot's object number), damage taken, death and who killed, respawn,
  powerup picked up or dropped, door or wall hit, reactor destroyed, chat message, score.
- **Authority, as Descent 1:** every machine decides about its own ship. Its shots fly on
  every machine; whether a shot hits you is decided by your machine, which then reports
  the damage. Fair enough among friends, no server simulation, and it matches the
  original's feel under lag. In Robo-Anarchy and Cooperative, one machine (the session
  host) owns the robots and the reactor and sends their state and events.

Bandwidth: 8 ships x 20 Hz x ~64 bytes is about 10 KB/s at the busiest proxy, nothing for
10Base-T or any modern uplink.

## Proxy <-> lobby, proxy <-> proxy

- **Lobby protocol** (UDP to 33742): `LIST` returns the open games; `HOST` registers one
  (name, level, mode, slots) and keeps it alive with a heartbeat; `JOIN <game>` asks to
  enter. The lobby sees each proxy's public address and port as its packets arrive (its
  NAT mapping), so it can tell every player where the others are, and it hands each game a
  key so only its members can inject packets.
- **Addresses stay private until both sides commit** (Toastee, 2026-11-02). `LIST` shows
  only what the lobby itself assigns and the host chose to publish: a game id, host name,
  level, mode, player count. No IPs or ports, ever, in a listing. A `JOIN` is a request:
  the host's proxy accepts it (by the player, or an auto-accept setting), and only then does
  the lobby give those two proxies each other's endpoints, nobody else. Browsing, refused
  joins and games you leave before they start never reveal an address. A player who never
  wants to share theirs can set the proxy to always relay through the lobby (a few ms more
  lag, no direct path at all).
- **Passwords** (Toastee, 2026-11-02): optional, and only meant to keep casual players out
  of a private game, not to be secure. Any text works ("taco" is fine): no length or
  complexity rules, no hashing, no lockouts. The host sets it with the game, `LIST` marks
  the game as locked (never shows the password), and `JOIN` carries the typed password.
  The lobby compares the two, case-insensitively and ignoring spaces at either end, before
  the join goes to the host. A wrong password just gets "wrong password" back and shares no
  addresses. The classic machine's menu only needs a short text field.
- **Direct connection (hole punching):** after an accepted join the lobby sends each proxy
  the other's public endpoint, plus its LAN endpoint for two proxies behind the same router. Both start
  sending to each other at once from the socket they use for the lobby. With ordinary home
  NATs the outgoing packets open the path and the replies get through; forwarding the
  proxy's port on one side covers stricter NATs.
- **Fallback:** a pair that hasn't heard each other within a few seconds switches to
  sending through the lobby, which forwards without looking inside.
- **Between proxies:** the game's own datagrams, verbatim, one pair of members at a time:
  every pair of proxies in a game has its own token and path, so the datagram needs no
  slot on the wire between them (the pair says who sent it). The games run an
  `ascent_net` Link per pair end to end, so resends and acks are theirs; the pair's token
  only guards PUNCH and RELAY, and direct game packets are taken only from the address
  punching opened. Later the proxies can add internet-side resends, jitter smoothing and
  per-link stats.

### Built: `crates/ascent-lobby` (2026-11-02)

The wire format (`src/lib.rs`), the hub (`src/hub.rs`, bin `ascent-hub`) and the proxy
(`src/proxy.rs`, bin `ascent-proxy`). std only, blocking UDP sockets, no async runtime, no
dependencies beyond `ascent-net`; builds on Windows and Linux.

**The proxy is configless** (Toastee, 2026-11-02): run it with no arguments. It knows the
lobby's name (ascent.toastee.ca:33742) and waits for games on the LAN; **the game does the
selecting, displaying and initiating** through control messages to its proxy: it lists the
hub's games, hosts one, joins one with a password, and cancels. The command-line roles
(`--host`, `--join`, `--peer`) still work, as seat 0 (tests and the LAN smoke use them).

**Game <-> proxy** (the contract with `platform/win95`): the proxy's LAN socket is UDP
31595. Every control message is an ascent-net packet (magic 0xA5CE) with zero
seq/ack/ack_bits, its payload in the state slot (so at most 255 bytes) and no events
(`ascent_net::proxyctl`: `Ctl::packet` / `Ctl::parse`); GAME_TO and GAME_FROM are the
exception, a short header and then a whole game datagram (`ascent_net::netplay::game_to`
/ `game_from`). Kinds below 0x40 are game traffic: from a game of before (its DISCOVER
without the flag) they go verbatim to every peer and come back verbatim, which is a
two-player game. Packets without the magic are dropped. Strings are `u8 len` + UTF-8.

| Kind | Message | Way | Payload |
|---|---|---|---|
| 0x40 | DISCOVER | game -> proxy | empty, or u8 flags: 1 = speaks GAME_TO / GAME_FROM (ASCENT95 since 2026-11-03; the seat remembers it). Broadcast or to the proxy; every 500 ms in the menus (the game's keepalive), every 3 s in a match |
| 0x41 | PROXY_HERE | proxy -> game | u8 status, u8 slot (0 host, 1.. joiners in the order the hub took them, 255 unknown), u8 players (us + the peers whose path is up), session name |
| 0x42 | LIST_REQ | game -> proxy | empty; resent every 1 s until a LIST_REPLY |
| 0x43 | LIST_REPLY | proxy -> game | u8 hub_ok (0: no hub answer within 2 s), u8 count, count x (u32 id, u8 players, u8 slots, u8 mode, i8 level, u8 locked, name <= 24 bytes); as many games as fit 255 bytes (7 with 24-byte names) |
| 0x44 | HOST_REQ | game -> proxy | u8 slots, u8 mode, i8 level, name, password (empty = open); resent every 1 s until a CTL_RESULT or a status change |
| 0x45 | JOIN_REQ | game -> proxy | u32 game id, pilot name, password; resent like HOST_REQ |
| 0x46 | CANCEL | game -> proxy | empty: stop hosting / abandon the join / end the session (BYE to every other game, LEAVE to the hub); answered with PROXY_HERE (idle) |
| 0x47 | CTL_RESULT | proxy -> game | u8 code, u32 game id, short message. 0 ok (hosting: the new id; or join accepted and punching), 1 wrong password, 2 game gone or full (or the host never answered, 15 s), 3 hub unreachable (5 s), 4 rate limited, 5 busy (all seats taken) |
| 0x48 | CONSOLE_SAY | proxy -> game | text <= 120 bytes typed at the proxy's console: the game says it in chat as its pilot and shows it; resent every 300 ms, 3 tries, until echoed |
| 0x49 | CHAT_ECHO | game -> proxy | sender name, text: every chat line the game shows, both ways, so the proxy console shows the conversation |
| 0x4A | GAME_TO | game -> proxy | **not in the state slot**: `u16 magic, u8 0x4A, u8 to_slot` (0xFF = every peer), then one whole game datagram (kind < 0x40). The proxy sends it on that slot's pair path; no peer in that slot: dropped |
| 0x4B | GAME_FROM | proxy -> game | **not in the state slot**: `u16 magic, u8 0x4B, u8 from_slot, u8 epoch`, then one whole game datagram. The epoch changes when a new pilot takes the slot (the game starts a fresh link for it) |
| 0x4C | ROSTER | proxy -> game | u8 n, n x (u8 slot, u8 epoch): the peers whose path is up, by slot. Sent when it changes and with every PROXY_HERE, to a slotted game only |

Status: 0 idle, 1 hosting (listed, waiting for a joiner), 2 connected (game traffic flows;
the slot is valid), 3 joining (waiting for the host and the punch), 4 hub unreachable (idle
and no hub answer for 5 s; an idle seat asks the hub for the list every 2 s to know).

- **Idempotent.** A repeated HOST_REQ with the same fields while hosting gets the same
  CTL_RESULT ok and id; a repeated JOIN_REQ for the game being joined gets the last result.
  A failure (wrong password, hub unreachable, ...) sends the result and goes back to idle;
  the same request again within 3 s gets the remembered answer rather than a new try (so
  the game's resends don't spend the hub's wrong-password allowance). A different request
  while busy ends the current one first.
- **Seats** (Toastee, 2026-11-02: a LAN party here plus remote players). Each LAN client
  (source `ip:port`) has its own seat, up to 8: its own role, game id, WAN socket, hub
  registration, and a **peer per other member** of its game (up to 7), each with its
  slot, the pair's token, an epoch and its own path (direct, relay or local) and timers.
  Two machines behind one proxy can each host or join a different game at once, or be in
  the same one. Seat 0's WAN socket is 31596 (the port to forward on a strict
  NAT); the others take any free port. A seat lives until 30 s without a packet from its
  game; a ninth machine gets CTL_RESULT 5. A game restarted on the same port finds its old
  seat (still hosting or connected, until its 30 s): the game sends CANCEL when it enters
  the multiplayer menu and finds a session it didn't start.
- **Same game, same proxy.** When both members of a pair are seats of this proxy, the
  hub's PEER carries the same pair token to both; the proxy spots that and routes their
  game traffic LAN client to LAN client, no punching, no hub (path "local"). Three
  machines here and one remote in one game: the three are local to each other and each
  has its own direct (or relayed) path to the remote one.
- **Routing by slot** (2026-11-03). A game of the N-player kind sends each datagram in
  GAME_TO with the slot it is for; the proxy sends it on that peer's path (verbatim
  between proxies, in RELAY with the pair's token through the hub, or to the other seat's
  game locally) and delivers what arrives in GAME_FROM with the sender's slot and epoch.
  A datagram from a peer is known by the address its direct path opened from, by the
  RELAY token, or by the local seat. A peer is gone after its game's BYE passes through
  (0.5 s later), after 30 s of silence, or when its local seat leaves; its token is
  remembered so the hub's resent PEER doesn't bring it back. A new PEER for a slot that
  has a peer (another pilot took the slot) replaces it with a new epoch.
- **Starting.** The host's status is connected as soon as any peer is up (its game
  starts with the first pilot, as before); a joiner's once its path to the host has been
  up. Pilots arriving later simply appear: the hub introduces them, ROSTER names them,
  the games start a link and the engine spawns the ship on its first state. No "everyone
  ready" gate. When the host's last peer leaves it goes back to hosting (the game stays
  listed); a joiner whose last peer leaves goes idle.
- **Leaving.** CANCEL (or the seat going quiet) sends BYE for the game to every peer and
  LEAVE to the hub: a member's slot is free again at once, the host's game closes (off
  the list; the members already in it play on among themselves).
- A two-player game still goes quiet toward the hub once its path is direct (below); a
  bigger game keeps its HOST heartbeat and the members their KEEPALIVE every 5 s for the
  whole match, so the hub keeps the slots right (a free one can be taken, a silent
  member's is freed after 30 s).

**Proxy <-> hub, proxy <-> proxy**: one datagram each, little-endian, `u16 magic 0xA5CF,
u8 version 2, u8 type` + fields (version 2 since 2026-11-03, N players: PEER grew two
fields and LEAVE is new; a version 1 hub or proxy drops version 2 messages and vice
versa, so the hub and the proxies are updated together); strings are `u8 len` + UTF-8 (names <= 32 bytes,
passwords <= 64), endpoints are IPv4 `4 bytes + u16 port`. The proxy's WAN socket (31596
by default) talks to the hub and to the peer, so the NAT mapping the hub reports is the
one the peer punches; the two magics tell control from game traffic on it.

| Type | Message | Direction | Fields |
|---|---|---|---|
| 1 | LIST | proxy -> hub | u16 offset |
| 2 | LIST_REPLY | hub -> proxy | u16 total, u16 offset, u8 n, n x (u32 id, u8 players, u8 slots, u8 mode, i8 level, u8 locked, name); 10 per page, no addresses |
| 3 | HOST | proxy -> hub | name, i8 level, u8 mode, u8 slots, password, LAN endpoint. Also the heartbeat: every 5 s (every 1 s until HOSTED) |
| 4 | HOSTED | hub -> proxy | u32 game id |
| 5 | JOIN | proxy -> hub | u32 game id, password, player name, LAN endpoint; resent every 1 s until PEER or JOIN_DENIED |
| 6 | JOIN_DENIED | hub -> proxy | u32 game id, u8 reason: 1 no such game, 2 wrong password, 3 full, 4 rate limited, 5 refused |
| 7 | ASK | hub -> host | u32 game id, u32 token, player name |
| 8 | ACCEPT | host -> hub | u32 game id, u32 token, u8 yes (proxies always say yes for now) |
| 9 | PEER | hub -> both members of a pair | u32 game id, u32 pair token, u8 slot (the receiver's own), u8 peer_slot (the other member's), u8 slots (the game's size), game name, the other member's public endpoint, its LAN endpoint |
| 10 | KEEPALIVE | joiner -> hub | u32 token (the join's: its pair with the host), every 5 s while the hub is needed (relayed, or a game of more than two); answered with every PEER the member is in |
| 11 | RELAY | proxy -> hub -> proxy | u32 pair token, one game datagram (empty = keepalive); the hub passes it to the pair's other member |
| 12 | PUNCH | proxy -> proxy | u32 pair token, u8 ack |
| 13 | LEAVE | proxy -> hub | u32 game id: this source leaves the game (a member's slot is free at once; the host's game closes) |

- **Slots and pairs** (2026-11-03). A game has `slots` places (2-8); the host is slot 0.
  A JOIN with the right password takes the lowest free slot (held while the host is asked,
  10 s) or gets "full"; once the host accepts, the hub makes a token for the new member's
  pair with every member already in the game (its pair with the host uses the join's
  token) and sends PEER to both sides of every pair. One token per pair, rather than one
  per game with a slot in each message, because RELAY and PUNCH then need no change: the
  token alone says which two proxies are talking. LIST's `players` counts the host and
  the accepted members.
- The hub knows a member by its source address: HOST from the same address refreshes the
  same game and resends the host every PEER it is in; KEEPALIVE does the same for a
  member; a JOIN retry from a member is answered again (ASK to the host, or its PEERs)
  rather than taking a second slot. A lost PEER therefore comes again within 5 s.
- Leaving frees the slot: LEAVE at once, or 30 s without a KEEPALIVE or relayed packet.
  The next joiner may get that slot; the others get a PEER for it with a new token, and
  their proxies replace the old peer (a new epoch for the game).
- Mode: 0 anarchy, 1 team anarchy, 2 robo-anarchy, 3 cooperative. Mode and level are
  informational for now; slots is the game's size.
- Passwords: `trim().to_lowercase()` on both sides, empty = open. Five wrong ones from one
  IP within 60 s and that IP gets "rate limited" for any join until the oldest ages out
  (a brake on guessing, not a lockout of the game).
- After PEER both proxies send PUNCH every 200 ms to the other's public and LAN endpoints;
  the first PUNCH or ack carrying the token fixes the direct path (to whatever address it
  came from, which also covers NATs that remap the port). No path after 3 s
  (`--punch-secs`), or `--relay`: game datagrams go to the hub in RELAY and the hub passes
  them to the other session member. A proxy that receives RELAY while still punching
  follows onto the relay at once; a direct path that opens later still wins. Idle paths
  get a keepalive every 2 s (PUNCH ack direct, empty RELAY via the hub).
- In a two-player game, once the direct path is open, neither proxy talks to the hub
  again for that game (no HOST heartbeat, no KEEPALIVE, no DNS re-resolving): the hub only
  introduces (Toastee, 2026-11-02). The full game drops off the hub's list after 20 s.
  Relayed games keep their heartbeats, since the hub carries their traffic; so do games of
  more than two, whose free slots the hub still hands out.
- Expiry: a game whose host is silent 20 s is gone; a member silent 30 s, or a join the
  host hasn't accepted in 10 s, frees its slot. A proxy that hears nothing from a peer for
  30 s drops it; with none left a joiner's session ends (a command-line joiner then joins
  again) and a host goes back to hosting. A proxy that hears nothing from the hub for 15 s
  resolves `ascent.toastee.ca` again.

**Running it**

```text
ascent-hub [--bind 0.0.0.0:33742] [--quiet]
ascent-proxy                                   configless; on Windows it lives in the tray
ascent-proxy --console                         configless, console window (chat from stdin)
ascent-proxy --host "toastee" [--password taco] [--level 1] [--mode anarchy] [--slots 2]
ascent-proxy --list
ascent-proxy --join 3 [--password taco] [--name carc]
ascent-proxy --peer 192.168.1.20:31596 [--host "lan party"]   (no hub; run on both PCs)
  common: [--hub ascent.toastee.ca:33742] [--relay] [--lan-port 31595]
          [--wan-port 31596] [--punch-secs 3] [--quiet] [--log FILE] [--tray]
          [--no-firewall-prompt]
ascent-proxy --firewall-check | --firewall-allow | --firewall-add | --firewall-remove [--lan-port N]
cargo run -p ascent-lobby --example ctl -- [--proxy IP:PORT] status|list|host NAME [--slots N]|join ID|cancel
cargo run -p ascent-lobby --example mpgame -- --proxy IP:PORT (--host NAME [--slots 4] | --join NAME) [--secs 10] [--expect 3]
```

It starts with a friendly line: "games on this LAN find it by broadcast, or type
192.168.1.9 into the game (UDP 31595)", the address to type if broadcast fails. The log
(stderr, `--log FILE`, and the tray console) has the hub's answers, each seat's game
address, requests and results, the peer's endpoints, which path opened, and chat. A
command-line join exits non-zero when refused. Two proxies on one PC need different
`--lan-port` and `--wan-port`. `ctl` plays the game's menus from the command line (the
smoke test uses it; `--bind` picks the seat's source port).

**Windows tray** (Toastee, 2026-11-02). The release build has no console window: started
without arguments (or with `--tray`) the proxy is an icon in the notification area, like an
IRC client; with a role or `--console` it is a console program and prints to the terminal
it was started from. Plain Win32 through `windows-sys` (`src/tray.rs`), the icon generated
by `assets/mkico.py` (a navy disc with an orange chevron). The network loop runs on its own
thread; the tray only reads its status and log.
- Tooltip: "Ascent Proxy - idle / hosting / joining / connected / hub unreachable".
- Right click: every LAN `ip:port` it listens on for games, the lobby and its address, the
  state, one line per seat (client IP, state, game, path), the firewall state, then "Show
  console" and "Exit". Exit stops cleanly: BYE to the other games of every session,
  LEAVE to the hub for every game a seat is in, idle to our own games.
- Double click / "Show console": the same info and the log, with a line to type in: Enter
  sends it to the game(s) as CONSOLE_SAY (to every connected seat's game, else every game
  talking to the proxy), and the game's CHAT_ECHO lines show the conversation. Closing
  the console window only hides it. On Linux, or with `--console`, lines typed on stdin do
  the same.

**Windows Firewall.** The tray checks at start (`netsh advfirewall firewall show rule`, no
admin needed) for an inbound rule "Ascent Proxy (LAN)". Missing: a message box explains
why and, on OK, the proxy relaunches itself elevated (`ShellExecuteExW` "runas", so UAC
asks once) with `--firewall-add`, which adds exactly one rule and exits: inbound, allow,
UDP, local port = the LAN game port (31595 or `--lan-port`), program = this exe's full
path, remote address LocalSubnet only, profiles Private and Domain (not Public). Nothing
for the WAN port: the hub and peers only answer what the proxy sent, and hole punching is
outbound. Declined: it keeps running and the menu says "Firewall: LAN port blocked - click
to allow". `--firewall-remove` deletes the rule; the elevated run writes its result to
`ascent-proxy-firewall.log` next to the exe. The rule names the exe's path, so a moved exe
needs it again. If Windows' own "allow this app" prompt appears on first run, allow private
networks. (Tested on Phobos 2026-11-02: one UAC click, `netsh` shows the rule as above.)

**Tests.** `cargo test -p ascent-lobby -p ascent-net`: every hub message round-trips and
rejects truncated or padded input; every proxyctl message round-trips, readable through a
plain `Link`, truncations rejected, 200,000 garbage packets parse without panicking, a
LIST_REPLY fits the state slot; the firewall rule's netsh arguments and `show` parsing.
`tests/loopback.rs` runs hubs, proxies and fake games on 127.0.0.1:
- command-line roles: DISCOVER/PROXY_HERE at each stage, wrong then right password, LIST,
  verbatim datagrams both ways, two Links exchanging events end to end, relay fallback with
  the joiner's direct path blocked, a forced `--relay` the host follows, `--peer` without a
  hub, the password rate limit;
- configless, purely by control messages: list, host with a password (a repeat gets the
  same id), join wrong (the repeat answered from memory) then right, connected with slots
  0/1, game traffic verbatim, Links end to end, CANCEL back to idle; eight machines get
  seats and a ninth gets busy; a hub that never answers gives LIST hub_ok 0 after 2 s,
  status 4, and HOST_REQ result 3; two machines behind one proxy in two sessions with
  remote players (separate WAN sockets, no cross traffic); host and joiner behind one
  proxy routed locally, and one leaving ends the other; CONSOLE_SAY three tries, stopped
  by the CHAT_ECHO;
- N players (2026-11-03): the hub alone with four plain sockets as proxies (slots 0-3 in
  join order, a PEER each way for all six pairs with one token per pair and the right
  endpoints, players 4/4, a fifth gets "full", a RELAY between two members by their pair
  token, slot 2 leaves and the next joiner gets slot 2 with new tokens for its pairs, the
  host's LEAVE closes the game); four slotted games through two proxies, three behind one
  (local to each other) and one behind the other (direct to all three): slots, PROXY_HERE
  players 4, ROSTER, a tagged datagram from every slot to every slot arriving as GAME_FROM
  with the sender's slot, a Link per pair (12 links, every event in order), then one
  leaves (its BYE drops it everywhere, players 3) and a newcomer behind the far proxy
  takes its slot with a new epoch; three players on three proxies with one behind a "NAT"
  that lets nothing direct through (it relays to both others through the hub by pair
  token, the other two are direct).

`crates/ascent-lobby/smoke.ps1 [-Relay] [-Cli]` runs the real binaries with two `netpeer`
/nettest sessions as the games, set up by `ctl` (configless, the default) or by `--host` /
`--join`; both print PASS (2026-11-02: configless and command line, direct and relay;
2026-11-03 again with the version 2 hub and proxies, direct and relay: the verbatim
two-player path still works). `smoke.ps1 -Four [-Relay]` plays a 4-player game with the
real hub and two proxies and four `mpgame` examples as the games (slotted, as ASCENT95
is): the host and one joiner behind proxy A, two joiners behind proxy B. 2026-11-03: all
four PASS, direct (A's two seats local to each other, B's two local to each other, direct
across) and with `-Relay`; each game heard the other three, 239-240 states and 12 of 12
events in order from each over 12 s, no loss; on the way out every proxy saw the BYEs,
dropped those peers, the host went back to hosting, and the hub logged each LEAVE.
The tray was checked by a script: it starts, the menu opens and lists the game port,
lobby, state and seat, the console shows the log, and WM_CLOSE exits with code 0 after
sending the fake game its idle PROXY_HERE.

### Deploying the hub (done 2026-11-02, built from 4f69407)

The hub keeps nothing on disk and needs no root (the port is above 1024). It needs UDP 33742
forwarded to the machine it runs on.

```sh
cargo build --release -p ascent-lobby --bin ascent-hub   # on the server, or cross-build
install -m 755 target/release/ascent-hub /usr/local/bin/
```

`/etc/systemd/system/ascent-hub.service`:

```ini
[Unit]
Description=Ascent multiplayer lobby (UDP 33742)
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/ascent-hub --bind 0.0.0.0:33742
DynamicUser=yes
Restart=always
RestartSec=2
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
MemoryMax=64M

[Install]
WantedBy=multi-user.target
```

`systemctl daemon-reload && systemctl enable --now ascent-hub`; logs with `journalctl -u
ascent-hub -f`. Check from outside with `ascent-proxy --list` on a machine off the hub's own
LAN (a LAN-side DNS answer hides port-forwarding problems). A restart empties
the list; hosts re-register on their next heartbeat (5 s), but a relayed session in
progress loses its relay until the joiner joins again (direct ones don't notice).

## Game side work (Ascent)

1. `net.rs` (platform/win95): Winsock UDP socket, a non-blocking poll each frame, the
   packet format, the reliable-event layer.
2. Engine: more than one player object; remote ships as objects driven by network state;
   the multiplayer start positions; respawn; Anarchy scoring and the kill list; the
   multiplayer HUD (scores, messages); chat (F8 in Descent).
3. Menus: Multiplayer > Games / Host / Join through the configless proxy (done
   2026-11-02, "The Multiplayer menu" below); still to come: mode, kill goal, time limit.
4. Robo-Anarchy and Cooperative: host-owned robots, then matcens, the reactor and the
   level exit for several players.

The DOS build plays too (2026-11-03): its own packet-driver client and IP stack
(smoltcp) under the same netplay code, `crates/ascent-netgame`, which both builds now
share (platform/dos/README.md, "DOS network").

## Engine side (2026-11-02): `crates/ascent-engine/src/net.rs`

The game-side API the platform drives (`ascent_engine::net`, methods on `Game`):

- `mp_start(local, players)` after `Game::new`; then per frame `step`, `mp_local_state()`
  (a `ShipState`, 52 bytes encoded, send ~20 Hz unreliably), `mp_take_events()` (send
  reliably, in order), and `mp_remote_state(player, &s)` / `mp_apply(from, &e)` for what
  arrives. `mp_scores()` is the kill list, `mp_active()`, `mp_chat(text)`,
  `mp_set_lag(player, one_way_secs)` (from the net layer's RTT; draws that ship as far
  along as the delay), `mp_remote(player)` / `mp_remote_obj(player)` for the HUD.
- `NetEvent::Fire::weapon` carries the damage multiplier in bits 5-7 (quad lasers 3/4,
  fusion charge 1.5-4 in halves); bits 0-4 are the weapon id (`net::fire_weapon`). One
  `Fire` per bolt with the gun position and direction, so the shot starts where it left
  the shooter's gun on every machine; the volley's extra bolts are silent remotely.
- Anarchy setup (`multi_prep_level`): robots and the reactor removed, matcens off,
  hostages and keys become shield boosts, extra lives invulnerability, every ship holds
  all keys. Slot n starts at the level's n-th `PLAYER` object (file order, then `COOP`).
- Remote ships are `PLAYER` objects (id = player number, the ship model, no physics).
  Each tick: moved on by the state's velocity and pulled onto the state extrapolated by
  its age (plus `mp_set_lag`) at 8/s, through the mine like a point; more than 40 units
  off snaps. Older states than the newest are dropped. Dead ships are `GHOST`s.
- Hits: a shot reaching a remote ship shows the hit and ends there but does no damage;
  only the target's machine damages its ship (direct hits and splash) and reports
  `Damage`. A remote player's homing and smart weapons lock onto the local ship and
  other players' ships.
- Death: `Death { killer }` at once (the killing blow's shooter; lava, walls and your
  own weapons are a suicide). After the 2 s tumble the ship blows up and drops its
  powerups (`Powerup` events; the drop velocities are a hash of position, kind and the
  dropper's drop count, so they fly alike everywhere). After 5 s (or fire) it respawns
  at a random start, rolled again while another ship is within 200 units (Descent 1's
  rule), not invulnerable (Descent 1 clears it on every new ship), no life lost; the
  other players' shots are not cleared. A pickup sends `Powerup { picked }` and the
  others remove the nearest powerup of that kind within 40 units.
- Kill list: a kill +1 for the killer, a death for the killed, a suicide -1 kill
  (`multi_compute_kill`). Each machine counts every `Death` and sends its own row
  (`Score`) whenever it changes; a received `Score` overwrites that player's row.
- Tests (`crates/ascent-engine/tests/multiplayer.rs`): two games on level 1 pumping
  states and events through 100 ms latency with 10% state loss: the remote ship appears
  and follows (mean error 4.6 units at 54 u/s without lag compensation, 1.8 with it), a
  shot from A damages B as decided on B (A's copy of B unchanged until B's `Damage`), the
  kill scores 1-0 / 0-1 on both, drops on both, respawn at a start, suicide -1; codecs
  round-trip and 200,000 garbage inputs decode without panicking.

## Testing

- **Emulator first:** the NV1 VM has no network card. Give a copy of it an NE2000 with
  86Box's SLiRP networking and Win95's TCP/IP, then run two VMs plus a proxy on this PC.
  Do it from the clean images (emu/vm/win95), as one new checkpoint, never in the user's
  own VM.
- **Then LAN:** the Compaq (its agent already runs over TCP/IP) plus an emulated VM.
- **Then the real one:** Carc's machine through a proxy on his modern PC, against the
  Compaq here, through the hub. Proxy logs on both sides.

## Net test (2026-11-02)

- `crates/ascent-net` (no_std): the packet format above, per-packet acks over the last
  33 packets, RTT, reliable events resent until acked and delivered once in order, and
  the `session` test driver. Host tests cover a channel with 25% loss and reordering.
- `ASCENT95 /nettest /peer:A.B.C.D [/port:31595] [/bind:N] [/secs:30] [/name:X]`
  (platform/win95/src/net.rs: Winsock 1.1 UDP loaded at run time) writes NETTEST.TXT.
  The PC side runs the same session: `cargo run -p ascent-net --example netpeer --
  --peer A.B.C.D` (runs until the peer says BYE).
- **First LAN run:** the Compaq (Win98 SE, P-MMX 160, its own Winsock stack) against
  Phobos (Win11), 30 s, 20 Hz states of 48 bytes plus one reliable event a second.
  - Both sides PASS.
  - The Compaq sent 613 packets and Phobos received all of them. Phobos sent 603 and the
    Compaq received 597, so 4 were lost on the way in to the Win98 side.
  - Every event arrived in order on both sides: 33 one way, 29 the other, with 8–10
    resends covering the losses.
  - Round trip measured 0–102 ms, average 25 (Compaq) and 51 (Phobos). These include up
    to 50 ms waiting for the next outgoing packet to carry the ack, plus the Win98
    timer's ~15 ms steps. The wire itself is a few ms.
- Running it from Git Bash needs `MSYS_NO_PATHCONV=1`, or Bash turns `/nettest` into a
  path and the exe shows its help box. Run it from PowerShell or cmd instead.

## The game on the network (2026-11-02)

### The Multiplayer menu (platform/win95/src/lobby.rs)

The proxy is configless: the game finds it, shows the lobby's games and hosts or joins
one with the control messages of `ascent_net::proxyctl` (Toastee, 2026-11-02: "the game
does the selecting, displaying and initiating").

- **Main menu:** New Game, **Multiplayer**, Options, High Scores, Quit (Descent's order).
  `ASCENT95 /play /net` jumps straight to the Games screen; Back from it goes to the
  main menu. The startup hardware screen still comes first.
- **Finding the proxy:** "Finding your Ascent Proxy..." sends `DISCOVER` every 500 ms by
  broadcast to 255.255.255.255:31595 and to the address saved in ASCENT.CFG
  (`proxy=A.B.C.D`). The first to answer wins. Nothing within 2 s: a text box asks for
  "Ascent Proxy address" (digits and dots, the saved one filled in, Esc back), with the
  hint that the proxy prints its address when it starts; a typed address gets 3 s, then
  "No answer from A.B.C.D". A proxy answering while the box is up ends it. The address
  that answered is written to ASCENT.CFG and tried first next time (broadcast still on).
  `/proxy:A.B.C.D[:PORT]` on the command line asks only that one (no broadcast); the
  port is for two proxies on one PC.
- **One socket for the whole session:** the proxy gives each LAN client address and port
  a seat, so the game keeps its socket (`netplay::Seat`, port 31595 or any free one)
  from the first DISCOVER until Back, games included. `DISCOVER` every 500 ms in every
  multiplayer screen is the keepalive (every 3 s in a game). The first `PROXY_HERE` with
  a status other than idle or hub-unreachable is a session this run didn't start (a
  restarted game on the same port): it is cancelled first.
- **Games:** the lobby's list from `LIST_REPLY` (every 1 s until the first reply, then
  every 3 s): `name 1/2 L3 *` per game (name cut to 15 characters, `*` = password, a
  "* needs a password" note), then "Host a game" and "Back". The selection follows the
  same game across refreshes. Lines above it: "Asking the lobby...", "No games yet - host
  one!", "Lobby unreachable" (hub_ok 0 or status 4), "Your proxy isn't answering" (5 s
  silent), or the last refusal. The reply holds at most 255 bytes (about 7 games with
  long names): we show what arrives.
- **Host:** Name (the pilot's name), Password (none), Level (1, Left/Right through the
  mission's normal levels), Players (4, Left/Right 2-8), "Host this game". `HOST_REQ`
  every 1 s until a `CTL_RESULT` or status 1; "Hosting NAME / 1 of 4 players / waiting
  for a pilot... / Esc cancels" (`CANCEL` on Esc); status 2 (the first pilot is in)
  starts the game on that level, and the others join it as they come.
- **Join:** a locked game asks for its password, then `JOIN_REQ` every 1 s until a
  `CTL_RESULT` or status 3, "Joining NAME... / 2 of 4 players / Esc cancels" (the listed
  count). Status 2 (the path to the host is up) starts the game on the listed level. Refusals go back to the Games screen in plain words: "Wrong
  password", "That game is gone", "Lobby unreachable", "Too many wrong passwords - wait a
  minute", "Your proxy is busy with another machine". Any `CTL_RESULT` ends the resends (a
  failure leaves the proxy idle; an identical request within 3 s would only get the
  cached answer).
- **After a game** (Esc > Abort Game): `BYE` to every other game, `CANCEL` to the proxy, and
  back to the Games screen on the same seat. A network game has no briefing, no cheats
  and no door test.
- All lines are short enough for 320x240 (checked on the Compaq, which runs there).
- Names and passwords: letters (lower case, Shift for capitals), digits, space and `-`;
  names up to 24 bytes, passwords up to 16.

### In-game chat

"It's no fun if you can't talk smack" (Toastee). In a network game `;` opens a "Say: _"
line on the HUD; the keys go to the line and the ship flies on with no input. Enter sends
(the engine's `mp_chat`, a reliable `NetEvent::Chat`), Backspace deletes, Esc drops the
line (and doesn't open the Esc menu). Chat lines from either side show as `pilot: text`
for 7 s with Descent's HUD message sound (`SOUND_HUD_MESSAGE`, 117), newest at the bottom;
long ones wrap at 38 characters. The HUD has three message lines in all, shared with the
engine's message and the score line, so with chat going the oldest drop off the top
(two chat lines plus the score line, or three while typing). The platform shows chat
itself: received `Chat` events don't go to `mp_apply`.

The proxy's console (`ascent-proxy --console`, or the tray) can talk too: each line typed
there arrives as `CONSOLE_SAY` and the game says it as its own pilot (to the other games
and on its HUD); a repeat of the same text within 2 s is the proxy resending and is
ignored. Every chat line the game shows goes back to the proxy as `CHAT_ECHO` (sender,
text), which the console prints and which stops the resends.

### Automated runs

`/play /net /secs:N` never waits on a screen. `/mphost:NAME[,PASSWORD]` hosts (level 1,
`/mpslots:N` players, default 4) and waits for a pilot; `/mpjoin:ID|NAME[,PASSWORD]` lists until that game appears (by id,
or by name, any case) and joins it; `_` in a name is a space. With neither it only waits
for the proxy to say connected (a test peer acting as the proxy). With `/screens` the
steps' pages are saved: MPFIND, MPHOST, MPWAIT, MPGAMES, MPJOIN (.BMP). N seconds in all
without a game: RESULT.TXT fails `net connect`.

### The match

- `ASCENT95 /play /net [/proxy:A.B.C.D[:PORT]] [/name:X] [/slot:N] [/bind:N]`. The
  pilot's name defaults to the computer's network name; the slot comes from the proxy
  (`/slot:` overrides it, 0-7).
- **One link per pilot** (2026-11-03): `mp_start(slot, slots)` on each level, then one
  `Netplay` per other slot, made when the proxy's ROSTER says that pilot's path is up
  (or its first GAME_FROM arrives) and made afresh when the slot's epoch changes. A
  pilot who isn't up yet simply isn't there; one arriving mid-game gets a link (and our
  kill-list row, so it knows our score) and the engine spawns its ship on its first state.
- Each frame, after `step`: every link's states go to `mp_remote_state(slot, ..)` and its
  events to `mp_apply(slot, ..)`. The engine's events go out reliably on every link, and
  the local `ShipState` (52 bytes) goes out on each link on a 50 ms grid, so a game at 24
  fps still sends about 20 a second to each pilot (3 pilots: about 60 small packets a
  second, all to the proxy on the LAN). `mp_set_lag(slot, ..)` gets half that link's
  smoothed round trip. Reliable events carry a channel byte: 1 is an engine `NetEvent`,
  0 is ours (the pilot's name, sent once per link). Chat goes to everyone; a chat line
  shows the sender's name from that link. Leaving sends `BYE` three times on every link.
- The HUD's kill list: every pilot with a link, by slot, then us. With one other pilot as
  before ("carc 3  YOU 1", "(no signal)" after 10 s of silence); with more, short names
  and scores, `~` after a pilot that left or went silent, cut to the HUD's 38 columns.
  Each link's numbers go to RESULT.TXT every 5 s (`Net: slot N: ...`), with a summary per
  slot at the end.
- A proxy of before (no ROSTER within 1.5 s of connecting) or the `mpeer` test peer: the
  game falls back to one verbatim link to the other player of a two-player game.
- Test peer: `cargo run -p ascent-net --example mpeer` plays the proxy and the other player
  in one. It answers `DISCOVER` (waiting for 3 s, then connected), and its ship replays
  the game's own ship 2 s late, so it is always somewhere valid in the level. It fires a
  laser every 3 s, says hello in chat, and dies and respawns when the game reports enough
  damage. With `--proxy IP:PORT` it is only the player, behind a real `ascent-proxy`.
- **First LAN match (2026-11-02, old proxy):** the Compaq (`/play /net /secs:40`,
  software renderer, about 23 fps) against `mpeer --proxy` on Phobos, through two
  `ascent-proxy` instances in `--peer` mode: 756 packets sent, 1 lost, RTT average 52 ms;
  771 states and 14 events applied; mpeer's lasers took the Compaq's shields from 100 to
  70; RESULT 7/7.
- **Through the configless proxy and the live hub (2026-11-02):** the Compaq against
  `mpeer --proxy` behind a second proxy on Phobos (`--lan-port 31597 --wan-port 31598`),
  games registered on ascent.toastee.ca:
  - `/mphost:compaq_test`: found the proxy by broadcast in 0.7 s, hosted game 3, connected
    in 5 s; 52 s of play, 2 of 661 packets lost, RTT average 76 ms, 972 states and 17
    events applied, mpeer's chat on the HUD. RESULT 7/7.
  - `/mpjoin:phobos,wrong`: "Wrong password" (proxy result 1), no game.
    `/mpjoin:phobos,taco`: joined in 4.5 s, 748 states and 14 events applied.
  - Proxy console chat: four lines typed into `ascent-proxy --console` showed on the
    Compaq's HUD as its own (PLAYEND.BMP at 320x240: the score line and two chat lines),
    reached mpeer as `Chat` events, and came back to the console as `CHAT_ECHO`.
- Not yet: the Esc menu stops the pump while it is open (the link survives; the other
  side sees the ship freeze). The interactive screens (typing an address, the Games list
  with the keyboard, typing a chat line) have only been run as the scripted pages above:
  the Compaq's agent can't press keys. The VMs have no network card, so emulator runs of
  `/net` wait on the Testing plan above.

## Phases

| Phase | What | Done when |
|---|---|---|
| 0 | Proxy + hub + `net.rs`, loopback; two VMs exchanging HELLO and states | two emulated ships see each other move |
| 1 | 2-player Anarchy: shots, damage, death, respawn, score | a full match VM vs VM, then Compaq vs VM |
| 2 | Internet: the hub at ascent.toastee.ca, Carc vs here | a match across the Pacific, proxy lag graph |
| 3 | 8 players, Team Anarchy, kill goals, time limits, chat | chat done; N-player hub, proxies and game done (4 tested on loopback, 2026-11-03); Team Anarchy, kill goals, time limits to come |
| 4 | Robo-Anarchy, then Cooperative (host-owned robots, reactor, exit) | — |

## Hub address (in place 2026-11-01)

`ascent.toastee.ca`, UDP 33742: a dynamic DNS name for the machine running `ascent-hub`. A
proxy takes another hub with `--hub HOST:PORT`, so anyone can run their own.

## Open questions

- Original Descent 1 rule details to match: respawn invulnerability time, which powerups
  drop on death, kill/suicide scoring. Check against the 1.4/1.5 game where possible.
  Checked against the Descent 1 source in reference/descent1-src (2026-11-02):
  - no respawn invulnerability: `init_player_stats_new_ship` clears it for every new
    ship (fixed; the engine had guessed 3 s);
  - the respawn start: random, rolled again while another ship is within 200 units by
    path distance, at most 16 tries (`GAMESEQ.C`; fixed, the engine had picked the
    furthest; ours measures straight-line distance);
  - suicide -1 (`multi_compute_kill`), and wall and lava damage count as suicides in
    net games (COLLIDE.C revision note, 1994-11-19); death by the reactor is -1 too;
  - every ship holds all keys in a non-coop net game (`GAMESEQ.C`); key powerups
    becoming shield boosts and the invulnerability / cloak cap are still unchecked;
  - the drop list is single player's `drop_player_eggs`, without turning owned weapons
    into energy;
  - no ship colours (D1 recolours each player's ship): every remote ship is drawn with
    the plain player model;
  - ship-to-ship contact only pushes the local ship out and bounces it, no damage.
- Shots aren't advanced by the latency: a remote shot starts at the gun 100-300 ms
  late. Descent did the same; advancing it by `mp_set_lag` would be a small change.
- Whether Carc wants to run the proxy on the same desktop as his stream, or a small box.
