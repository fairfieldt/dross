import unittest
from prepare_persistence_native import configuration,REF,UUID
class Native(unittest.TestCase):
    def test_two_boots_preserve_low_and_recovery_and_scope_writes(self):
        seed=configuration('seed','a'*32);cold=configuration('cold','a'*32)
        self.assertEqual(seed.replace('%phase=seed','%phase=cold'),cold)
        for phase,text in [('seed',seed),('cold',cold)]:
            self.assertIn('%partition=2 %uuid='+UUID+' %files-root=/dross-m2/home',text)
            self.assertNotIn('native fsd ',text)
            self.assertNotIn('mount root /disk',text)
            self.assertIn('start /usr/sbin/dropbear -F -s -p 192.168.0.206:22',text)
            for line in REF.read_text().splitlines():
                if line.startswith(('native apple-pmgr ','native apple-pinctrl ','native-check apple-audio-cutoff-low-check ','native apple-sio-admac-deny-probe ')):
                    self.assertIn(line,text)
            self.assertTrue(text.endswith('sleep 604800000\n'))
    def test_invalid_phase_and_run_id(self):
        for phase,run in [('other','a'*32),('seed','../escape'),('cold','X'*32)]:
            with self.assertRaises(AssertionError):configuration(phase,run)
if __name__=='__main__':unittest.main()
