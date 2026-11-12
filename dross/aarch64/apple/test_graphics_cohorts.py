"""Graph/authority checks for separate native epochs; no hardware operations."""
import importlib.util
from pathlib import Path
import unittest

p=Path(__file__).with_name('prepare-graphics-cohorts.py')
spec=importlib.util.spec_from_file_location('graphics_prepare',p);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
BASE='''channel sessiondone
channel seat 2
native apple-watchdog @resource/apple-watchdog=resource/mmio @sessiondone=done %seconds=$apple-watchdog-seconds
native apple-usbd @seat=seat
native apple-smc @smc=gpio
native apple-mtp @seat=seat
native fsd %partition=2 %uuid=5427c868-97ce-40d8-8ada-0cab94b35735 %writable=1
native unix-netd %ip=192.168.0.206 %prefix=24 %gateway=192.168.0.1 %dns-server=192.168.0.1
start /usr/sbin/dropbear -F -s -p 192.168.0.206:22
check /usr/bin/kmsg 0 /tmp/boot.log
native oscar-session @display=display
native oscar-launcher @launch=windowd
require sessiondone 1000 646f6e65
reboot
'''

class Cohorts(unittest.TestCase):
    def test_stable_is_single_idle_probe_epoch_without_factory_or_display_child(self):
        text=m.configuration(BASE,'stable-vm')
        self.assertIn('%mode=client-vm-check',text)
        self.assertNotIn('%mode=serve',text)
        self.assertNotIn('=factory',text)
        self.assertNotIn('native-check apple-agx-run',text)
        self.assertNotIn('@display=display',text)
        self.assertIn('%seconds=0',text)

    def test_pixels_keep_existing_restricted_app_carrier(self):
        text=m.configuration(BASE,'pixels')
        carrier=next(line for line in text.splitlines() if line.startswith('native-check apple-agx-run '))
        self.assertIn('oscar-compositioncheck=image',carrier)
        self.assertNotIn('@display',carrier)
        self.assertNotIn('module/windowd',carrier)
        self.assertIn('%seconds=0',text)

    def test_sessions_have_same_workload_geometry_input_and_separate_factory(self):
        for mode in ('cpu','gpu','verify'):
            text=m.configuration(BASE,mode)
            session=next(line for line in text.splitlines() if line.startswith('native-check oscar-compositionsession '))
            self.assertIn('%mode='+mode,session)
            self.assertNotIn('%boot-epoch=', session)
            for word in ('@seat=input','@display=display','@module/oscar-compositionload=module/client','%format=$display-format','%width=$display-width','%height=$display-height'):
                self.assertIn(word,session)
            self.assertEqual('@+agx=factory' in session,mode!='cpu')
            self.assertEqual('native apple-agxd ' in text,mode!='cpu')
            self.assertIn('%seconds=$apple-watchdog-seconds',text)
            self.assertNotIn('%writable=1',text)
            self.assertNotIn('\nreboot\n',text)
            self.assertIn('sleep 604800000',text)

    def test_unknown_mode_refuses(self):
        with self.assertRaises(ValueError):m.configuration(BASE,'ordinary-ui')

if __name__=='__main__':unittest.main()
