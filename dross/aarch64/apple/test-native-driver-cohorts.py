#!/usr/bin/env python3
"""Scope/ordering controls for two separate native driver packets; CPU only."""
import importlib.util
from pathlib import Path
import unittest
p=Path(__file__).with_name('prepare-native-driver-cohorts.py');spec=importlib.util.spec_from_file_location('cohorts',p);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
LOW=(m.ROOT/'dross/kernel/tools/cutoff-latency-check/native-low-cohort.conf').read_text()
class Scope(unittest.TestCase):
 def test_two_disjoint_normal_retained_configs(self):
  for mode in m.PROBES:m.validate(mode,m.configuration(mode,LOW))
 def test_low_recovery_and_one_owner_cannot_be_weakened(self):
  for mode in m.PROBES:
   good=m.configuration(mode,LOW)
   for bad in [good.replace(m.LOW+'\n',''),good.replace('%seconds=0','%seconds=60'),good.replace('%partition=2','%partition=1'),good.replace(m.UUID,'wrong-uuid'),good.replace('%ip=192.168.0.206','%ip=192.168.0.207'),good.replace('native apple-pmgr ','native apple-pmgr @extra=writer ',1)+'native apple-pmgr @hardware/apple-pmgr=hardware\n',good.replace('require pinctrlready','wait pinctrlready'),good.replace('sleep 604800000','reboot')]:
    with self.assertRaises(ValueError):m.validate(mode,bad)
 def test_privileged_probe_scope_and_order_cannot_expand(self):
  for mode in m.PROBES:
   good=m.configuration(mode,LOW);probe=m.WIFI if mode=='wifi-deny' else m.MUTED
   for bad in [good.replace(m.LOW+'\n'+probe,probe+'\n'+m.LOW),good+'native powerd @resource/system=system\n',good.replace('native '+m.PROBES[mode]+' ','native-check '+m.PROBES[mode]+' 0 '),good.replace('%uuid='+m.UUID,'%uuid='+m.UUID+' %writable=1')]:
    with self.assertRaises(ValueError):m.validate(mode,bad)
 def test_muted_descriptor_is_pmgs_own_unclaimed_slot_not_old_probe(self):
  good=m.configuration('admac-muted',LOW)
  for bad in [good.replace('@!hardware/apple-sio-admac-deny=deny','@hardware/apple-sio-admac-deny=deny'),good.replace('@!hardware/apple-sio-admac-deny=deny','')+'native apple-sio-admac-deny-probe @!hardware/apple-sio-admac-deny=descriptor\n',good.replace('@hardware/apple-audio-transport-ro=transport',''),good.replace('@admac-muted=owner','@admac-muted=owner @!hardware/apple-sio-admac-deny=deny')]:
   with self.assertRaises(ValueError):m.validate('admac-muted',bad)
 def test_no_extra_raw_or_control_role_on_existing_owners(self):
  for mode in m.PROBES:
   good=m.configuration(mode,LOW)
   for actor in ['apple-pmgr','apple-pinctrl','apple-smc','apple-usbd']:
    bad=good.replace('native '+actor+' ','native '+actor+' @resource/physical=raw ')
    with self.assertRaises(ValueError):m.validate(mode,bad)
 def test_wifi_cannot_receive_legacy_map_or_muted_authority(self):
  good=m.configuration('wifi-deny',LOW)
  for bad in [good.replace('%mode=cold-deny',''),good.replace('@!hardware/apple-pcie-cold-deny=deny','@hardware/apple-pcie-dma=dma'),good+'native apple-admac-muted-probe @admac-muted=owner %cpu=0\n']:
   with self.assertRaises(ValueError):m.validate('wifi-deny',bad)
if __name__=='__main__':unittest.main()
