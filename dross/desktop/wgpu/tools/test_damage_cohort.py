"""Graph construction fixtures; no native binaries or physical claims."""
import importlib.util
from pathlib import Path
import unittest
spec=importlib.util.spec_from_file_location('cohort',Path(__file__).with_name('build-damage-cohort.py'));m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
class Graph(unittest.TestCase):
    def setUp(self):
        base='channel seat 2\nnative fsd %uuid=5427c868-97ce-40d8-8ada-0cab94b35735\n'
        session='native-check oscar-compositionsession 0 %mode=gpu @+agx=factory @display=display @seat=input @module/OLD=module/windowd @module/CLIENT=module/client %width=$display-width %height=$display-height %stride=$display-stride %format=$display-format %offset=$display-offset\nsleep 604800000\n'
        self.r={'cohorts':{'cpu':{'configuration':base+session.replace(' %mode=gpu @+agx=factory',' %mode=cpu')},'gpu':{'configuration':base+'channel agx\nnative apple-agxd @hardware/apple-agx=hardware @agx=factory %mode=serve\n'+session}}}
    def test_exact_command_only_changes_and_no_duplicate_epoch(self):
        for mode,variant,client in m.CASES.values():
            conf,command=m.configuration(self.r,mode,variant,client)
            old=self.r['cohorts']['cpu' if mode=='cpu' else 'gpu']['configuration'].splitlines()
            self.assertEqual([x for x in conf.splitlines() if x!=command],[x for x in old if not x.startswith('native-check oscar-compositionsession ')])
            self.assertNotIn('%boot-epoch=',conf)
            if client:
                self.assertIn('@seat=input',command);self.assertIn('%offset=$display-offset',command)
                self.assertEqual('@+agx=factory' in command,mode!='cpu')
            else:
                self.assertNotIn('@display=',command);self.assertNotIn('@seat=',command);self.assertIn('apple-agx-run',command)
    def test_duplicate_epoch_and_geometry_loss_rejected(self):
        for suffix in [' %boot-epoch=$boot-epoch','']:
            r={'cohorts':{'gpu':{'configuration':self.r['cohorts']['gpu']['configuration'].replace('%offset=$display-offset','' if not suffix else '%offset=$display-offset'+suffix)}}}
            with self.assertRaises(AssertionError):m.configuration(r,'gpu','oscar-windowd-damage','oscar-compositionload')
if __name__=='__main__':unittest.main()
