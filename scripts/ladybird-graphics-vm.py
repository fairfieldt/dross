#!/usr/bin/env python3
"""Graphics input/pixel checks on a VM already started by cargo xtask run.

This is a QMP client, never an image builder or boot/stop runner. Its page is the
native graphics fixture with only its report transport adapted to visible pixels.
"""
import argparse
import base64
import gzip
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import shlex
import socket
import struct
import subprocess
import time
import uuid
import zlib

ROOT = Path(__file__).resolve().parents[1]
PAGE = ROOT / 'dross/desktop/ladybird/vm/src/graphics.html'
NATIVE_EVIDENCE = ROOT / 'dross/desktop/ladybird/vm/graphics-controller.py'
MARKER = bytes.fromhex('4ce2f1')
WIDTH, CELL, LIMIT = 512, 4, 2048
PHASES = [('ready', '234657', ('2277bb', 'bb7733'), (128, 96)),
          ('canvas-resized', '2b5866', ('35a66d', '8655bb'), (192, 112)),
          ('window-resized', '3a6677', ('55aa33', 'aa3366'), (192, 112)),
          ('contexts-restored', '3c7b62', ('2b8cc4', 'c48c2b'), (192, 112))]
PUNCTUATION = {' ': ['spc'], '\n': ['ret'], '-': ['minus'], '_': ['shift', 'minus'],
    '=': ['equal'], '+': ['shift', 'equal'], '/': ['slash'], '?': ['shift', 'slash'],
    '.': ['dot'], '>': ['shift', 'dot'], ',': ['comma'], '<': ['shift', 'comma'],
    ';': ['semicolon'], ':': ['shift', 'semicolon'], "'": ['apostrophe'], '"': ['shift', 'apostrophe'],
    '[': ['bracket_left'], ']': ['bracket_right'], '\\': ['backslash'], '|': ['shift', 'backslash'],
    '!': ['shift', '1'], '$': ['shift', '4'], '%': ['shift', '5'], '&': ['shift', '7'],
    '*': ['shift', '8'], '(': ['shift', '9'], ')': ['shift', '0']}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def save(path, value):
    path.write_text(json.dumps(value, indent=2) + '\n')


def serial_path(run, kind):
    run = run.resolve()
    if kind == 'five-vm':
        path = (run / 'serial.log').resolve()
        if path.parent != run:
            raise ValueError('Five serial log escapes its standard run')
        return path
    found = re.findall(r'RUN_DIRECTORY=(\S+)', (run / 'runner.log').read_text(errors='replace'))
    if not found:
        raise ValueError('standard runner did not report its serial directory')
    path = (Path(found[-1]) / 'serial.log').resolve()
    image = (run / 'image').resolve()
    if not image.is_relative_to(run) or not path.is_relative_to(image):
        raise ValueError('standard runner serial log escapes run/image')
    return path


def standard_source_proof(run, source, serial, qmp_status):
    """Attest the ordinary VM's actual boot files and native source marker.

    Standard desktop images do not all package /etc/dross-build.json. Their
    runner already authenticates these boot files; retain an independent check
    before any page transfer instead of guessing a guest metadata path.
    """
    run = run.resolve()
    config = json.loads((run / 'session.json').read_text())
    ready = json.loads((run / 'READY.json').read_text())
    vm = json.loads((run / 'vm.json').read_text())
    kind = config.get('kind')
    if kind not in ('five-vm', 'aarch64', 'x86-vm') or ready.get('kind') != kind:
        raise ValueError('standard VM identity differs')
    if config.get('source') != source or ready.get('source') != source:
        raise ValueError('standard VM source differs')
    if Path(vm['qmp']).resolve() != run / 'qmp.sock' or not qmp_status.get('running'):
        raise ValueError('standard VM is not running at its recorded QMP socket')
    image = (run / 'image').resolve()
    if not image.is_relative_to(run) or str(run / 'image') not in vm.get('command', []):
        raise ValueError('standard VM command does not use its confined image')
    manifest_path = image / 'manifest.json'
    manifest_bytes = manifest_path.read_bytes()
    manifest = json.loads(manifest_bytes)
    if manifest.get('source_sha') != source:
        raise ValueError('image manifest source differs')
    names = ('DROSS.EFI', 'esp.img') if kind == 'x86-vm' else ('kernel.Image', 'desktop.bundle')
    files = []
    for name in names:
        path = (image / name).resolve()
        if path.parent != image:
            raise ValueError('boot artifact escapes standard image')
        expected = manifest['files'][name]
        with path.open('rb') as stream:
            actual = hashlib.file_digest(stream, 'sha256').hexdigest()
        if path.stat().st_size != expected['bytes'] or actual != expected['sha256']:
            raise ValueError('boot artifact hash/size differs: ' + name)
        files.append(dict(path=str(path), bytes=expected['bytes'], sha256=actual))
    native = serial.read_bytes()
    markers = set(re.findall(rb'DROSS_SOURCE_SHA=([0-9a-f]{40})(?![0-9a-f])', native))
    if markers != {source.encode()}:
        raise ValueError('missing or contradictory native source marker')
    return dict(method='standard-session-ready-qmp-boot-hashes-native-uart', source=source,
                manifest=dict(path=str(manifest_path), sha256=sha(manifest_bytes)), files=files,
                serial_prefix=dict(path=str(serial), bytes=len(native), sha256=sha(native)),
                native_markers=[x.decode() for x in sorted(markers)], guest_metadata=[])


def guest_source(data, source):
    if data == b'LADYBIRD_VM_SOURCE_ABSENT\n':
        return 'absent; standard boot proof required'
    parsed = json.loads(data)
    if not isinstance(parsed, dict) or parsed.get('source_sha') != source:
        raise ValueError('live guest source differs')
    return 'matching live /etc/dross-build.json'


def adapt_page(original, cycle, token):
    """Only replace the ordinary HTTP reporter; all graphics assertions stay intact."""
    if not re.fullmatch(r'[0-9a-f]{32}', token) or cycle not in (0, 1):
        raise ValueError('invalid fixture identity')
    start = original.index('function emit(name) {\n')
    end = original.index('\nfunction fail(error)', start)
    old = original[start:end]
    if sha(old.encode()) != '133afb9c342c2816eff6543c48b6914248e5a02e55f22a0bbdcafb187038c455' or original.count('__GRAPHICS_CYCLE__') != 1:
        raise ValueError('graphics report source changed; review the adapter')
    transport = '''function emit(name) {
    report.phase=name;
    result.textContent=JSON.stringify(report);
    const compact={token:__TOKEN__,cycle,phase:name,error:report.error?String(report.error).slice(0,700):null,
        filterCycles:report.filterCycles,contexts:report.contexts.map(({version,drawCalls,readbacks,lost,restored})=>
            ({version,drawCalls,readbacks,lost,restored}))};
    const bytes=new TextEncoder().encode(JSON.stringify(compact));
    if(bytes.length>2048)throw new Error('graphics report too large');
    let crc=0xffffffff;
    for(const byte of bytes){crc^=byte;for(let bit=0;bit<8;bit++)crc=(crc>>>1)^((crc&1)?0xedb88320:0);}
    const packet=new Uint8Array(bytes.length+10),view=new DataView(packet.buffer);
    packet.set([76,66,71,80]);view.setUint16(4,bytes.length,true);view.setUint32(6,(crc^0xffffffff)>>>0,true);packet.set(bytes,10);
    let canvas=document.getElementById('graphics-report-pixels');
    if(!canvas){canvas=document.createElement('canvas');canvas.id='graphics-report-pixels';canvas.width=512;canvas.height=76;
        canvas.style.cssText='position:absolute;left:36px;top:300px;width:512px;height:76px;image-rendering:pixelated';document.body.append(canvas);}
    const paint=canvas.getContext('2d');paint.fillStyle='white';paint.fillRect(0,0,512,76);
    paint.fillStyle='#4ce2f1';paint.fillRect(0,0,512,4);
    packet.forEach((byte,i)=>{paint.fillStyle='rgb('+byte+','+byte+','+byte+')';paint.fillRect((i%128)*4,8+Math.floor(i/128)*4,4,4);});
    return Promise.resolve();
}'''.replace('__TOKEN__', json.dumps(token))
    adapted = original[:start] + transport + original[end:]
    return adapted.replace('__GRAPHICS_REPORT_URL__', '').replace('__GRAPHICS_CYCLE__', str(cycle)).encode()


def ppm(data):
    header = re.match(rb'P6\s+(\d+)\s+(\d+)\s+255\s', data)
    if not header:
        raise ValueError('expected raw RGB8 QMP screenshot')
    width, height = map(int, header.groups())
    body = data[header.end():]
    if len(body) != width * height * 3:
        raise ValueError('truncated screenshot')
    return width, height, body


def region(screen, color):
    width, height, body = screen
    color = bytes.fromhex(color) if isinstance(color, str) else color
    count, left, top, right, bottom = 0, width, height, -1, -1
    for at in range(0, len(body), 3):
        if body[at:at + 3] == color:
            x, y = at // 3 % width, at // 3 // width
            count += 1
            left, top, right, bottom = min(left, x), min(top, y), max(right, x), max(bottom, y)
    return dict(count=count, left=left, top=top, right=right, bottom=bottom)


def decode_report(screen):
    width, height, body = screen
    marker = region(screen, MARKER)
    if marker['count'] != WIDTH * CELL or marker['right'] - marker['left'] + 1 != WIDTH or marker['bottom'] - marker['top'] != 3:
        raise ValueError('report marker missing or partially painted')
    left, top = marker['left'], marker['top']
    def byte(index):
        x, y = left + index % 128 * CELL + 1, top + 8 + index // 128 * CELL + 1
        if x >= width or y >= height:
            raise ValueError('report is clipped')
        value = body[(y * width + x) * 3:(y * width + x) * 3 + 3]
        if len(value) != 3 or value[0] != value[1] or value[1] != value[2]:
            raise ValueError('report cell is not exact grayscale')
        return value[0]
    header = bytes(byte(i) for i in range(10))
    if header[:4] != b'LBGP':
        raise ValueError('report signature differs')
    length, expected = struct.unpack_from('<HI', header, 4)
    if not 0 < length <= LIMIT:
        raise ValueError('report length invalid')
    payload = bytes(byte(i + 10) for i in range(length))
    if zlib.crc32(payload) != expected:
        raise ValueError('report checksum differs')
    return json.loads(payload)


class Control:
    def __init__(self, qmp, out, kind):
        self.qmp, self.out, self.kind, self.sequence = qmp, out, kind, 0

    def call(self, execute, **arguments):
        with socket.socket(socket.AF_UNIX) as stream:
            stream.settimeout(30)
            stream.connect(self.qmp)
            reader = stream.makefile('rb')
            if 'QMP' not in json.loads(reader.readline()):
                raise RuntimeError('missing QMP greeting')
            for command in [{'execute': 'qmp_capabilities'}, {'execute': execute, 'arguments': arguments}]:
                stream.sendall(json.dumps(command).encode() + b'\n')
                while True:
                    reply = json.loads(reader.readline())
                    if 'return' in reply or 'error' in reply:
                        break
                if 'error' in reply:
                    raise RuntimeError(reply['error'])
        with (self.out / 'input.jsonl').open('a') as log:
            log.write(json.dumps(dict(time=time.time(), execute=execute, arguments=arguments, reply=reply)) + '\n')
        return reply['return']

    def key(self, names):
        self.call('send-key', keys=[{'type': 'qcode', 'data': name} for name in names], **{'hold-time': 80})
        time.sleep(.35)

    def text(self, text):
        self._text(text, payload=False)

    def payload_text(self, text):
        # Candidate bulk-transfer pacing. Only a successful native SHA gate
        # qualifies it; ordinary control input retains the proven 80 ms hold.
        self._text(text, payload=True)

    def _text(self, text, payload):
        keys = []
        for char in text:
            if char.isascii() and (char.islower() or char.isdigit()):
                keys.append([char])
            elif char.isascii() and char.isupper():
                keys.append(['shift', char.lower()])
            else:
                keys.append(PUNCTUATION[char])
        deadline = time.monotonic() + max(30, len(keys) * (.15 if payload else .6))
        for names in keys:
            if time.monotonic() >= deadline:
                raise TimeoutError('bounded keyboard transfer did not complete')
            if payload:
                self.call('send-key', keys=[{'type': 'qcode', 'data': name} for name in names], **{'hold-time': 20})
                time.sleep(.06)
            else:
                self.key(names)

    def shot(self, name):
        path = self.out / f'{self.sequence:04d}-{name}.ppm'
        self.sequence += 1
        self.call('screendump', filename=str(path.resolve()))
        return path, ppm(path.read_bytes())

    def move(self, x, y, width, height):
        def motion(kind, dx, dy):
            self.call('input-send-event', events=[{'type': kind, 'data': {'axis': 'x', 'value': dx}},
                                                  {'type': kind, 'data': {'axis': 'y', 'value': dy}}])
        if self.kind == 'aarch64':
            motion('abs', round(x * 32767 / (width - 1)), round(y * 32767 / (height - 1)))
        else:
            # Pace every USB report; burst homing loses motion under RV TCG.
            for _ in range((max(width, height) + 95) // 96 + 2):
                motion('rel', -96, -96)
                time.sleep(.35)
            time.sleep(1)
            while x or y:
                dx, dy = min(x, 96), min(y, 96)
                motion('rel', dx, dy)
                x -= dx
                y -= dy
                time.sleep(.35)
        time.sleep(.35)

    def button(self, down):
        self.call('input-send-event', events=[{'type': 'btn', 'data': {'down': down, 'button': 'left'}}])
        time.sleep(.2)


def payload_commands(page, destination):
    encoded = base64.b64encode(gzip.compress(page, mtime=0)).decode()
    temporary = destination + '.gz.b64'
    commands = [': > ' + shlex.quote(temporary)]
    commands += ["printf '%s' " + shlex.quote(encoded[at:at + 400]) + ' >> ' + shlex.quote(temporary)
                 for at in range(0, len(encoded), 400)]
    commands += ['base64 -d < ' + shlex.quote(temporary) + ' | gzip -dc > ' + shlex.quote(destination),
                 'rm ' + shlex.quote(temporary)]
    return commands


def restart_page(page, old_token, new_token):
    if not all(re.fullmatch('[0-9a-f]{32}', token) for token in (old_token, new_token)):
        raise ValueError('invalid restart identity')
    if page.count(old_token.encode()) != 1 or page.count(b'const cycle = 0;') != 1:
        raise ValueError('restart source changed')
    updated = page.replace(old_token.encode(), new_token.encode()).replace(b'const cycle = 0;', b'const cycle = 1;')
    expression = f's/const cycle = 0;/const cycle = 1;/;s/{old_token}/{new_token}/'
    return updated, expression


def rectangle(screen, color, width, height):
    found = region(screen, color)
    return found['count'] == width * height and found['right'] - found['left'] + 1 == width and found['bottom'] - found['top'] + 1 == height


def wait_phase(control, token, cycle, phase):
    name, background, colors, size = phase
    deadline = time.monotonic() + 90
    last_error = None
    while time.monotonic() < deadline:
        path, screen = control.shot(f'cycle-{cycle}-{name}')
        try:
            report = decode_report(screen)
            if report.get('token') != token or report.get('cycle') != cycle:
                raise ValueError('different page identity')
            if report.get('error'):
                raise RuntimeError('graphics page failed: ' + report['error'])
            if report.get('phase') != name:
                raise ValueError('waiting for ' + name)
            contexts = report.get('contexts', [])
            if [item.get('version') for item in contexts] != [1, 2] or not all(
                    item.get('drawCalls', 0) > 0 and item.get('readbacks', 0) > 0 for item in contexts):
                raise RuntimeError('incomplete WebGL assertions')
            restored = name == 'contexts-restored'
            if report.get('filterCycles') != 1 + int(restored) or not all(
                    item.get('lost') == int(restored) and item.get('restored') == int(restored) for item in contexts):
                raise RuntimeError('incomplete context/filter lifecycle assertions')
            expected = [(*size, color) for color in colors]
            expected += [(48, 48, color) for color in (('e7ad37', '547fe3') if restored else ('2dc7a8', 'dd579b'))]
            if not all(rectangle(screen, color, width, height) for width, height, color in expected):
                raise ValueError('waiting for exact composited WebGL/filter rectangles')
            if restored and any(region(screen, color)['count'] for color in ('2dc7a8', 'dd579b')):
                raise ValueError('old filter pixels remain')
            page = region(screen, background)
            if page['count'] < 100_000:
                raise ValueError('phase background not fully painted')
            return dict(path=str(path), sha256=sha(path.read_bytes()), report=report, page=page,
                        width=screen[0], height=screen[1])
        except ValueError as error:
            last_error = str(error)
        time.sleep(.5)
    raise TimeoutError(f'{name}: {last_error}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--run', type=Path, required=True, help='Existing host-side standard VM run directory')
    parser.add_argument('--source', required=True)
    parser.add_argument('--page', type=Path, default=PAGE)
    parser.add_argument('--native-evidence', type=Path, default=NATIVE_EVIDENCE,
                        help='graphics-controller.py from the same source, for independent remote deployment')
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    run, out = args.run.resolve(), args.out.resolve()
    config = json.loads((run / 'session.json').read_text())
    ready = json.loads((run / 'READY.json').read_text())
    vm = json.loads((run / 'vm.json').read_text())
    if config.get('source') != args.source or ready.get('source') != args.source or config.get('kind') != ready.get('kind'):
        parser.error('standard session and READY must match the requested source')
    if config.get('kind') not in ('x86-vm', 'aarch64', 'five-vm') or Path(vm['qmp']).resolve() != run / 'qmp.sock':
        parser.error('not a supported standard live VM')
    if not re.fullmatch('[0-9a-f]{40}', args.source):
        parser.error('use the full source SHA')
    out.mkdir(parents=True, exist_ok=False)
    template = args.page.read_text()
    for name in ('session.json', 'READY.json'):
        (out / name).write_bytes((run / name).read_bytes())
    control = Control(vm['qmp'], out, config['kind'])
    serial = serial_path(run, config['kind'])
    source_proof = standard_source_proof(run, args.source, serial, control.call('query-status'))
    (out / 'image-manifest.json').write_bytes(Path(source_proof['manifest']['path']).read_bytes())
    (out / 'source-serial.log').write_bytes(serial.read_bytes()[:source_proof['serial_prefix']['bytes']])
    source_proof['manifest']['retained_path'] = str(out / 'image-manifest.json')
    source_proof['serial_prefix']['retained_path'] = str(out / 'source-serial.log')
    save(out / 'source-attestation.json', source_proof)
    ssh = None
    if vm.get('ssh_port'):
        ssh = ['ssh', '-F', '/dev/null', '-i', str(run / 'ssh-client'), '-p', str(vm['ssh_port']),
               '-oBatchMode=yes', '-oIdentitiesOnly=yes', '-oIdentityAgent=none', '-oConnectTimeout=10',
               '-oStrictHostKeyChecking=accept-new', '-oUserKnownHostsFile=' + str(out / 'known_hosts'), 'root@127.0.0.1']
    commands = []
    def remote(command, name, data=None, payload=False):
        commands.append(command)
        if ssh:
            reply = subprocess.run([*ssh, command], input=data, capture_output=True, timeout=90)
            (out / name).write_bytes(reply.stdout + reply.stderr)
            if reply.returncode:
                raise RuntimeError(f'guest command failed: {name}, {reply.returncode}')
            return reply.stdout
        if data is not None:
            raise ValueError('offline commands use bounded terminal input')
        (control.payload_text if payload else control.text)(command + '\n')
        return b''
    spec = importlib.util.spec_from_file_location('graphics_native_evidence', args.native_evidence)
    evidence = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(evidence)
    records, staging, error = [], [], None
    token = uuid.uuid4().hex
    page = adapt_page(template, 0, token)
    filename = 'ladybird-graphics-' + token + '.html'
    destination, url = '/disk/home/' + filename, 'file:///' + filename
    try:
        for cycle in range(2):
            staged_at = time.monotonic()
            if ssh:
                live = remote('if test -e /etc/dross-build.json; then cat /etc/dross-build.json; '
                              "else printf 'LADYBIRD_VM_SOURCE_ABSENT\\n'; fi", f'live-source-{cycle}.log')
                source_proof['guest_metadata'].append(dict(cycle=cycle, result=guest_source(live, args.source)))
                save(out / 'source-attestation.json', source_proof)
            if cycle == 1:
                next_token = uuid.uuid4().hex
                page, expression = restart_page(page, token, next_token)
                token = next_token
                remote('sed -i ' + shlex.quote(expression) + ' ' + shlex.quote(destination), 'restart-page.log')
            elif ssh:
                remote('cat > ' + shlex.quote(destination), 'stage-0.log', page)
            else:
                for index, command in enumerate(payload_commands(page, destination)):
                    remote(command, f'stage-{cycle}-{index}.log', payload=True)
            stage = dict(cycle=cycle, strategy='sed' if cycle else ('ssh' if ssh else 'candidate-fast-keys'),
                         staged_sha256=sha(page), transfer_seconds=time.monotonic() - staged_at,
                         native_sha_gate_verified=False)
            staging.append(stage)
            before = serial.stat().st_size
            # file:/// is relative to the launcher's /disk/home grant, not the
            # Unix root. The browser receives only this selected File endpoint.
            checked_open = (f'test "$(sha256sum {shlex.quote(destination)} | cut -d " " -f 1)" = {sha(page)}'
                            ' && open ladybird ' + shlex.quote(url))
            remote(checked_open, f'open-{cycle}.log')
            try:
                first_phase = wait_phase(control, token, cycle, PHASES[0])
            except TimeoutError:
                # Do not reclassify an engine failure as a transfer failure.
                # Only an unverified first fast transfer with no browser launch
                # may retry at the original pace; keep both attempts as evidence.
                delta = serial.read_bytes()[before:].decode(errors='replace')
                if cycle or ssh or 'launcher: started oscar-ladybird' in delta:
                    raise
                stage['unverified_fast_transfer'] = True
                control.key(['ctrl', 'c'])
                control.key(['ctrl', 'u'])
                slow_at = time.monotonic()
                for index, command in enumerate(payload_commands(page, destination)):
                    remote(command, f'stage-slow-{index}.log')
                stage['slow_recovery_seconds'] = time.monotonic() - slow_at
                remote(checked_open, 'open-slow-recovery.log')
                first_phase = wait_phase(control, token, cycle, PHASES[0])
            stage['native_sha_gate_verified'] = True
            phases = [first_phase]
            def advance():
                _, screen = control.shot(f'continue-{cycle}')
                button = region(screen, '7e536b')
                if button['count'] < 5000:
                    raise RuntimeError('Continue button missing')
                control.move((button['left'] + button['right']) // 2, (button['top'] + button['bottom']) // 2, screen[0], screen[1])
                control.button(True)
                control.button(False)
            advance()
            phases.append(wait_phase(control, token, cycle, PHASES[1]))
            first = phases[0]
            right, bottom = first['page']['right'] + 3, first['page']['bottom'] + 3
            control.move(right, bottom, first['width'], first['height'])
            control.button(True)
            # Relative movement while dragging must not re-home the pressed pointer.
            if config['kind'] == 'aarch64':
                control.move(right - 96, bottom - 48, first['width'], first['height'])
            else:
                control.call('input-send-event', events=[{'type': 'rel', 'data': {'axis': 'x', 'value': -96}},
                                                          {'type': 'rel', 'data': {'axis': 'y', 'value': -48}}])
                time.sleep(.5)
            control.button(False)
            phases.append(wait_phase(control, token, cycle, PHASES[2]))
            resized = phases[-1]['page']
            if resized['right'] > first['page']['right'] - 50 or resized['bottom'] > first['page']['bottom'] - 20:
                raise RuntimeError('actual browser window did not resize')
            advance()
            phases.append(wait_phase(control, token, cycle, PHASES[3]))
            control.key(['alt', 'f4'])
            until = time.monotonic() + 60
            native = None
            while time.monotonic() < until:
                delta = serial.read_bytes()[before:].decode(errors='replace')
                native = evidence.native_evidence(delta, False)
                if native['valid']:
                    break
                time.sleep(.5)
            (out / f'native-{cycle}.log').write_text(delta)
            if not native['valid']:
                raise RuntimeError('native software backend/presentation/checked retirement failed')
            path, screen = control.shot(f'closed-{cycle}')
            if any(region(screen, item[1])['count'] > 100 for item in PHASES):
                raise RuntimeError('browser page remains visible after close')
            if cycle == 1:
                remote('rm ' + shlex.quote(destination), 'cleanup.log')
            records.append(dict(cycle=cycle, token=token, url=url, staged_sha256=sha(page), phases=phases,
                                native=native, closed=dict(path=str(path), sha256=sha(path.read_bytes()))))
    except BaseException as failure:
        error = repr(failure)
        raise
    finally:
        save(out / 'result.json', dict(source=args.source, kind=config['kind'], passed=error is None and len(records) == 2,
            error=error, fixture_sha256=sha(template.encode()), controller_sha256=sha(Path(__file__).read_bytes()),
            native_evidence_sha256=sha(args.native_evidence.read_bytes()), serial_path=str(serial),
            source_attestation=source_proof,
            commands=commands, staging=staging, records=records,
            lifecycle='Attached to an existing standard VM. Caller must finish with cargo xtask stop.',
            evidence=[dict(path=str(path), sha256=sha(path.read_bytes())) for path in sorted(out.iterdir()) if path.is_file()]))


if __name__ == '__main__':
    main()

