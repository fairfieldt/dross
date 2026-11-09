import base64
import copy
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import deck_boot_target
import os
import sys
import time
import shutil
import struct
import uuid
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
    def verify_image(self):self.calls.append(('verify-image',None));return {'installed_efi_sha256':'verified'}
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
        self.assertEqual(state['status'],'pass');self.assertEqual(state['route'],'direct');self.assertFalse(state['safe_to_release']);self.assertTrue(state['target_verified'])
        self.assertEqual(calls,[('probe',None),('verify-image',None),('select','D032'),('reboot','steamos'),('wait','dross')])
    def test_direct_dross_to_steamos(self):
        state,calls=self.run_case('dross','steamos')
        self.assertEqual(state['status'],'pass');self.assertEqual(state['route'],'direct')
        self.assertEqual(calls,[('probe',None),('native',None),('reboot','dross'),('wait','steamos'),('restore',None)])
    def test_dross_to_dross_explicitly_reports_intermediate_return(self):
        state,calls=self.run_case('dross','dross')
        self.assertEqual(state['status'],'pass');self.assertEqual(state['route'],'via-steamos')
        self.assertEqual(calls[-5:],[('restore',None),('verify-image',None),('select','D032'),('reboot','steamos'),('wait','dross')])
    def test_failure_never_replays_reboot_or_selects_after_failed_return(self):
        state,calls=self.run_case('dross','dross',True)
        self.assertEqual(state['status'],'fail');self.assertFalse(state['safe_to_release'])
        self.assertEqual(calls.count(('reboot','dross')),1);self.assertFalse(any(c[0]=='select' for c in calls))

class ReceiptTests(unittest.TestCase):
    def test_receipt_is_bound_to_same_lease_controller_image_policy_and_age(self):
        cfg=config();cfg['installed_efi_sha256']='a'*64;identity={'controller':'fixture'}
        receipt=dict(format='dross-installed-image-v1',gpuq_ticket=131,installed_efi_sha256='a'*64,
                     policy_sha256=cfg['policy_sha256'],raw_base64=cfg['raw_base64'],controller_identity=identity,verified_unix=1000)
        deck_boot_target.validate_receipt(receipt,cfg,131,identity,now=1001)
        for field,value in [('gpuq_ticket',132),('installed_efi_sha256','b'*64),('policy_sha256','b'*64),('controller_identity',{}),('raw_base64',{})]:
            with self.assertRaises(ValueError):deck_boot_target.validate_receipt({**receipt,field:value},cfg,131,identity,now=1001)
        for now in [999,2801]:
            with self.assertRaises(ValueError):deck_boot_target.validate_receipt(receipt,cfg,131,identity,now=now)

class CustodyTests(unittest.TestCase):
    def test_dross_keeps_actual_legacy_lock_until_verified_return(self):
        cfg=config();states=[]
        with tempfile.TemporaryDirectory() as directory:
            out=Path(directory)/'results';out.mkdir();(out/'RETURN').touch();lock=Path(directory)/'deck.lock'
            def check_lock():
                if shutil.which('lockf'):
                    return subprocess.run(['lockf','-k','-s','-t','0',str(lock),'true'],capture_output=True).returncode
                code='import fcntl,sys;f=open(sys.argv[1],"a");fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB)'
                return subprocess.run([sys.executable,'-c',code,str(lock)],capture_output=True).returncode
            def run(cfg,target,backend,path):
                states.append((target,check_lock()))
                if target=='steamos':self.assertEqual(path.name,'return-proof')
                return {'status':'pass','target_verified':True,'safe_to_release':target=='steamos'}
            with patch.dict(os.environ,{'GPUQ_TICKET':'131'}),patch.object(deck_boot_target,'LEGACY_LOCK',lock), \
                 patch.object(deck_boot_target.controller_identity,'inspect',return_value={'fixture':True}), \
                 patch.object(deck_boot_target,'lease_state',return_value={'state':'running'}), \
                 patch.object(deck_boot_target,'execute',side_effect=run), \
                 patch.object(deck_boot_target,'hold_unsafe',side_effect=AssertionError('unexpected unsafe hold')):
                result=deck_boot_target.worker(cfg,'dross',out,0)
            self.assertEqual([s[0] for s in states],['dross','steamos']);self.assertTrue(all(s[1]!=0 for s in states))
            self.assertTrue(result['safe_to_release']);self.assertEqual(check_lock(),0)
    def test_unproved_installed_image_never_selects_or_reboots(self):
        cfg=config();backend=Mock('steamos',cfg)
        def fail():raise ValueError('installed image differs')
        backend.verify_image=fail
        with tempfile.TemporaryDirectory() as directory:state=execute(cfg,'dross',backend,Path(directory))
        self.assertEqual(state['status'],'fail');self.assertFalse(state['safe_to_release'])
        self.assertFalse(any(c[0] in ('select','reboot') for c in backend.calls))


class WrapperTests(unittest.TestCase):
    def test_identity_rejection_happens_before_queue_or_lock(self):
        cfg=config();cfg.update(native_source_commit='a'*40,installed_efi_sha256='b'*64)
        with tempfile.TemporaryDirectory() as directory:
            path=Path(directory)/'config.json';path.write_text(json.dumps(cfg))
            with patch.object(sys,'argv',['deck_boot_target.py',str(path),'dross',str(Path(directory)/'out')]), \
                 patch.object(deck_boot_target.controller_identity,'inspect',side_effect=ValueError('wrong controller')), \
                 patch.object(deck_boot_target.subprocess,'run') as run:
                with self.assertRaisesRegex(ValueError,'wrong controller'):deck_boot_target.main()
                run.assert_not_called()
    def test_normal_command_requests_lease_runs_owned_worker_then_releases_only_verified_return(self):
        cfg=config();cfg.update(native_source_commit='a'*40,installed_efi_sha256='b'*64)
        with tempfile.TemporaryDirectory() as directory:
            path=Path(directory)/'config.json';path.write_text(json.dumps(cfg));out=Path(directory)/'out';commands=[]
            def run(args,**kwargs):
                commands.append(args)
                if 'request' in args:return subprocess.CompletedProcess(args,0,json.dumps({'ticket':{'id':131}}),'')
                if 'run' in args:(out/'result.json').write_text(json.dumps({'status':'pass','safe_to_release':True}))
                return subprocess.CompletedProcess(args,0,'','')
            with patch.object(sys,'argv',['deck_boot_target.py',str(path),'steamos',str(out)]), \
                 patch.object(deck_boot_target.controller_identity,'inspect',return_value={'fixture':True}), \
                 patch.object(deck_boot_target.run_prepared,'await_lease') as wait, \
                 patch.object(deck_boot_target,'lease_state',return_value={'state':'running'}), \
                 patch.object(deck_boot_target.subprocess,'run',side_effect=run):
                self.assertEqual(deck_boot_target.main(),0)
            wait.assert_called_once_with('deck',131,out.resolve())
            self.assertIn('request',commands[0]);self.assertIn('--worker',commands[1]);self.assertIn('release',commands[-1])

if __name__=='__main__':unittest.main()
