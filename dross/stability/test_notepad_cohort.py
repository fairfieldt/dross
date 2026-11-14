import unittest
import tempfile
from pathlib import Path
from unittest.mock import patch
import notepad_cohort as cohort
from notepad_cohort import DONE, summarize

class Cohort(unittest.TestCase):
    def log(self):
        return '\n'.join(f"notepadcheck: cycle={i} phase={'warmup' if i<2 else 'measured'} elapsed_us={100+i} heap_before=1000 heap_after={1000+i} PASS" for i in range(8)) + '\n' + DONE

    def test_separates_warmup_without_leak_claim(self):
        result = summarize(self.log())
        self.assertEqual(result['measured_latency_us'], list(range(102,108)))
        self.assertEqual(result['post_drop_heap_delta_bytes'], 5)
        self.assertEqual(result['native_window_physical_input_reboot_persistence'], 'unproved')

    def test_native_process_log_prefix(self):
        text = '\n'.join('oscar-notepadcheck: ' + line for line in self.log().splitlines())
        self.assertEqual(summarize(text)['cycles'], summarize(self.log())['cycles'])

    def test_incomplete_duplicate_reordered_or_failed_never_pass(self):
        log = self.log()
        for bad in [log.replace('cycle=3', 'cycle=2'), log.replace('phase=warmup','phase=measured'), log.replace(DONE,''), log+'\n'+DONE, log+'\npanic on cpu', log+'\nSSH capture timed out', log.replace('elapsed_us=100', 'elapsed_us=-1'), log.replace('elapsed_us=100', 'elapsed_us=120000001')]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                summarize(bad)

    def test_prepare_hashes_sources_and_unique_scope_without_running(self):
        # target/ is made by a build; a fresh checkout has none.
        (cohort.ROOT/'target').mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=cohort.ROOT/'target') as tmp:
            root = Path(tmp)
            elf = root/'elf'
            elf.write_bytes(b'\x7fELF\x02\x01' + bytes(12) + (62).to_bytes(2,'little'))
            modules = {n: elf for n in ['init','usbd','fsd','oscar-notepadcheck','NotoSans-Regular.ttf']}
            result = cohort.prepare(root/'out', modules)
            self.assertEqual(result['kind'], 'prepared-only')
            self.assertFalse(result['hardware_access'])
            self.assertTrue(result['fixture_scope'].startswith('/home/notepadcheck-'))
            self.assertEqual(len(result['sources']), 5)
            self.assertIn('check-timeout 120000', (root/'out/init.conf').read_text())
            with self.assertRaises(ValueError):
                cohort.prepare(root/'out', modules)

    def test_preparation_requires_new_owned_output_and_exact_vm_modules(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            elf = root/'elf'
            elf.write_bytes(b'\x7fELF\x02\x01' + bytes(12) + (62).to_bytes(2,'little'))
            modules = {n: elf for n in ['init','usbd','fsd','oscar-notepadcheck','NotoSans-Regular.ttf']}
            # Reject output outside task target before touching it.
            with self.assertRaises(ValueError):
                cohort.prepare(root/'outside', modules)
            with patch.object(cohort, 'ROOT', root):
                with self.assertRaises(ValueError):
                    cohort.prepare(root/'target/new', {})
                elf.write_bytes(b'not an ELF')
                with self.assertRaises(ValueError):
                    cohort.prepare(root/'target/new', modules)
            self.assertFalse((root/'target/new').exists())

if __name__ == '__main__':
    unittest.main()
