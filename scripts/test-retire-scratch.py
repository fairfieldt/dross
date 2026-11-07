#!/usr/bin/env python3
"""Tests scripts/retire-scratch.py on local trees: no ssh, no GPU, no build. The fixture has the layout of the scratch tree whose
step logs were lost on 2026-11-07, when a merged branch's scratch was deleted after copying only its summaries."""
import os, shutil, stat, subprocess, sys, tempfile, unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name('retire-scratch.py')

STEP_LOGS = ['x86/logs/e2ce1356/build.log', 'x86/logs/e2ce1356/probe.log', 'x86/logs/e2ce1356/probe.py.log',
             'x86/logs/e2ce1356/no-suffix', 'x86/logs/baseline/core.log', 'x86/logs/baseline/net.log']
SUMMARIES = ['x86/logs/e2ce1356.summary', 'x86/logs/baseline.summary']
REBUILDABLE = ['x86/src/dross/Cargo.toml', 'bundles/07cd256a', 'qemu/Image-unix', 'tftp/Image']
DROPS = ['--drop', 'x86/src', '--drop', 'bundles', '--drop', 'qemu', '--drop', 'tftp']


def git(repo, *args):
    subprocess.run(['git', '-C', str(repo), '-c', 'user.name=t', '-c', 'user.email=t@t', *args], check=True, capture_output=True)


class Retire(unittest.TestCase):
    def setUp(self):
        self.base = Path(os.path.realpath(tempfile.mkdtemp(prefix='retire-scratch-')))
        self.addCleanup(shutil.rmtree, self.base, ignore_errors=True)
        self.scratch = self.base / 'storage' / 'work' / 'rv64-linuxprog'
        for name in STEP_LOGS + SUMMARIES + REBUILDABLE:
            path = self.scratch / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(f'contents of {name}\n')
        self.results = self.base / 'results'
        self.results.mkdir()
        self.dest = self.results / 'rv64-linuxprog-scratch'
        # The script reads origin/main from the repository it's in, so each test gives it its own.
        self.repo = self.base / 'repo'
        (self.repo / 'scripts').mkdir(parents=True)
        if SCRIPT.exists():
            shutil.copy(SCRIPT, self.repo / 'scripts')
        (self.repo / 'README').write_text('nothing\n')
        self.commit_main()

    def commit_main(self):
        git(self.repo, 'init', '-q') if not (self.repo / '.git').exists() else None
        git(self.repo, 'add', '-A')
        git(self.repo, 'commit', '-qm', 'main')
        git(self.repo, 'update-ref', 'refs/remotes/origin/main', 'HEAD')

    def retire(self, *args, env=None):
        command = [sys.executable, str(self.repo / 'scripts' / 'retire-scratch.py'), *args, str(self.scratch), str(self.dest)]
        return subprocess.run(command, capture_output=True, text=True, env=env)

    def assertRefused(self, result, words):
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(words, result.stderr)
        self.assertTrue((self.scratch / STEP_LOGS[0]).exists(), 'a refusal deleted the scratch tree')

    def test_the_old_cleanup_loses_the_step_logs(self):
        """What happened: copy the summaries, then delete. This is the loss the rest of the tests rule out."""
        kept = self.results / 'x86-summaries'
        kept.mkdir()
        for name in SUMMARIES:
            shutil.copy(self.scratch / name, kept)
        shutil.rmtree(self.scratch)
        self.assertEqual(sorted(p.name for p in kept.iterdir()), ['baseline.summary', 'e2ce1356.summary'])
        self.assertFalse((self.scratch / STEP_LOGS[1]).exists())

    def test_keeps_every_log_byte_for_byte_and_only_then_deletes(self):
        result = self.retire('--delete', *DROPS)
        self.assertEqual(result.returncode, 0, result.stderr)
        for name in STEP_LOGS + SUMMARIES:
            self.assertEqual((self.dest / name).read_text(), f'contents of {name}\n')
        self.assertFalse(self.scratch.exists())
        record = (self.dest / 'RETIRED.json').read_text()
        self.assertIn('bundles/07cd256a', record)
        self.assertIn(STEP_LOGS[1], record)

    def test_a_log_under_a_drop_is_still_kept(self):
        for name in ['bundles/run.log', 'x86/src/dross/logs/any-name']:
            path = self.scratch / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('a log\n')
        self.assertEqual(self.retire('--delete', *DROPS).returncode, 0)
        self.assertTrue((self.dest / 'bundles/run.log').exists())
        self.assertTrue((self.dest / 'x86/src/dross/logs/any-name').exists())
        self.assertFalse((self.dest / 'bundles/07cd256a').exists())

    def test_what_no_drop_names_is_kept(self):
        unknown = self.scratch / 'another-task' / 'measurements.bin'
        unknown.parent.mkdir()
        unknown.write_text('not mine\n')
        self.assertEqual(self.retire('--delete', *DROPS).returncode, 0)
        self.assertEqual((self.dest / 'another-task/measurements.bin').read_text(), 'not mine\n')

    def test_without_delete_it_changes_nothing(self):
        result = self.retire(*DROPS)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('would keep', result.stdout)
        self.assertTrue((self.scratch / STEP_LOGS[1]).exists())
        self.assertFalse(self.dest.exists())

    def test_refuses_while_a_process_has_a_file_open(self):
        holder = subprocess.Popen(['sh', '-c', f'exec 3< "{self.scratch / STEP_LOGS[0]}"; sleep 60'])
        self.addCleanup(holder.wait)
        self.addCleanup(holder.kill)
        for _ in range(50):
            if subprocess.run(['lsof', '-p', str(holder.pid)], capture_output=True, text=True).stdout.count(STEP_LOGS[0]):
                break
            subprocess.run(['sleep', '0.1'])
        self.assertRefused(self.retire('--delete', *DROPS), 'in use')

    def test_refuses_a_path_main_names_until_told_why(self):
        (self.repo / 'tool.py').write_text(f"scratch = '{self.scratch}/qemu'\n")
        self.commit_main()
        self.assertRefused(self.retire('--delete', *DROPS), 'tool.py')
        result = self.retire('--delete', '--referenced', 'tool.py makes this itself', *DROPS)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('tool.py makes this itself', (self.dest / 'RETIRED.json').read_text())

    def test_refuses_when_main_cant_be_read(self):
        git(self.repo, 'update-ref', '-d', 'refs/remotes/origin/main')
        self.assertRefused(self.retire('--delete', *DROPS), 'origin/main')

    def test_a_bad_copy_keeps_the_scratch_tree(self):
        tools = self.base / 'tools'
        tools.mkdir()
        fake = tools / 'rsync'
        real = shutil.which('rsync')
        fake.write_text(f'#!/bin/sh\n{real} "$@" || exit\nfor d in "$@"; do last=$d; done\necho damaged > "$last/{STEP_LOGS[1]}"\n')
        fake.chmod(fake.stat().st_mode | stat.S_IEXEC)
        self.assertRefused(self.retire('--delete', *DROPS, env={**os.environ, 'PATH': f'{tools}:{os.environ["PATH"]}'}), 'differs')

    def test_refuses_a_drop_that_isnt_there(self):
        self.assertRefused(self.retire('--delete', '--drop', 'bundels'), 'bundels')

    def test_refuses_to_drop_the_whole_tree(self):
        self.assertRefused(self.retire('--delete', '--drop', '.'), 'whole tree')

    def test_refuses_a_destination_with_something_in_it(self):
        self.dest.mkdir()
        (self.dest / 'earlier').write_text('kept\n')
        self.assertRefused(self.retire('--delete', *DROPS), 'not empty')
        self.assertEqual((self.dest / 'earlier').read_text(), 'kept\n')

    def test_refuses_a_destination_outside_results(self):
        self.dest = self.base / 'target' / 'kept'
        self.assertRefused(self.retire('--delete', *DROPS), 'results/')

    def test_refuses_a_short_path(self):
        for path in ['/storage/work', '/home/someone/claude-work', '/Users/someone/dev']:
            self.scratch = Path(path)
            result = self.retire('--delete')
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('not a scratch tree', result.stderr)

    def test_refuses_a_tree_with_a_socket_or_pipe(self):
        os.mkfifo(self.scratch / 'qemu' / 'monitor')
        self.assertRefused(self.retire('--delete', *DROPS), 'socket or device')

    def test_keeps_a_link_as_a_link(self):
        (self.scratch / 'x86' / 'latest').symlink_to('logs/e2ce1356')
        self.assertEqual(self.retire('--delete', *DROPS).returncode, 0)
        self.assertEqual(os.readlink(self.dest / 'x86' / 'latest'), 'logs/e2ce1356')


if __name__ == '__main__':
    unittest.main()
