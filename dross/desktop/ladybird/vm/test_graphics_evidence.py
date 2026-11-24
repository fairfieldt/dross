"""The VM gate must not mistake page renderer strings for native GPU proof."""
import importlib.util
import json
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('ladybird_vm', Path(__file__).with_name('test.py'))
vm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vm)


def receipt():
    lines = []
    for cycle in range(2):
        for phase in ['ready', 'canvas-resized', 'window-resized', 'contexts-restored']:
            restored = int(phase == 'contexts-restored')
            contexts = [dict(version=v, drawCalls=10, readbacks=11, lost=restored, restored=restored,
                             renderer='This untrusted string says GPU') for v in (1, 2)]
            lines.append('ladybird-graphics-report: ' + json.dumps(dict(cycle=cycle, phase=phase, contexts=contexts,
                                                                     filterCycles=1+restored)))
        lines += ['ladybird-graphics: backend=softpipe hardware=false',
                  'ladybird-graphics: retired contexts=1 completed-drains=5 hardware=0',
                  'ladybird: compositor retired status=0']
    return '\n'.join(lines)


class GraphicsEvidence(unittest.TestCase):
    def check_log(self, contents):
        return vm.graphics_evidence([('serial.log', contents)])

    def test_exact_page_and_retired_software_contexts(self):
        got = self.check_log(receipt())
        self.assertTrue(got['reports_valid'])
        self.assertTrue(got['native_valid'])
        self.assertFalse(got['hardware_rendering_validated'])

    def test_page_reports_cannot_replace_native_retirement(self):
        got = self.check_log('\n'.join(line for line in receipt().splitlines() if 'retired contexts=' not in line))
        self.assertTrue(got['reports_valid'])
        self.assertFalse(got['native_valid'])
        self.assertFalse(self.check_log(receipt().replace('retired contexts=1', 'retired contexts=0', 1))['native_valid'])

    def test_gpu_claim_and_failed_retirement_rejected(self):
        for wrong in ('backend=zink/radv hardware=true', 'GPU_CUSTODY_RETAINED',
                      'completion failed: ContextLost', 'driver-call SubmitSuccess 1 2 2'):
            with self.subTest(wrong=wrong):
                self.assertFalse(self.check_log(receipt() + '\nladybird-graphics: ' + wrong)['native_valid'])
        self.assertFalse(self.check_log(receipt().replace('completed-drains=5', 'completed-drains=0'))['native_valid'])

    def test_context_recovery_and_json_are_required(self):
        self.assertFalse(self.check_log(receipt().replace('"restored": 1', '"restored": 0'))['reports_valid'])
        self.assertFalse(self.check_log(receipt().replace('"filterCycles": 2', '"filterCycles": 1'))['reports_valid'])
        self.assertFalse(self.check_log(receipt() + '\nladybird-graphics-report: invalid JSON')['reports_valid'])


if __name__ == '__main__':
    unittest.main()
