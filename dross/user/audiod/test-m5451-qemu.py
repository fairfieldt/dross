#!/usr/bin/env python3
"""audiod on the 32-bit x86 kernel in QEMU's pc machine, as far as QEMU goes without the VAIO's ALi M5451, which it
doesn't have. The M5451 engine itself is proven against its register model (`cargo test -p audiod`, src/m5451/tests.rs).

  test-m5451-qemu.py HOST DIR [CASE...]     every case by default; HOST and DIR as i586/run-remote.sh takes them
  ACCEL=tcg CPU=pentium test-m5451-qemu.py HOST DIR     QEMU's own Pentium, which faults on what KVM lets through

  absent  audiod's line from the VAIO's graph on a machine with no M5451 (as vaio-vm is): it says so and waits; a
          restart through initctl stops it and starts it again, which says so again; memory-check gives its share
  codec   audiod's AC'97 codec layer against QEMU's AC97 device (an Intel ICH with a SigmaTel STAC9700), through pcid:
          ac97-check (src/bin/ac97-check.rs)

Each case builds its programs for i586, refuses any that holds an instruction a Pentium lacks, packs them with init's
script (i586/build.sh) and boots the bundle on HOST in 112 MB (i586/run-remote.sh: never QEMU on this machine). A case
passes when init reports every check passed and the log has the case's lines in order and no failure. Logs stay in
target/i586/audio/, named for the case, KVM or TCG, and the time.
"""
import os
import re
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
DROSS = HERE.parents[1]
sys.path[:0] = [str(DROSS / 'desktop/tools'), str(DROSS / 'rv64')]
import app_catalog  # noqa: E402
from module import compact  # noqa: E402

ARCH = 'i586'
OUT = DROSS / 'target/i586/audio'
RELEASE = DROSS / 'target' / app_catalog.NATIVE_TARGET[ARCH] / 'release'
# The programs, by package and the features they need; pcid goes in every bundle (init starts it by itself).
PROGRAMS = {'audiod': ('audiod', 'native'), 'ac97-check': ('audiod', 'native'), 'memory-check': ('service-check', ''),
            'initctl-fixture': ('service-check', '')}
MEMORY = 'native-check memory-check 0 @boot-log=system'
CASES = {
    'absent': (f'''channel audioadmin
channel micadmin
channel audiocontrol
channel control
initctl control
broker @audioadmin=admin/audio @micadmin=admin/microphone
service audiod @audioadmin=services @micadmin=microphone @audiocontrol=control @resource/dma-physical=resource/dma-physical
sleep 1000
{MEMORY} %at=waiting %least=64
native-check initctl-fixture 0 @control=initctl %role=restart %target=audiod
sleep 1000
{MEMORY} %at=restarted %least=64
reboot
''', [], ['audiod: no ALi M5451 \\(', 'service audiod: start 2', 'audiod: no ALi M5451 \\(', 'init: all checks passed']),
    'codec': ('native-check ac97-check 0\nreboot\n', ['-audiodev', 'none,id=sound', '-device', 'AC97,audiodev=sound'],
              ['ac97-check: codec 83847600 \\(SigmaTel STAC9700\\)', 'ac97-check: levels 100 to 1 reach',
               'ac97-check: capture on and off, quiet, and a second open done; 0 failures', 'ac97-check: ok',
               'init: all checks passed']),
}
FAILURES = re.compile('panic|FAIL|MISMATCH|STALE')


def run(*command, **arguments):
    return subprocess.run([str(word) for word in command], cwd=DROSS, check=True, **arguments)


def bundle(case, conf):
    """Builds target/i586/audio-CASE.bundle with the programs its script starts."""
    programs = {words[1] for words in map(str.split, conf.splitlines()) if words and words[0] in ('service', 'native-check')}
    for package, features in sorted({PROGRAMS[name] for name in programs}):
        binaries = [word for name in sorted(programs) if PROGRAMS[name][0] == package for word in ('--bin', name)]
        run('cargo', 'build', '--locked', '--release', *app_catalog.native_target(ARCH), '-p', package, *binaries,
            *(['--features', features] if features else []), env={**os.environ, **app_catalog.native_environment(ARCH)})
    elves = [RELEASE / name for name in sorted(programs)]
    run(sys.executable, 'i586/check-instructions.py', *elves, stdout=subprocess.DEVNULL)
    modules = OUT / 'modules'
    modules.mkdir(parents=True, exist_ok=True)
    items = []
    for elf in elves:
        (modules / elf.name).write_bytes(compact(elf.read_bytes()))
        items.append(f'{elf.name}={modules / elf.name}')
    script = OUT / f'{case}.conf'
    script.write_text(conf)
    run('i586/build.sh', 'bundle', f'audio-{case}', script, 'pcid', *items, stdout=subprocess.DEVNULL)
    run(sys.executable, 'i586/check-instructions.py', RELEASE / 'init', RELEASE / 'serviced', RELEASE / 'pcid',
        stdout=subprocess.DEVNULL)


def judge(wanted, said, log):
    """What is wrong with a run, as a list: empty when the case passed."""
    text = log.read_text(errors='replace')
    problems = [] if 'run-qemu.sh: passed' in said else [f'no `run-qemu.sh: passed`: {" ".join(said.split()[-8:])}']
    problems += [f'the log has `{line.strip()[:160]}`' for line in text.splitlines() if FAILURES.search(line)]
    at = 0
    for pattern in wanted:
        found = re.compile(pattern).search(text, at)
        if not found:
            problems.append(f'the log lacks `{pattern}` after what came before it')
            break
        at = found.end()
    return problems


def main():
    if len(sys.argv) < 3 or any(case not in CASES for case in sys.argv[3:]):
        raise SystemExit(f'usage: test-m5451-qemu.py HOST DIR [{" | ".join(CASES)}]...')
    host, directory, cases = sys.argv[1], sys.argv[2], sys.argv[3:] or list(CASES)
    tcg = os.environ.get('ACCEL') == 'tcg'
    stamp = time.strftime('%Y%m%d-%H%M%S')
    OUT.mkdir(parents=True, exist_ok=True)
    failed = []
    for case in cases:
        conf, qemu, wanted = CASES[case]
        bundle(case, conf)
        log = OUT / f'{case}-{"tcg" if tcg else "kvm"}-{stamp}.log'
        said = subprocess.run([DROSS / 'i586/run-remote.sh', host, directory, f'audio-{case}', log, *qemu],
                              cwd=DROSS, stderr=subprocess.PIPE, text=True,
                              env={'TIMEOUT': '900' if tcg else '240', **os.environ}).stderr
        problems = judge(wanted, said, log)
        memory = re.findall(r'memory-check: (\S+: [0-9]+ MiB free of [0-9]+)', log.read_text(errors='replace'))
        print(f'{case}: {"FAILED" if problems else "passed"}; {"; ".join(memory)}; {log.relative_to(DROSS)}')
        for problem in problems:
            print(f'  {problem}')
        if problems:
            failed.append(case)
    if failed:
        raise SystemExit(f'failed: {" ".join(failed)}')


if __name__ == '__main__':
    main()
