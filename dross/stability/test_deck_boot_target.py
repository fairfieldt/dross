import base64
import copy
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from boot_return_policy import freeze, key
from deck_boot_target import execute, repair_plan


def b64(b):return base64.b64encode(b).decode()
def order(*words):return b64(bytes.fromhex('07000000')+b''.join(w.to_bytes(2,'little') for w in words))
def option():return b64(bytes.fromhex('0700000001000000040000007fff0400'))
def config():
    raw={key('BootCurrent'):b64(bytes.fromhex('060000000000')),key('BootOrder'):order(0,0x2001),key('BootD032'):option(),key('Boot0000'):option()}
    return freeze({'raw_base64':raw,'boot_id':'old-boot'},'D032','0000','1'*32)[1]

class PolicyTests(unittest.TestCase):
    def test_frozen_policy_is_exact_and_bound_to_explicit_entries(self):
        cfg=config();policy,out=freeze({'raw_base64':cfg['raw_base64'],'boot_id':'old-boot'},'D032','0000','1'*32)
        self.assertEqual(policy[:8],b'DRSRP001');self.assertEqual(policy[24:28],bytes.fromhex('32d00000'))
        self.assertEqual(out['status_marker'],'boot-return-v1 '+'1'*32+' D032 0000 armed')
    def test_freeze_rejects_unowned_next_wrong_current_or_malformed_option(self):
        for mutate in [lambda raw:raw.update({key('BootNext'):b64(b'\x07\0\0\0\0\0')}),
                       lambda raw:raw.update({key('BootCurrent'):b64(bytes.fromhex('0600000032d0'))}),
                       lambda raw:raw.update({key('Boot0000'):b64(bytes.fromhex('0700000001000000040000007fff0500'))})]:
            raw=config()['raw_base64'];mutate(raw)
            with self.assertRaises(ValueError):freeze({'raw_base64':raw,'boot_id':'old-boot'},'D032','0000')

class RepairTests(unittest.TestCase):
    def test_only_exact_single_owned_insertion_may_be_removed(self):
        expected=config()['raw_base64']
        self.assertIsNone(repair_plan(expected,expected,'D032'))
        for words in [(0xd032,0,0x2001),(0,0xd032,0x2001),(0,0x2001,0xd032)]:
            actual={**expected,key('BootOrder'):order(*words)}
            self.assertEqual(repair_plan(actual,expected,'D032'),'0000,2001')
    def test_unowned_changes_and_duplicates_never_produce_a_repair(self):
        expected=config()['raw_base64']
        for actual in [{**expected,key('BootNext'):b64(b'\x07\0\0\0\0\0')},
                       {**expected,key('BootOrder'):order(0xd032,0x2001,0)},
                       {**expected,key('BootOrder'):order(0xd032,0,0xd032,0x2001)},
                       {**expected,key('BootOrder'):order(0xd031,0,0x2001)},
                       {**expected,key('BootOrder'):order(0,0x2001),key('Timeout'):b64(b'changed')}]:
            with self.assertRaises(ValueError):repair_plan(actual,expected,'D032')

class Mock:
    def __init__(self,system,cfg,fail_return=False):self.system=system;self.cfg=cfg;self.calls=[];self.fail_return=fail_return
    def remote(self,action,number=None):
        self.calls.append((action,number))
        if action=='probe' and self.system=='dross':raise subprocess.CalledProcessError(255,'ssh')
        return {'raw_base64':self.cfg['raw_base64'],'boot_id':'current-steamos'}
    def native(self):self.calls.append(('native',None));return {'loader_status':self.cfg['status_marker']}
    def reboot(self,system):self.calls.append(('reboot',system))
    def wait(self,system,previous_id=None,timeout=180):
        self.calls.append(('wait',system))
        if self.fail_return:raise TimeoutError('no return')
        return {'boot_id':'new-steamos'}

class Routes(unittest.TestCase):
    def run_case(self,start,target,fail=False):
        cfg=config();backend=Mock(start,cfg,fail)
        with tempfile.TemporaryDirectory() as directory:
            state=execute(cfg,target,backend,Path(directory))
            self.assertEqual(json.loads((Path(directory)/'result.json').read_text()),state)
        return state,backend.calls
    def test_direct_steamos_to_dross(self):
        state,calls=self.run_case('steamos','dross')
        self.assertEqual(state['status'],'pass');self.assertEqual(state['route'],'direct')
        self.assertEqual(calls,[('probe',None),('select','D032'),('reboot','steamos'),('wait','dross')])
    def test_direct_dross_to_steamos(self):
        state,calls=self.run_case('dross','steamos')
        self.assertEqual(state['status'],'pass');self.assertEqual(state['route'],'direct')
        self.assertEqual(calls,[('probe',None),('native',None),('reboot','dross'),('wait','steamos'),('restore',None)])
    def test_dross_to_dross_explicitly_reports_intermediate_return(self):
        state,calls=self.run_case('dross','dross')
        self.assertEqual(state['status'],'pass');self.assertEqual(state['route'],'via-steamos')
        self.assertEqual(calls[-4:],[('restore',None),('select','D032'),('reboot','steamos'),('wait','dross')])
    def test_failure_never_replays_reboot_or_selects_after_failed_return(self):
        state,calls=self.run_case('dross','dross',True)
        self.assertEqual(state['status'],'fail');self.assertFalse(state['safe_to_release'])
        self.assertEqual(calls.count(('reboot','dross')),1);self.assertFalse(any(c[0]=='select' for c in calls))

if __name__=='__main__':unittest.main()
