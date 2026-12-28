#!/usr/bin/env python3
"""Checks for vaio/q800_probe.py: S4 staging requests, fail-closed run, stop reconciliation, readiness parser."""
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time
import tomllib
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
DROSS = HERE.parent
sys.path.insert(0, str(HERE))
import q800_probe as qp


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def minimal_elf(size=128):
    data = bytearray(size)
    data[:6] = b'\x7fELF\x01\x01'
    magic = 0x1BADB002
    data[16:28] = struct.pack('<III', magic, 0, (-magic) & 0xFFFFFFFF)
    return bytes(data)


def status(fields=None):
    fields = fields or {'cpuid_vendor': 'TransmetaCPU', 'wdt_disarm_ok': '1'}
    return {'raw': ''.join(f'{k}={v}\n' for k, v in fields.items()), 'fields': fields}


class Clock:
    def __init__(self):
        self.now = 0.0

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds


class FakeAgent:
    base_url = 'http://fake:8099'

    def __init__(self, statuses):
        self.statuses = list(statuses)
        self.status_calls = 0
        self.stage_calls = []

    def status(self):
        self.status_calls += 1
        item = self.statuses.pop(0) if len(self.statuses) > 1 else self.statuses[0]
        if isinstance(item, Exception):
            raise item
        return item

    def stage_cycle(self, elf, **kwargs):
        qp.verify_runtime_elf(elf)
        self.stage_calls.append((elf, kwargs))
        return {'reply': f'staged {len(elf)} bytes atomically (once={kwargs["once"]} next={kwargs["next_boot"]} '
                         f'args={kwargs["args"]} wdt={kwargs["wdt"]}); cycling S4 wake={kwargs["wake"]}s',
                'status': 200, 'stage_args': kwargs}


class FakeProcess:
    def __init__(self):
        self.terminated = False
        self.waited = False

    def terminate(self):
        self.terminated = True

    def wait(self, timeout=None):
        self.waited = True
        return 0

    def kill(self):
        pass


def fake_camera(out, seconds):
    webcam = out/'webcam'
    webcam.mkdir(parents=True, exist_ok=True)
    (webcam/'00001.jpg').write_bytes(b'jpg')
    (webcam/'00002.jpg').write_bytes(b'jpg')
    return {'process': FakeProcess(), 'log': None, 'path': str(webcam), 'error': None}


class Timeline:
    def __init__(self, start=1600000000.0):
        self.start = start
        self.wall = start
        self.mono = 0.0

    def now(self):
        return self.wall

    def monotonic(self):
        return self.mono

    def sleep(self, seconds):
        self.wall += seconds
        self.mono += seconds

    def set_wall(self, wall):
        self.wall = wall
        self.mono = wall - self.start


def make_tsv(lines, width=400, height=200):
    """Tesseract TSV with one block and one line per (text, left, top, width, height) item."""
    rows = ['level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext',
            f'1\t1\t0\t0\t0\t0\t0\t0\t{width}\t{height}\t-1\t']
    for index, (text, left, top, line_w, line_h) in enumerate(lines, 1):
        words = text.split()
        step = max(1, line_w // max(1, len(words)))
        rows.append(f'4\t1\t1\t1\t{index}\t0\t{left}\t{top}\t{line_w}\t{line_h}\t-1\t')
        for word_index, word in enumerate(words, 1):
            rows.append(f'5\t1\t1\t1\t{index}\t{word_index}\t{left + (word_index-1)*step}\t{top}'
                        f'\t{step}\t{line_h}\t95.0\t{word}')
    return '\n'.join(rows)+'\n'


def gray_frame(width, height, boxes=()):
    data = bytearray(width*height)
    for left, top, box_w, box_h, value in boxes:
        for y in range(top, min(height, top+box_h)):
            start = y*width + left
            data[start: start + min(box_w, width-left)] = bytes([value])*min(box_w, width-left)
    return bytes(data)


class ToolRunner:
    """subprocess.run stand-in for tesseract, ffmpeg, ifconfig, route and ip."""
    def __init__(self, tsv='', gray=b'', ifconfig='', route=''):
        self.tsv = tsv
        self.tsv_queue = []
        self.gray = gray
        self.ifconfig = ifconfig
        self.route = route
        self.ip_route = ''
        self.calls = []
        self.ocr_rc = 0
        self.ocr_timeout = False
        self.ffmpeg_rc = 0
        self.ifconfig_fail = False
        self.route_fail = False

    def __call__(self, cmd, **kwargs):
        self.calls.append(list(cmd))
        name = Path(str(cmd[0])).name
        if name == 'tesseract':
            if self.ocr_timeout:
                raise subprocess.TimeoutExpired(cmd, kwargs.get('timeout', 1))
            output = self.tsv_queue.pop(0) if self.tsv_queue else self.tsv
            return subprocess.CompletedProcess(cmd, self.ocr_rc, output if not self.ocr_rc else '', 'ocr failed')
        if name == 'ffmpeg':
            return subprocess.CompletedProcess(cmd, self.ffmpeg_rc, self.gray,
                                               b'ffmpeg failed' if self.ffmpeg_rc else b'')
        if name == 'ifconfig':
            if self.ifconfig_fail:
                return subprocess.CompletedProcess(cmd, 1, '', 'ifconfig failed')
            return subprocess.CompletedProcess(cmd, 0, self.ifconfig, '')
        if name == 'route':
            if self.route_fail:
                return subprocess.CompletedProcess(cmd, 1, '', 'route failed')
            return subprocess.CompletedProcess(cmd, 0, self.route, '')
        if name == 'ip':
            if self.ip_route:
                return subprocess.CompletedProcess(cmd, 0, self.ip_route, '')
            return subprocess.CompletedProcess(cmd, 1, '', 'ip failed')
        return subprocess.CompletedProcess(cmd, 1, '', 'unknown command')


IFCONFIG_UP = '''en9: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500
\tether 02:00:00:00:00:00
\tinet 192.168.77.1 netmask 0xffffff00 broadcast 192.168.77.255
\tstatus: active
'''
ROUTE_OK = '''   route to: 192.168.77.2
destination: 192.168.77.2
  interface: en9
      flags: <UP,HOST,DONE,LLINFO,WASCLONED,IFSCOPE>
'''

NTLDR_MENU = ('Please select the operating system to start:\n'
              'Microsoft Windows XP Professional\nDross\n'
              'Use the UP and DOWN arrow keys to move the highlight to your choice.\n'
              'Press ENTER to choose.\n')


class Q800ProbeTests(unittest.TestCase):
    SOURCE = 'e'*40

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.build_dir = self.root/'build'
        self.build_dir.mkdir()
        self.elf = minimal_elf()
        self.manifest = {
            'artifact': 'vaio-q800.elf',
            'bytes': len(self.elf),
            'sha256': sha(self.elf),
            'dross_source': self.SOURCE,
            'runtime_source': {'archive': 'crusoe-tm5-9479023.tar.gz',
                               'sha256': '18fce2e2314eb0a6d306d5f51448656a01f8a5cb4623154c380496da1ba472dc',
                               'revision': '94790238676ffa9a5800758dba2f2f53bb11057d', 'prefix': 'crusoe-tm5'},
            'kernel_sha256': sha(b'kernel'),
            'bundle_sha256': sha(b'bundle'),
            'q800_disk_file': 'dross/quadra-dross.hda',
            'q800_disk_bytes': 256 << 20,
            'q800_disk_content_embedded': False,
            'watchdog': 'loader',
            'runtime_no_wdt': False,
            'wdt_sec': 300,
            'wdt_regcc': '0x85',
        }
        apps = b'# generated\nnotepad oscar-notepad native 560x420 files,resources Notepad\n' \
               b'controls oscar-controls native 640x520 resources Every Control\n'
        files = {'vaio-q800.elf': self.elf, 'vaio-q800.json': (json.dumps(self.manifest)+'\n').encode(),
                 'apps.conf': apps, 'kernel.elf': b'kernel', 'boot.bundle': b'bundle'}
        for name, data in files.items():
            (self.build_dir/name).write_bytes(data)
        artifacts = {name: {'bytes': len(data), 'sha256': sha(data)} for name, data in files.items()}
        self.built = {
            'target': 'vaio-q800-probe', 'source': self.SOURCE,
            'directory': f'pinkerton:{self.build_dir}',
            'image': {'platform': 'vaio-q800', 'source': self.SOURCE, 'artifacts': artifacts},
        }
        self.state = self.root/'state/vaio-q800-probe'
        self.machine = self.root/'state/vaio'
        self.out = self.root/'sessions/probe1'

    def tearDown(self):
        self.tmp.cleanup()

    def install_first(self):
        agent = FakeAgent([status(), qp.AgentUnavailable('off'), status()])
        clock = Clock()
        return qp.install(self.built, self.state, agent=agent, host_local=True,
                          sleep=clock.sleep, monotonic=clock.monotonic)

    def test_target_configuration_is_explicitly_a_diagnostic_probe(self):
        config = tomllib.loads((DROSS/'platforms.toml').read_text())
        target = config['targets']['vaio-q800-probe']
        source = config['inputs']['crusoe-runtime']
        self.assertRegex(source['revision'], r'^[0-9a-f]{40}$')
        self.assertEqual(source['prefix'], 'crusoe-tm5')
        self.assertEqual(len(source['files']), 1)
        archive, digest = next(iter(source['files'].items()))
        self.assertRegex(digest, r'^[0-9a-f]{64}$')
        self.assertEqual((target['image'], target['install'], target['run']),
                         ('vaio-q800', 'vaio-q800-probe', 'vaio-q800-probe'))
        self.assertEqual((target['machine'], target['tree'], target['builder']), ('vaio', 'q800', 'pinkerton'))
        self.assertEqual(target['seconds'], 300)
        self.assertIn('--crusoe-runtime-archive', target['args'])
        self.assertIn(f'{{inputs.crusoe-runtime}}/{archive}', target['args'])
        value = lambda option: target['args'][target['args'].index(option)+1]
        self.assertEqual(value('--wdt-sec'), str(target['seconds']))
        self.assertEqual(value('--q800-disk-file'), 'dross/quadra-dross.hda')
        self.assertEqual(value('--q800-disk-bytes'), '268435456')
        self.assertIn('dross/quadra-dross.hda', target['args'])
        self.assertIn('268435456', target['args'])
        self.assertNotIn('vaio-q800', config['targets'])   # no interactive target yet

    def test_watchdog_mapping_and_ali_limit(self):
        self.assertEqual(qp.watchdog_regcc(1), 0x41)
        self.assertEqual(qp.watchdog_regcc(63), 0x7F)
        self.assertEqual(qp.watchdog_regcc(64), 0x82)
        self.assertEqual(qp.watchdog_regcc(300), 0x85)
        self.assertEqual(qp.watchdog_regcc(3780), 0xBF)
        self.assertEqual(qp.watchdog_value(30), '0200005e')
        self.assertEqual(qp.watchdog_value(300), '02000085')
        self.assertEqual(qp.watchdog_value(600), '0200008a')
        for bad in (0, -1, 3781):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                qp.watchdog_regcc(bad)

    def test_parse_app_readiness_requires_real_guest_markers_and_source(self):
        text = (f'DROSS_SOURCE_SHA={self.SOURCE}\ninit: all checks passed\n'
                'windowd: first frame on the display\nlauncher: lists notepad controls\n'
                'launcher: started oscar-notepad\nfirst window frame "Untitled - Notepad"\n')
        self.assertEqual(qp.parse_app_readiness(text, self.SOURCE, ['notepad', 'controls']), (True, []))
        self.assertFalse(qp.parse_app_readiness('', self.SOURCE, ['notepad', 'controls'])[0])
        self.assertFalse(qp.parse_app_readiness(text.replace(self.SOURCE, 'f'*40), self.SOURCE)[0])
        self.assertFalse(qp.parse_app_readiness(text.replace('first window frame "Untitled - Notepad"\n', ''),
                                                self.SOURCE)[0])
        self.assertFalse(qp.parse_app_readiness(text.replace('launcher: lists notepad controls',
                                                              'launcher: lists controls'), self.SOURCE,
                                                ['notepad', 'controls'])[0])
        self.assertFalse(qp.parse_app_readiness(text+'Dross/m68k: user fault at 10000\n', self.SOURCE)[0])
        self.assertFalse(qp.parse_app_readiness(text+'launcher: oscar-controls failed to start\n', self.SOURCE)[0])

    def test_catalog_apps_from_conf(self):
        self.assertEqual(qp.catalog_apps_from_conf('# c\nnotepad oscar-notepad\n\ncontrols oscar-controls\n'),
                         ['notepad', 'controls'])

    def test_verify_build_rejects_wrong_platform_source_or_missing_manifest(self):
        self.assertEqual(qp.verify_build(self.built)['platform'], 'vaio-q800')
        for mutate in (lambda b: b['image'].update(platform='q800'),
                       lambda b: b['image'].update(source='f'*40),
                       lambda b: b['image']['artifacts'].pop('vaio-q800.json')):
            built = json.loads(json.dumps(self.built))
            mutate(built)
            with self.assertRaises(qp.ProbeError):
                qp.verify_build(built)

    def test_fetch_build_checks_receipt_and_extracts_catalog(self):
        fetched = qp.fetch_build(self.built, self.root/'fetched', host_local=True)
        self.assertEqual(fetched['elf'], self.elf)
        self.assertEqual(fetched['apps'], ['notepad', 'controls'])
        self.assertEqual(fetched['manifest']['dross_source'], self.SOURCE)
        (self.build_dir/'vaio-q800.elf').write_bytes(minimal_elf()+b'x')
        with self.assertRaisesRegex(qp.ProbeError, 'does not match'):
            qp.fetch_build(self.built, self.root/'fetched2', host_local=True)

    def test_forged_manifest_source_or_size_is_rejected_before_install_stage(self):
        def rewrite(mutator):
            manifest = json.loads(json.dumps(self.manifest))
            mutator(manifest)
            data = (json.dumps(manifest)+'\n').encode()
            (self.build_dir/'vaio-q800.json').write_bytes(data)
            info = self.built['image']['artifacts']['vaio-q800.json']
            info['bytes'], info['sha256'] = len(data), sha(data)
        for label, mutate, pattern in (
            ('source', lambda m: m.update(dross_source='f'*40), 'does not name the build source'),
            ('size', lambda m: m.update(bytes=len(self.elf)+4), 'does not match its ELF receipt'),
            ('runtime', lambda m: m['runtime_source'].update(revision='b'*40), 'pinned runtime source'),
            ('disk', lambda m: m.update(q800_disk_bytes=123), 'invalid D:/dross/quadra-dross.hda size'),
            ('boot', lambda m: m.update(kernel_sha256='0'*64), 'shared q800 image'),
            ('watchdog', lambda m: m.update(watchdog='netboot-agent'), 'loader-armed watchdog'),
            ('no-wdt', lambda m: m.update(runtime_no_wdt=True), 'loader-armed watchdog'),
            ('bound', lambda m: m.update(wdt_regcc='0x84'), 'loader watchdog bound'),
            ('wdt', lambda m: m.update(wdt_sec=3781), 'loader watchdog bound'),
        ):
            with self.subTest(label=label):
                rewrite(mutate)
                agent = FakeAgent([status(), status()])
                clock = Clock()
                with self.assertRaisesRegex(qp.ProbeError, pattern):
                    qp.install(self.built, self.state, agent=agent, host_local=True,
                               sleep=clock.sleep, monotonic=clock.monotonic)
                self.assertEqual(agent.stage_calls, [])
                self.assertEqual(agent.status_calls, 0)   # refused before touching the netboot agent
        # Restore a valid manifest for the remaining tests.
        (self.build_dir/'vaio-q800.json').write_bytes((json.dumps(self.manifest)+'\n').encode())
        info = self.built['image']['artifacts']['vaio-q800.json']
        info['bytes'], info['sha256'] = len((json.dumps(self.manifest)+'\n').encode()), sha((json.dumps(self.manifest)+'\n').encode())

    def test_install_stages_only_kit_kernel_and_grubenv_via_s4_once_then_returns_to_netboot(self):
        agent = FakeAgent([status(), qp.AgentUnavailable('off'), status({'wdt_disarm_ok': '1'})])
        clock = Clock()
        record = qp.install(self.built, self.state, agent=agent, host_local=True,
                            sleep=clock.sleep, monotonic=clock.monotonic)
        self.assertEqual(len(agent.stage_calls), 1)
        elf, kwargs = agent.stage_calls[0]
        self.assertEqual(elf, self.elf)
        self.assertEqual((kwargs['once'], kwargs['next_boot'], kwargs['args'], kwargs['wdt'], kwargs['wake']),
                         (0, 'netboot', 'mode=stage1-install', '', 8))
        self.assertEqual(record['source'], self.SOURCE)
        self.assertEqual(record['sha256'], sha(self.elf))
        self.assertEqual(record['slot'], 'D:/dross/kit.kernel')
        self.assertEqual(record['once'], 0)
        self.assertTrue(record['reconciled_netboot'])
        self.assertEqual(qp.installed_record(self.state)['sha256'], sha(self.elf))
        self.assertNotIn('quadra-dross.hda', json.dumps(kwargs))
        self.assertFalse((self.build_dir/'quadra-dross.hda').exists())

    def test_run_requires_an_exact_install_and_fails_closed_after_s4_probe(self):
        with self.assertRaisesRegex(qp.ProbeError, 'nothing installed'):
            qp.run_probe(self.built, self.state, self.machine, self.out, 300,
                         agent=FakeAgent([status()]), host_local=True, camera_factory=None,
                         sleep=Clock().sleep, monotonic=Clock().monotonic)
        self.install_first()
        self.out.mkdir(parents=True)
        (self.out/'nested').mkdir()
        (self.out/'nested/ready.json').write_text('{"ready": true, "source": "'+self.SOURCE+'"}\n')
        agent = FakeAgent([status(), qp.AgentUnavailable('off'), status({'wdt_disarm_ok': '1'})])
        clock = Clock()
        result = qp.run_probe(self.built, self.state, self.machine, self.out, 300,
                              agent=agent, host_local=True, camera_factory=fake_camera,
                              sleep=clock.sleep, monotonic=clock.monotonic, return_timeout=600)
        self.assertEqual(len(agent.stage_calls), 1)
        _, kwargs = agent.stage_calls[0]
        self.assertEqual((kwargs['once'], kwargs['next_boot'], kwargs['args'], kwargs['wdt'], kwargs['wake']),
                         (2, 'netboot', 'mode=stage1-install', '02000085', 8))
        self.assertTrue(result['diagnostic_only'])
        self.assertFalse(result['ready'])            # watchdog/netboot return is never app readiness
        self.assertFalse(result['clean_end'])
        self.assertFalse(result['guest_fs_graceful'])
        self.assertTrue(result['reconciled_netboot'])
        self.assertTrue(result['watchdog_return'])
        self.assertEqual((result['wdt'], result['wdt_regcc'], result['watchdog']),
                         ('02000085', '0x85', 'loader'))
        self.assertIn('no verified guest app readiness', result['error'])
        self.assertIn('0211/F1', result['recovery_required'])
        self.assertIn('S4 cold-stop', result['recovery_required'])
        self.assertTrue((self.out/'result.json').is_file())
        self.assertTrue((self.out/'evidence.json').is_file())
        self.assertFalse((self.out/'READY.json').exists())
        self.assertFalse((self.machine/'session.json').exists())
        evidence = json.loads((self.out/'evidence.json').read_text())
        self.assertEqual(evidence['guest_transcript'], '')
        self.assertEqual(evidence['webcam']['frames'], 2)
        self.assertTrue(evidence['webcam']['started'])
        self.assertFalse((self.out/'image'/'quadra-dross.hda').exists())

    def test_installed_record_must_match_the_build(self):
        self.install_first()
        other = json.loads(json.dumps(self.built))
        other['source'] = 'd'*40
        other['image']['source'] = 'd'*40
        with self.assertRaisesRegex(qp.ProbeError, 'not the installed'):
            qp.verify_installed(other, self.state)

    def test_wait_cycle_and_reachable_time_out_exactly_at_the_boundary(self):
        clock = Clock()
        agent = FakeAgent([qp.AgentUnavailable('never leaves')])
        with self.assertRaisesRegex(qp.AgentError, 'did not return'):
            qp.wait_cycle(agent, timeout=12, sleep=clock.sleep, monotonic=clock.monotonic, poll=5)
        self.assertEqual(clock.now, 12)
        clock_never = Clock()
        with self.assertRaisesRegex(qp.AgentError, 'did not leave'):
            qp.wait_cycle(FakeAgent([status()]), timeout=12, sleep=clock_never.sleep,
                          monotonic=clock_never.monotonic, poll=5)
        self.assertEqual(clock_never.now, 12)
        clock2 = Clock()
        with self.assertRaisesRegex(qp.AgentError, 'did not answer'):
            qp.wait_reachable(agent, timeout=12, sleep=clock2.sleep, monotonic=clock2.monotonic, poll=5)
        self.assertEqual(clock2.now, 12)

    def test_run_rejects_seconds_differing_from_built_loader_watchdog(self):
        self.install_first()
        agent = FakeAgent([status()])
        clock = Clock()
        with self.assertRaisesRegex(qp.ProbeError, 'loader watchdog'):
            qp.run_probe(self.built, self.state, self.machine, self.out, 120,
                         agent=agent, host_local=True, camera_factory=None,
                         sleep=clock.sleep, monotonic=clock.monotonic)
        self.assertEqual(agent.stage_calls, [])
        self.assertEqual(agent.status_calls, 0)
        self.assertFalse((self.machine/'session.json').exists())

    def test_run_wait_failure_retains_session_and_evidence(self):
        self.install_first()
        agent = FakeAgent([status(), qp.AgentUnavailable('still running')])
        clock = Clock()
        with self.assertRaisesRegex(qp.ProbeError, 'did not return|return to netboot'):
            qp.run_probe(self.built, self.state, self.machine, self.out, 300,
                         agent=agent, host_local=True, camera_factory=None,
                         sleep=clock.sleep, monotonic=clock.monotonic, return_timeout=20)
        self.assertTrue((self.machine/'session.json').exists())
        result = json.loads((self.out/'result.json').read_text())
        self.assertFalse(result['ready'])
        self.assertFalse(result['reconciled_netboot'])
        self.assertFalse(result['clean_end'])
        self.assertIn('0211/F1', result['recovery_required'])

    def test_stop_waits_for_netboot_and_reports_not_a_graceful_stop(self):
        self.install_first()
        out = self.root/'sessions/active'
        out.mkdir(parents=True)
        session = {'out': str(out), 'source': self.SOURCE, 'started_utc': '20260101T000000Z',
                   'seconds': 30, 'run': 'vaio-q800-probe', 'diagnostic_only': True}
        session_path = self.machine/'session.json'
        qp.save_json(session_path, session)
        agent = FakeAgent([qp.AgentUnavailable('runtime'), status()])
        clock = Clock()
        result = qp.stop(session, session_path, agent=agent, sleep=clock.sleep,
                         monotonic=clock.monotonic, timeout=60)
        self.assertTrue(result['reconciled_netboot'])
        self.assertFalse(result['clean_end'])
        self.assertFalse(result['guest_fs_graceful'])
        self.assertIn('cannot gracefully stop', result['error'])
        self.assertIn('0211/F1', result['recovery_required'])
        self.assertFalse(session_path.exists())
        self.assertEqual(json.loads((out/'result.json').read_text())['clean_end'], False)

    def test_stop_timeout_retains_custody(self):
        self.install_first()
        out = self.root/'sessions/active2'
        out.mkdir(parents=True)
        session = {'out': str(out), 'source': self.SOURCE, 'seconds': 30, 'run': 'vaio-q800-probe'}
        session_path = self.machine/'session.json'
        qp.save_json(session_path, session)
        agent = FakeAgent([qp.AgentUnavailable('still runtime')])
        clock = Clock()
        with self.assertRaisesRegex(qp.ProbeError, 'cannot gracefully stop'):
            qp.stop(session, session_path, agent=agent, sleep=clock.sleep,
                    monotonic=clock.monotonic, timeout=20)
        self.assertTrue(session_path.exists())
        self.assertFalse(json.loads((out/'result.json').read_text())['reconciled_netboot'])

    def test_agent_sends_token_and_exact_stage_query(self):
        seen = {}

        class Reply:
            status = 200

            def __enter__(self):
                return self

            def __exit__(self, *_args):
                return False

            def read(self):
                return b'staged 128 bytes atomically (once=2 next=netboot args=mode=stage1-install wdt=02000085); cycling S4 wake=8s\n'

        def opener(request, timeout=None):
            seen['request'] = request
            seen['timeout'] = timeout
            return Reply()

        agent = qp.Agent(base_url='http://vaio:8099', token='secret-token', opener=opener)
        reply = agent.stage_cycle(self.elf, once=2, args=qp.STAGE_ARGS, wdt=qp.watchdog_value(300), wake=8)
        self.assertIn('staged 128 bytes', reply['reply'])
        request = seen['request']
        self.assertEqual(request.method, 'POST')
        self.assertEqual(request.data, self.elf)
        self.assertEqual(request.get_header('X-vaio-token'), 'secret-token')
        self.assertIn('/stage-cycle?', request.full_url)
        self.assertIn('once=2', request.full_url)
        self.assertIn('next=netboot', request.full_url)
        self.assertIn('args=mode%3Dstage1-install', request.full_url)
        self.assertIn('wdt=02000085', request.full_url)
        self.assertIn('wake=8', request.full_url)

    def test_agent_ignores_controller_proxies(self):
        with mock.patch.object(qp.urllib.request, 'build_opener') as build:
            agent = qp.Agent(token='')
            handler = build.call_args.args[0]
            self.assertIsInstance(handler, qp.urllib.request.ProxyHandler)
            self.assertEqual(handler.proxies, {})
            self.assertEqual(agent.opener, build.return_value.open)

    def test_macos_transport_binds_direct_link(self):
        with mock.patch.object(qp.sys, 'platform', 'darwin'), mock.patch.object(qp.subprocess, 'run') as run:
            run.return_value = qp.subprocess.CompletedProcess([], 0, b'cpuid_vendor=TransmetaCPU\n\n200', b'')
            agent = qp.Agent(token='')
            self.assertEqual(agent.status()['fields']['cpuid_vendor'], 'TransmetaCPU')
            cmd = run.call_args.args[0]
            self.assertEqual(cmd[cmd.index('--interface')+1], '192.168.77.1')
            self.assertEqual(cmd[cmd.index('--noproxy')+1], '*')
            run.return_value = qp.subprocess.CompletedProcess([], 0, b'bad\n403', b'')
            with self.assertRaises(qp.AgentError):
                agent.status()

    def test_agent_rejects_non_multiboot_payloads_before_upload(self):
        agent = qp.Agent(base_url='http://vaio:8099', token='', opener=lambda *a, **k: None)
        with self.assertRaises(ValueError):
            agent.stage_cycle(b'not an elf', once=2, args=qp.STAGE_ARGS, wdt='02000085')
        with self.assertRaises(ValueError):
            agent.stage_cycle(self.elf, once=7, args=qp.STAGE_ARGS, wdt='02000085')


    def test_ocr_state_classification_is_explicit_and_fails_closed(self):
        self.assertEqual(qp.classify_screen_text('0211: Keyboard error - Press <F1> to resume'), qp.STATE_BIOS_F1)
        self.assertEqual(qp.classify_screen_text('Keyboard error\nPress <F1> to continue'), qp.STATE_BIOS_F1)
        self.assertEqual(qp.classify_screen_text(NTLDR_MENU, selected='Dross'), qp.STATE_NTLDR_DROSS)
        self.assertEqual(qp.classify_screen_text(NTLDR_MENU+'> Dross\n'), qp.STATE_NTLDR_DROSS)
        self.assertEqual(qp.classify_screen_text(NTLDR_MENU, selected='Microsoft Windows XP Professional'),
                         qp.STATE_UNKNOWN)
        self.assertEqual(qp.classify_screen_text(NTLDR_MENU), qp.STATE_UNKNOWN)   # highlight unknown
        self.assertEqual(qp.classify_screen_text('GNU GRUB version 2.06\nPress enter to boot the selected OS'),
                         qp.STATE_GRUB)
        self.assertEqual(qp.classify_screen_text('Untitled - Notepad\nResource Monitor\nVITALS: UP 120 s FREE MEMORY 17 MB'),
                         qp.STATE_DESKTOP)
        self.assertEqual(qp.classify_screen_text('VAIO Netboot Agent READY on 192.168.77.2:8099\n'
                                                 'Net interface selected: eth0 -> 192.168.77.2/24'),
                         qp.STATE_NETBOOT)
        self.assertEqual(qp.classify_screen_text('VAIO Methoot Agent READY on 192.168.77.2:8099'), qp.STATE_NETBOOT)
        self.assertEqual(qp.classify_screen_text(''), qp.STATE_UNKNOWN)
        self.assertEqual(qp.classify_screen_text('random unreadable camera noise'), qp.STATE_UNKNOWN)
        self.assertEqual(qp.classify_ocr_text('')['state'], qp.STATE_UNKNOWN)

    def test_ocr_frame_detects_dross_highlight_and_fails_closed_on_unknown(self):
        frame = self.root/'screen.jpg'
        frame.write_bytes(b'jpg')
        lines = [('Please select the operating system to start:', 20, 10, 300, 12),
                 ('Microsoft Windows XP Professional', 30, 40, 220, 16),
                 ('Dross', 30, 70, 60, 16),
                 ('Press ENTER to choose', 20, 100, 170, 12)]
        tsv = make_tsv(lines)
        selected_gray = gray_frame(400, 200, [(30, 70, 60, 16, 220)])
        runner = ToolRunner(tsv=tsv, gray=selected_gray)
        with mock.patch.object(qp, 'tesseract_command', return_value='/fake/tesseract'), \
             mock.patch.object(qp, '_ffmpeg_command', return_value='/fake/ffmpeg'):
            result = qp.ocr_frame(frame, run=runner, timeout=1)
            self.assertTrue(result['ok'])
            self.assertEqual(result['state'], qp.STATE_NTLDR_DROSS)
            self.assertIn('Dross', result['selected_item'])
            # A menu whose highlight cannot be measured is unknown, never assumed to be Dross.
            runner.gray = gray_frame(400, 200)
            result = qp.ocr_frame(frame, run=runner, timeout=1)
            self.assertEqual(result['state'], qp.STATE_UNKNOWN)
            self.assertIn('selection unknown', result['reason'])
            runner.ffmpeg_rc = 1
            result = qp.ocr_frame(frame, run=runner, timeout=1)
            self.assertEqual(result['state'], qp.STATE_UNKNOWN)
            runner.ffmpeg_rc = 0
            runner.ocr_timeout = True
            result = qp.ocr_frame(frame, run=runner, timeout=1)
            self.assertFalse(result['ok'])
            self.assertEqual(result['state'], qp.STATE_UNKNOWN)
            self.assertIn('timed out', result['error'])
        with mock.patch.object(qp, 'tesseract_command', return_value=None):
            result = qp.ocr_frame(frame, run=runner, timeout=1)
            self.assertEqual(result['state'], qp.STATE_UNKNOWN)
            self.assertIn('tesseract not found', result['error'])

    def test_network_diagnostics_finds_interface_by_ip_and_checks_route(self):
        runner = ToolRunner(ifconfig=IFCONFIG_UP, route=ROUTE_OK)
        result = qp.network_diagnostics(run=runner, now=lambda: 1600000000.0)
        self.assertTrue(result['link_ok'])
        self.assertEqual(result['interface']['name'], 'en9')   # looked up by 192.168.77.1, not a fixed en14
        self.assertEqual(result['route']['interface'], 'en9')
        self.assertIn('en9 192.168.77.1 up', result['summary'])
        self.assertEqual(result['utc'], '2020-09-13T12:26:40Z')
        self.assertIn(['route', '-n', 'get', '192.168.77.2'], runner.calls)
        # Route changes to another interface are diagnosed by comparing the looked-up interface and route.
        runner.route = ROUTE_OK.replace('interface: en9', 'interface: en0')
        result = qp.network_diagnostics(run=runner)
        self.assertFalse(result['link_ok'])
        self.assertIn('uses en0, not en9', result['summary'])
        # Down link and an absent route both fail closed into diagnostics only.
        runner.ifconfig = IFCONFIG_UP.replace('RUNNING,', '').replace('status: active', 'status: inactive')
        runner.route = ROUTE_OK
        result = qp.network_diagnostics(run=runner)
        self.assertFalse(result['link_ok'])
        self.assertIn('is down', result['summary'])
        runner.ifconfig = IFCONFIG_UP
        runner.route_fail = True
        runner.ip_route = '192.168.77.2 dev en9 src 192.168.77.1 uid 0\n'
        result = qp.network_diagnostics(run=runner)
        self.assertTrue(result['link_ok'])
        self.assertEqual(result['route']['interface'], 'en9')
        runner.ip_route = ''
        result = qp.network_diagnostics(run=runner)
        self.assertFalse(result['link_ok'])
        self.assertTrue(result['errors'])

    def test_recovery_policy_distinguishes_controller_repair_and_never_sends_keys(self):
        ntldr = qp.recovery_policy(qp.STATE_NTLDR_DROSS, hid_available=False)
        self.assertTrue(ntldr['known_recoverable_menu'])
        self.assertFalse(ntldr['auto_send'])
        self.assertIsNone(ntldr['signal'])
        self.assertTrue(ntldr['controller_repair_required'])
        self.assertEqual(ntldr['needs'], 'controller_repair')
        self.assertFalse(ntldr['assumes_user_inaction'])
        self.assertNotIn('F1', ntldr['summary'])
        self.assertIn('not user inaction', ntldr['summary'])
        ntldr_hid = qp.recovery_policy(qp.STATE_NTLDR_DROSS, hid_available=True)
        self.assertTrue(ntldr_hid['known_recoverable_menu'])
        self.assertEqual(ntldr_hid['signal'], {'key': 'enter', 'menu': qp.STATE_NTLDR_DROSS, 'auto_send': False})
        self.assertFalse(ntldr_hid['auto_send'])
        self.assertFalse(ntldr_hid['controller_repair_required'])
        self.assertTrue(ntldr_hid['automated_control_available'])
        bios = qp.recovery_policy(qp.STATE_BIOS_F1, hid_available=False)
        self.assertIsNone(bios['signal'])
        self.assertFalse(bios['automated_control_available'])
        self.assertTrue(bios['controller_repair_required'])
        self.assertIn('do not assume the user has not already acted', bios['summary'])
        unknown = qp.recovery_policy(qp.STATE_UNKNOWN)
        self.assertTrue(unknown['fail_closed'])
        self.assertIsNone(unknown['signal'])
        self.assertEqual(unknown['needs'], 'unknown')
        for state in (qp.STATE_GRUB, qp.STATE_DESKTOP, qp.STATE_NETBOOT):
            policy = qp.recovery_policy(state)
            self.assertIsNone(policy['signal'])
            self.assertEqual(policy['needs'], 'none')
            self.assertFalse(policy['known_recoverable_menu'])
        for state in qp.KNOWN_SCREEN_STATES + (qp.STATE_UNKNOWN,):
            self.assertFalse(qp.recovery_policy(state, hid_available=True)['auto_send'])

    def test_probe_monitor_emits_only_timestamped_state_changes_and_expires_to_unknown(self):
        timeline = Timeline(start=1600000000.0)
        out = self.root/'monitor-run'
        webcam = out/'webcam'
        webcam.mkdir(parents=True)
        frame = webcam/'00001.jpg'
        frame.write_bytes(b'jpg')
        runner = ToolRunner(ifconfig=IFCONFIG_UP, route=ROUTE_OK)
        runner.tsv_queue = [
            make_tsv([('0211: Keyboard error - Press <F1> to resume', 20, 20, 300, 20)]),
            make_tsv([('0211: Keyboard error - Press <F1> to resume', 20, 20, 300, 20)]),
            make_tsv([('Please select the operating system to start:', 20, 10, 300, 12),
                      ('Microsoft Windows XP Professional', 30, 40, 220, 16),
                      ('> Dross', 30, 70, 80, 16),
                      ('Press ENTER to choose', 20, 100, 170, 12)]),
            make_tsv([('Please select the operating system to start:', 20, 10, 300, 12),
                      ('Microsoft Windows XP Professional', 30, 40, 220, 16),
                      ('> Dross', 30, 70, 80, 16),
                      ('Press ENTER to choose', 20, 100, 170, 12)]),
        ]
        monitor = qp.ProbeMonitor(out, webcam=webcam, run=runner, now=timeline.now,
                                  monotonic=timeline.monotonic, state_max_age=20)
        with mock.patch.object(qp, 'tesseract_command', return_value='/fake/tesseract'):
            os.utime(frame, (timeline.wall, timeline.wall))
            first = monitor.observe(agent_reachable=False)
            self.assertEqual(first['state'], qp.STATE_BIOS_F1)
            self.assertEqual(first['policy']['needs'], 'controller_repair')
            self.assertEqual(len(monitor.events), 1)
            self.assertEqual(monitor.events[0]['utc'], '2020-09-13T12:26:40Z')
            timeline.set_wall(1600000005.0)
            os.utime(frame, (timeline.wall, timeline.wall))
            second = monitor.observe(agent_reachable=False)
            self.assertEqual(second['state'], qp.STATE_BIOS_F1)
            self.assertEqual(len(monitor.events), 1)   # unchanged state is not re-reported
            timeline.set_wall(1600000010.0)
            os.utime(frame, (timeline.wall, timeline.wall))
            third = monitor.observe(agent_reachable=False)
            self.assertEqual(third['state'], qp.STATE_NTLDR_DROSS)
            self.assertEqual(len(monitor.events), 2)
            self.assertEqual(monitor.events[1]['utc'], '2020-09-13T12:26:50Z')
            self.assertTrue(monitor.events[1]['policy']['known_recoverable_menu'])
            self.assertFalse(monitor.events[1]['policy']['controller_repair_required'] is False)   # HID unavailable
            self.assertEqual(monitor.events[1]['elapsed_seconds'], 10.0)
            timeline.set_wall(1600000015.0)
            os.utime(frame, (timeline.wall, timeline.wall))
            monitor.observe(agent_reachable=False)
            self.assertEqual(len(monitor.events), 2)
            # A stale observation is reported unknown, never as the previous menu state.
            timeline.set_wall(1600000060.0)
            stale = monitor.snapshot()
            self.assertFalse(stale['fresh'])
            self.assertEqual(stale['state'], qp.STATE_UNKNOWN)
            self.assertEqual(stale['observed_state'], qp.STATE_NTLDR_DROSS)
            expired = monitor.observe(agent_reachable=False)
            self.assertEqual(expired['state'], qp.STATE_UNKNOWN)
            self.assertEqual(len(monitor.events), 3)
            self.assertTrue(expired['policy']['fail_closed'])
            self.assertIn('old', expired['reason'])
            # Conflicting fresh camera (BIOS) and a reachable netboot agent fail closed.
            timeline.set_wall(1600000065.0)
            os.utime(frame, (timeline.wall, timeline.wall))
            runner.tsv_queue = [make_tsv([('0211: Keyboard error - Press <F1> to resume', 20, 20, 300, 20)])]
            conflict = monitor.observe(agent_reachable=True, agent_status=status())
            self.assertEqual(conflict['state'], qp.STATE_UNKNOWN)
            self.assertIn('conflicting evidence', conflict['reason'])
            self.assertEqual(len(monitor.events), 3)   # unknown -> unknown is not a state change
        payload = json.loads((out/'monitor.json').read_text())
        self.assertEqual(len(payload['events']), 3)
        self.assertEqual(payload['current']['state'], qp.STATE_UNKNOWN)
        self.assertEqual(payload['current']['reason'], 'conflicting evidence: webcam bios_0211_f1 but netboot agent reachable')
        log_lines = (out/'monitor.log').read_text().splitlines()
        self.assertEqual(len(log_lines), 3)
        self.assertTrue(all(line.startswith('2020-09-13T12:') for line in log_lines))

    def test_run_probe_monitor_reports_current_ntldr_menu_not_stale_f1(self):
        self.install_first()
        fixed_wall = time.time()
        runner = ToolRunner(ifconfig=IFCONFIG_UP, route=ROUTE_OK,
                            tsv=make_tsv([('Please select the operating system to start:', 20, 10, 300, 12),
                                          ('Microsoft Windows XP Professional', 30, 40, 220, 16),
                                          ('> Dross', 30, 70, 80, 16),
                                          ('Press ENTER to choose', 20, 100, 170, 12)]))

        def camera(out, seconds):
            webcam = out/'webcam'
            webcam.mkdir(parents=True, exist_ok=True)
            frame = webcam/'00001.jpg'
            frame.write_bytes(b'jpg')
            os.utime(frame, (fixed_wall, fixed_wall))
            return {'process': FakeProcess(), 'log': None, 'path': str(webcam), 'error': None}

        def monitor_factory(out, webcam=None, log=None):
            return qp.ProbeMonitor(out, webcam=webcam, run=runner, now=lambda: fixed_wall,
                                   monotonic=Clock().monotonic, log=log)

        agent = FakeAgent([status(), qp.AgentUnavailable('still at menu')])
        clock = Clock()
        with mock.patch.object(qp, 'tesseract_command', return_value='/fake/tesseract'):
            with self.assertRaisesRegex(qp.ProbeError, 'Dross'):
                qp.run_probe(self.built, self.state, self.machine, self.out, 300,
                             agent=agent, host_local=True, camera_factory=camera,
                             monitor_factory=monitor_factory, sleep=clock.sleep,
                             monotonic=clock.monotonic, poll=0.5, return_timeout=1)
        result = json.loads((self.out/'result.json').read_text())
        self.assertFalse(result['ready'])
        self.assertFalse(result['clean_end'])
        self.assertFalse(result['reconciled_netboot'])
        self.assertEqual(result['observed_state'], qp.STATE_NTLDR_DROSS)
        self.assertIn('NTLDR', result['recovery_required'])
        self.assertIn('Dross', result['recovery_required'])
        self.assertNotIn('F1', result['recovery_required'])
        self.assertNotIn('0211', result['recovery_required'])
        self.assertEqual(result['monitor']['state'], qp.STATE_NTLDR_DROSS)
        self.assertEqual(len(result['monitor']['events']), 1)
        self.assertTrue((self.out/'monitor.json').is_file())
        self.assertTrue((self.out/'monitor.log').is_file())
        self.assertTrue((self.machine/'session.json').exists())

    def test_stop_with_monitor_reports_observed_state_not_static_f1(self):
        self.install_first()
        fixed_wall = time.time()
        out = self.root/'sessions/monitored-stop'
        webcam = out/'webcam'
        webcam.mkdir(parents=True)
        frame = webcam/'00001.jpg'
        frame.write_bytes(b'jpg')
        os.utime(frame, (fixed_wall, fixed_wall))
        runner = ToolRunner(ifconfig=IFCONFIG_UP, route=ROUTE_OK)
        runner.tsv_queue = [
            make_tsv([('Please select the operating system to start:', 20, 10, 300, 12),
                      ('> Dross', 30, 70, 80, 16)]),
            make_tsv([('VAIO Netboot Agent READY on 192.168.77.2:8099', 20, 20, 300, 20)]),
        ]
        session = {'out': str(out), 'source': self.SOURCE, 'started_utc': '20260101T000000Z',
                   'seconds': 30, 'run': 'vaio-q800-probe', 'diagnostic_only': True,
                   'webcam': str(webcam)}
        session_path = self.machine/'session.json'
        qp.save_json(session_path, session)
        agent = FakeAgent([qp.AgentUnavailable('menu'), status()])
        clock = Clock()

        def monitor_factory(out, webcam=None, log=None):
            return qp.ProbeMonitor(out, webcam=webcam, run=runner, now=lambda: fixed_wall,
                                   monotonic=clock.monotonic, log=log)

        with mock.patch.object(qp, 'tesseract_command', return_value='/fake/tesseract'):
            result = qp.stop(session, session_path, agent=agent, sleep=clock.sleep,
                             monotonic=clock.monotonic, poll=0.5, timeout=5,
                             monitor_factory=monitor_factory)
        self.assertTrue(result['reconciled_netboot'])
        self.assertFalse(result['clean_end'])
        self.assertFalse(result['guest_fs_graceful'])
        self.assertEqual(result['observed_state'], qp.STATE_NETBOOT)
        self.assertEqual([event['state'] for event in result['monitor']['events']],
                         [qp.STATE_NTLDR_DROSS, qp.STATE_NETBOOT])
        self.assertNotIn('F1', result['recovery_required'])
        self.assertFalse(session_path.exists())


if __name__ == '__main__':
    unittest.main()
