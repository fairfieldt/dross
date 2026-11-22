#!/usr/bin/env python3
"""Render known text to files with macOS TTS. Never uses audio input or output."""
from pathlib import Path
import subprocess
import sys
import tempfile

CASES = [('phrase', 'Samantha', 'Hey Oscar'),
         ('sentence', 'Samantha', 'Hey Oscar, what time is it'),
         ('other-voice', 'Daniel', 'Hey Oscar'),
         ('near-oliver', 'Samantha', 'Hey Oliver'),
         ('near-austin', 'Samantha', 'Hey Austin'),
         ('oscar-only', 'Samantha', 'Oscar'),
         ('unrelated', 'Daniel', 'the next train leaves at noon')]


def render(out):
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        for name, voice, text in CASES:
            aiff = Path(tmp) / (name + '.aiff')
            subprocess.run(['say', '-v', voice, '-o', aiff, text], check=True)
            subprocess.run(['ffmpeg', '-nostdin', '-loglevel', 'error', '-y', '-i', aiff,
                            '-af', 'adelay=400,apad=pad_dur=0.6', '-ar', '16000', '-ac', '1',
                            '-f', 's16le', out / (name + '.pcm')], check=True)
    (out / 'silence.pcm').write_bytes(bytes(2 * 16000 * 2))


if __name__ == '__main__':
    render(Path(sys.argv[1]))
