import hashlib
import json
import os
import sys
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import cohort_vm

class CohortTests(unittest.TestCase):
    def manifest(self):
        return {'target':'cohort-vm','profile':'cohort-boot','duration_seconds':3,'source_commit_claimed':'a'*40,
                'artifacts':[{'path':'builder.example:/srv/results/k.Image','size':10,'sha256':'b'*64},
                             {'path':'builder.example:/srv/results/bundle','size':20,'sha256':'c'*64}]}
    def test_remote_execution_uses_existing_cohort_geometry_and_guest_markers(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp);prepared=root/'prepared.json';prepared.write_text('{}'); calls=[]
            def run(cmd,**kwargs):
                calls.append(cmd)
                kwargs['stdout'].write(('rv-desktop: build '+('a'*40)+'\ninit: all checks passed\n'
                    'DROSS_COHORT_RESULT={"stop_reason":"guest-completion-marker","exit_code":-15}\n').encode())
                return subprocess.CompletedProcess(cmd,0)
            with patch.object(cohort_vm.run_manifest,'verify',return_value=self.manifest()), patch.object(cohort_vm.subprocess,'run',side_effect=run):
                result=cohort_vm.run(prepared,root/'out')
            self.assertEqual(result['status'],'pass');self.assertIn('builder.example',calls[0])
            self.assertEqual(result['command'][result['command'].index('-machine')+1],'virt')
            self.assertEqual(json.loads((root/'out/result.json').read_text())['status'],'pass')
    def test_timeout_and_missing_markers_are_failures(self):
        for failure in ('timeout','missing','bad-exit'):
            with self.subTest(failure=failure),tempfile.TemporaryDirectory() as tmp:
                root=Path(tmp);prepared=root/'prepared.json';prepared.write_text('{}')
                def run(cmd,**kwargs):
                    if failure=='timeout':raise subprocess.TimeoutExpired(cmd,3)
                    kwargs['stdout'].write(b'DROSS_COHORT_RESULT={"stop_reason":"guest-completion-marker","exit_code":1}\n')
                    return subprocess.CompletedProcess(cmd,0)
                with patch.object(cohort_vm.run_manifest,'verify',return_value=self.manifest()), patch.object(cohort_vm.subprocess,'run',side_effect=run):
                    if failure=='timeout':
                        with self.assertRaises(RuntimeError):cohort_vm.run(prepared,root/'out')
                    else:self.assertEqual(cohort_vm.run(prepared,root/'out')['status'],'fail')
                self.assertEqual(json.loads((root/'out/result.json').read_text())['status'],'fail')
    def test_lifecycle_profile_requires_all_cleanup_markers(self):
        markers=['rv-desktop: build '+('a'*40),
                 'rv-desktop: shared-window snapshots and framebuffer presentation PASS',
                 'rv-desktop: native terminal first frame acknowledged PASS',
                 'physical DMA pin, rollback and quiescent reclamation passed',
                 'launcher: owned session children reaped PASS',
                 'rv-desktop: Unix server stopped','rv-desktop: desktop account charge 0',
                 'rv-desktop: compositor, terminal and surface reclamation PASS']
        for omitted in (None,'rv-desktop: desktop account charge 0'):
            with self.subTest(omitted=omitted),tempfile.TemporaryDirectory() as tmp:
                root=Path(tmp);prepared=root/'prepared.json';prepared.write_text('{}')
                m=self.manifest();m['profile']='cohort-desktop-lifecycle'
                def run(cmd,**kwargs):
                    text='\n'.join(x for x in markers if x!=omitted)+'\nDROSS_COHORT_RESULT={"stop_reason":"guest-completion-marker","exit_code":-15}\n'
                    kwargs['stdout'].write(text.encode());return subprocess.CompletedProcess(cmd,0)
                with patch.object(cohort_vm.run_manifest,'verify',return_value=m),patch.object(cohort_vm.subprocess,'run',side_effect=run):
                    result=cohort_vm.run(prepared,root/'out')
                self.assertEqual(result['status'],'pass' if omitted is None else 'fail')

    def test_remote_watchdog_terminates_only_its_dummy_child(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            for name in ('nice','ionice'):
                script=root/name;script.write_text('#!/bin/sh\nshift 2\nexec "$@"\n');script.chmod(0o755)
            guest=root/'qemu';guest.write_text('#!/bin/sh\nprintf "rv64: shutdown unavailable; halted (success)\\n"\nsleep 30\n');guest.chmod(0o755)
            files=[]
            for name in ('image','bundle'):
                path=root/name;path.write_bytes(name.encode());files.append({'path':str(path),'size':path.stat().st_size,'sha256':hashlib.sha256(path.read_bytes()).hexdigest()})
            args={'files':files,'command':[str(guest)],'seconds':5}
            env={**os.environ,'PATH':str(root)+os.pathsep+os.environ['PATH']}
            result=subprocess.run([sys.executable,'-c',cohort_vm.REMOTE,json.dumps(args)],capture_output=True,text=True,timeout=10,env=env)
            self.assertEqual(result.returncode,0,result.stderr)
            self.assertIn('"stop_reason": "guest-completion-marker"',result.stdout)

    def test_alarm_cannot_interrupt_reaping_a_term_resistant_child(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            for name in ('nice','ionice'):
                p=root/name;p.write_text('#!/bin/sh\nshift 2\nexec "$@"\n');p.chmod(0o755)
            guest=root/'qemu';guest.write_text('#!/bin/sh\ntrap "" TERM\nprintf "rv64: shutdown unavailable; halted (success)\\n"\nwhile :; do sleep 1; done\n');guest.chmod(0o755)
            args={'files':[],'command':[str(guest)],'seconds':5}
            program=cohort_vm.REMOTE.replace("signal.alarm(args['seconds']+20)","signal.alarm(1)")
            env={**os.environ,'PATH':str(root)+os.pathsep+os.environ['PATH']}
            result=subprocess.run([sys.executable,'-c',program,json.dumps(args)],capture_output=True,text=True,timeout=12,env=env)
            self.assertEqual(result.returncode,0,result.stderr)
            self.assertIn('"exit_code": -9',result.stdout)

    def test_local_inputs_rejected_before_launch(self):
        m=self.manifest();m['artifacts'][0]['path']='/tmp/image'
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp);prepared=root/'prepared.json';prepared.write_text('{}')
            with patch.object(cohort_vm.run_manifest,'verify',return_value=m):
                with self.assertRaisesRegex(ValueError,'one KVM host'):cohort_vm.run(prepared,root/'out')
            self.assertFalse((root/'out').exists())

if __name__=='__main__':unittest.main()
