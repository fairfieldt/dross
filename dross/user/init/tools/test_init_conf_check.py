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

    def test_broker_rule_kinds_are_inits(self):
        # init refuses a broker line with a kind it doesn't map, and then no service registers: the phone's
        # vibration/control rule did that from 6d33a07f6 until init learned the kind (results/phone-kernel-drivers/
        # usb-fallback-20261115).
        self.assertEqual(checker.check('broker @a=view/a %rules/a=location/control:location,files:files\n'), [])
        self.assertEqual(checker.check('broker @a=view/a %rules/a=vibration/control:vibration,files:files\n'), [])
        errors = ' '.join(checker.check('broker @a=view/a %rules/a=thing/control:thing\n'))
        self.assertIn("init knows no kind 'thing'", errors)
        self.assertIn('location', errors)
        self.assertIn('vibration', errors)

    def test_broker_seed_limits(self):
        lim = checker.limits()
        many = ','.join(f's{i}:power' for i in range(lim['MAX_VIEW_NAMES'] + 1))
        self.assertIn('names', ' '.join(checker.check(f'broker @a=view/a %rules/a={many}\n')))
        views = ' '.join(f'@v{i}=admin/v{i}' for i in range(lim['MAX_BOOTSTRAP_ENTRIES'] - 2))
        self.assertEqual(checker.check(f'broker {views}\n'), [])
        self.assertIn('entries', ' '.join(checker.check(f'broker {views} @extra=admin/extra\n')))

    def test_handles_per_process(self):
        lim = checker.limits()
        handles = ' '.join(f'@h{i}=x{i}' for i in range(lim['MSG_HANDLES']))
        self.assertIn('handles', ' '.join(checker.check(f'native prog {handles}\n')))

    def test_a_capsule_without_duplicate_must_be_moved(self):
        # #2024's audio transport boot granted its playback capsule with `@` (6c374d57 moved it with `@!`). That capsule
        # is duplicable now (m2/audio), so this uses one the kernel still issues without DUPLICATE.
        line = 'native apple-platform @hardware/apple-platform=platform %cpu=0\n'
        errors = checker.check(line)
        self.assertEqual(len(errors), 1)
        self.assertIn('hardware/apple-platform has no DUPLICATE right', errors[0])
        self.assertIn('@!hardware/apple-platform=', errors[0])
        self.assertEqual(checker.check(line.replace('@hardware', '@!hardware')), [])

    def test_the_aop_capsule_from_its_kernel_source(self):
        # #2053's first microphone boot: desktop.py granted `@hardware/apple-aop=hardware` (cba59310 moved it).
        move_only = checker.move_only_grants(Path(__file__).resolve().parent / 'fixtures/kernel-aop')
        self.assertEqual(list(move_only), ['hardware/apple-aop'])
        line = 'native apple-aop @hardware/apple-aop=hardware @micadmin=services\n'
        self.assertIn('move it to its one owner', ' '.join(checker.check(line, move_only=move_only)))
        self.assertEqual(checker.check(line.replace('@hardware', '@!hardware'), move_only=move_only), [])

    def test_a_service_never_takes_a_grant_init_cannot_duplicate(self):
        # #2019, run 242: a failed first start used up the Wi-Fi owner's only copies, so no restart could follow.
        line = 'service apple-pcie-link @hardware/apple-pcie-cold-deny=deny\n'
        errors = checker.check(line)
        self.assertEqual(len(errors), 1)
        self.assertIn('init could give it to one run only', errors[0])
        self.assertIn("moves init's only copy to one run", ' '.join(checker.check(line.replace('@hardware', '@!hardware'))))
        self.assertEqual(checker.check(line.replace('service', 'native').replace('@hardware', '@!hardware')), [])

    def test_services_running_one_program_need_their_own_names(self):
        # #2050: apple-usbd runs as the PD watcher and as each port's owner.
        twice = 'service apple-usbd %port=1\nservice apple-usbd %port=0\n'
        self.assertIn('name each with %service=NAME', ' '.join(checker.check(twice)))
        named = 'service apple-usbd %service=apple-usbd-port1 %port=1\nservice apple-usbd %service=apple-usbd-port0 %port=0\n'
        self.assertEqual(checker.check(named), [])

    def test_a_capsule_is_moved_once(self):
        line = 'native apple-platform @!hardware/apple-platform=platform\n'
        self.assertIn('moved on lines 1, 2', ' '.join(checker.check(line + line)))

    def test_the_kernel_table_is_read_from_source(self):
        move_only = checker.move_only_grants()
        self.assertIn('hardware/apple-platform', move_only)
        self.assertNotIn('hardware/apple-audio-playback', move_only)  # duplicable since m2/audio's restart path
        self.assertNotIn('hardware/apple-pcie-dma', move_only)  # Entry::new: every kind has DUPLICATE

    def test_a_service_shipped_on_a_disk_comes_after_the_disk_is_ready(self):
        # #2019: a build shipped to a disk must run from the first start, never after the built-in.
        launcher = 'service oscar-launcher %shipped=/oscar/bin/3/oscar-launcher\n'
        on_disk = 'service apple-dcpd %shipped=/disk/dross-m2/services/apple-dcpd\n'
        ready = 'require fsready 60000 7265616479\n'
        self.assertIn(ready, HALLOW)
        for line in (launcher, on_disk):
            early = HALLOW.replace(ready, line + ready)
            errors = checker.check(early)
            self.assertEqual(len(errors), 1, errors)
            self.assertIn('the disk mounted at /disk', errors[0])
            self.assertIn('move the service line after it', errors[0])
            self.assertEqual(checker.check(HALLOW.replace(ready, ready + line)), [])
        # The default /tmp/services and a line with no %shipped are never on a disk.
        for line in ('service apple-dcpd\n', 'service apple-dcpd %shipped=/tmp/services/dcp\n'):
            self.assertEqual(checker.check(HALLOW.replace(ready, line + ready)), [])

    def test_a_unix_service_on_a_disk_comes_after_the_disk_is_ready(self):
        # logd's directory is on the data disk: started before fsd is ready, its first start finds no disk.
        line = 'service /usr/bin/logd %unix=1 /disk/log\n'
        ready = 'require fsready 60000 7265616479\n'
        errors = checker.check(HALLOW.replace(ready, line + ready))
        self.assertEqual(len(errors), 1, errors)
        self.assertIn('argument /disk/log may be on the disk mounted at /disk', errors[0])
        self.assertEqual(checker.check(HALLOW.replace(ready, ready + line)), [])
        # Without %unix=1 the arguments are not a Unix program's, and init passes them to no one.
        self.assertEqual(checker.check(HALLOW.replace(ready, line.replace(' %unix=1', '') + ready)), [])

    def test_native_program_directory_can_be_unavailable_at_service_start(self):
        conf = ('channel init-programs\nchannel fsready\n'
                'mount disk /disk\n'
                'broker @init-programs=view/init-programs %rules/init-programs=programs:files\n'
                'files-directory init-programs programs /oscar /disk/oscar\n'
                'service fsd @disk=service @fsready=ready %shipped=/oscar/bin/fsd\n'
                'require fsready 60000 7265616479\n')
        self.assertEqual(checker.check(conf), [])
        self.assertIn('move the service line after it', ' '.join(checker.check(
            conf.replace('service fsd ', 'service fsd %unix=1 '))))

    def test_image_store_is_a_declared_channel_with_prefixes(self):
        conf = ('channel ctl\nchannel images\ninitctl ctl\nfiles-image images /tmp/services /oscar\n'
                'service q800-console @ctl=control @images=images %shipped=/oscar/bin/1/q800-console\n')
        self.assertEqual(checker.check(conf), [])
        # The store takes one end of the channel, the service the other.
        self.assertIn('files-image requires a declared channel', ' '.join(checker.check(
            conf.replace('channel images\n', ''))))
        self.assertIn('files-image requires a declared channel', ' '.join(checker.check(
            conf.replace('files-image images /tmp/services /oscar\n', 'files-image images\n'))))
        self.assertIn('but 3 users take one', ' '.join(checker.check(
            conf.replace('service q800-console', 'service other @images=other\nservice q800-console'))))
        # A read-only provider takes the remaining end of the broker admin channel.
        provider = ('channel admin\nchannel view\nbroker @admin=admin/q800 @view=view/q800 %rules/q800=programs:files\n'
                    'files-image-provider admin programs /oscar\n')
        self.assertEqual(checker.check(provider), [])
        self.assertIn('files-image-provider requires a declared channel', ' '.join(checker.check(
            provider.replace('channel admin\n', ''))))
        self.assertIn('files-image-provider requires a declared channel', ' '.join(checker.check(
            provider.replace('files-image-provider admin programs /oscar\n', 'files-image-provider admin programs\n'))))

    def test_unix_is_a_service_value(self):
        self.assertIn('%unix=1 on a service line only', ' '.join(checker.check('native x %unix=1\n')))
        self.assertIn('%unix=yes', ' '.join(checker.check('service x %unix=yes\n')))
        self.assertEqual(checker.check('service /usr/bin/x %unix=1 /tmp/x\n'), [])

    def test_a_service_shipped_on_the_root_comes_after_the_root_moves(self):
        conf = 'channel r\nchannel ready\nroot r ready\nnative fsd @r=service @ready=ready\n'
        line = 'service x %shipped=/srv/x\n'
        self.assertIn('moves to disk at line 4', ' '.join(checker.check(line + conf)))
        self.assertEqual(checker.check(conf + line), [])

    def test_a_mount_nothing_waits_for_is_reported(self):
        conf = 'channel fs\nmount fs /disk\nnative fsd @fs=service\nservice x %shipped=/disk/x\n'
        self.assertIn('nothing waits for its server', ' '.join(checker.check(conf)))

    def test_the_initctl_power_route(self):
        # A root shell's `initctl reset` asks powerd through init's own channel (desktop/oscar/platforms/hallow.toml).
        powerd = '@poweradmin=services/broker-admin'
        self.assertIn(powerd, HALLOW)
        wired = HALLOW.replace(powerd, powerd + ' @initctl-power=system/initctl')
        self.assertEqual(checker.check(wired), [])
        # One end: a second taker would find none at boot.
        errors = checker.check(wired + 'native other @initctl-power=system/initctl\n')
        self.assertTrue(any('initctl-power has one end' in e for e in errors), errors)
        # Only powerd takes it, by that name, and only with its route to the SMC owner.
        self.assertIn('it is powerd\'s `system/initctl`', ' '.join(checker.check('native other @initctl-power=system/initctl\n')))
        self.assertIn('it is powerd\'s', ' '.join(checker.check(HALLOW.replace(powerd, powerd + ' @initctl-power=system'))))
        self.assertIn('no `smc-system` route', ' '.join(checker.check('service powerd @initctl-power=system/initctl\n')))
        self.assertEqual(checker.check('channel s\nservice powerd @s=smc-system @initctl-power=system/initctl\n'), [])
        # Or the kernel's restart, where no platform owner has one (x86).
        self.assertEqual(checker.check('service powerd @resource/system=system-reset @initctl-power=system/initctl\n'), [])
        # init makes it: a `channel` line of the same name would be another channel.
        self.assertIn('init makes this channel itself', ' '.join(checker.check('channel initctl-power\n' + wired)))

    def test_init_made_channels_have_one_end(self):
        line = 'native x @unix-grants=shell-grants\n'
        self.assertEqual(checker.check(line), [])
        self.assertIn('unix-grants has one end', ' '.join(checker.check(line + line)))

    def test_channel_sender_count(self):
        self.assertTrue(checker.check(f'channel c {checker.limits()["CHANNEL_SENDERS"] + 1}\n'))



class Unsupervised(unittest.TestCase):
    """ARCHITECTURE.md §2.3: a graph's drivers and system services are `service` lines; a warning until Phase 7."""
    def test_a_native_driver_is_named_with_its_group(self):
        data = {'base': {'drivers': ['native usbd @x=y', 'service apple-smc @a=b']},
                'features': {'wifi': {'drivers': ['native deck-wifi'], 'services': ['start ethd']}}}
        warnings = checker.unsupervised(data, 'x.toml')
        self.assertEqual(len(warnings), 3)
        self.assertIn('x.toml [base.drivers]: native usbd', warnings[0])
        self.assertIn('[features.wifi.drivers]: native deck-wifi', warnings[1])
        self.assertIn('[features.wifi.services]: start ethd', warnings[2])

    def test_session_roots_checks_and_other_groups_are_exempt(self):
        data = {'base': {'drivers': ['native pcid', 'native serviced', 'check /bin/busybox 0 true',
                                     'native-check x 0', 'native wifi-control-check @v=view'],
                         'late': ['native oscar-session'], 'channels': ['channel a']}}
        self.assertEqual(checker.unsupervised(data, 'x.toml'), [])

    def test_every_platform_graph_parses(self):
        # Warnings only: the count shrinks as Phases 2-6 convert drivers; it must never fail an image.
        warnings = checker.graph_warnings()
        self.assertTrue(all('should be a `service` line' in w for w in warnings))

if __name__ == '__main__':
    unittest.main()
