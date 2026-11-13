#!/usr/bin/env python3
"""Host tests for run.py against a scripted fake of fastboot. No phone or real fastboot is involved."""
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
from mkboot import boot_image, build
import run
from test_boot import DTB, gz, kernel


class FakeFastboot:
    """Stands in for subprocess.run. `online` says whether USB answers; boot and reboot change it as a scenario says."""

    def __init__(self, boot_code=0, drops_after_boot=True, comes_back=True, online=True, hangs=False):
        self.boot_code, self.drops_after_boot, self.comes_back, self.online = boot_code, drops_after_boot, comes_back, online
        self.hangs = hangs
        self.commands = []

    def __call__(self, command, **kwargs):
        self.assert_bounded = kwargs['timeout']
        args = command[1:]
        if args[:1] == ['-s']:
            args = args[2:]
        if args == ['devices']:
            return subprocess.CompletedProcess(command, 0, 'ABC123\tfastboot\n' if self.online else '', '')
        self.commands.append(args)
        if args[0] == 'boot':
            self.sent = Path(args[1]).read_bytes()
            if self.hangs:
                raise subprocess.TimeoutExpired(command, kwargs['timeout'])
            if self.boot_code == 0 and self.drops_after_boot:
                self.online = False
            return subprocess.CompletedProcess(command, self.boot_code, '', 'Booting\n')
        if args[:2] == ['reboot', 'bootloader']:
            self.online = self.comes_back
        return subprocess.CompletedProcess(command, 0, '', '')


class RunTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.image = Path(temporary.name) / 'boot.img'
        self.image.write_bytes(build(kernel(), DTB))
        sleep = patch('run.time.sleep')
        sleep.start()
        self.addCleanup(sleep.stop)

    def boot(self, fake, image=None, utc=False):
        """Without `utc` unless asked: the session handling is the same either way."""
        with patch('run.subprocess.run', fake), patch('builtins.print') as printed:
            status = run.boot(image or self.image, None, utc=utc, clock=lambda: 1794557086.9)
        return status, ' '.join(str(call.args[0]) for call in printed.call_args_list)

    def test_the_host_utc_goes_in_a_copy_that_is_removed_after(self):
        fake = FakeFastboot()
        status, said = self.boot(fake, utc=True)
        self.assertEqual(status, 0)
        copy = self.image.with_name('boot.img.utc')
        self.assertEqual(fake.commands, [['boot', str(copy)]])
        self.assertFalse(copy.exists())
        self.assertIn('Boot UTC 1794557086', said)
        loaded = run.abl_sim.load(fake.sent, 8)
        self.assertEqual(run.fdt.parse(loaded.appended_dtb).find('/chosen').props['dross,boot-epoch'],
                         (1794557086).to_bytes(8, 'big'))
        # Only the DTB changed: the kernel and bundle are the image's own.
        original = run.abl_sim.load(self.image.read_bytes(), 8)
        self.assertEqual((loaded.image, loaded.ramdisk), (original.image, original.ramdisk))

    def test_the_copy_is_removed_when_nothing_is_sent(self):
        fake = FakeFastboot(online=False)
        status, _ = self.boot(fake, utc=True)
        self.assertEqual(status, 2)
        self.assertFalse(self.image.with_name('boot.img.utc').exists())

    def test_a_bundle_survives_the_utc_copy(self):
        self.image.write_bytes(build(kernel(), DTB, b'DROSSRV1' + bytes(5000)))
        fake = FakeFastboot()
        self.assertEqual(self.boot(fake, utc=True)[0], 0)
        self.assertEqual(run.abl_sim.load(fake.sent, 8).ramdisk, b'DROSSRV1' + bytes(5000))

    def test_okay_and_usb_drop_means_look_at_the_screen(self):
        fake = FakeFastboot()
        status, said = self.boot(fake)
        self.assertEqual(status, 0)
        self.assertEqual(fake.commands, [['boot', str(self.image)]])
        self.assertIn('look at the screen', said)
        self.assertIn('Vol Up + Vol Down + Power', said)

    def test_failed_boot_ends_the_session_while_usb_answers(self):
        fake = FakeFastboot(boot_code=1)
        status, said = self.boot(fake)
        self.assertEqual(status, 1)
        self.assertEqual(fake.commands, [['boot', str(self.image)], ['reboot', 'bootloader']])
        self.assertIn('new session', said)

    def test_failed_boot_with_usb_gone_asks_for_the_keys(self):
        class DropsOnFailure(FakeFastboot):
            def __call__(self, command, **kwargs):
                result = super().__call__(command, **kwargs)
                if command[1] == 'boot':
                    self.online = False
                return result
        fake = DropsOnFailure(boot_code=1)
        status, said = self.boot(fake)
        self.assertEqual(status, 1)
        self.assertEqual(fake.commands, [['boot', str(self.image)]])
        self.assertIn('keys', said)

    def test_bootloader_that_does_not_come_back_asks_for_the_keys(self):
        fake = FakeFastboot(boot_code=1, comes_back=False)
        status, said = self.boot(fake)
        self.assertEqual(status, 1)
        self.assertIn('did not come back', said)
        self.assertIn('keys', said)

    def test_okay_with_usb_still_up_ends_the_session(self):
        fake = FakeFastboot(drops_after_boot=False)
        status, said = self.boot(fake)
        self.assertEqual(status, 1)
        self.assertEqual(fake.commands[-1], ['reboot', 'bootloader'])

    def test_fastboot_that_never_finishes_is_a_failed_boot(self):
        fake = FakeFastboot(hangs=True)
        status, _ = self.boot(fake)
        self.assertEqual(status, 1)
        self.assertEqual(fake.commands[-1], ['reboot', 'bootloader'])

    def test_image_abl_would_refuse_is_never_sent(self):
        self.image.write_bytes(boot_image(gz(kernel())))
        fake = FakeFastboot()
        status, said = self.boot(fake)
        self.assertEqual(status, 2)
        self.assertEqual(fake.commands, [])
        self.assertIn('abl_sim rejects it', said)

    def test_no_phone_sends_nothing(self):
        fake = FakeFastboot(online=False)
        status, said = self.boot(fake)
        self.assertEqual(status, 2)
        self.assertEqual(fake.commands, [])

    def test_every_call_is_bounded(self):
        fake = FakeFastboot()
        self.boot(fake)
        self.assertEqual(fake.assert_bounded, run.COMMAND_SECONDS)


class RefusalTests(unittest.TestCase):
    def test_denied_commands_in_any_spelling(self):
        for args in (['oem', 'lock'], ['flashing', 'lock'], ['oem', 'select-display-panel'], ['oem', 'select-display-panel', 'x'],
                     ['oem lock'], ['OEM', 'LOCK'], ['oem', 'select-display-panel:x'], ['flashing  lock']):
            with self.subTest(args=args):
                self.assertIn('denied', run.refusal(args))

    def test_setup_commands_pass(self):
        for args in (['oem', 'unlock'], ['flashing', 'unlock'], ['erase', 'dtbo_b'], ['set_active', 'b'], ['getvar', 'all'],
                     ['oem', 'off-mode-charge', '0'], ['oem', 'device-info'], ['reboot', 'bootloader'], ['flash', 'boot', 'x']):
            with self.subTest(args=args):
                self.assertIsNone(run.refusal(args))

    def test_boot_and_options_go_through_run_py(self):
        self.assertIn('run.py boot', run.refusal(['boot', 'x.img']))
        self.assertIn("options", run.refusal(['-w']))
        self.assertIn("options", run.refusal(['--slot', 'b', 'oem', 'lock']))

    def test_denied_command_never_reaches_fastboot(self):
        fake = FakeFastboot()
        with patch('run.subprocess.run', fake), patch('sys.argv', ['run.py', 'fastboot', 'oem', 'lock']), \
                patch('builtins.print'):
            self.assertEqual(run.main(), 2)
        self.assertEqual(fake.commands, [])

    def test_allowed_command_reaches_fastboot_with_the_serial(self):
        calls = []
        fake = FakeFastboot()

        def spy(command, **kwargs):
            calls.append(command)
            return fake(command, **kwargs)
        with patch('run.subprocess.run', spy), patch('builtins.print'), \
                patch('sys.argv', ['run.py', '-s', 'ABC123', 'fastboot', 'oem', 'off-mode-charge', '0']):
            self.assertEqual(run.main(), 0)
        self.assertEqual(calls[-1], ['fastboot', '-s', 'ABC123', 'oem', 'off-mode-charge', '0'])


if __name__ == '__main__':
    unittest.main()
