#!/usr/bin/env python3
# Decodes the boot-trace feature's `scratch` dump (src/trace.rs): the boot
# steps and the USB-Serial-JTAG/PCR register records (printed when they
# change). Usage: trace-decode.py <scratch.bin, 60 KiB read at 0x11000>
import sys,struct
f=open(sys.argv[1],'rb').read()
print('steps:',f[:0x40].rstrip(b'\xff').decode('latin1'))
recs=[]
for i in range(0x1000,len(f)-48,48):
    r=f[i:i+48]
    if r[:4]!=b'HBT1': break
    recs.append(struct.unpack('<4sII8I',r[:44]))
print('records',len(recs))
names=['CONF0','INT_RAW','FRAM','BUSRST','MEMCONF','PCR_USB','SYSCLK','CPUFREQ']
prev=None
for r in recs:
    v=r[3:]
    if prev is None or [a for a,b in zip(v,prev) if a!=b and True] and (v[0],v[4],v[5],v[6],v[7])!=(prev[0],prev[4],prev[5],prev[6],prev[7]):
        print(f"#{r[1]:3d} {r[2]:6d} ms "+' '.join(f'{n}={x:08x}' for n,x in zip(names,v)))
    prev=v
if recs: r=recs[-1]; print(f"last #{r[1]} {r[2]} ms "+' '.join(f'{n}={x:08x}' for n,x in zip(names,r[3:])))
