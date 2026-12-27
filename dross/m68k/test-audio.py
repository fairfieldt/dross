#!/usr/bin/env python3
"""Verify the QEMU Quadra 800 Apple Sound Chip audio path from a real WAV capture.

Build a test image first (the calibration client is test-only):

    cargo xtask image q800 --out /tmp/dross-q800-audio -- --audio-test
    python3 m68k/test-audio.py /tmp/dross-q800-audio

The image boots QEMU with its built-in ASC/EASC (machine `audiodev=snd`) and a WAV audio backend. The
launcher starts `q800-audio-check`, a native app with `audio` reach that writes a 1 kHz stereo calibration
tone through the shared `audiod` playback client and the broker's `audio-view`. Mid-stream the script uses
the owner-only serial B hostlink to restart `q800-audio` through init; the client must reconnect and keep
playing. The captured WAV must contain 1 kHz audio before and after that restart. This is playback only:
the ASC has no capture path.
"""
import argparse
from contextlib import ExitStack
import io
import json
import math
import os
from pathlib import Path
import select
import socket
import struct
import subprocess
import sys
import tempfile
import time
import wave

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'desktop/tools'))
sys.path.insert(0, str(ROOT / 'tools'))
from ship import Q800Host  # noqa: E402
from vm_session import finalize_q800_wave, q800_boot_command, q800_disk, q800_storage_finished, Q800_OFF


def qmp(path, command, **arguments):
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(10)
        s.connect(str(path))
        reader = s.makefile('rb')
        reader.readline()
        for message in [{'execute': 'qmp_capabilities'}, {'execute': command, 'arguments': arguments}]:
            s.sendall(json.dumps(message).encode() + b'\n')
            while True:
                reply = json.loads(reader.readline())
                if 'return' in reply or 'error' in reply:
                    break
        return reply


class Transcript:
    def __init__(self, process):
        self.process = process
        self.data = bytearray()
        self.at = 0

    def text(self):
        return self.data.decode(errors='replace').replace('\r\n', '\n')

    def wait(self, needles, timeout):
        if isinstance(needles, str):
            needles = [needles]
        deadline = time.monotonic() + timeout
        while True:
            text = self.text()
            missing = [needle for needle in needles if needle not in text[self.at:]]
            if not missing:
                self.at = max(text.index(needle, self.at) + len(needle) for needle in needles)
                return text
            left = deadline - time.monotonic()
            if left <= 0:
                raise RuntimeError(f'timed out waiting for {missing!r}; serial tail:\n{text[-4000:]}')
            if not select.select([self.process.stdout], [], [], min(left, 1.0))[0]:
                if self.process.poll() is not None:
                    raise RuntimeError(f'QEMU exited ({self.process.returncode}) waiting for {missing!r}; tail:\n{text[-4000:]}')
                continue
            part = os.read(self.process.stdout.fileno(), 65536)
            if not part:
                raise RuntimeError(f'QEMU closed serial waiting for {missing!r}; tail:\n{text[-4000:]}')
            self.data += part


def tone_pitch(samples, rate):
    """Crossing-based frequency estimate of one non-silent window (Hz)."""
    first = samples[0][0]
    last = samples[-1][0]
    crossings = 0
    previous = first
    for left, _ in samples[1:]:
        if (previous < 0) != (left < 0):
            crossings += 1
        previous = left
    return crossings * rate / (2.0 * len(samples))


def analyze(path, restart_wall, start_wall):
    # QEMU's WAV backend writes the 44-byte header when the ASC opens its voice but leaves the RIFF/data
    # length fields zero when QEMU exits through QMP. The PCM data follows the header to end of file; fill
    # in the two lengths before handing it to Python's wave reader.
    raw = from_path = path.read_bytes()
    if from_path[:4] != b'RIFF' or from_path[8:12] != b'WAVE':
        raise RuntimeError('capture has no RIFF/WAVE header')
    at = 12
    while at + 8 <= len(raw):
        tag, size = raw[at:at + 4], struct.unpack_from('<I', raw, at + 4)[0]
        body = at + 8
        if tag == b'data':
            length = min(size, len(raw) - body) if size else len(raw) - body
            raw = (raw[:4] + struct.pack('<I', len(raw) - 8) + raw[8:at + 4]
                   + struct.pack('<I', length) + raw[body:body + length])
            break
        at = body + size + (size & 1)
    with wave.open(io.BytesIO(raw), 'rb') as w:
        channels, width, rate, count = w.getnchannels(), w.getsampwidth(), w.getframerate(), w.getnframes()
        raw = w.readframes(count)
    if channels != 2 or width != 2:
        raise RuntimeError(f'WAV is {channels}ch {width * 8}-bit, expected stereo 16-bit')
    values = struct.unpack(f'<{count * 2}h', raw)
    frames = [(values[i], values[i + 1]) for i in range(0, len(values), 2)]
    if not frames:
        raise RuntimeError('WAV capture is empty')
    window = max(1, rate // 20)  # 50 ms
    measured = []
    for start in range(0, len(frames), window):
        block = frames[start:start + window]
        if len(block) < window:
            break
        rms = math.sqrt(sum(l * l + r * r for l, r in block) / (2 * len(block)))
        measured.append((start, rms, block))
    level = max((rms for _, rms, _ in measured), default=0.0)
    if level < 120:
        raise RuntimeError(f'WAV has no tone energy (peak window RMS {level:.1f})')
    # Edges of the tone (before it starts, across the restart gap, at its end) have lower RMS and
    # partial-cycle crossing counts; measure pitch on full-level windows only.
    active = []
    for start, rms, block in measured:
        if rms >= level * 0.95:
            active.append((start, rms, tone_pitch(block, rate)))
    total = sum(window for _ in active) / rate
    if len(active) < 10 or total < 1.0:
        raise RuntimeError(f'WAV has too little audio: {len(active)} active 50 ms windows ({total:.2f} s)')
    bad = [p for _, _, p in active if abs(p - 1000) > 60]
    if bad:
        raise RuntimeError(f'WAV tone is not 1 kHz: pitches {bad[:5]}')
    restart_at = int(max(0.0, restart_wall - start_wall) * rate)
    margin = int(0.35 * rate)
    before = [x for x in active if x[0] + window <= restart_at - margin]
    after = [x for x in active if x[0] >= restart_at + margin]
    if not before or not after:
        raise RuntimeError(
            f'WAV has no tone on both sides of the restart: before={len(before)} after={len(after)} '
            f'(restart sample {restart_at}, active samples {len(active) * window}, total {len(frames)})')
    return {
        'rate': rate, 'seconds': round(len(frames) / rate, 3), 'active_seconds': round(total, 3),
        'windows': len(active), 'restart_sample': restart_at,
        'pitch_hz': round(sum(p for _, _, p in active) / len(active), 1),
        'before': len(before), 'after': len(after),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image', type=Path, help='q800 image built with -- --audio-test')
    parser.add_argument('--keep', type=Path, help='copy the captured WAV and serial log here')
    parser.add_argument('--timeout', type=float, default=120)
    args = parser.parse_args()
    image = args.image.resolve()
    for name in ('kernel.elf', 'boot.bundle'):
        if not (image / name).is_file():
            parser.error(f'{image} has no {name}; build the image first')
    if b'q800-audio-check' not in (image / 'apps.conf').read_bytes():
        parser.error('image lacks the q800-audio-check test app; build with -- --audio-test')

    with ExitStack() as stack:
        run = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix='q8audio-', dir='/tmp')))
        wav = run / 'audio.wav'
        qmp_sock, host_sock = run / 'qmp.sock', run / 'host.sock'
        disk = None
        if 'fs-shutdown q800-fs' in (image/'init.conf').read_text().splitlines():
            disk, lock = q800_disk(run/'storage')
            stack.enter_context(lock)
        command = q800_boot_command(image, 'stdio', desktop=True, serial_b='chardev:hostlink',
                                    disk=disk, audio=wav)
        command += [
            '-chardev', f'socket,id=hostlink,path={host_sock},server=on,wait=off',
            '-qmp', f'unix:{qmp_sock},server=on,wait=off',
        ]
        start_wall = time.monotonic()
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        transcript = Transcript(process)
        try:
            transcript.wait(['q800-audio: EASC version 0xb0', 'run 1 ready'], args.timeout)
            transcript.wait('q800-audio-check: streaming', args.timeout)
            host = None
            for _ in range(100):
                try:
                    host = Q800Host(host_sock); break
                except (OSError, Exception):
                    time.sleep(0.1)
            if host is None:
                raise RuntimeError('serial B hostlink did not answer')
            restart_wall = time.monotonic()
            host.restart('q800-audio')
            host.close()
            transcript.wait(['q800-audio: stopped (run 1)', 'run 2 ready'], args.timeout)
            transcript.wait('q800-audio-check: done', args.timeout)
            transcript.wait(' failed', args.timeout)
            text = transcript.text()
            import re
            matches = re.findall(r'q800-audio-check: done (\d+) frames, (\d+) dropped, (\d+) full, (\d+) gaps, (\d+) failed', text)
            if not matches:
                raise RuntimeError(f'no complete calibration result line in serial log:\\n{text[-2000:]}')
            queued, dropped, full, gaps, failed = (int(value) for value in matches[-1])
            print(f'q800-audio-check: done {queued} frames, {dropped} dropped, {full} full, {gaps} gaps, {failed} failed')
            if failed != 0:
                raise RuntimeError(f'calibration client reported {failed} failures')
            if 'q800-audio-check: u64 wire ok' not in text:
                raise RuntimeError('calibration client did not verify the u64 wire field helper')
            if gaps < 1:
                raise RuntimeError(f'calibration client did not reconnect after the service restart ({gaps} gaps)')
            for bad in ('KERNEL PANIC', 'user fault', 'kernel fault', 'q800-audio: failed', 'q800-audio: no `audio`'):
                if bad in text:
                    raise RuntimeError(f'serial log contains {bad!r}')
            if disk is not None:
                for byte in b'shutdown\n':
                    process.stdin.write(bytes([byte]))
                    process.stdin.flush()
                    time.sleep(.02)
                transcript.wait(Q800_OFF, args.timeout)
                if not q800_storage_finished(transcript.text()):
                    raise RuntimeError('q800 did not acknowledge its filesystem shutdown')
            qmp(qmp_sock, 'quit')
            process.wait(timeout=15)
            finalize_q800_wave(wav)
            result = analyze(wav, restart_wall, start_wall)
            result['client_gaps'] = gaps
            result['service_runs'] = text.count('q800-audio: EASC version 0xb0')
            print('q800 audio capture: PASS ' + json.dumps(result, sort_keys=True))
            if args.keep:
                args.keep.mkdir(parents=True, exist_ok=True)
                (args.keep / 'audio.wav').write_bytes(wav.read_bytes())
                (args.keep / 'serial.log').write_text(transcript.text())
        except BaseException:
            if args.keep:
                args.keep.mkdir(parents=True, exist_ok=True)
                (args.keep / 'serial-fail.log').write_text(transcript.text())
                if wav.exists():
                    (args.keep / 'audio-fail.wav').write_bytes(wav.read_bytes())
            raise
        finally:
            if process.poll() is None:
                try:
                    qmp(qmp_sock, 'quit')
                except Exception:
                    process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
    return 0


if __name__ == '__main__':
    sys.exit(main())
