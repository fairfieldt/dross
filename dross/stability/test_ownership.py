import fcntl
import json
import os
import signal
from pathlib import Path
import tempfile
import shutil
import subprocess
import sys
import time
import unittest
from unittest.mock import patch
import controller_identity
import five_guard
import ownership

class OwnershipTests(unittest.TestCase):
    def test_controller_mode_and_actual_tailnet_identity_required(self):
        with self.assertRaises(ValueError):controller_identity.validate({'controller':False},['100.1.2.3'],['100.1.2.3'])
        with self.assertRaises(ValueError):controller_identity.validate({'controller':True},['100.1.2.3'],['100.9.9.9'])
        controller_identity.validate({'controller':True},['100.1.2.3'],['100.1.2.3'])
    def test_unsafe_hold_waits_for_matching_explicit_handoff(self):
        with tempfile.TemporaryDirectory() as temp:
            out=Path(temp);calls=[]
            def sleep(seconds):
                calls.append(seconds)
                if len(calls)==1:(out/'HANDOFF.json').write_text('{bad')
                elif len(calls)==2:(out/'HANDOFF.json').write_text(json.dumps({'ticket':99,'reason':'wrong'}))
                else:(out/'HANDOFF.json').write_text(json.dumps({'ticket':7,'reason':'operator accepted custody'}))
            ownership.hold_unsafe(out,7,sleep=sleep)
            self.assertEqual(len(calls),3)
    @unittest.skipUnless(shutil.which('lockf'), 'requires BSD lockf')
    def test_deck_legacy_lock_stays_held_until_explicit_handoff(self):
        with tempfile.TemporaryDirectory() as tmp:
            out=Path(tmp);lock=out/'deck.lock'
            program="from pathlib import Path;from ownership import hold_unsafe;import sys;p=Path(sys.argv[1]);(p/'READY').touch();hold_unsafe(p,77)"
            env={**os.environ,'PYTHONPATH':str(Path(__file__).parent)}
            child=subprocess.Popen(['lockf','-t','1',str(lock),sys.executable,'-c',program,str(out)],env=env)
            try:
                deadline=time.monotonic()+5
                while not (out/'READY').exists():
                    self.assertIsNone(child.poll())
                    self.assertLess(time.monotonic(),deadline)
                    time.sleep(.02)
                def contender():
                    return subprocess.run(['lockf','-t','0',str(lock),sys.executable,'-c','pass'],capture_output=True).returncode
                self.assertNotEqual(contender(),0)
                (out/'HANDOFF.json').write_text(json.dumps({'ticket':99,'reason':'wrong ticket'}))
                self.assertNotEqual(contender(),0)
                (out/'HANDOFF.json').write_text(json.dumps({'ticket':77,'reason':'explicit operator custody'}))
                self.assertEqual(child.wait(timeout=5),0)
                self.assertEqual(contender(),0)
            finally:
                if child.poll() is None:child.kill();child.wait()

    def test_five_guard_keeps_actual_legacy_lock_on_unsafe_child_exit(self):
        with tempfile.TemporaryDirectory() as temp:
            root=Path(temp);out=root/'out';out.mkdir();lock=root/'lock';calls=[]
            (root/'manifest').write_text('{"profile":"five-desktop"}')
            (out/'controller.json').write_text('{"identity":{"fixture":true}}')
            env={'GPUQ_TICKET':'77','UNMATCHED_BOARD_LOCK':str(lock),'UNMATCHED_BOARD_QUEUE':str(root/'queue'),
                 'UNMATCHED_BOARD_GATE':str(root/'gate')}
            class Child:
                def __init__(self,*a,**kw):(out/'result.json').write_text('{"safe_to_release":false}')
                def wait(self):return 1
            def held(out,ticket,**kwargs):
                self.assertTrue(callable(signal.getsignal(signal.SIGTERM)))
                fd=os.open(lock,os.O_RDWR)
                try:
                    with self.assertRaises(BlockingIOError):fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB)
                    calls.append(ticket)
                finally:os.close(fd)
            with patch.dict(os.environ,env),patch.object(five_guard.sys,'argv',['five_guard.py',str(root/'manifest'),str(out)]),patch.object(five_guard.controller_identity,'inspect',return_value={'fixture':True}),patch.object(five_guard.subprocess,'Popen',Child),patch.object(five_guard,'hold_failed_run',side_effect=held):
                self.assertEqual(five_guard.main(),1)
            self.assertEqual(calls,[77])
            fd=os.open(lock,os.O_RDWR)
            try:fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB)
            finally:os.close(fd)

    def test_five_guard_checks_identity_after_queue_before_hardware_child(self):
        with tempfile.TemporaryDirectory() as temp:
            root=Path(temp);out=root/'out';out.mkdir()
            (root/'manifest').write_text('{"profile":"five-desktop"}')
            (out/'controller.json').write_text('{"identity":{"fixture":true}}')
            env={'GPUQ_TICKET':'77','UNMATCHED_BOARD_LOCK':str(root/'lock'),
                 'UNMATCHED_BOARD_QUEUE':str(root/'queue'),'UNMATCHED_BOARD_GATE':str(root/'gate')}
            with patch.dict(os.environ,env),patch.object(five_guard.sys,'argv',['five_guard.py',str(root/'manifest'),str(out)]),patch.object(five_guard.controller_identity,'inspect',return_value={'changed':True}),patch.object(five_guard.subprocess,'Popen') as child:
                with self.assertRaisesRegex(RuntimeError,'registered controller changed'):
                    five_guard.main()
                child.assert_not_called()

if __name__=='__main__':unittest.main()
