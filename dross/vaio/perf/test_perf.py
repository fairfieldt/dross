"""Controller-only regression tests: no connection to a guest."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import perf


class PlatformRecords(unittest.TestCase):
    def test_resident_session_uses_its_saved_install_keys(self):
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp)
            target = state/'vaio'
            (target/'keys').mkdir(parents=True)
            key = target/'keys'/'first.key'
            key.touch()
            (target/'session.json').write_text(json.dumps({'run': 'vaio-dross', 'source': 'abc',
                                                          'address': 'example.invalid'}))
            argv, session = perf.session_ssh('vaio', state)
            self.assertIn(str(key), argv)
            self.assertEqual(argv[-1], 'root@example.invalid')
            self.assertEqual(session['source'], 'abc')


class Observe(unittest.TestCase):
    def test_mapped_memory_and_reused_pid(self):
        fields = ['0'] * 22
        fields[0], fields[11], fields[19], fields[20], fields[21] = 'S', '40', '10', '8192', '2'
        def sample(total):
            return perf.marks.parse_proc(
                f"cpu {total} 0 0 100\nMemFree: 1234 kB\n1 (name ) with parens) {' '.join(fields)}")
        before = sample(100)
        self.assertEqual(before['processes']['1']['mapped_kb'], 8)
        fields[11], fields[19] = '5', '20'
        self.assertEqual(perf.marks.cpu_by_process(before, sample(150))[0]['ms'], 50)

    def test_observe_issues_only_proc_reads(self):
        args = perf.argparse.Namespace(ssh='ssh root@example.invalid', state=None, samples=2, interval=5)
        proc = 'cpu 1 0 0 55\nMemFree: 1234 kB\n'
        with patch.object(perf.Shell, 'text', return_value=proc) as call, \
                patch.object(perf.time, 'sleep') as sleep, patch.object(perf, 'say') as say:
            perf.observe(args)
        self.assertEqual(call.call_count, 2)
        for request in call.call_args_list:
            self.assertEqual(request.args[0], 'cat /proc/meminfo /proc/stat; cat /proc/[0-9]*/stat 2>/dev/null || :')
        sleep.assert_called_once_with(5)
        self.assertEqual(json.loads(say.call_args.args[0])['memory_kb'], {'MemFree': 1234})


if __name__ == '__main__':
    unittest.main()
