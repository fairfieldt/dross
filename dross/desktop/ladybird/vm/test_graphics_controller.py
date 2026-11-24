"""Controller acceptance rejects incomplete frames and unproved GPU claims."""
import importlib.util
import json
from pathlib import Path
import tempfile
import threading
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen

spec = importlib.util.spec_from_file_location('graphics_controller', Path(__file__).with_name('graphics-controller.py'))
controller = importlib.util.module_from_spec(spec)
spec.loader.exec_module(controller)

HARDWARE = '''ladybird-graphics: backend=zink/radv hardware=true
ladybird-graphics: driver-call SubmitSuccess 200 3000 80
ladybird-graphics: driver-call WaitSuccess 240 9000 100
ladybird-graphics: retired contexts=2 completed-drains=180 hardware=1
ladybird-presentation: submitted=183 acknowledged=183 page-frames=182 elapsed-ns=50000 first-submit-ns=100000 last-ack-ns=145000 pending=0
ladybird: compositor retired status=0
launcher: checked-exit program=oscar-ladybird status=0
'''


class Controller(unittest.TestCase):
    def test_ssh_host_alias_preserves_strict_standard_host_key_checks(self):
        plain = controller.ssh_command('root@192.168.0.66', Path('/key'), Path('/known'))
        pinned = controller.ssh_command('root@192.168.0.66', Path('/key'), Path('/known'), '[192.168.0.206]:2222')
        self.assertNotIn('-oHostKeyAlias=[192.168.0.206]:2222', plain)
        self.assertEqual([value for value in pinned if not value.startswith('-oHostKeyAlias=')], plain)
        self.assertIn('-oStrictHostKeyChecking=yes', pinned)
        self.assertIn('-oUserKnownHostsFile=/known', pinned)
        self.assertEqual(pinned[-1], 'root@192.168.0.66')

    def test_live_source_rejects_rebooted_or_missing_guest_identity(self):
        source = 'a' * 40
        self.assertEqual(controller.guest_source(json.dumps({'source_sha': source}), source), {'source_sha': source})
        for reply in ({'source_sha': 'b' * 40}, {}, {'source': source}, [source], None):
            with self.assertRaises(ValueError):
                controller.guest_source(json.dumps(reply), source)
        with self.assertRaises(ValueError):
            controller.guest_source('not JSON', source)

    def test_session_requires_existing_platform_ticket_wrapper(self):
        with tempfile.TemporaryDirectory() as temporary:
            out = Path(temporary)
            (out / 'ticket.json').write_text(json.dumps({'ticket': {'id': 123}}))
            ready = out / 'READY.json'
            session = dict(run='hallow-ram', out=str(out))
            self.assertEqual(controller.session_ticket('hallow', session, ready, {'GPUQ_TICKET': '123'})[0], 123)
            for environment in ({}, {'GPUQ_TICKET': '124'}):
                with self.assertRaises(ValueError):
                    controller.session_ticket('hallow', session, ready, environment)
            with self.assertRaises(ValueError):
                controller.session_ticket('deck', session, ready, {'GPUQ_TICKET': '123'})

    def test_successful_driver_work_and_native_ack_are_independent(self):
        self.assertTrue(controller.native_evidence(HARDWARE, True)['valid'])
        for altered in (HARDWARE.replace('SubmitSuccess 200', 'SubmitSuccess 0'),
                        HARDWARE.replace('WaitSuccess 240', 'WaitSuccess 0'),
                        HARDWARE.replace('acknowledged=183', 'acknowledged=182'),
                        HARDWARE.replace('pending=0', 'pending=1'),
                        HARDWARE.replace('compositor retired status=0', 'compositor retired status=1'),
                        HARDWARE.replace('launcher: checked-exit program=oscar-ladybird status=0', ''),
                        HARDWARE.replace('hardware=true', 'hardware=false')):
            self.assertFalse(controller.native_evidence(altered, True)['valid'])
        self.assertFalse(controller.native_evidence(HARDWARE, False)['valid'])

    def test_software_never_requires_or_claims_gpu_work(self):
        software = HARDWARE.replace('zink/radv hardware=true', 'softpipe hardware=false').replace('hardware=1', 'hardware=0')
        software = '\n'.join(line for line in software.splitlines() if 'driver-call' not in line)
        self.assertTrue(controller.native_evidence(software, False)['valid'])
        self.assertFalse(controller.native_evidence(software, True)['valid'])

    def test_retained_log_ring_overlap(self):
        self.assertEqual(controller.log_delta('older\nold\nlast\n', 'old\nlast\nnew\n'), 'new\n')
        with self.assertRaises(RuntimeError):
            controller.log_delta('old\n', 'unrelated\n')

    def test_report_server_rejects_unknown_and_duplicate_runs(self):
        with tempfile.TemporaryDirectory() as temporary:
            reports = controller.Reports(Path(temporary))
            reports.pending['expected'] = None
            server = controller.ThreadingHTTPServer(('127.0.0.1', 0), reports.handler())
            thread = threading.Thread(target=server.serve_forever)
            thread.start()
            origin = f'http://127.0.0.1:{server.server_port}'
            try:
                with urlopen(origin + '/benchmark?run=expected') as page:
                    self.assertEqual(page.read(), controller.PAGE.read_bytes())
                def post(token):
                    return urlopen(Request(origin + '/report?run=' + token, data=json.dumps({'run': token}).encode(), method='POST'))
                with self.assertRaises(HTTPError) as unknown:
                    post('unknown')
                unknown.exception.close()
                with post('expected') as response:
                    self.assertEqual(response.status, 200)
                self.assertEqual(reports.wait('expected'), {'run': 'expected'})
                with self.assertRaises(HTTPError) as duplicate:
                    post('expected')
                duplicate.exception.close()
            finally:
                server.shutdown()
                server.server_close()
                thread.join()


if __name__ == '__main__':
    unittest.main()
