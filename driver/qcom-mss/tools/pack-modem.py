#!/usr/bin/env python3
"""Pack retained public OEM MDT/splits into the immutable fixed MSS bundle."""
import argparse,struct,hashlib,json
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('firmware',type=Path);p.add_argument('output',type=Path);a=p.parse_args()
parts=[(65535,a.firmware/'modem.mdt')]+[(n,a.firmware/f'modem.b{n:02}')for n in range(128)if(a.firmware/f'modem.b{n:02}').exists()]
assert 2<=len(parts)<=129
length=24+24*len(parts);records=[]
for n,path in parts:
 size=path.stat().st_size;assert size>0;records.append((n,path,length,size));length+=size
assert length<=256<<20
a.output.parent.mkdir(parents=True,exist_ok=True)
with a.output.open('wb')as out:
 out.write(b'DROSSMSS'+struct.pack('<IIQ',1,len(parts),length))
 for n,_,offset,size in records:out.write(struct.pack('<H6xQQ',n,offset,size))
 for _,path,_,_ in records:
  with path.open('rb')as source:
   while chunk:=source.read(1<<20):out.write(chunk)
print(json.dumps({'output':str(a.output),'bytes':length,'sha256':hashlib.sha256(a.output.read_bytes()).hexdigest(),'parts':[{'id':n,'bytes':size,'sha256':hashlib.sha256(path.read_bytes()).hexdigest()}for n,path,_,size in records]},indent=2))
