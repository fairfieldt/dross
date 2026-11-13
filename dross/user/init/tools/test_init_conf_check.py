#!/usr/bin/env python3
"""init_conf_check finds the capacity failures that so far showed up only on hardware."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import init_conf_check as checker

HALLOW = (Path(__file__).resolve().parent / 'fixtures/hallow-wifi-73613d08.conf').read_text()
SESSION = 'native-check oscar-compositionsession 0 @seat=input @display=display\n'


class Capacities(unittest.TestCase):
    def test_the_hallow_wifi_desktop_fits(self):
        # The graph that reset hallow on main with nine providers: providers are no longer a fixed capacity.
        self.assertEqual(checker.check(HALLOW), [])

    def test_one_composition_session_more_than_seat_has_ends(self):
        # Ticket #123: a second session in one boot got `init.conf: no free end of channel seat` on hallow.
        errors = checker.check(HALLOW + SESSION + SESSION)
        self.assertEqual(len(errors), 1)
        self.assertIn('channel seat has 3 ends (2 senders) but 5 users', errors[0])
        fixed = HALLOW.replace('channel seat 2\n', 'channel seat 4\n') + SESSION + SESSION
        self.assertEqual(checker.check(fixed), [])

    def test_retained_ends_do_not_consume_but_require_and_reboot_do(self):
        conf = 'channel a\nnative x @+a=a\nnative y @+a=a\nnative z @a=a\nrequire a\n'
        self.assertEqual(checker.check(conf), [])
        self.assertTrue(checker.check(conf + 'reboot a\n'))

    def test_broker_seed_limits(self):
        lim = checker.limits()
        many = ','.join(f's{i}:power' for i in range(lim['MAX_VIEW_NAMES'] + 1))
        self.assertIn('names', ' '.join(checker.check(f'broker @a=view/a %rules/a={many}\n')))
        views = ' '.join(f'@v{i}=admin/v{i}' for i in range(lim['MAX_BOOTSTRAP_ENTRIES']))
        self.assertIn('entries', ' '.join(checker.check(f'broker {views}\n')))

    def test_handles_per_process(self):
        lim = checker.limits()
        handles = ' '.join(f'@h{i}=x{i}' for i in range(lim['MSG_HANDLES']))
        self.assertIn('handles', ' '.join(checker.check(f'native prog {handles}\n')))

    def test_channel_sender_count(self):
        self.assertTrue(checker.check(f'channel c {checker.limits()["CHANNEL_SENDERS"] + 1}\n'))


if __name__ == '__main__':
    unittest.main()
