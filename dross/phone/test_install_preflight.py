"""Run install.sh up to the preflight decision. The fake gpuq never executes a command."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
GPUQ = '''#!/bin/sh
printf '%s\\n' "$*" >> "$FIXTURE/calls"
case " $* " in
  *' getvar all '*) cat "$FIXTURE/reply"; exit "$GETVAR_STATUS";;
  *' fastboot devices '*|*' python3 '*) exit 0;;
  *) exit 73;;
esac
'''


class Preflight(unittest.TestCase):
    def check(self, reply, *, status=0, admitted=False):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            (path / 'gpuq').write_text(GPUQ)
            (path / 'gpuq').chmod(0o755)
            (path / 'empty').touch()
            (path / 'reply').write_bytes((reply + '\n').encode())
            env = dict(os.environ, DROSS=str(ROOT), FIXTURE=tmp, GETVAR_STATUS=str(status),
                       PATH=tmp + os.pathsep + os.environ['PATH'], DRY_RUN='0', SKIP_SHIP='1')
            result = subprocess.run(['bash', ROOT / 'dross/phone/install.sh', 'SIMULATED', 'unused', 'unused',
                                     path / 'empty', path / 'empty', path / 'results'],
                                    cwd=ROOT, env=env, capture_output=True, text=True, timeout=10)
            calls = (path / 'calls').read_text()
            self.assertNotEqual(result.returncode, 0)  # The mock refuses even the RAM boot.
            self.assertNotIn(' flash ', calls)
            self.assertEqual('fastboot -s SIMULATED boot ' in calls, admitted)
            if admitted:
                self.assertIn('console console-1-ramboot: pid', result.stdout)

    def test_unlocked(self):
        for reply in ['(bootloader) unlocked:yes', 'unlocked: yes', '(bootloader) unlocked: yes\r']:
            with self.subTest(reply=reply):
                self.check(reply, admitted=True)

    def test_missing_locked_malformed_or_duplicate(self):
        for reply in ['current-slot:a', 'unlocked:no', 'not-unlocked: yes', 'unlocked: yesterday',
                      'unlocked: yes\nunlocked:', 'unlocked: yes\nunlocked: no', 'unlocked: yes\nunlocked: yes']:
            with self.subTest(reply=reply):
                self.check(reply)

    def test_partial_reply_from_failed_getvar(self):
        self.check('unlocked: yes', status=42)


class DryRunSlots(unittest.TestCase):
    """DRY_RUN prints every command: which partitions a 6T install writes, and that each write is gated."""
    def plan(self, slot):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            (path / 'img').write_bytes(b'x')
            env = dict(os.environ, DROSS=str(ROOT), DRY_RUN='1', SKIP_SHIP='1', SLOT=slot)
            result = subprocess.run(['bash', ROOT / 'dross/phone/install.sh', '26f89353', 'oneplus6t', '1',
                                     path / 'img', path / 'img', path / 'results'],
                                    cwd=ROOT, env=env, capture_output=True, text=True, timeout=10)
            return result

    def test_one_slot_keeps_the_other_as_fallback(self):
        out = self.plan('b').stdout
        self.assertNotIn('flash boot_a', out)
        self.assertEqual(out.count('flash boot_b'), 2)  # the install and the update round
        self.assertEqual(out.count('set_active b'), 2)
        self.assertNotIn('set_active a', out)
        self.assertEqual(out.count('require affirmative 6T flash check'), 2)

    def test_both_slots_gate_each_write(self):
        out = self.plan('both').stdout
        self.assertEqual(out.count('require affirmative 6T flash check'), 4)
        self.assertEqual(out.count('set_active a'), 2)

    def test_unknown_slot_is_refused(self):
        self.assertNotEqual(self.plan('c').returncode, 0)


if __name__ == '__main__':
    unittest.main()
