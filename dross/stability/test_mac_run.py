import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import deck_run
import mac_run

class MacControlTests(unittest.TestCase):
    def test_remote_cleanup_does_not_start_a_new_yield_refused_lease(self):
        compile(mac_run.remote_program(), 'remote', 'exec')
        with tempfile.TemporaryDirectory() as temp:
            root=Path(temp); backend=mac_run.Backend(root,'indite',42);calls=[]
            def run(command, **kwargs):
                calls.append(command)
                return subprocess.CompletedProcess(command,0,b'{"boot_id":"test"}',b'')
            with patch.object(mac_run.subprocess,'run',side_effect=run):
                self.assertEqual(backend.action('baseline',{'token':'a'*32})['boot_id'],'test')
            self.assertEqual(calls[0][0], 'ssh')
            self.assertIn('indite.tdf.sh',calls[0])
            self.assertIn('sudo -n python3',calls[0][-1])
            self.assertNotIn('gpuq run',calls[0][-1])
    def test_explicit_enlight_profile_carries_reviewed_one_shot_policy(self):
        for profile,policy in [('enlight-boot-current','current-kernel-one-shot'),('enlight-boot','normal-default')]:
            with self.subTest(profile=profile),tempfile.TemporaryDirectory() as tmp:
                seen=[]
                class Fake:
                    def action(self,name,config,image=None):
                        seen.append(config['return_policy'])
                        if name=='baseline':return {'boot_id':'old','efibootmgr':'BootOrder: 0000,0080\n'}
                        if name=='stage':return {'selected':'ok'}
                        return {'restored':True}
                    def reboot(self):return {'exit_code':0}
                    def observe(self,*args):return {'returned':True,'boot_id':'new','native_seen':True,'native_source':'a'*40,'source_matches':True}
                root=Path(tmp);manifest={'target':'enlight','profile':profile,'source_commit_claimed':'a'*40,'duration_seconds':30,'artifacts':[{'sha256':'b'*64,'size':1}]}
                state=deck_run.execute(manifest,root/'image',root,Fake())
                self.assertEqual(state['status'],'pass');self.assertEqual(set(seen),{policy})

    def test_mac_timeout_retains_lease_and_no_cleanup_without_return(self):
        class Fake:
            def __init__(self):self.actions=[]
            def action(self,name,config,image=None):
                self.actions.append(name)
                if name=='baseline':return {'boot_id':'old','efibootmgr':'BootOrder: 0000,0080\n'}
                if name=='stage':return {'selected':'ok'}
                return {'restored':True}
            def reboot(self):return {'ambiguous':True}
            def observe(self,*args):return {'returned':False,'old_linux_responsive':False}
        with tempfile.TemporaryDirectory() as temp:
            root=Path(temp);fake=Fake()
            manifest={'target':'indite','source_commit_claimed':'a'*40,'duration_seconds':30,'artifacts':[{'sha256':'b'*64,'size':1}]}
            state=deck_run.execute(manifest,root/'image',root,fake)
            self.assertEqual(state['target'],'indite');self.assertFalse(state['safe_to_release'])
            self.assertNotIn('restore',fake.actions)
    def test_native_failure_cannot_pass_even_if_restored(self):
        class Fake:
            def action(self,name,config,image=None):
                if name=='baseline':return {'boot_id':'old','efibootmgr':'BootOrder: 0000,0080\n'}
                if name=='stage':return {'selected':'ok'}
                return {'restored':True}
            def reboot(self):return {'exit_code':0}
            def observe(self,*args):return {'returned':True,'native_seen':True,'source_matches':True,'native_failures':['kernel fault']}
        with tempfile.TemporaryDirectory() as temp:
            root=Path(temp);manifest={'target':'enlight','source_commit_claimed':'a'*40,'duration_seconds':30,'artifacts':[{'sha256':'b'*64,'size':1}]}
            state=deck_run.execute(manifest,root/'image',root,Fake())
            self.assertEqual(state['status'],'fail');self.assertTrue(state['safe_to_release'])

    def test_required_lines_come_from_native_captures(self):
        class Fake:
            def action(self,name,config,image=None):
                if name=='baseline':return {'boot_id':'old','efibootmgr':'BootOrder: 0000,0080\n'}
                return {'restored':True} if name=='restore' else {'selected':'ok'}
            def reboot(self):return {'exit_code':0}
            def observe(self,*args):return {'returned':True,'boot_id':'new','native_seen':True,'native_source':'a'*40,'source_matches':True,'native_failures':[]}
        for captured,status in [('init: all checks passed\n','pass'),('init: checks FAILED\n','fail')]:
            with self.subTest(status=status),tempfile.TemporaryDirectory() as temp:
                root=Path(temp);(root/'native-3.log').write_text(captured)
                manifest={'target':'indite','profile':'indite-boot','source_commit_claimed':'a'*40,'duration_seconds':30,
                          'artifacts':[{'sha256':'b'*64,'size':1}],'options':{'required':['all checks passed']}}
                self.assertEqual(deck_run.execute(manifest,root/'image',root,Fake())['status'],status)

if __name__=='__main__':unittest.main()
