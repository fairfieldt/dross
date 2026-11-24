import base64
import contextlib
import io
import copy
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
import unittest.mock
from unittest.mock import patch
import deck_boot_target
import os
import sys
import time
import shutil
import struct
import uuid
from boot_return_policy import freeze, key
from deck_boot_target import execute, repair_plan, idle_state, materialize_plan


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

class IdleTests(unittest.TestCase):
    def test_idle_form_drops_the_entry_and_its_boot_order_word(self):
        cfg=config();snapshot={**cfg['raw_base64'],key('BootOrder'):order(0xd032,0,0x2001)}
        idle=idle_state(snapshot,'D032')
        self.assertNotIn(key('BootD032'),idle);self.assertEqual(idle[key('BootOrder')],order(0,0x2001))
        self.assertEqual({k:v for k,v in idle.items() if k not in (key('BootOrder'),)},{k:v for k,v in snapshot.items() if k not in (key('BootOrder'),key('BootD032'))})
    def test_materialize_from_idle_writes_the_exact_frozen_bytes(self):
        snapshot=config()['raw_base64']
        self.assertIsNone(materialize_plan(snapshot,snapshot,'D032'))
        data,order_text=materialize_plan(idle_state(snapshot,'D032'),snapshot,'D032')
        self.assertEqual(data,base64.b64decode(snapshot[key('BootD032')]));self.assertIsNone(order_text)
        ordered={**snapshot,key('BootOrder'):order(0xd032,0,0x2001)}
        self.assertEqual(materialize_plan(idle_state(ordered,'D032'),ordered,'D032')[1],'D032,0000,2001')
    def test_materialize_refuses_any_other_difference(self):
        snapshot=config()['raw_base64'];idle=idle_state(snapshot,'D032')
        for actual in [{**idle,key('BootNext'):b64(b'\x07\0\0\0\0\0')},
                       {**idle,key('BootOrder'):order(0x2001,0)},
                       {**idle,key('BootD033'):option()},
                       {**snapshot,key('BootD032'):b64(bytes.fromhex('0700000000000000040000007fff0400'))},
                       {k:v for k,v in idle.items() if k!=key('Boot0000')}]:
            with self.assertRaises(ValueError):materialize_plan(actual,snapshot,'D032')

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
    def __init__(self,system,cfg,fail_return=False,idle=False):
        self.system=system;self.cfg=cfg;self.calls=[];self.fail_return=fail_return
        self.raw=idle_state(cfg['raw_base64'],cfg['dross_entry']) if idle else cfg['raw_base64']
    def remote(self,action,number=None):
        self.calls.append((action,number))
        if action=='probe' and self.system=='dross':raise subprocess.CalledProcessError(255,'ssh')
        if action=='materialize':return {'raw_base64':self.cfg['raw_base64'],'materialized':self.raw!=self.cfg['raw_base64']}
        return {'raw_base64':self.raw,'boot_id':'current-steamos'}
    def verify_image(self):self.calls.append(('verify-image',None));return {'installed_efi_sha256':'verified'}
    def native(self):self.calls.append(('native',None));return {'loader_status':self.cfg['status_marker']}
    def reboot(self,system):self.calls.append(('reboot',system))
    def wait(self,system,previous_id=None,timeout=180):
        self.calls.append(('wait',system))
        if self.fail_return:raise TimeoutError('no return')
        return {'boot_id':'new-steamos'}

class Routes(unittest.TestCase):
    def run_case(self,start,target,fail=False,idle=False):
        cfg=config();backend=Mock(start,cfg,fail,idle)
        with tempfile.TemporaryDirectory() as directory:
            state=execute(cfg,target,backend,Path(directory))
            self.assertEqual(json.loads((Path(directory)/'result.json').read_text()),state)
        return state,backend.calls
    def test_direct_steamos_to_dross(self):
        state,calls=self.run_case('steamos','dross')
        self.assertEqual(state['status'],'pass');self.assertEqual(state['route'],'direct');self.assertFalse(state['safe_to_release']);self.assertTrue(state['target_verified'])
        self.assertEqual(calls,[('probe',None),('materialize',None),('verify-image',None),('select','D032'),('reboot','steamos'),('wait','dross')])
    def test_idle_steamos_to_dross_materializes_the_entry_first(self):
        state,calls=self.run_case('steamos','dross',idle=True)
        self.assertEqual(state['status'],'pass');self.assertTrue(state['materialized'])
        self.assertEqual(calls[:3],[('probe',None),('materialize',None),('verify-image',None)])
    def test_idle_start_to_steamos_never_materializes(self):
        state,calls=self.run_case('steamos','steamos',idle=True)
        self.assertEqual(state['status'],'pass');self.assertTrue(state['safe_to_release'])
        self.assertEqual(calls,[('probe',None),('select','0000'),('reboot','steamos'),('wait','steamos'),('restore',None)])
    def test_other_initial_state_is_never_accepted(self):
        cfg=config();backend=Mock('steamos',cfg);backend.raw={**cfg['raw_base64'],key('Timeout'):b64(b'changed')}
        with tempfile.TemporaryDirectory() as directory:state=execute(cfg,'steamos',backend,Path(directory))
        self.assertEqual(state['status'],'fail');self.assertEqual(backend.calls,[('probe',None)])
    def test_direct_dross_to_steamos(self):
        state,calls=self.run_case('dross','steamos')
        self.assertEqual(state['status'],'pass');self.assertEqual(state['route'],'direct')
        self.assertEqual(calls,[('probe',None),('native',None),('reboot','dross'),('wait','steamos'),('restore',None)])
    def test_dross_to_dross_explicitly_reports_intermediate_return(self):
        state,calls=self.run_case('dross','dross')
        self.assertEqual(state['status'],'pass');self.assertEqual(state['route'],'via-steamos')
        self.assertEqual(calls[-6:],[('restore',None),('materialize',None),('verify-image',None),('select','D032'),('reboot','steamos'),('wait','dross')])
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
        cfg=config();cfg.update(native_source_commit='a'*40,installed_efi_sha256='b'*64);states=[]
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
        self.assertEqual(backend.calls[-1],('retire',None))  # The materialized entry never outlives a failed selection.


READY_LOG=('{"source_sha": "'+'a'*40+'"}\nDROSS_BOOT_LOG\n6,1,1,-;oscar-windowd-gpu: windowd: first frame on the display at 900 ms\n'
           '6,2,2,-;oscar-launcher: launcher: lists terminal notepad\n6,3,3,-;oscar-launcher: launcher: started oscar-term\n')


class HoldTests(unittest.TestCase):
    """The held Dross session: READY.json only for a desktop whose launcher started its first app without errors."""
    def hold(self,logs,seconds=600,stop_after=None):
        now=[0.0];backend=unittest.mock.Mock();calls=[]
        def native():
            calls.append(now[0]);backend.native_text=logs[min(len(calls),len(logs))-1]
            if stop_after is not None and len(calls)>=stop_after:(self.out/'STOP').touch()
        backend.native.side_effect=native
        with patch.object(deck_boot_target,'lease_state',return_value={'state':'running'}), \
             patch.object(deck_boot_target.time,'monotonic',side_effect=lambda:now[0]), \
             patch.object(deck_boot_target.time,'sleep',side_effect=lambda s:now.__setitem__(0,now[0]+max(s,1))):
            state=deck_boot_target.hold(self.out,131,backend,'a'*40,seconds)
        return state,calls
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.addCleanup(self.tmp.cleanup);self.out=Path(self.tmp.name)
    def test_ready_desktop_is_ready_and_held_until_stop(self):
        state,calls=self.hold(['', READY_LOG],stop_after=4)
        self.assertTrue(state['desktop_ready']);self.assertEqual(state['stop_reason'],'stop')
        self.assertEqual(json.loads((self.out/'READY.json').read_text())['source'],'a'*40)
        # After READY the boot receipt is refreshed every minute, so it stays continuous through a long session.
        self.assertEqual([round(b-a) for a,b in zip(calls[1:],calls[2:])],[60,60])
    def test_long_session_keeps_its_boot_receipt_continuous(self):
        state,calls=self.hold([READY_LOG],seconds=7300)
        self.assertEqual(state['stop_reason'],'lifetime');self.assertGreater(len(calls),100)
        self.assertTrue(all(b-a<=61 for a,b in zip(calls,calls[1:])))
    def test_launcher_error_ends_the_session_unready(self):
        state,_=self.hold([READY_LOG+'6,4,4,-;oscar-launcher: launcher: quake: could not delegate vulkan: AccessDenied\n'])
        self.assertFalse(state['desktop_ready']);self.assertIn('could not delegate',state['stop_reason'])
        self.assertFalse((self.out/'READY.json').exists())
    def test_another_commit_or_no_app_is_not_ready_in_time(self):
        for log in [READY_LOG.replace('a'*40,'c'*40),READY_LOG.replace('started oscar-term','waiting')]:
            with self.subTest(log):
                state,_=self.hold([log])
                self.assertFalse(state['desktop_ready']);self.assertIn('desktop not ready: missing',state['stop_reason'])
                self.assertFalse((self.out/'READY.json').exists())
    def test_dross_that_stops_answering_ends_the_hold(self):
        now=[0.0];backend=unittest.mock.Mock();backend.native.side_effect=subprocess.TimeoutExpired('ssh',12)
        with patch.object(deck_boot_target,'lease_state',return_value={'state':'running'}), \
             patch.object(deck_boot_target.time,'monotonic',side_effect=lambda:now[0]), \
             patch.object(deck_boot_target.time,'sleep',side_effect=lambda s:now.__setitem__(0,now[0]+1)):
            state=deck_boot_target.hold(self.out,131,backend,'a'*40,600)
        self.assertEqual(state['stop_reason'],'Dross stopped answering');self.assertFalse(state['desktop_ready'])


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
            wait.assert_called_once_with('deck',131,out.resolve(),out.resolve()/'STOP')
            self.assertIn('request',commands[0]);self.assertIn('--worker',commands[1]);self.assertIn('release',commands[-1])

if __name__=='__main__':unittest.main()


class RemoteProgramTests(unittest.TestCase):
    """Run the exact remote programs against a fake efivarfs and efibootmgr."""
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.addCleanup(self.tmp.cleanup);root=Path(self.tmp.name)
        self.vars=root/'efivars';self.vars.mkdir();(root/'boot_id').write_text('new-steamos\n');(root/'hostname').write_text('steamdeck\n')
        self.root=root;self.cfg=config();self.commands=[]
    def load(self,raw):
        for p in self.vars.iterdir():p.unlink()
        for name,value in raw.items():(self.vars/name).write_bytes(base64.b64decode(value))
    def state(self):return {p.name:b64(p.read_bytes()) for p in self.vars.iterdir()}
    def efibootmgr(self,args,**kwargs):
        self.commands.append(args[1:]);order_file=self.vars/key('BootOrder')
        if '--bootorder' in args:
            words=[int(w,16) for w in args[args.index('--bootorder')+1].split(',')]
            order_file.write_bytes(bytes.fromhex('07000000')+b''.join(w.to_bytes(2,'little') for w in words))
        elif '--delete-bootnum' in args:
            number=args[args.index('--bootnum')+1];(self.vars/key('Boot'+number)).unlink()
            b=order_file.read_bytes();owned=int(number,16).to_bytes(2,'little')
            order_file.write_bytes(b[:4]+b''.join(b[i:i+2] for i in range(4,len(b),2) if b[i:i+2]!=owned))
        else:raise AssertionError(args)
        return subprocess.CompletedProcess(args,0,'','')
    def run_action(self,action):
        code=deck_boot_target.remote_code(self.cfg,action)
        code=code.replace('/sys/firmware/efi/efivars',str(self.vars)).replace('/proc/sys/kernel/random/boot_id',str(self.root/'boot_id')).replace('/etc/hostname',str(self.root/'hostname'))
        output=io.StringIO()
        with patch('subprocess.run',side_effect=self.efibootmgr),contextlib.redirect_stdout(output):exec(compile(code,'remote','exec'),{'__name__':'__main__'})
        return json.loads(output.getvalue())
    def test_return_removes_firmware_insertion_then_deletes_the_entry(self):
        snapshot=self.cfg['raw_base64']
        self.load({**snapshot,key('BootOrder'):order(0xd032,0,0x2001)})
        result=self.run_action('restore')
        self.assertTrue(result['retired_entry']);self.assertTrue(result['removed_sole_owned_BootOrder_inclusion'])
        self.assertEqual(self.state(),idle_state(snapshot,'D032'))
    def test_return_to_an_idle_deck_changes_nothing(self):
        self.load(idle_state(self.cfg['raw_base64'],'D032'))
        result=self.run_action('restore')
        self.assertFalse(result['retired_entry']);self.assertEqual(self.commands,[])
    def test_unrelated_change_is_never_retired(self):
        self.load({**self.cfg['raw_base64'],key('Timeout'):b64(b'changed')})
        with self.assertRaises(ValueError):self.run_action('restore')
        self.assertIn(key('BootD032'),self.state());self.assertEqual(self.commands,[])
    def test_materialize_recreates_the_exact_frozen_bytes(self):
        self.load(idle_state(self.cfg['raw_base64'],'D032'))
        self.assertTrue(self.run_action('materialize')['materialized'])
        self.assertEqual(self.state(),self.cfg['raw_base64'])
        self.assertEqual((self.vars/key('BootD032')).read_bytes(),base64.b64decode(self.cfg['raw_base64'][key('BootD032')]))
    def test_materialize_refuses_any_other_state_without_writing(self):
        changed={**idle_state(self.cfg['raw_base64'],'D032'),key('Timeout'):b64(b'changed')};self.load(changed)
        with self.assertRaises(ValueError):self.run_action('materialize')
        self.assertEqual(self.state(),changed);self.assertEqual(self.commands,[])


class NativeBootReceiptTests(unittest.TestCase):
    def setUp(self):
        self.cfg=dict(config(),native_source_commit='a'*40,installed_efi_sha256='b'*64)
        self.identity={'controller':'fixture'}
    def output(self,uptime=10,epoch=1794260000,armed=True,source=None,log=''):
        return json.dumps({'source_sha':source or self.cfg['native_source_commit']})+'\nDROSS_BOOT_STAT\ncpu 0\nbtime '+str(epoch)+'\n\nDROSS_BOOT_UPTIME\n'+str(uptime)+' 0\n\nDROSS_BOOT_LOG\n'+(self.cfg['status_marker'] if armed else '')+log
    def status(self,text,receipt=None,now=1000,cfg=None,ticket=163,identity=None):
        return deck_boot_target.native_boot_status(text,cfg or self.cfg,ticket,identity or self.identity,receipt,now)
    def test_ring_rollover_uses_authenticated_same_boot_receipt(self):
        receipt=self.status(self.output())
        fresh=self.status(self.output(uptime=3610,armed=False),receipt,now=4600)
        self.assertEqual(fresh['boot_epoch'],receipt['boot_epoch'])
    def test_missing_marker_without_receipt_refuses(self):
        with self.assertRaises(ValueError):self.status(self.output(armed=False))
    def test_changed_boot_source_image_policy_controller_or_ticket_refuses(self):
        receipt=self.status(self.output())
        for output in [self.output(epoch=1794260010),self.output(source='c'*40),self.output(uptime=1),self.output(uptime=40)]:
            with self.assertRaises(ValueError):self.status(output,receipt,now=1001)
        for changes in [dict(ticket=164),dict(identity={'controller':'other'}),dict(cfg={**self.cfg,'installed_efi_sha256':'c'*64}),dict(cfg={**self.cfg,'policy_sha256':'c'*64})]:
            with self.assertRaises(ValueError):self.status(self.output(uptime=11),receipt,now=1001,**changes)
    def test_failure_marker_or_stale_receipt_still_refuses(self):
        receipt=self.status(self.output())
        for output,now in [(self.output(uptime=11,log='kernel fault'),1001),(self.output(uptime=8000),8990),(self.output(),999)]:
            with self.assertRaises(ValueError):self.status(output,receipt,now=now)
