#!/usr/bin/env python3
"""desktop.py --mic-check: the AOP owner is started only on request, with the microphone grant and nothing else."""
import importlib.util
import ipaddress
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[1] / 'rv64')]
spec = importlib.util.spec_from_file_location('apple_desktop', HERE / 'desktop.py')
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)

BASE = '''channel seat
native virtiod @disk=disk @ethernet=ethernet
broker @services=view/desktop %rules/desktop=files:files
native fsd @disk=block @root=service %writable=1 %files-root=/home %source-root=/home
native unix-netd @ethernet=ethernet @netadmin=services @netready=ready %dns-server=10.0.2.3
native oscar-session @display=display
native oscar-launcher @services=services %start=terminal %source-path=/disk/home @module/oscar-browser-window=module/oscar-browser-window
service oscar-tray @tray=tray @trayview=services
sleep 604800000
reboot
'''


def configure(**options):
    return desktop.configuration(BASE, ipaddress.IPv4Interface('192.168.0.206/24'),
                                 ipaddress.IPv4Address('192.168.0.1'), ipaddress.IPv4Address('192.168.0.1'),
                                 'terminal', **options)


class Mic(unittest.TestCase):
    def test_every_image_has_the_microphones(self):
        # No option leaves them out: the AOP owner and its capture service are in every image.
        text = configure()
        self.assertIn('apple-aop', text)
        self.assertIn('microphone:microphone', text)
        # The shell's `open` uses the same channel, so every image has it.
        self.assertEqual(text.count('@unix-grants=shell-grants'), 1)

    def test_service_starts_one_owner_with_the_broker_admin_and_both_rules(self):
        text = configure()
        [owner] = [l for l in text.splitlines() if 'apple-aop' in l]
        self.assertEqual(owner, 'service apple-aop @hardware/apple-aop=hardware @micadmin=services')
        self.assertLess(text.index('native fsd '), text.index(owner))
        self.assertLess(text.index(owner), text.index('native oscar-session '))
        [broker] = [l for l in text.splitlines() if l.startswith('broker ')]
        rules = next(w for w in broker.split() if w.startswith('%rules/desktop=')).split('=', 1)[1].split(',')
        for rule in ['microphone:microphone', 'microphone/state:microphone', 'power:power', 'files:files']:
            self.assertEqual(rules.count(rule), 1, rule)
        self.assertIn(' @micadmin=admin/microphone', broker)
        self.assertIn('channel micadmin\n', text)
        self.assertNotIn('mic-service-check', text)
        # Shell programs ask for the microphone through the launcher; nothing else holds that channel.
        launcher = next(l for l in text.splitlines() if 'oscar-launcher ' in l)
        self.assertIn(' @unix-grants=shell-grants', launcher)
        self.assertEqual(text.count('@unix-grants='), 1)

    def test_check_measures_directly_and_through_a_view_and_proves_a_plain_view_is_refused(self):
        text = configure(mic_check=1500)
        self.assertIn('service apple-aop @hardware/apple-aop=hardware @micadmin=services %mode=check %ms=1500 %verbose=1\n', text)
        self.assertIn('native mic-service-check @miccheck=view @micdenied=denied %ms=1500\n', text)
        restart = configure(mic_check=1500, mic_restart=True)
        # The same build shipped to where init looks, then a second client after the restart.
        shipped = restart.index('cp /usr/lib/dross/modules/apple-aop /tmp/services/apple-aop')
        self.assertLess(restart.index('native mic-service-check @miccheck=view'), shipped)
        self.assertLess(shipped, restart.index('native mic-service-check @miccheck2=view %ms=1500'))
        self.assertIn('@miccheck2=view/miccheck2 %rules/miccheck2=microphone:microphone,microphone/state:microphone', restart)
        [broker] = [l for l in text.splitlines() if l.startswith('broker ')]
        self.assertIn('@miccheck=view/miccheck %rules/miccheck=microphone:microphone,microphone/state:microphone', broker)
        self.assertIn('@micdenied=view/micdenied %rules/micdenied=files:files,net/connect:network', broker)

    def test_speakers_wifi_and_microphones_together_keep_every_rule_and_owner(self):
        # The daily-driver image has all three. Power, Wi-Fi, the microphone and the speakers each edit the broker
        # line: apple-audio registers `audio`, which apps reach through views the launcher has the broker make.
        text = configure()
        [broker] = [l for l in text.splitlines() if l.startswith('broker ')]
        rules = next(w for w in broker.split() if w.startswith('%rules/desktop=')).split('=', 1)[1].split(',')
        for rule in ['microphone:microphone', 'microphone/state:microphone', 'power:power', 'files:files', 'audio:audio']:
            self.assertEqual(rules.count(rule), 1, rule)
        for word in ['@poweradmin=admin/power', '@micadmin=admin/microphone', '@wifiadmin=admin/wifi', '@audioadmin=admin/audio']:
            self.assertEqual(broker.split().count(word), 1, word)
        for owner in ['service apple-aop ', 'service apple-audio ', 'service dross-speaker-model ', 'service apple-pcie-link ']:
            self.assertEqual(text.count(owner), 1, owner)
        launcher = next(l for l in text.splitlines() if l.startswith('service oscar-launcher '))
        self.assertNotIn('@audiofactory', launcher)
        self.assertIn(' @audioadmin=services ', next(l for l in text.splitlines() if l.startswith('service apple-audio ')))
        self.assertNotIn('@audiocontrol', launcher)
        tray = next(l for l in text.splitlines() if l.startswith('service oscar-tray '))
        self.assertIn(' @wifiui=wifi', tray)
        self.assertNotIn('@audiocontrol', tray)
        # settingsd holds the volume control, and the tray sets the volume through it.
        settingsd = next(l for l in text.splitlines() if l.startswith('service oscar-settingsd '))
        self.assertIn(' @audiocontrol=volume', settingsd)
        # The AOP capsule goes to its one owner, a restartable service; the speaker capsules go to apple-audio's service line.
        self.assertEqual(text.count('@hardware/apple-aop=hardware'), 1)
        self.assertEqual(text.count(' @hardware/apple-audio-playback=playback '), 1)
        # init's capacities and move-only grants hold for the combined graph (the check every image build runs).
        sys.path.insert(0, str(HERE.parents[1] / 'user/init/tools'))
        import init_conf_check
        for options in [dict(), dict(mic_check=2000)]:
            self.assertEqual(init_conf_check.check(configure(**options)), [])
        # Either option alone gives the same broker rules as it does beside the other.
        alone = next(l for l in configure().splitlines() if l.startswith('broker '))
        self.assertIn('%rules/desktop=' + ','.join(rules), alone)


if __name__ == '__main__':
    unittest.main()
