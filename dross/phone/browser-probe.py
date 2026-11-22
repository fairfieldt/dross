#!/usr/bin/env python3
"""One finite OnePlus 6 RAM boot of a read-only, cable-only image, to exercise the browser command.

The image is never flashed and no slot is touched. The installed system keeps its userdata: the probe mounts the
existing filesystem and writes nothing. Only synthesized fixtures are staged, on the installed system before the
boot, and they are removed afterwards. Run this under the phone's lease, from the USB host:

    python3 dross/phone/browser-probe.py --image DIR/image/dross-enchilada.img --record DIR/phone.json --out results/...

Steps: check the image against its record, stage the fixtures, start the USB console *before* the boot so the probe's
own first lines are captured, `fastboot boot` it, require the probe's console lines (a normal-use line or a refused
guard ends the run with its reason), send the negative then the positive utterance over SSH, require the browser's
own `presented` line as the only evidence of a window, then wait for the probe to end and require the installed
system back with the fixtures gone. A launcher acknowledgement is not a window.
"""
import argparse
import hashlib
import io
import json
import re
import subprocess
import sys
import tarfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BUNDLE = ROOT / 'target/wake-replay/phone/bundle'
sys.path.insert(0, str(HERE))
import abl_sim  # noqa: E402
import run  # noqa: E402

SERIAL = '3563e30d'
KEY = Path.home() / '.config/dross/oneplus-6/phone-client'
# The recognition fixtures the phone bundle needs; the runner (wake-replay/run-oneplus6.py) moves the same list.
FIXTURES = ['wake-replay', 'LICENSE.pocketsphinx', 'oscar.dict', 'browser.kws', 'negated.pcm', 'browser-samantha.pcm',
            *['en-us/' + name for name in ('README', 'feat.params', 'mdef', 'means', 'noisedict', 'sendump',
                                           'transition_matrices', 'variances')]]
# What a booted probe prints and what a normal-use image prints instead. Both are Dross; only the probe has a guard.
PROBE = 'qcom-probe-guard: armed'
NORMAL = 'qcom-probe-guard: normal use'
REFUSED = 'qcom-probe-guard: refusing finite boot:'
INSTALLED_ONLY = 'module/bdwlan'


class Failed(Exception):
    pass


def ssh(command, timeout, wait=0, stdout=subprocess.PIPE, data=None):
    """One command on the phone; `data` goes to its standard input (the fixture archive)."""
    return subprocess.run([sys.executable, str(HERE / 'ssh6.py'), '--wait', str(wait), SERIAL, str(KEY), command],
                          input=data, timeout=timeout, stdout=stdout, stderr=subprocess.STDOUT, text=not data,
                          check=False)


def fastboot(*args):
    return subprocess.run(['fastboot', '-s', SERIAL, *args], timeout=20, capture_output=True, text=True, check=True)


def getvar(name):
    match = re.search(r'^(?:\(bootloader\) )?' + re.escape(name) + r':\s*(\S+)\s*$', fastboot('getvar', name).stderr,
                      re.M)
    if not match:
        raise Failed(f'no value for {name}')
    return match.group(1)


def check_record(image, record):
    """The image and record this script is about to boot, as the build recorded them."""
    record = json.loads(Path(record).read_text())
    image = Path(image)
    data = image.read_bytes()
    abl_sim.load(data, 8)
    if hashlib.sha256(data).hexdigest() != record['artifacts'][image.name]['sha256']:
        raise Failed('the image is not the one the record names')
    config = record['config']
    for required in ('%disk-preserve=1', 'wait usbdone ', 'oscar-launcher'):
        if required not in config:
            raise Failed(f'the record is not a preserving probe with a launcher: no {required!r}')
    for forbidden in ('%disk-fresh', '%format=1', '%writable=1', 'service boot-slots ', 'send bootgood good',
                      'service modemd ', 'service phone-modemd ', 'service qcom-wland ', 'phone-btd', '%modem-start=boot'):
        if forbidden in config:
            raise Failed(f'the record would change what this probe must leave alone: {forbidden!r}')
    if not any(line.startswith('service ufsd ') and '%disk-preserve=1' in line.split() for line in config.splitlines()):
        raise Failed('no existing-filesystem-only block service in the record')
    dtb = image.with_suffix('.dtb')
    if dtb.is_file() and b'dross,enchilada-reset-snapshot' in dtb.read_bytes():
        raise Failed('this is the reset-observation image, not a browser probe')
    return config


def stage(folder_out, bundle):
    """Write the fixtures under a fresh directory of the installed system; it is removed on the way back."""
    tar = io.BytesIO()
    sums = []
    with tarfile.open(fileobj=tar, mode='w', format=tarfile.USTAR_FORMAT) as archive:
        for name in FIXTURES:
            path = bundle / name
            if not path.is_file() or path.is_symlink():
                raise Failed(f'no fixture {path}')
            data = path.read_bytes()
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = 0o700 if name == 'wake-replay' else 0o600
            archive.addfile(info, io.BytesIO(data))
            sums.append(hashlib.sha256(data).hexdigest() + ' ' + name)
    command = ('set -e; umask 077; d=$(mktemp -d /disk/home/2235-test.XXXXXX); trap \'rm -rf "$d"\' EXIT; cd "$d"; '
               "mkdir en-us; tar xf -; while read want f; do got=$(sha256sum \"$f\"); test \"${got%% *}\" = \"$want\"; "
               'done <<\'FILES\'\n' + '\n'.join(sums) + '\nFILES\nsync; trap - EXIT; echo "$d"')
    result = ssh(command, 300, stdout=subprocess.PIPE, data=tar.getvalue())
    folder = result.stdout.decode(errors='replace').strip() if isinstance(result.stdout, bytes) else result.stdout.strip()
    if result.returncode != 0 or not re.fullmatch(r'/disk/home/2235-test\.[A-Za-z0-9]{6}', folder):
        raise Failed(f'could not stage the fixtures on the installed system: {folder[-300:]}')
    folder_out.write_text(folder + '\n')
    print('staged', folder, flush=True)
    return folder


def console_probe(out):
    """Start the console reader before the boot: the probe's first lines exist only once."""
    stdout = (out / 'console.stdout').open('w')
    return subprocess.Popen([sys.executable, str(HERE / 'usb_console.py'), '--serial', SERIAL, '--wait', '30',
                             '--read', '260', '--rejoin', '30', '--out', str(out / 'console.log')],
                            stdout=stdout, stderr=subprocess.STDOUT), stdout


def wait_for(log, markers, timeout, reject=()):
    """The first marker to appear in the console log, with the text up to it; raises on a reject marker."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        text = log.read_text(errors='replace') if log.exists() else ''
        for marker in reject:
            if marker in text:
                raise Failed(f'console: {marker}: ' + text[text.index(marker):].splitlines()[0][:200])
        for marker in markers:
            if marker in text:
                return marker
        time.sleep(0.5)
    raise Failed('the console did not show ' + ' or '.join(repr(m) for m in markers))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--image', type=Path, required=True)
    parser.add_argument('--record', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True, help='a new directory for this run\'s evidence')
    parser.add_argument('--bundle', type=Path, default=BUNDLE, help='the phone bundle built by wake-replay/build.py phone')
    a = parser.parse_args()
    out = a.out.resolve()
    if out.exists():
        parser.error(f'{out} exists')
    out.mkdir(parents=True)
    check_record(a.image, a.record)
    print('image and record agree; the record preserves the disk and has no radio, modem or slot changes', flush=True)

    # The fixtures go on the installed system, which is only reachable before the phone enters fastboot.
    folder = stage(out / 'temp-folder.txt', a.bundle.resolve())
    console('--fastboot')
    if not run._wait(SERIAL, 40, True):
        raise Failed('the phone did not reach fastboot')
    slot = getvar('current-slot')
    if slot not in ('a', 'b') or getvar('slot-successful:' + slot) != 'yes' or getvar('slot-unbootable:' + slot) != 'no':
        raise Failed(f'slot {slot} is not a successful, bootable slot; nothing was sent')
    (out / 'slot.txt').write_text(f'{slot} successful yes unbootable no\n')
    reader, stdout = console_probe(out)
    booted = False
    try:
        if run.boot(a.image, SERIAL) != 0:
            raise Failed('ABL did not take the image')
        booted = True
        wait_for(out / 'console.log', [PROBE], 60, reject=(REFUSED, NORMAL))
        print('the probe booted with its guard armed', flush=True)
        # SSH to the probe: the first connection is the proof that it, not the installed system, answers.
        dispatch = (f'set -e; cd {folder}; s=0; ./wake-replay --open-browser < negated.pcm || s=$?; '
                    f'echo negated_status=$s; test "$s" = 3; ./wake-replay --open-browser < browser-samantha.pcm; '
                    f'echo positive_status=$?')
        result = ssh(dispatch, 45, wait=30, stdout=subprocess.PIPE)
        (out / 'dispatch.log').write_text(result.stdout)
        print(result.stdout.strip(), flush=True)
        if result.returncode != 0 or 'positive_status=0' not in result.stdout:
            raise Failed(f'the command was not dispatched: exit {result.returncode}')
        wait_for(out / 'console.log', ['browser: presented frames='], 20, reject=('browser: launch failed',))
        print('the browser reported frames on the display', flush=True)
        (out / 'result.txt').write_text('recognized, dispatched, browser presented\n')
    finally:
        if not booted and run.answering(SERIAL):
            fastboot('reboot', 'bootloader')
        reader.wait(timeout=200)
        stdout.close()
    # The probe's guard ends the boot by itself; the installed system must answer again with the folder gone.
    deadline = time.monotonic() + 240
    while time.monotonic() < deadline:
        try:
            result = ssh(f'set -e; test ! -e /dev/open/browser; test ! -e {folder}; echo installed-answers',
                         30, stdout=subprocess.PIPE)
        except subprocess.TimeoutExpired:
            continue
        if result.returncode == 0 and 'installed-answers' in result.stdout:
            (out / 'return.txt').write_text(result.stdout)
            print('the installed system is back and the fixtures are gone', flush=True)
            return 0
        time.sleep(3)
    raise Failed('the installed system did not answer with the fixtures removed; inspect the phone before more work')


def console(*args):
    return subprocess.run([sys.executable, str(HERE / 'usb_console.py'), '--serial', SERIAL, *args], timeout=90,
                          check=True)


if __name__ == '__main__':
    try:
        sys.exit(main())
    except Failed as error:
        print(f'browser-probe: {error}', file=sys.stderr)
        sys.exit(1)
