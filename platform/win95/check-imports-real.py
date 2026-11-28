r"""Check an EXE's imports against the export tables of REAL Windows 95 OSR2 DLLs.

Usage: python -I check-imports-real.py <dir with kernel32.dll, user32.dll, ...> <exe>
Get the DLLs by copying C:\WINDOWS\SYSTEM\*.dll off the installed Win95 VM disk with
emu/vmdisk.ps1 (Windows tar/expand cannot unpack the OSR2 multi-volume Quantum CABs).
"""
import struct, sys, os
def pe(path):
    d=open(path,'rb').read(); o=struct.unpack_from('<I',d,0x3c)[0]
    n=struct.unpack_from('<H',d,o+6)[0]; osz=struct.unpack_from('<H',d,o+20)[0]
    opt=o+24; magic=struct.unpack_from('<H',d,opt)[0]; dd=opt+(96 if magic==0x10b else 112)
    secs=[struct.unpack_from('<8sIIII',d,opt+osz+i*40) for i in range(n)]
    def rva(r):
        for name,vs,va,rs,rp in secs:
            if va<=r<va+max(vs,rs): return r-va+rp
        raise ValueError(hex(r))
    return d,dd,rva
def exports(path):
    d,dd,rva=pe(path); er,es=struct.unpack_from('<II',d,dd)
    if not er: return set()
    e=rva(er)
    nn=struct.unpack_from('<I',d,e+24)[0]; nr=struct.unpack_from('<I',d,e+32)[0]
    out=set()
    for i in range(nn):
        p=rva(struct.unpack_from('<I',d,rva(nr)+4*i)[0]); out.add(d[p:d.index(b'\0',p)].decode())
    return out
def imports(path):
    d,dd,rva=pe(path); ir=struct.unpack_from('<I',d,dd+8)[0]; res={}; i=rva(ir)
    while True:
        oft,_,_,name,ft=struct.unpack_from('<IIIII',d,i)
        if not name: break
        dll=d[rva(name):d.index(b'\0',rva(name))].decode().lower(); t=rva(oft or ft); fn=[]
        while True:
            v=struct.unpack_from('<I',d,t)[0]
            if not v: break
            fn.append(('#%d'%(v&0xffff)) if v&0x80000000 else d[rva(v)+2:d.index(b'\0',rva(v)+2)].decode()); t+=4
        res[dll]=fn; i+=20
    return res
dlldir, exe = sys.argv[1], sys.argv[2]
bad=0
for dll,fns in imports(exe).items():
    p=os.path.join(dlldir,dll)
    if not os.path.exists(p): print('?? no real DLL for',dll,len(fns)); continue
    ex=exports(p); missing=[f for f in fns if f not in ex]
    print(f'{dll}: {len(fns)} imports, {len(ex)} real exports, missing: {missing}'); bad+=len(missing)
print('TOTAL MISSING',bad)
