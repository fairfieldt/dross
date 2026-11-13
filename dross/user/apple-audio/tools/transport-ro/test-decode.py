#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-2.0-only
"""Offline parser bounds/profile tests. No hardware or native provenance claim."""
import importlib.util,struct,unittest,zlib,sys
sys.dont_write_bytecode=True
from pathlib import Path
spec=importlib.util.spec_from_file_location('decoder',Path(__file__).with_name('decode.py'));decoder=importlib.util.module_from_spec(spec);spec.loader.exec_module(decoder)
def frame():
 data=bytearray(struct.pack('<4sHHQQQQIHHI12s',b'AATR',1,1,7,1,3,1000000001,1,0,13,0x067c0001,bytes(12)))
 data+=struct.pack('<HHHH',1,0,1,0)+bytes(12*8)
 data+=struct.pack('<HHB3sQQQ',0,0x120,4,bytes(3),255,1,2)
 return seal(data)
def seal(data):return bytes(data)+struct.pack('<I',zlib.crc32(data))
class Tests(unittest.TestCase):
 def test_valid_raw_fields(self):
  result=decoder.decode(frame());self.assertEqual((result['ram_only'],result['profile'],result['samples'][0]['raw']),(True,'j413-audio-transport-ro-067c-v1','0xff'))
 def test_every_truncation_and_extra_tail_is_refused(self):
  data=frame()
  for n in range(len(data)):
   with self.assertRaises(ValueError):decoder.decode(data[:n])
  with self.assertRaises(ValueError):decoder.decode(data+b'x')
 def test_max_size_and_crc_before_records(self):
  for data in [bytes(decoder.MAX_BYTES+1),frame()[:-1]+b'\x00']:
   with self.assertRaises(ValueError):decoder.decode(data)
 def test_unknown_profile_and_flags(self):
  for offset,fmt,value in[(48,'I',0x067c0002),(6,'H',2),(40,'I',1025)]:
   b=bytearray(frame()[:-4]);struct.pack_into('<'+fmt,b,offset,value)
   with self.assertRaises(ValueError):decoder.decode(seal(b))
 def test_out_of_aperture_samples_and_block_bounds(self):
  for offset,fmt,value in[(168,'H',20),(170,'H',4096),(172,'B',3),(68,'H',2)]:
   b=bytearray(frame()[:-4]);struct.pack_into('<'+fmt,b,offset,value)
   with self.assertRaises(ValueError):decoder.decode(seal(b))
if __name__=='__main__':unittest.main()
