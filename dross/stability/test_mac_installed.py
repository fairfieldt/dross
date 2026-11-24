import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import deck_run
import indite_install
import mac_installed
import mac_run

SOURCE = 'a'*40
BEFORE = {'boot_id':'old','efibootmgr':'BootOrder: 0000,0080\n'}
RECEIPT = {'format':'dross-indite-install-v1','source':SOURCE,'sha256':'b'*64,'size':723545088,'token':'c'*32}
READY = ('oscar-windowd-gpu: windowd: first frame on the display at 900 ms\n'
         'oscar-launcher: launcher: lists terminal notepad\noscar-launcher: launcher: started oscar-term\n'
         'trashcan: trusted control ready\n')
DRAIN = ('graphics shutdown: trashcan acknowledged close and exited normally\n'
         'supervisor: drained GPU stopped\nsupervisor: drained GPU stopped\n'
         'graphics shutdown: native applications, display and GPU drained\n')


class InstalledTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(); self.addCleanup(self.temp.cleanup)
        self.out = Path(self.temp.name)
        self.manifest = {'target':'indite','profile':'indite-installed','source_commit_claimed':SOURCE,
                         'duration_seconds':5,'artifacts':[{'path':'receipt','sha256':'d'*64,'size':45000}]}

    def lifecycle(self, interrupted=lambda:False, select_error=None, observation=None):
        backend = mac_installed.Backend(self.out,42,RECEIPT,5); calls=[]
        def action(self, name, config, image=None):
            calls.append((name,image))
            return BEFORE if name=='baseline' else {'restored':True}
        def selected(*args):
            if select_error: raise select_error
            calls.append(('select',None));return {'before':BEFORE}
        def cancelled(*args):calls.append(('unselect',None));return {'unselected':True}
        def reboot(self):calls.append(('reboot',None));return {'exit_code':0}
        def observe(*args):
            value = observation or {'returned':True,'boot_id':'new','native_seen':True,'source_matches':True,'native_failures':[]}
            backend.observation=value;return value
        with patch.object(mac_run.Backend,'action',action),patch.object(mac_run.Backend,'reboot',reboot), \
             patch.object(indite_install,'select',side_effect=selected),patch.object(indite_install,'unselect',side_effect=cancelled), \
             patch.object(backend,'observe',side_effect=observe):
            result=deck_run.execute(self.manifest,'receipt',self.out,backend,interrupted)
        return result,calls

    def test_installed_cycle_selects_without_upload_and_keeps_stub_on_restore(self):
        result,calls=self.lifecycle()
        self.assertEqual([name for name,image in calls],['baseline','select','reboot','restore'])
        self.assertTrue(all(image is None for name,image in calls))
        self.assertEqual(result['status'],'pass');self.assertTrue(result['safe_to_release'])

    def test_stop_before_reboot_uses_exact_unselect(self):
        values=iter([False,True]);result,calls=self.lifecycle(lambda:next(values,True))
        self.assertEqual([name for name,image in calls],['baseline','select','unselect'])
        self.assertTrue(result['safe_to_release']);self.assertEqual(result['status'],'fail')

    def test_uncertain_select_never_races_cleanup(self):
        result,calls=self.lifecycle(select_error=deck_run.RemoteUncertain('lost SSH'))
        self.assertEqual([name for name,image in calls],['baseline'])
        self.assertFalse(result['safe_to_release'])

    def test_missing_linux_return_keeps_custody(self):
        result,calls=self.lifecycle(observation={'returned':False,'old_linux_responsive':False})
        self.assertFalse(result['safe_to_release']);self.assertNotIn(('restore',None),calls)

    def test_receipt_source_mismatch_fails_before_hardware(self):
        path=self.out/'receipt.json';path.write_text(json.dumps(RECEIPT))
        self.manifest['artifacts'][0]['path']=str(path)
        self.assertEqual(mac_installed.receipt_for(self.manifest),RECEIPT)
        self.manifest['source_commit_claimed']='e'*40
        with self.assertRaisesRegex(ValueError,'source mismatch'):mac_installed.receipt_for(self.manifest)

    def observer(self, shutdown=DRAIN, stop=False, qualify=None, ready=READY, polls=1):
        backend=mac_installed.Backend(self.out,42,RECEIPT,1,qualify); clock=[0.0]; calls=[]
        deck_run.save(self.out/'result.json',{'status':'running'})
        class Live:
            def wait(self,timeout):return 0
        def live(command,**kwargs):
            calls.append(command[-1]);kwargs['stdout'].write(shutdown.encode());kwargs['stdout'].flush();return Live()
        def run(command,**kwargs):
            calls.append(command[-1]);return subprocess.CompletedProcess(command,0,b'',b'')
        def returned(*args):return {'returned':True,'boot_id':'new','native_seen':False,'native_failures':[]}
        def interrupted():return stop and (self.out/'READY.json').exists()
        with patch.object(backend,'sample',return_value=(SOURCE,ready)) as sample,patch.object(backend,'model_response',return_value=True), \
             patch.object(mac_installed.subprocess,'Popen',side_effect=live),patch.object(mac_installed.subprocess,'run',side_effect=run), \
             patch.object(mac_run.Backend,'observe',side_effect=returned), \
             patch.object(mac_installed.time,'monotonic',side_effect=lambda:clock[0]), \
             patch.object(mac_installed.time,'sleep',side_effect=lambda seconds:clock.__setitem__(0,clock[0]+seconds)):
            result=backend.observe('old',SOURCE,601,interrupted)
        self.assertEqual(sample.call_count,polls, 'ready session must not keep polling the guest log')
        return backend,result,calls

    def test_ready_stop_observes_normal_close_and_both_drains(self):
        backend,result,calls=self.observer(stop=True)
        self.assertTrue((self.out/'READY.json').exists());self.assertTrue(result['native_desktop_ready'])
        self.assertTrue(result['normal_drain_verified']);self.assertTrue(backend.session_stopped_normally)
        self.assertEqual(calls,['cat /dev/kmsg','busybox reboot -f'])
        self.assertEqual(result['native_source'],SOURCE)

    def test_missing_gpu_drain_fails_even_after_linux_return(self):
        backend,result,calls=self.observer(shutdown=DRAIN.replace('supervisor: drained GPU stopped\n','',1))
        self.assertFalse(result['normal_drain_verified']);self.assertFalse(backend.session_stopped_normally)
        self.assertIn('both native GPUs did not report drained stop',result['native_failures'])

    def test_offline_pi_runs_before_ready_receipt(self):
        calls=[]
        def qualify(*args):
            self.assertFalse((self.out/'READY.json').exists());calls.append(args);return {'passed':True,'live_provider_calls':False}
        backend,result,_=self.observer(stop=True,qualify=qualify)
        self.assertEqual(len(calls),1);self.assertEqual(calls[0][2:],(SOURCE,'indite',42))
        self.assertTrue(json.loads((self.out/'READY.json').read_text())['offline_pi_verified'])
        self.assertTrue(result['offline_pi_qualification']['passed'])

    def test_failed_offline_task_never_publishes_ready_and_still_returns_normally(self):
        def qualify(*args):raise RuntimeError('fixture failure')
        backend,result,calls=self.observer(qualify=qualify)
        self.assertFalse((self.out/'READY.json').exists());self.assertIn('busybox reboot -f',calls)
        self.assertTrue(result['returned']);self.assertIn('offline Pi qualification failed',result['native_failures'])
        self.assertFalse(backend.session_stopped_normally)

    def test_launcher_error_or_no_app_is_never_ready(self):
        # A failure ends the start at once; a missing app is waited for until the 240 s start limit (2 s polls).
        for text,polls in [(READY+'oscar-launcher: launcher: quake: could not delegate vulkan: AccessDenied\n',1),
                           (READY.replace('launcher: started oscar-term','launcher: waiting'),120)]:
            with self.subTest(text):
                (self.out/'READY.json').unlink(missing_ok=True)
                backend,result,calls=self.observer(ready=text,polls=polls)
                self.assertFalse((self.out/'READY.json').exists());self.assertFalse(result['native_desktop_ready'])
                self.assertIn('busybox reboot -f',calls)

    def test_ready_session_observes_live_failure_without_more_ssh_polls(self):
        backend,result,calls=self.observer(shutdown='kernel fault\n'+DRAIN)
        self.assertIn('kernel fault',result['native_failures'])
        self.assertFalse(backend.session_stopped_normally)


if __name__=='__main__':unittest.main()
