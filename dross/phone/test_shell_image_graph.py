#!/usr/bin/env python3
"""The phone image's generated init.conf, as it comes out of phone.toml and desktop_graph.py.

What matters here is not the whole graph but the few lines that make Bluetooth possible and the lines
that must never be there: fsd's private Bluetooth root, the owner's one view of it, the discovery
the user asks for, and a browser-only probe that keeps the disk and transmits nothing.
"""
import sys
from types import SimpleNamespace
from pathlib import Path
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import shell_image  # noqa: E402
from test_boot import DTB, abl_sim, build, deflate, encode, fdt, kernel, unpack  # noqa: E402


def bluetooth_image(board='enchilada'):
    """A normal image with Bluetooth's owner."""
    return shell_image.configuration(board, None, True, False, None, '', None, 30)


def browser_probe(board='enchilada', fresh=False):
    """A browser's probe: a timed session, with the disk preserved unless `fresh`, and no Bluetooth."""
    return shell_image.configuration(board, 20_000, fresh_disk=fresh, preserve_disk=not fresh)


def lines(text, prefix):
    return [line for line in text.splitlines() if line.startswith(prefix)]


def fields(line):
    return line.split()


class BundleCapacity(unittest.TestCase):
    def test_normal_bluetooth_and_wifi_read_fit_with_typed_display(self):
        """The bundle holds 48 members (rv64/pack.py). The 6T's pack gauge service is the 45th optional module, so a
        6T image fits Bluetooth or a Wi-Fi check, and refuses both at once rather than dropping one."""
        out = Path('/unused')
        options = SimpleNamespace(bluetooth=True, hardware_check=False)
        module = lambda path, name: f'{name}={path}'
        for board, check in (('enchilada', 'read'), ('fajita', None)):
            checks = ['wifi-control-check=/unused/wifi-check'] if check else []
            optional = shell_image.shell_modules(options, out, out, out,
                                                  {'unixd': out / 'unixd', 'unix-netd': out / 'unix-netd'},
                                                  checks, module, board)
            names = [value.split('=', 1)[0] for value in optional]
            self.assertEqual(len(names), 44)
            self.assertEqual('qcom-gauged' in names, board == 'fajita')
            self.assertIn('btd', names)
            self.assertEqual('wifi-control-check' in names, bool(check))
            config = shell_image.configuration(board, None, bluetooth=True, wifi_check=check)
            mandatory = [('init', b'init'), ('init.conf', config.encode()),
                         ('entropy.seed', bytes(32)), ('boot-epoch', b'1')]
            bundle = deflate(encode(mandatory + [(name, b'fixture') for name in names]))
            tree = fdt.parse(DTB)
            import desktop_graph
            value = desktop_graph.boot_display('phone')
            shell_image.enchilada_dtb.set_boot_display(tree.find('/chosen'), value)
            loaded = abl_sim.load(build(kernel(), tree.pack(), bundle), 8)
            self.assertEqual(set(unpack(loaded.ramdisk)), set(names) | {name for name, _ in mandatory})
            self.assertEqual(len(unpack(loaded.ramdisk)), 48)
            self.assertEqual(fdt.parse(loaded.dtb).find('/chosen').props['dross,boot-display'], value)
        both = shell_image.shell_modules(options, out, out, out, {'unixd': out / 'unixd', 'unix-netd': out / 'unix-netd'},
                                         ['wifi-control-check=/unused/wifi-check'], module, 'fajita')
        with self.assertRaises(ValueError):
            encode([('init', b'init'), ('init.conf', b''), ('entropy.seed', bytes(32)), ('boot-epoch', b'1')]
                   + [(value.split('=', 1)[0], b'fixture') for value in both], check_capacity=False)


class PrivateStore(unittest.TestCase):
    def test_fsd_serves_a_private_bluetooth_root_beside_the_wifi_one(self):
        [fsd] = lines(bluetooth_image(), 'service fsd ')
        self.assertIn('%bluetooth-root=/bluetooth', fields(fsd))
        self.assertIn('%wifi-root=/wifi', fields(fsd), 'the Wi-Fi store is unchanged')

    def test_the_owner_has_one_view_of_it_and_nothing_else_does(self):
        text = bluetooth_image()
        self.assertEqual(len(lines(text, 'channel btstore')), 1)
        # Exactly one rule hands out the private `bluetooth` directory, to the owner's own view.
        rules = [f for f in text.split() if f.startswith('%rules/') and 'bluetooth:files' in f]
        self.assertEqual(rules, ['%rules/btstore=bluetooth:files'])
        [broker] = lines(text, 'broker ')
        self.assertIn('@btstore=view/btstore', fields(broker))
        # The desktop's own view (Settings' rule) routes control to the owner; it gets no store.
        [desktop] = lines(text, 'broker @fsadmin=')
        self.assertNotIn('@btstore', fields(desktop))
        self.assertNotIn('bluetooth:files', fields(desktop))

    def test_the_owner_is_given_the_store_handle(self):
        [btd] = lines(bluetooth_image(), 'service btd ')
        self.assertIn('@btstore=store', fields(btd))
        self.assertIn('@btadmin=services', fields(btd))


class NoProvisionedPeer(unittest.TestCase):
    def test_no_address_or_key_is_in_the_image(self):
        text = bluetooth_image()
        for value in ('%headset-peer=', '%headset-bdaddr=', '%headset-link-key=', '%headset-key='):
            self.assertNotIn(value, text, f'{value} must never be in an image')
        # A 12- or 32-digit hex value in the Bluetooth owner's line would be one of them.
        [btd] = lines(text, 'service btd ')
        for field in fields(btd):
            if '=' in field:
                value = field.split('=', 1)[1]
                self.assertFalse(
                    len(value) in (12, 32) and all(c in '0123456789abcdefABCDEF' for c in value),
                    f'the owner is given what looks like an address or a key: {field}',
                )


class SessionPower(unittest.TestCase):
    def test_the_launcher_and_console_end_the_same_session(self):
        for board in ('enchilada', 'fajita'):
            for duration in (None, 20000):
                text = shell_image.configuration(board, duration)
                [power] = lines(text, 'service powerd ')
                self.assertIn('@usbdone=session/kernel', fields(power))
                self.assertNotIn('@resource/system=system-reset', fields(power))
                self.assertIn('@powermenu=power-menu', fields(power))
                self.assertIn('@+usbdone=done', text)
                self.assertIn('@powermenu=power-menu', next(line for line in text.splitlines() if ' oscar-launcher ' in line))
                self.assertEqual(len(lines(text, 'wait-session usbdone ')), 1)
                self.assertIn('reboot', text.splitlines())


class HardwareCheck(unittest.TestCase):
    def test_each_phone_uses_existing_userdata_and_a_ram_host_key(self):
        for board in ('enchilada', 'fajita'):
            with self.subTest(board=board):
                text = shell_image.configuration(board, None, hardware_check=True)
                [fsd] = lines(text, 'service fsd ')
                [ufs] = lines(text, 'service ufsd ')
                self.assertIn('%disk-preserve=1', fields(ufs))
                self.assertNotIn('%format=1', fields(fsd))
                self.assertNotIn('%writable=1', fields(fsd))
                self.assertNotIn('service boot-slots ', text)
                self.assertNotIn('send bootgood ', text)
                self.assertNotIn('%shipped=', text)
                self.assertIn('native oscar-phone-check ', text)
                self.assertIn('-r /tmp/phone-check-hostkey', text)

    def test_formatting_and_probe_watchdog_are_incompatible(self):
        for duration, fresh in ((None, True), (20_000, False)):
            with self.assertRaises(ValueError):
                shell_image.configuration('enchilada', duration, hardware_check=True, fresh_disk=fresh)


class BrowserProbeIsRadioFree(unittest.TestCase):
    def test_a_browser_probe_that_preserves_the_disk_has_no_bluetooth(self):
        text = browser_probe()
        # Preserved: no format, and the boot keeps whatever is on the disk.
        [fsd] = lines(text, 'service fsd ')
        self.assertNotIn('%writable=1', fields(fsd))
        self.assertNotIn('%format=1', fields(fsd))
        self.assertIn('%disk-preserve=1', text)
        self.assertNotIn('service modemd ', text)
        self.assertNotIn('service qcom-wland ', text)
        self.assertNotIn('%bluetooth-root=/bluetooth', fields(fsd))
        self.assertNotIn('%disk-fresh=1', text, 'this probe preserves the disk')
        # Radio-free: no owner, no power profile, no channels or rules for it.
        for prefix in ('service btd ', 'channel btadmin', 'channel btstore', 'channel btdone'):
            self.assertEqual(lines(text, prefix), [], prefix)
        for value in ('@btadmin=', '@btstore=', 'bluetooth/control', 'qcom-bt-power', 'crbtfw21', 'crnv21'):
            self.assertNotIn(value, text, value)

    def test_a_fresh_disk_probe_excludes_bluetooth(self):
        text = browser_probe(fresh=True)
        self.assertIn('%disk-fresh=1', text, 'the fresh-disk probe formats the disk')
        self.assertNotIn('service btd ', text)
        self.assertNotIn('qcom-bt-power', text)

    def test_the_browser_probe_still_has_its_browser_and_session(self):
        text = browser_probe()
        self.assertIn('oscar-launcher', text)
        self.assertIn('%usb-session-ms=20000', text)



class PowerKey(unittest.TestCase):
    def test_the_phones_power_key_locks_the_screen(self):
        # The catalog says the phone is a handset (`phone`): its window server locks on a short press of the power key
        # and asks the launcher for the power dialog on a hold.
        for board in ('enchilada', 'fajita'):
            [session] = [line for line in shell_image.configuration(board, None).splitlines() if 'oscar-session' in line]
            self.assertIn('%power-key=lock', fields(session))

if __name__ == '__main__':
    unittest.main()
