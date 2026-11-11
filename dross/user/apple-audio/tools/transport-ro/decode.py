#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Decode one bounded private AATR file. Data consistency is not hardware proof."""
import argparse,json,struct,zlib
from pathlib import Path
MAX_BYTES=64+13*8+1024*32+4
NAMES=['pmgr','gpio','admac-global','admac-ch0','admac-ch8','admac-ch16','dart0','dart1','nco0','nco1','nco2','mca0','mca1','mca2','switch0a','switch0b','switch1a','switch1b','switch2a','switch2b']
def decode(data):
 if not 172<=len(data)<=MAX_BYTES:raise ValueError('frame size')
 magic,version,flags,epoch,started,finished,deadline,count,fault,groups,profile,reserved=struct.unpack_from('<4sHHQQQQIHHI12s',data)
 if magic!=b'AATR'or version!=1 or flags&~1 or epoch==0 or fault>10 or groups!=13 or profile!=0x067c0001 or reserved!=bytes(12)or count>1024 or len(data)!=172+32*count:raise ValueError('header/profile')
 if zlib.crc32(data[:-4])!=struct.unpack_from('<I',data,len(data)-4)[0]:raise ValueError('CRC')
 blocks=[]
 for i in range(groups):
  status,first,n,res=struct.unpack_from('<HHHH',data,64+i*8)
  if res or first>count or n>count-first or not(status in(0,1)or status&0xff00 in(0x100,0x200)and 1<=status&255<=10):raise ValueError('block bounds/status')
  blocks.append(dict(index=i,status=status,first=first,count=n))
 samples=[]
 for i in range(count):
  page,offset,width,pad,raw,a,b=struct.unpack_from('<HHB3sQQQ',data,168+i*32)
  if page>=20 or width not in(4,8)or offset%width or offset+width>4096 or pad!=bytes(3)or width==4 and raw>0xffffffff:raise ValueError('sample bounds')
  # The offline decoder never issues loads. Native whitelist admission is a
  # separate source/CPU/hardware property, not inferred from a valid file.
  samples.append(dict(window=NAMES[page],offset=hex(offset),width=width,raw=hex(raw),started_ns=a,finished_ns=b))
 return dict(profile='j413-audio-transport-ro-067c-v1',ram_only=bool(flags&1),epoch=epoch,started_ns=started,finished_ns=finished,deadline_ns=deadline,fault=fault,blocks=blocks,samples=samples,scope='raw timestamped observations; no hardware provenance, coherent-image, DMA-idle, feedback, mute or protection proof')
def main():
 p=argparse.ArgumentParser(description=__doc__);p.add_argument('--input',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
 with a.input.open('rb')as f:data=f.read(MAX_BYTES+1)
 result=decode(data)
 with a.out.open('x')as f:json.dump(result,f,indent=2);f.write('\n')
 print(f"saved {len(result['samples'])} raw observations; hardware authority not inferred")
if __name__=='__main__':main()
