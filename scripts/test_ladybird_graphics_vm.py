"""The ordinary VM graphics controller uses exact captured bytes, not OCR."""
import importlib.util
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
import zlib

spec = importlib.util.spec_from_file_location('graphics_vm', Path(__file__).with_name('ladybird-graphics-vm.py'))
vm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vm)


def screenshot(report):
    payload = json.dumps(report).encode()
    packet = b'LBGP' + struct.pack('<HI', len(payload), zlib.crc32(payload)) + payload
    width, height, left, top = 600, 120, 20, 12
    body = bytearray([255] * (width * height * 3))
    def fill(x, y, w, h, color):
        for yy in range(y, y + h):
            for xx in range(x, x + w):
                body[(yy * width + xx) * 3:(yy * width + xx + 1) * 3] = color
    fill(left, top, 512, 4, vm.MARKER)
    for index, byte in enumerate(packet):
        fill(left + index % 128 * 4, top + 8 + index // 128 * 4, 4, 4, bytes([byte] * 3))
    return width, height, bytes(body)


class GraphicsVM(unittest.TestCase):
    def test_standard_source_proof_rejects_missing_mismatched_and_contradictory_inputs(self):
        for kind in ('five-vm', 'aarch64', 'x86-vm'):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as temporary:
                run = Path(temporary).resolve(); image = run/'image'; image.mkdir(); source = 'a'*40
                (run/'session.json').write_text(json.dumps(dict(kind=kind, source=source)))
                (run/'READY.json').write_text(json.dumps(dict(kind=kind, source=source)))
                (run/'vm.json').write_text(json.dumps(dict(qmp=str(run/'qmp.sock'), command=['runner', str(image)])))
                names = ('DROSS.EFI', 'esp.img') if kind == 'x86-vm' else ('kernel.Image', 'desktop.bundle')
                files = {}
                for name in names:
                    (image/name).write_bytes(name.encode()); files[name] = dict(bytes=len(name), sha256=vm.sha(name.encode()))
                (image/'manifest.json').write_text(json.dumps(dict(source_sha=source, files=files)))
                serial = run/'serial.log'; serial.write_text('init: DROSS_SOURCE_SHA='+source+'\n')
                def prove(): return vm.standard_source_proof(run, source, serial, dict(running=True))
                self.assertEqual(prove()['native_markers'], [source])
                serial.write_text('no native marker')
                with self.assertRaisesRegex(ValueError, 'native source'): prove()
                serial.write_text('DROSS_SOURCE_SHA='+source+'\nDROSS_SOURCE_SHA='+'b'*40+'\n')
                with self.assertRaisesRegex(ValueError, 'contradictory'): prove()
                serial.write_text('DROSS_SOURCE_SHA='+source+'\n')
                (image/names[0]).write_bytes(b'changed')
                with self.assertRaisesRegex(ValueError, 'artifact'): prove()
                (image/names[0]).write_bytes(names[0].encode())
                (run/'READY.json').write_text(json.dumps(dict(kind=kind, source='b'*40)))
                with self.assertRaisesRegex(ValueError, 'source differs'): prove()
                (run/'READY.json').write_text(json.dumps(dict(kind=kind, source=source)))
                with self.assertRaisesRegex(ValueError, 'not running'):
                    vm.standard_source_proof(run, source, serial, dict(running=False))
                (image/'manifest.json').unlink()
                with self.assertRaises(FileNotFoundError): prove()

    def test_optional_live_metadata_rejects_mismatch_and_malformed_data(self):
        self.assertIn('absent', vm.guest_source(b'LADYBIRD_VM_SOURCE_ABSENT\n', 'a'*40))
        self.assertIn('matching', vm.guest_source(json.dumps(dict(source_sha='a'*40)).encode(), 'a'*40))
        for raw in (b'{}', json.dumps(dict(source_sha='b'*40)).encode(), b'garbled'):
            with self.subTest(raw=raw), self.assertRaises(ValueError): vm.guest_source(raw, 'a'*40)

    def test_standard_serial_layouts_and_escape_rejection(self):
        with tempfile.TemporaryDirectory() as temporary:
            run = Path(temporary).resolve() / 'run'
            nested = run / 'image/run-123'
            nested.mkdir(parents=True)
            (run / 'runner.log').write_text('other output\nRUN_DIRECTORY=' + str(nested) + '\n')
            for kind in ('x86-vm', 'aarch64'):
                self.assertEqual(vm.serial_path(run, kind), nested / 'serial.log')
            self.assertEqual(vm.serial_path(run, 'five-vm'), run / 'serial.log')
            (run / 'runner.log').write_text('RUN_DIRECTORY=' + temporary + '\n')
            with self.assertRaisesRegex(ValueError, 'escapes'):
                vm.serial_path(run, 'x86-vm')
            (run / 'runner.log').write_text('no directory yet\n')
            with self.assertRaises(ValueError):
                vm.serial_path(run, 'aarch64')
            (run / 'serial.log').symlink_to(Path(temporary) / 'outside.log')
            with self.assertRaisesRegex(ValueError, 'escapes'):
                vm.serial_path(run, 'five-vm')

    def test_report_roundtrip_is_exact_and_damage_is_rejected(self):
        report = dict(token='a' * 32, cycle=0, phase='ready', contexts=[dict(version=1)], error=None)
        screen = screenshot(report)
        self.assertEqual(vm.decode_report(screen), report)
        width, height, data = screen
        damaged = bytearray(data)
        at = ((12 + 8 + 1) * width + 20 + 10 * 4 + 1) * 3
        damaged[at:at + 3] = b'\x00\x00\x00'
        with self.assertRaisesRegex(ValueError, 'checksum'):
            vm.decode_report((width, height, bytes(damaged)))
        damaged[at:at + 3] = b'\x01\x02\x03'
        with self.assertRaisesRegex(ValueError, 'grayscale'):
            vm.decode_report((width, height, bytes(damaged)))
        with self.assertRaises(ValueError):
            vm.decode_report((width, height, bytes([255] * len(data))))

    def test_adapter_preserves_all_graphics_checks_and_rejects_source_drift(self):
        original = vm.PAGE.read_text()
        adapted = vm.adapt_page(original, 1, 'a' * 32).decode()
        start = original.index('function emit(name) {\n')
        end = original.index('\nfunction fail(error)', start)
        self.assertEqual(adapted[adapted.index('\nfunction fail(error)'):], original[end:])
        self.assertIn('const cycle = 1;', adapted)
        self.assertIn('graphics-report-pixels', adapted)
        self.assertNotIn('fetch(reportURL', adapted)
        with self.assertRaises(ValueError):
            vm.adapt_page(original.replace('report.phase = name;', 'report.phase = name; console.log(name);'), 0, 'a' * 32)
        with self.assertRaises(ValueError):
            vm.adapt_page(original, 2, 'a' * 32)
        script = adapted.split('<script>', 1)[1].split('</script>', 1)[0]
        subprocess.run(['node', '--check'], input=script, text=True, check=True, capture_output=True)

    def test_offline_payload_commands_reconstruct_exact_bytes(self):
        with tempfile.TemporaryDirectory() as temporary:
            target = Path(temporary) / "name with ' quote.html"
            payload = vm.adapt_page(vm.PAGE.read_text(), 0, 'b' * 32)
            commands = vm.payload_commands(payload, str(target))
            subprocess.run(['/bin/sh', '-e'], input='\n'.join(commands), text=True, check=True)
            self.assertEqual(target.read_bytes(), payload)
            self.assertFalse(Path(str(target) + '.gz.b64').exists())
            self.assertLess(max(map(len, commands)), 600)

    def test_restart_changes_only_cycle_and_token_with_native_sed(self):
        before = vm.adapt_page(vm.PAGE.read_text(), 0, 'b' * 32)
        after, expression = vm.restart_page(before, 'b' * 32, 'c' * 32)
        self.assertEqual(after, vm.adapt_page(vm.PAGE.read_text(), 1, 'c' * 32))
        # GNU/BusyBox sed supports -i; use its portable stdout form on the host.
        actual = subprocess.run(['sed', expression], input=before, capture_output=True, check=True).stdout
        self.assertEqual(actual, after)
        with self.assertRaises(ValueError):
            vm.restart_page(after, 'c' * 32, 'd' * 32)

    def test_payload_pacing_does_not_change_control_key_holds(self):
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as temporary:
            control = vm.Control('unused', Path(temporary), 'five-vm')
            calls = []
            control.call = lambda command, **arguments: calls.append((command, arguments))
            with patch.object(vm.time, 'sleep'):
                control.payload_text('aB')
                control.key(['alt', 'f4'])
            self.assertEqual([args['hold-time'] for _, args in calls], [20, 20, 80])

    def test_javascript_encoder_interoperates_with_captured_pixel_decoder(self):
        adapted = vm.adapt_page(vm.PAGE.read_text(), 1, 'c' * 32).decode()
        emit = adapted[adapted.index('function emit(name) {'):adapted.index('\nfunction fail(error)')]
        # This unit test models only Canvas2D writes made by the report codec.
        # Browser/WebGL rendering acceptance still requires the real VM capture.
        program = '''const width=512,height=76,pixels=new Uint8Array(width*height*3);
const paint={fillStyle:'white',fillRect(x,y,w,h){
    const s=this.fillStyle;const rgb=s==='white'?[255,255,255]:s==='#4ce2f1'?[76,226,241]:s.match(/\\d+/g).map(Number);
    for(let yy=y;yy<y+h;yy++)for(let xx=x;xx<x+w;xx++)pixels.set(rgb,(yy*width+xx)*3);
}};
const canvas={getContext:()=>paint},document={getElementById:()=>canvas};
const result={},cycle=1,report={filterCycles:2,contexts:[{version:1,drawCalls:3,readbacks:2,lost:1,restored:1}],error:'日本語'};
''' + emit + "\nemit('contexts-restored').then(()=>process.stdout.write(Buffer.from(pixels)));"
        body = subprocess.run(['node', '-e', program], capture_output=True, check=True).stdout
        report = vm.decode_report((512, 76, body))
        self.assertEqual(report['error'], '日本語')
        self.assertEqual(report['phase'], 'contexts-restored')
        self.assertEqual(report['cycle'], 1)
        self.assertEqual(report['token'], 'c' * 32)

    def test_raw_screenshot_and_rectangle_require_complete_pixels(self):
        width, height, body = screenshot({'phase': 'ready'})
        self.assertEqual(vm.ppm(f'P6\n{width} {height}\n255\n'.encode() + body), (width, height, body))
        self.assertTrue(vm.rectangle((width, height, body), vm.MARKER, 512, 4))
        self.assertFalse(vm.rectangle((width, height, body), vm.MARKER, 511, 4))
        with self.assertRaises(ValueError):
            vm.ppm(f'P6\n{width} {height}\n255\n'.encode() + body[:-1])


if __name__ == '__main__':
    unittest.main()
