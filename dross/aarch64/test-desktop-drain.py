#!/usr/bin/env python3
"""Check native desktop shutdown on local QEMU/HVF, using this checkout's built inputs.

departed leaves an owned graphics client alive after its supervisor exits1;
init must withhold shutdown and keep the window server serving frames. quake
checks ordinary CloseRequested -> QuakeGL exit0 -> launcher proof -> shutdown.
Private Quake assets stay in the supplied rootfs and generated module bundle.
"""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import time

import guest


def sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--scenario', choices=['departed', 'quake'], required=True)
    parser.add_argument('--work', type=Path, required=True)
    parser.add_argument('--evidence', type=Path, required=True)
    parser.add_argument('--init', type=Path, required=True)
    parser.add_argument('--native-dir', type=Path, required=True)
    parser.add_argument('--rootfs', type=Path)
    parser.add_argument('--quake', type=Path)
    args = parser.parse_args()
    if args.scenario == 'quake' and not (args.rootfs and args.quake):
        parser.error('quake requires --rootfs and --quake')
    work, evidence = args.work.resolve(), args.evidence.resolve()
    work.mkdir(parents=True, exist_ok=False)
    evidence.mkdir(parents=True, exist_ok=False)
    native = args.native_dir.resolve()
    modules = [(name, native / name) for name in ['oscar-session', 'oscar-windowd']]
    conf = ('channel seat\nchannel launch\n' + guest.VIRTIOD.format(extra=(
        '@seat=seat @display=display %display-phys=$display-phys '
        '%width=$display-width %height=$display-height %stride=$display-stride')) +
        'native oscar-session @module/oscar-windowd=module/oscar-windowd '
        '@display=display @seat=input @launch=launcher %app=none '
        '%width=$display-width %height=$display-height %stride=$display-stride %format=$display-format\n')
    if args.scenario == 'quake':
        modules += [('oscar-launcher', native / 'oscar-launcher'), ('oscar-quakegl', args.quake.resolve()),
                    ('NotoSans-Regular.ttf', guest.ROOT / 'desktop/fonts/NotoSans-Regular.ttf')]
        conf += ('native oscar-launcher @launch=windowd @module/oscar-quakegl=module/oscar-quakegl '
                 '@module/NotoSans-Regular.ttf=file/NotoSans-Regular.ttf %start=quake %quake=/root/quake '
                 '%LD_LIBRARY_PATH=/usr/lib:/lib %EGL_PLATFORM=surfaceless '
                 '%LIBGL_ALWAYS_SOFTWARE=1 %GALLIUM_DRIVER=softpipe\n')
    else:
        marker = work / 'depart'
        marker.write_text('Leave a live renderer behind.\n')
        modules += [('oscar-launcher', native / 'oscar-draincheck'),
                    ('oscar-draincheck', native / 'oscar-draincheck'), ('oscar-draincheck-depart', marker)]
        conf += ('native oscar-launcher @launch=windowd @module/oscar-draincheck=module/oscar-draincheck '
                 '@module/oscar-draincheck-depart=module/oscar-draincheck-depart\n')
    conf += 'sleep 10000\nreboot\n'
    (evidence / 'init.conf').write_text(conf)
    pack = guest.pack

    def local_pack(output, inputs):
        inputs = [(name, args.init.resolve() if name == 'init' else
                   args.rootfs.resolve() if name == 'rootfs.tar' and args.rootfs else path)
                  for name, path in inputs]
        record = {'scenario': args.scenario,
                  'source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=guest.ROOT, text=True).strip(),
                  'cpu': 'HVF 8 cores', 'configuration': conf,
                  'inputs': {name: {'path': str(path), 'bytes': path.stat().st_size, 'sha256': sha(path)}
                             for name, path in [('kernel', guest.ROOT / 'target/dross-aarch64.Image'), *inputs]}}
        (evidence / 'inputs.json').write_text(json.dumps(record, indent=2) + '\n')
        return pack(output, inputs)

    guest.pack = local_pack
    vm = None
    try:
        vm = guest.Guest(work, conf, cpus=8, memory='4G', accel='hvf', modules=modules,
                         arguments=['-device', 'virtio-gpu-device', '-device', 'virtio-keyboard-device', '-display', 'none'])
        if args.scenario == 'quake':
            vm.finish(60)
            seen = vm.output.decode(errors='replace')
            checks = {'software_quake': 'GL_RENDERER: softpipe' in seen,
                      'normal_exit': 'owned child ' in seen and 'reaped Ok(0)' in seen,
                      'launcher_ack': 'launcher: owned session children reaped PASS' in seen,
                      'drained': 'native applications, display and GPU drained' in seen,
                      'no_missing_proof': 'did not prove checked drain' not in seen}
        else:
            until = time.monotonic() + 60
            while time.monotonic() < until:
                seen = vm.output.decode(errors='replace')
                if ('checks FAILED: native graphics did not drain; custody retained' in seen
                        and 'renderer frame after supervisor exit acknowledged PASS' in seen):
                    break
                if vm.child.poll() is not None:
                    break
                time.sleep(.05)
            time.sleep(.5)
            seen = vm.output.decode(errors='replace')
            checks = {'child_live': 'owned renderer reaped Err(TimedOut)' in seen,
                      'supervisor_departed': 'supervisor leaving live renderer without ACK' in seen,
                      'kept_window_server': 'renderer frame after supervisor exit acknowledged PASS' in seen,
                      'missing_proof_refused': 'oscar-launcher did not prove checked drain and normal exit' in seen,
                      'retained_boundary': 'checks FAILED: native graphics did not drain; custody retained' in seen,
                      'no_drain_claim': 'native applications, display and GPU drained' not in seen,
                      'no_system_exit': 'system: exit requested' not in seen,
                      'still_running': vm.child.poll() is None}
        checks['no_panic'] = not any(marker in seen for marker in ['panic on cpu', 'panicked at', 'panic:'])
        result = {'passed': all(checks.values()), 'checks': checks}
        (evidence / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
        print(json.dumps(result, indent=2), flush=True)
        return 0 if result['passed'] else 1
    finally:
        if vm:
            vm.close()
            shutil.copyfile(vm.log, evidence / 'serial.log')


if __name__ == '__main__':
    raise SystemExit(main())
