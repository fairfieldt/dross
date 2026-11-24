import json
from pathlib import Path
import tempfile
import unittest
import unittest.mock
import five_run

GOOD = {'warm_reset': True, 'board_identity_verified': True, 'stock_uboot_prompt': True}


class RecoveryLogsTest(unittest.TestCase):
    def test_failed_reset_logs_survive_a_successful_retry(self):
        from types import SimpleNamespace
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            backend = five_run.Backend.__new__(five_run.Backend)
            backend.out, backend.port = out, 'fake-uart'
            calls = []
            class Console:
                def __init__(self, port, log):
                    log.write(b'SiFive HiFive Unmatched A00\nSF105SZ211900033\n')
                def start_of_boot(self, seconds):
                    if len(calls) == 1:
                        raise TimeoutError('first reset did not reach firmware')
                def until(self, *args): pass
                def write(self, *args): pass
                def close(self): pass
            def jtag(config, log, command, timeout):
                calls.append(command); log.write(f'reset {len(calls)}\n'.encode())
            runner = SimpleNamespace(run_jtag=jtag)
            with unittest.mock.patch.object(five_run, 'load_runner', return_value=runner), \
                    unittest.mock.patch.object(five_run, 'RestoringConsole', Console):
                with self.assertRaises(TimeoutError): backend.recover()
                original = {p.name: p.read_bytes() for p in out.iterdir()}
                self.assertEqual(backend.recover(), GOOD)
            for name, data in original.items(): self.assertEqual((out/name).read_bytes(), data)
            self.assertEqual((out/'recovery-2-jtag.log').read_text(), 'reset 2\n')
            self.assertTrue((out/'recovery-2-uart.log').exists())


class BoardUartTest(unittest.TestCase):
    def test_channel_b_after_hub_move(self):
        def bridge(location):
            interfaces = [{'bInterfaceNumber': n, 'IORegistryEntryChildren': [
                {'IOCalloutDevice': f'/dev/cu.usbserial-{location}{n}'}]} for n in (0, 1)]
            return {'USB Product Name': 'Dual RS232-HS', 'idVendor': 0x0403, 'idProduct': 0x6010,
                    'locationID': location, 'IORegistryEntryChildren': interfaces}
        self.assertEqual(five_run.board_uart([{'IORegistryEntryChildren': [bridge(8320)]}]),
                         '/dev/cu.usbserial-83201')
        for devices in ([], [bridge(8320), bridge(21120)]):
            with self.assertRaises(RuntimeError):
                five_run.board_uart(devices)


class AttendedStartTest(unittest.TestCase):
    def test_arm_requires_stock_and_waits_for_fresh_spl(self):
        from types import SimpleNamespace
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            backend = five_run.Backend.__new__(five_run.Backend)
            backend.out, backend.port = root, 'uart-b'
            console = SimpleNamespace(fd=42, carry=b'')
            (root/'baseline.json').write_text('{}')
            with self.assertRaisesRegex(RuntimeError, 'idle stock'):
                backend.attended_start(console)
            self.assertFalse((root/'cold-uart-armed.json').exists())
            (root/'baseline.json').write_text(json.dumps(GOOD))
            with (unittest.mock.patch.object(five_run.termios, 'tcflush') as flush,
                  unittest.mock.patch.dict(five_run.os.environ, GPUQ_TICKET='42'),
                  unittest.mock.patch.object(five_run.select, 'select', return_value=([42], [], [])),
                  unittest.mock.patch.object(five_run.os, 'read', side_effect=[
                      b'U-Boot 2021.01\n=> ', b'U-Boot S', b'PL 2021.01'])):
                backend.attended_start(console)
            flush.assert_called_once_with(42, five_run.termios.TCIFLUSH)
            self.assertEqual(console.carry, b'U-Boot SPL 2021.01')
            self.assertEqual(json.loads((root/'cold-uart-armed.json').read_text())['ticket'], '42')


class Fake:
    def __init__(self, fail=None, uart='rv-desktop: build '+'a'*40+'\n'): self.calls = []; self.fail = fail; self.uart = uart
    def baseline(self):
        self.calls.append('baseline')
        if self.fail == 'baseline': raise RuntimeError('bad board')
        return GOOD
    def run(self):
        self.calls.append('run')
        (self.root/'uart.log').write_text(self.uart)
        if self.fail == 'run': raise TimeoutError('native timeout')
    def recover(self):
        self.calls.append('recover')
        if self.fail == 'recover': raise RuntimeError('JTAG failure')
        return GOOD

class FiveTests(unittest.TestCase):
    def run_case(self, fake, interrupted=lambda: False, options=None):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp); fake.root = root
            manifest = {'source_commit_claimed': 'a'*40, **({'options': options} if options else {})}
            result = five_run.execute(manifest, root, fake, interrupted)
            self.assertEqual(result, json.loads((root/'result.json').read_text()))
            return result
    def test_success_requires_initial_and_final_warm_reset(self):
        fake = Fake(); result = self.run_case(fake)
        self.assertEqual(fake.calls, ['baseline', 'run', 'recover'])
        self.assertEqual(result['status'], 'pass'); self.assertTrue(result['safe_to_release'])
    def test_native_or_baseline_failure_still_attempts_warm_recovery(self):
        for fail in ('baseline', 'run'):
            fake = Fake(fail); result = self.run_case(fake)
            self.assertEqual(fake.calls[-1], 'recover'); self.assertEqual(result['status'], 'fail')
            self.assertTrue(result['safe_to_release'])
    def test_failed_recovery_retains_lease(self):
        fake = Fake('recover'); result = self.run_case(fake)
        self.assertFalse(result['safe_to_release']); self.assertEqual(result['status'], 'fail')
    def test_interrupted_before_hardware_does_not_reset(self):
        fake = Fake(); result = self.run_case(fake, lambda: True)
        self.assertEqual(fake.calls, []); self.assertTrue(result['safe_to_release'])
        self.assertEqual(result['status'], 'fail')
    def test_interruption_after_baseline_skips_boot_and_recovers(self):
        fake = Fake(); values = iter([False, True])
        result = self.run_case(fake, lambda: next(values, True))
        self.assertEqual(fake.calls, ['baseline', 'recover']); self.assertEqual(result['status'], 'fail')
        self.assertTrue(result['safe_to_release'])

    def test_uart_log_decides_after_a_clean_recovery(self):
        options = {'required': ['OpenGL in an Oscar window PASS']}
        result = self.run_case(Fake(uart='rv-desktop: build '+'a'*40+'\nOpenGL in an Oscar window PASS\n'), options=options)
        self.assertEqual(result['status'], 'pass')
        for uart in ('OpenGL in an Oscar window PASS\n', 'rv-desktop: build '+'a'*40+'\ninit: panic: x\nOpenGL in an Oscar window PASS\n'):
            result = self.run_case(Fake(uart=uart), options=options)
            self.assertEqual(result['status'], 'fail'); self.assertTrue(result['safe_to_release']); self.assertTrue(result['uart_problems'])
    def test_options_reach_the_board_runner(self):
        with tempfile.TemporaryDirectory() as temp:
            manifest = {'source_commit_claimed': 'a'*40, 'duration_seconds': 9,
                        'options': {'expect': 'PASS', 'type': ['echo x > /dev/console=>x']}}
            backend = five_run.Backend(Path(temp), manifest); seen = []
            class Runner:
                netboot = type('N', (), {})
                def main(self): seen.extend(five_run.sys.argv)
            with unittest.mock.patch.object(five_run, 'load_runner', Runner):
                backend.run()
            self.assertEqual(seen[seen.index('--expect')+1], 'PASS')
            self.assertEqual(seen[seen.index('--type')+1], 'echo x > /dev/console=>x')

if __name__ == '__main__': unittest.main()
