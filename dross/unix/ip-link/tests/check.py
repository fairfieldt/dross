#!/usr/bin/env python3
"""Independent OIPL layout/parser against the Rust codec, including mutations."""
from pathlib import Path
import struct,subprocess,random
here=Path(__file__).resolve().parents[1];out=here/'target/codec';out.mkdir(parents=True,exist_ok=True)
subprocess.run(['rustc','--edition=2024','--crate-name=oscar_ip_link','--crate-type=lib',str(here/'src/lib.rs'),'-o',str(out/'lib.rlib')],check=True)
subprocess.run(['rustc','--edition=2024',str(here/'tests/oracle.rs'),'--extern',f'oscar_ip_link={out}/lib.rlib','-o',str(out/'oracle')],check=True)
def valid(b):
 if not 24<=len(b)<=65536 or b[:6]!=b'OIPL\1\0':return False
 op=struct.unpack_from('<H',b,6)[0]
 if op!=4 and len(b)>2024:return False
 gen=struct.unpack_from('<Q',b,16 if op==1 else 8)[0]
 if not gen:return False
 if op==1:
  mtu,mask,up,reserved=struct.unpack_from('<IBBH',b,8)
  return len(b)==24 and reserved==0 and up<2 and mask in [1,2,3] and 576<=mtu<=2000 and (not mask&2 or mtu>=1280)
 if op==2:return b[16] in [4,6] and b[17:24]==bytes(7)
 if op==3:return len(b)==24 and b[16]<2 and b[17:24]==bytes(7)
 if op==4:return b[16] in [4,6] and b[17]==0 and b[18:20]!=bytes(2) and b[20:24]==bytes(4)
 return False
vectors=[b'OIPL\1\0\1\0'+struct.pack('<IBBHQ',1500,3,1,0,1),b'OIPL\1\0\3\0'+struct.pack('<QB7x',2,0),b'OIPL\1\0\2\0'+struct.pack('<QB7x',1,4)+bytes.fromhex('450000140000000040010000c0000201c0000202'),b'OIPL\1\0\4\0'+struct.pack('<QBxH4x',1,4,1240)+bytes(100)]
base=list(vectors)
for b in base:
 vectors += [b[:end] for end in range(len(b))]
 vectors += [b+bytes(n) for n in [1,2001,2025,65412,65413]]
 for at in range(len(b)):
  for value in [0,1,2,4,6,255]:vectors.append(b[:at]+bytes([value])+b[at+1:])
rng=random.Random(401)
for _ in range(3000):
 b=bytearray(rng.choice(base));b[rng.randrange(len(b))]=rng.randrange(256);vectors.append(bytes(b))
results=subprocess.check_output([str(out/'oracle')],input=''.join(b.hex()+'\n' for b in vectors),text=True).splitlines()
assert len(results)==len(vectors)
for b,result in zip(vectors,results):assert (result=='ok')==valid(b),(b.hex(),result,valid(b))
print(f'OIPL independent codec: {len(vectors)} comparisons PASS')
