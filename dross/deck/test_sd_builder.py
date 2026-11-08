#!/usr/bin/env python3
"""SD and USB must never both own fsd's block channel."""
import importlib.util
from pathlib import Path
import types
import unittest
spec=importlib.util.spec_from_file_location('deck_desktop',Path(__file__).with_name('build-desktop.py'))
desktop=importlib.util.module_from_spec(spec);spec.loader.exec_module(desktop)
class SdBuilderTests(unittest.TestCase):
 def args(self,sd,wifi):
  return types.SimpleNamespace(data=True,sd_data=sd,check=False,wifi_credentials=Path('/private/wifi') if wifi else None,
   source_sha='a'*40,sd_module_sha='b'*64,sd_module_bytes=123456)
 def test_sd_owns_block_and_usb_keeps_input_and_optional_network(self):
  for wifi in [False,True]:
   lines=desktop.network_driver_lines(self.args(True,wifi));block=[x for x in lines if '@disk=block' in x]
   self.assertEqual(len(block),2) # one device server and one fsd client
   self.assertTrue(block[0].startswith('native sdhcid '));self.assertTrue(block[1].startswith('native fsd '))
   usb=next(x for x in lines if x.startswith('native usbd '));self.assertNotIn('@disk',usb);self.assertIn('@seat=seat',usb)
   self.assertEqual(sum('@ethernet=ethernet' in x for x in lines),1)
   self.assertIn('%uuid=ea51d279-682c-45ac-bc9f-e19915151515',block[1])
   self.assertIn('@module/sdhcid=self-image',block[0]);self.assertIn('%module-sha='+'b'*64,block[0])
 def test_usb_default_keeps_existing_block_owner(self):
  lines=desktop.network_driver_lines(self.args(False,False))
  self.assertFalse(any(x.startswith('native sdhcid ') for x in lines))
  self.assertIn('@disk=block',next(x for x in lines if x.startswith('native usbd ')))
if __name__=='__main__':unittest.main()
