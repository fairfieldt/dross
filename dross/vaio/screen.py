#!/usr/bin/env python3
"""Records the VAIO's screen through a camera on this Mac, as still frames: the machine has no serial port, so a
boot's log is read off its panel (log-pages shows it a page at a time). Video only: the camera is opened by its name
with no audio device (AVFoundation's `NAME:none`), and the only device list read is macOS's list of cameras
(`system_profiler SPCameraDataType`). Nothing here lists, opens or probes a microphone.

  screen.py record OUT [--camera NAME] [--fps 2] [--minutes 15] [--wait-minutes 60]
  screen.py snap OUT.jpg [--camera NAME]

OUT gets frames as OUT/NNNNN.jpg, OUT/frames.txt (each frame's time) and OUT/ffmpeg.log. `record` waits up to
`--wait-minutes` for the camera (Logitech's C922 by default) to be plugged in, then records until the time is up or it
is stopped (Ctrl-C or SIGTERM). `snap` takes one frame, to check that the screen is in view before a boot. macOS may
ask once whether this terminal may use the camera."""
import argparse
from pathlib import Path
import signal
import subprocess
import sys
import time

CAMERA = 'C922 Pro Stream Webcam'


def cameras():
    """The names of the cameras macOS lists, video devices only."""
    listing = subprocess.run(['system_profiler', 'SPCameraDataType'], capture_output=True, text=True, timeout=60).stdout
    return [line.strip().rstrip(':') for line in listing.splitlines()
            if line.startswith('    ') and not line.startswith('      ') and line.strip().endswith(':')]


def source(camera):
    """ffmpeg's arguments for the camera, by name, with no audio device."""
    return ['-f', 'avfoundation', '-framerate', '30', '-video_size', '1920x1080', '-i', f'{camera}:none', '-an']


def wait_for(camera, minutes):
    """True once macOS lists the camera; False if it isn't there within `minutes`."""
    end = time.time() + minutes * 60
    said = False
    while camera not in cameras():
        if time.time() > end:
            print(f'screen.py: the camera "{camera}" wasn\'t plugged in within {minutes} minutes', flush=True)
            return False
        if not said:
            print(f'screen.py: waiting for the camera "{camera}" to be plugged in', flush=True)
            said = True
        time.sleep(5)
    return True


def snap(out, camera):
    if not wait_for(camera, 0):
        return 2
    out.parent.mkdir(parents=True, exist_ok=True)
    # The first frames after the camera opens are dark while its exposure settles: keep the 30th.
    command = ['ffmpeg', '-hide_banner', '-nostdin', '-loglevel', 'error', *source(camera), '-vf', 'select=gte(n\\,30)',
               '-frames:v', '1', '-q:v', '2', '-y', str(out)]
    status = subprocess.run(command, timeout=60).returncode
    print(f'screen.py: {out}' if status == 0 and out.exists() else f'screen.py: ffmpeg exited {status}', flush=True)
    return status


def record(out, camera, fps, minutes, wait_minutes):
    out.mkdir(parents=True, exist_ok=True)
    if not wait_for(camera, wait_minutes):
        return 2
    print(f'screen.py: recording "{camera}" into {out} at {fps} frames a second for at most {minutes} minutes',
          flush=True)
    command = ['ffmpeg', '-hide_banner', '-nostdin', *source(camera), '-t', str(minutes * 60), '-vf', f'fps={fps}',
               '-q:v', '3', '-f', 'image2', str(out / '%05d.jpg')]
    with open(out / 'ffmpeg.log', 'ab') as log:
        ffmpeg = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT)

        def stop(*_):
            ffmpeg.send_signal(signal.SIGINT)
        signal.signal(signal.SIGTERM, stop)
        start = time.time()
        try:
            status = ffmpeg.wait()
        except KeyboardInterrupt:
            stop()
            status = ffmpeg.wait()
    frames = sorted(out.glob('*.jpg'))
    (out / 'frames.txt').write_text(''.join(f'{frame.name} {start + index / fps:.1f}\n'
                                            for index, frame in enumerate(frames)))
    print(f'screen.py: {len(frames)} frames; ffmpeg exited {status}', flush=True)
    return 0 if frames else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest='command', required=True)
    recording = commands.add_parser('record')
    recording.add_argument('out', type=Path)
    recording.add_argument('--camera', default=CAMERA)
    recording.add_argument('--fps', type=float, default=2)
    recording.add_argument('--minutes', type=int, default=15)
    recording.add_argument('--wait-minutes', type=int, default=60)
    snapping = commands.add_parser('snap')
    snapping.add_argument('out', type=Path)
    snapping.add_argument('--camera', default=CAMERA)
    args = parser.parse_args()
    if args.command == 'snap':
        sys.exit(snap(args.out, args.camera))
    sys.exit(record(args.out, args.camera, args.fps, args.minutes, args.wait_minutes))


if __name__ == '__main__':
    main()
