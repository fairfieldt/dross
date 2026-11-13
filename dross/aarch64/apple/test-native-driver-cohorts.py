#!/usr/bin/env python3
"""Scope/ordering controls for source-selected native driver packets; CPU only."""
import importlib.util
from pathlib import Path
import unittest
import sys
sys.dont_write_bytecode = True
p=Path(__file__).with_name('prepare-native-driver-cohorts.py');spec=importlib.util.spec_from_file_location('cohorts',p);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
LOW=(m.ROOT/'dross/kernel/tools/cutoff-latency-check/native-low-cohort.conf').read_text()
class Scope(unittest.TestCase):
 def test_disjoint_normal_retained_configs(self):
  for mode in m.PROBES:m.validate(mode,m.configuration(mode,LOW))
 def test_low_recovery_and_one_owner_cannot_be_weakened(self):
  for mode in m.PROBES:
   good=m.configuration(mode,LOW)
   for bad in [good.replace(m.LOW+'\n',''),good.replace('%seconds=0','%seconds=60'),good.replace('%partition=2','%partition=1'),good.replace(m.UUID,'wrong-uuid'),good.replace('%ip=192.168.0.206','%ip=192.168.0.207'),good.replace('native apple-pmgr ','native apple-pmgr @extra=writer ',1)+'native apple-pmgr @hardware/apple-pmgr=hardware\n',good.replace('require pinctrlready','wait pinctrlready'),good.replace('sleep 604800000','reboot')]:
    with self.assertRaises(ValueError):m.validate(mode,bad)
 def test_privileged_probe_scope_and_order_cannot_expand(self):
  for mode in m.PROBES:
   good=m.configuration(mode,LOW);probe=m.WIFI_MODES[mode] if mode in m.WIFI_MODES else m.MUTED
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
 def test_wifi_modes_have_only_the_existing_deny_capabilities(self):
  deny=m.configuration('wifi-deny',LOW)
  modes={'wifi-deny':'cold-deny','wifi-deny-progress':'cold-deny-progress','wifi-topology':'cold-topology','wifi-topology-progress':'cold-topology-progress','wifi-passive1':'cold-passive1','wifi-passive1-progress':'cold-passive1-progress'}
  for mode,own in modes.items():
   good=m.configuration(mode,LOW)
   self.assertEqual(good,deny.replace('%mode=cold-deny','%mode='+own))
   for other in [*modes.values(),'prepared','unknown','']:
    if other==own:continue
    for bad in [good.replace('%mode='+own,'%mode='+other),good.replace('%mode='+own,'%mode='+own+' %mode='+other)]:
     with self.assertRaises(ValueError):m.validate(mode,bad)
 def test_passive1_probe_scope_and_widenings_cannot_expand(self):
  good=m.configuration('wifi-passive1',LOW)
  probe=m.WIFI_MODES['wifi-passive1']
  for bad in [good.replace(probe,probe+' %mode=cold-passive1'),
              good.replace(probe,probe+' %address=0x18130000 %value=0'),
              good.replace(probe,probe+' @resource/physical=raw'),
              good.replace(probe,probe+' @hardware/apple-pcie-dma=dma'),
              good.replace(probe,probe+'\n'+probe),
              good.replace(probe+'\n','')+probe+'\n',
              good.replace('channel pmgrwifi\n',''),
              good.replace('require pmgrready 5000 7265616479','wait pmgrready 5000')]:
   with self.assertRaises(ValueError):m.validate('wifi-passive1',bad)
 def test_deny_progress_is_exact_begin_check_packet_with_cached_terminal_contract(self):
  mode='wifi-deny-progress';good=m.configuration(mode,LOW);probe=m.WIFI_MODES[mode]
  self.assertEqual(good,m.configuration('wifi-deny',LOW).replace('%mode=cold-deny','%mode=cold-deny-progress'))
  self.assertEqual(m.diagnostic_contract(mode),{
   'diagnostic_mode':'cold-deny-progress','cold_syscall_prefix':['BEGIN','CHECK'],
   'expected_terminal_phase':'ColdDenyRetained','user_terminal_stage':15,'user_terminal_opcode':1,
   'terminal_log_prefix':'apple-pcie-link: cold-deny-progress terminal phase='})
  for other in ['cold-deny','cold-topology','cold-passive1','cold-passive1-progress','']:
   with self.assertRaises(ValueError):m.validate(mode,good.replace('%mode=cold-deny-progress','%mode='+other))
  for extra in [' %mode=cold-passive1-progress',' %address=0x18130000 %value=0',
                ' @hardware/apple-pcie-dma=dma',' @resource/physical=raw']:
   with self.assertRaises(ValueError):m.validate(mode,good.replace(probe,probe+extra))
  for bad in [good.replace(probe,probe+'\n'+probe),good.replace(m.LOW+'\n'+probe,probe+'\n'+m.LOW),
              good.replace('channel pmgrwifi\n',''),good.replace('@!hardware/apple-pcie-cold-deny=deny','@hardware/apple-pcie-cold-deny=deny')]:
   with self.assertRaises(ValueError):m.validate(mode,bad)
  for other in m.PROBES:
   if other not in ('wifi-deny-progress','wifi-topology-progress','wifi-passive1-progress'):self.assertEqual(m.diagnostic_contract(other),{})
 def test_topology_progress_is_exact_one_topology_prefix_without_passive1(self):
  mode='wifi-topology-progress';good=m.configuration(mode,LOW);probe=m.WIFI_MODES[mode]
  self.assertEqual(good,m.configuration('wifi-topology',LOW).replace('%mode=cold-topology','%mode=cold-topology-progress'))
  self.assertEqual(m.diagnostic_contract(mode),{
   'diagnostic_mode':'cold-topology-progress','cold_syscall_prefix':['BEGIN','CHECK','TOPOLOGY'],
   'expected_terminal_phase':'ColdTopologyQualified','user_terminal_stage':15,'user_terminal_opcode':5,
   'terminal_log_prefix':'apple-pcie-link: cold-topology-progress terminal phase='})
  for other in ['cold-deny','cold-deny-progress','cold-topology','cold-passive1','cold-passive1-progress','']:
   with self.assertRaises(ValueError):m.validate(mode,good.replace('%mode=cold-topology-progress','%mode='+other))
  for extra in [' %mode=cold-passive1-progress',' %address=0x18130000 %value=0',
                ' @hardware/apple-pcie-dma=dma',' @resource/physical=raw']:
   with self.assertRaises(ValueError):m.validate(mode,good.replace(probe,probe+extra))
  for bad in [good.replace(probe,probe+'\n'+probe),good.replace(m.LOW+'\n'+probe,probe+'\n'+m.LOW),
              good.replace('channel pmgrwifi\n',''),good.replace('@!hardware/apple-pcie-cold-deny=deny','@hardware/apple-pcie-cold-deny=deny')]:
   with self.assertRaises(ValueError):m.validate(mode,bad)
 def test_passive1_progress_is_exact_full_prefix_with_no_additional_controls(self):
  mode='wifi-passive1-progress';good=m.configuration(mode,LOW);probe=m.WIFI_MODES[mode]
  self.assertEqual(good,m.configuration('wifi-passive1',LOW).replace('%mode=cold-passive1','%mode=cold-passive1-progress'))
  self.assertEqual(m.diagnostic_contract(mode),{
   'diagnostic_mode':'cold-passive1-progress','cold_syscall_prefix':['BEGIN','CHECK','TOPOLOGY','PASSIVE1'],
   'expected_terminal_phase':'ColdPassive1','user_terminal_stage':15,'user_terminal_opcode':7,
   'terminal_log_prefix':'apple-pcie-link: cold-passive1-progress terminal phase='})
  for other in ['cold-deny','cold-deny-progress','cold-topology','cold-topology-progress','cold-passive1','']:
   with self.assertRaises(ValueError):m.validate(mode,good.replace('%mode=cold-passive1-progress','%mode='+other))
  for extra in [' %mode=cold-passive1-progress',' %address=0x18130000 %value=0',
                ' %reset=1',' %watchdog=60',' %ram=1',' %firmware=wifi.bin',' %rf=1',
                ' %bme=1',' %enable=1',' @hardware/apple-pcie-dma=dma',' @resource/physical=raw']:
   with self.assertRaises(ValueError):m.validate(mode,good.replace(probe,probe+extra))
  for bad in [good.replace(probe,probe+'\n'+probe),good.replace(m.LOW+'\n'+probe,probe+'\n'+m.LOW),
              good.replace('channel pmgrwifi\n',''),good.replace('@!hardware/apple-pcie-cold-deny=deny','@hardware/apple-pcie-cold-deny=deny')]:
   with self.assertRaises(ValueError):m.validate(mode,bad)
 def test_selected_wifi_cohorts_need_only_common_and_the_pcie_actor(self):
  for mode in m.WIFI_MODES:
   self.assertEqual(m.modules_for((mode,)),(*m.COMMON,'apple-pcie-link'))
  self.assertEqual(m.modules_for(('wifi-deny','wifi-topology','wifi-passive1')),(*m.COMMON,'apple-pcie-link'))
  self.assertEqual(m.modules_for(m.DEFAULT_COHORTS),(*m.COMMON,'apple-pcie-link','apple-admac-muted-probe'))
  for modes in [(),('wifi-passive1','wifi-passive1'),('unknown',)]:
   with self.assertRaises(ValueError):m.modules_for(modes)
 def test_all_recipe_commands_and_channels_are_source_selected(self):
  for mode in m.PROBES:
   good=m.configuration(mode,LOW)
   for extra in ['app shell /bin/sh','grant raw resource/physical','channel surprise','start /bin/sh -c true','check /usr/bin/true 0']:
    with self.assertRaises(ValueError):m.validate(mode,good.replace('sleep 604800000',extra+'\nsleep 604800000'))
 def test_guard_flag_is_only_an_exact_private_owner_selection(self):
  good=m.configuration('admac-guard',LOW)
  self.assertEqual(good,m.configuration('admac-muted',LOW).replace(m.MUTED_OWNER,m.MUTED_OWNER+' %sio-guard=v1'))
  for mode in m.PROBES:
   conf=m.configuration(mode,LOW)
   for bad in [conf.replace('native apple-pmgr ','native apple-pmgr %sio-guard=v2 '),conf+'native apple-admac-muted-probe @admac-muted=owner %cpu=0 %sio-guard=v1\n']:
    with self.assertRaises(ValueError):m.validate(mode,bad)
  for bad in [good.replace(' %sio-guard=v1',''),good.replace(' %sio-guard=v1',' %sio-guard=v1 %sio-guard=v1')]:
   with self.assertRaises(ValueError):m.validate('admac-guard',bad)
 def test_existing_default_cohorts_unchanged(self):
  self.assertEqual(m.DEFAULT_COHORTS,('wifi-deny','admac-muted'))
  self.assertEqual(m.PROBES['wifi-topology'],'apple-pcie-link')
if __name__=='__main__':unittest.main()

