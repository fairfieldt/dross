import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import mac_bench

# What the runner saves from native SSH: its nonce, the build report, then logdump's records. Each poll repeats
# the records it saw before.
LOG = '''DROSS_NONCE_339
{"source_sha": "aaaa"}
6,99,5000000,-;selftest-bench: BENCH cpu-mhz pass=1 load=alone min=3400 median=3500 max=3501 each=[3500, 3400]
6,100,5000001,-;selftest-bench: BENCH cpu-mhz pass=1 load=all min=3000 median=3100 max=3200 each=[3100, 3000]
6,101,5100000,-;selftest-bench: BENCH null-syscall pass=1 rep=1 median_ns=60.5 min_ns=60.1 max_ns=70.0
6,102,5100001,-;selftest-bench: BENCH round-trip pass=1 rep=1 median_ns=5000 p10_ns=4900 p90_ns=5200 min_ns=4800 max_ns=9000 ok=1
6,103,5200000,-;selftest-bench: BENCH null-syscall pass=1 rep=2 median_ns=61.5 min_ns=60.1 max_ns=70.0
6,104,5200001,-;selftest-bench: BENCH round-trip pass=1 rep=2 median_ns=5100 p10_ns=4900 p90_ns=5200 min_ns=4800 max_ns=9000 ok=1
6,105,9000000,-;unixd: sh: BENCH fork-exec rep=1 n=1000 centiseconds=150 us_each=1500
6,106,10000000,-;unixd: sh: BENCH fork-exec rep=2 n=1000 centiseconds=170 us_each=1700
6,1060,10500000,-;unixd: sh: BENCH pipe rep=1 mib=1024 centiseconds=400
6,1061,11000000,-;unixd: sh: BENCH pipe rep=2 mib=1024 centiseconds=512
6,1062,11500000,-;unixd: sh: BENCH parallel rep=1 procs=24 iters=300000 centiseconds=250
6,1063,12000000,-;unixd: sh: BENCH parallel rep=2 procs=24 iters=300000 centiseconds=270
6,107,12000000,-;unixd: busybox: device /proc/self/fd/1000
6,108,12000001,-;unixd: busybox: monotonic_s sclk_MHz mclk_MHz temp_mC load_pct apu_avg_W apu_input_W vddgfx_mV vddnb_mV
6,109,12000002,-;unixd: busybox: 12.000 300 150 38000 err22 err22
6,110,12250000,-;unixd: busybox: 12.250 300 150 39000 err22 err22
6,111,14000000,-;unixd: busybox: device /proc/self/fd/1000
6,112,14000001,-;unixd: busybox: monotonic_s sclk_MHz mclk_MHz temp_mC load_pct apu_avg_W apu_input_W vddgfx_mV vddnb_mV
6,113,15000000,-;unixd: busybox: 14.900 300 150 40000 err22 err22
6,114,16000000,-;unixd: busybox: 15.900 850 1370 47000 err22 err22
6,115,30000000,-;unixd: busybox: 29.900 850 1370 49000 err22 err22
6,116,32000000,-;unixd: oscar-quake: 969 frames  16.2 seconds  59.8 fps
6,117,40000000,-;unixd: sh: BENCH quake-exit self=1
'''
LATER = '''DROSS_NONCE_339
6,117,40000000,-;unixd: sh: BENCH quake-exit self=1
6,118,41000000,-;selftest-bench: BENCH cpu-mhz pass=2 load=alone min=3300 median=3400 max=3500 each=[3400]
6,119,41000001,-;init: all checks passed
'''


class MacBench(unittest.TestCase):
    def test_boot_reads_each_workload_once_across_polls(self):
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            (d / 'native-3.log').write_text(LOG)
            (d / 'native-4.log').write_text(LOG + LATER)
            b = mac_bench.boot(d)
        self.assertEqual(b['null_syscall_ns']['each'], [60.5, 61.5])
        self.assertEqual(b['null_syscall_ns']['median'], 61.0)
        self.assertEqual(b['round_trip_ns']['median'], 5050)
        self.assertNotIn('round_trip_errors', b)
        self.assertEqual(b['fork_exec_us']['each'], [1500.0, 1700.0])
        self.assertEqual(b['pipe_mib_s']['each'], [256.0, 200.0])
        self.assertEqual(b['parallel_s']['24']['each'], [2.5, 2.7])
        self.assertEqual((b['fork_exec_us']['n'], b['fork_exec_us']['starts']), (2, 1000))
        self.assertEqual({k: b['quake'][k] for k in ('frames', 'seconds', 'fps')}, {'frames': 969, 'seconds': 16.2, 'fps': 59.8})
        self.assertTrue(b['quake_exited_itself'])
        self.assertEqual(b['cpu_mhz']['pass1']['alone']['median'], 3500)
        self.assertEqual(b['cpu_mhz']['pass2']['alone']['min'], 3300)
        # Only samples logged while the timedemo ran (32 s back 16.2 s): not the first, idle one.
        gpu1 = b['quake']['gpu1_clocks']
        self.assertEqual(gpu1['samples'], 2)
        self.assertEqual(gpu1['sclk_mhz']['min'], 850)
        self.assertEqual(gpu1['temp_c']['max'], 49.0)
        self.assertEqual(b['gpu0_clocks_idle']['samples'], 2)
        self.assertEqual(b['gpu0_clocks_idle']['sclk_mhz']['max'], 300)

    def test_a_missing_workload_is_absent_not_zero(self):
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            (d / 'native-1.log').write_text('6,1,1,-;selftest-bench: BENCH round-trip pass=1 rep=1 median_ns=5000 '
                                            'p10_ns=1 p90_ns=1 min_ns=1 max_ns=1 ok=0\n')
            b = mac_bench.boot(d)
        self.assertNotIn('quake', b)
        self.assertNotIn('fork_exec_us', b)
        self.assertTrue(b['round_trip_errors'])

    def test_summary_takes_passed_boots_across(self):
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp)
            for i, (status, fps) in enumerate([('pass', '59.8'), ('pass', '57.4'), ('fail', '10.0')], 1):
                d = out / f'boot-{i}'
                d.mkdir()
                (d / 'result.json').write_text(json.dumps({'status': status}))
                (d / 'native-1.log').write_text(LOG.replace('59.8 fps', fps + ' fps'))
            s = mac_bench.summary(out)
            self.assertTrue((out / 'summary.json').exists())
        self.assertEqual(s['boots_passed'], 2)
        self.assertEqual(s['across_boots']['quake_fps']['each'], [59.8, 57.4])
        self.assertEqual(s['boots']['boot-3']['quake']['fps'], 10.0)

    def test_prepare_requires_a_bench_image_and_its_recorded_hash(self):
        with tempfile.TemporaryDirectory() as temp:
            image = Path(temp) / 'image'
            image.mkdir()
            (image / 'DROSS.EFI').write_bytes(b'efi')
            record = {'platform': 'indite', 'source': 'a' * 40, 'command': ['image', 'indite', '--', '--check'],
                      'artifacts': {'DROSS.EFI': {'sha256': mac_bench.run_manifest.digest(image / 'DROSS.EFI')}}}
            (image / 'image.json').write_text(json.dumps(record))
            out = Path(temp) / 'out'
            out.mkdir()
            with self.assertRaises(ValueError):
                mac_bench.prepare(str(image), out)
            record['command'].append('--bench')
            (image / 'image.json').write_text(json.dumps(record))
            manifest = json.loads(mac_bench.prepare(str(image), out).read_text())
            self.assertEqual(manifest['profile'], 'indite-boot')
            self.assertEqual(manifest['source_commit_claimed'], 'a' * 40)
            self.assertIn('all checks passed', manifest['options']['required'])
            # The same OUT can't take another image.
            (image / 'DROSS.EFI').write_bytes(b'other')
            record['artifacts']['DROSS.EFI']['sha256'] = mac_bench.run_manifest.digest(image / 'DROSS.EFI')
            (image / 'image.json').write_text(json.dumps(record))
            with self.assertRaises(ValueError):
                mac_bench.prepare(str(image), out)

    def test_run_boots_what_is_missing_and_stops_on_a_kept_lease(self):
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp) / 'out'
            (out / 'boot-1').mkdir(parents=True)
            (out / 'boot-1' / 'result.json').write_text(json.dumps({'status': 'pass', 'lease_action': 'released'}))
            calls = []
            def fake(command, **kwargs):
                directory = Path(command[command.index('--out') + 1])
                calls.append(directory.name)
                directory.mkdir()
                lease = 'released' if directory.name == 'boot-2' else None
                (directory / 'result.json').write_text(json.dumps({'status': 'pass', 'lease_action': lease}))
                return subprocess.CompletedProcess(command, 0)
            with patch.object(mac_bench, 'prepare', return_value=out / 'manifest.json'), \
                 patch.object(mac_bench.subprocess, 'run', side_effect=fake), patch('builtins.print'):
                with self.assertRaises(RuntimeError):
                    mac_bench.run('voyage.tdf.sh:/x', 4, out)
        self.assertEqual(calls, ['boot-2', 'boot-3'])


if __name__ == '__main__':
    unittest.main()
