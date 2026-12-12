#!/usr/bin/env python3
"""Runs 32-bit x86 Linux programs (the i386 ABI) under unixd on the 32-bit x86 kernel in QEMU, and reads the verdict
from the kernel's log.

  test-linux.py HOST DIR [CASE...]     every case by default; HOST and DIR as i586/run-remote.sh takes them
  ACCEL=tcg test-linux.py HOST DIR     QEMU's own Pentium, which faults on what KVM lets the host's CPU run

The programs are C, built by Zig against musl for a Pentium (-mcpu=pentium), and refused if they hold an instruction
a Pentium lacks (check-instructions.py). Each case packs unixd, its programs and a root filesystem into a bundle with
init's script (build.sh) and boots it on HOST in QEMU's 112 MB (run-remote.sh: QEMU never runs on this machine). A
case passes when init reports every check passed, the log has the case's lines in order, and nothing in it marks a
failure. Every run's log stays in target/i586/linux/, named for the case, KVM or TCG, and the time.

  static    linux/i386-test.c, the i386 forms of the calls (socketcall, _llseek, stat64, 16-bit IDs, the old select,
            mmap, sigaction and lock), signals on both frames, threads and their TLS, the time64 calls; and
            linux/abi-test.c, as it runs on the 64-bit ABIs
"""
import os
import re
import subprocess
import sys
import tarfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
DROSS = HERE.parent
OUT = DROSS / 'target/i586/linux'
ZIG = ['zig', 'cc', '-target', 'x86-linux-musl', '-mcpu=pentium']
WARNINGS = ['-Wall', '-Wextra', '-Werror']
CASES = {
    'static': ('''check i386-test 0
check linux-abi 0
reboot
''', ['i386-test: identity', 'i386-test: files', 'i386-test: time', 'i386-test: multiplexing', 'i386-test: memory',
      'i386-test: sockets', 'i386-test: signals', 'i386-test: threads', 'i386-test: PASSED failures=0',
      'linux-abi: PASSED failures=0', 'init: all checks passed']),
}
# What a log never has when all went well.
FAILURES = re.compile('panic|FAIL|crash|ended the program')


def run(*command, **arguments):
    return subprocess.run([str(word) for word in command], cwd=DROSS, check=True, **arguments)


def static(name, *sources):
    """A static program from C sources, for a Pentium."""
    output = OUT / name
    run(*ZIG, '-static', '-O2', '-pthread', *WARNINGS, *sources, '-o', output)
    return output


def rootfs(case, programs):
    """The root filesystem unixd serves: /etc as on the other ABIs, and what the case's programs need of it."""
    path = OUT / f'{case}-rootfs.tar'
    with tarfile.open(path, 'w', format=tarfile.USTAR_FORMAT) as archive:
        archive.add(DROSS / 'linux/rootfs/etc', arcname='etc')
        for name, file in programs.items():
            if name.startswith('/'):
                archive.add(file, arcname=name[1:])
    return path


def build(case):
    """The case's programs: boot modules by name, and files of the root filesystem by path."""
    OUT.mkdir(parents=True, exist_ok=True)
    return {'i386-test': static('i386-test', 'linux/i386-test.c'), 'linux-abi': static('linux-abi', 'linux/abi-test.c')}


def bundle(case, conf):
    """Builds target/i586/linux-CASE.bundle with its kernel."""
    programs = build(case)
    run(sys.executable, 'i586/check-instructions.py', *sorted({str(path) for name, path in programs.items()
                                                                if not name.endswith('.sh')}), stdout=subprocess.DEVNULL)
    items = [f'{name}={path}' for name, path in programs.items() if not name.startswith('/')]
    items.append(f'rootfs.tar={rootfs(case, programs)}')
    script = OUT / f'{case}.conf'
    script.write_text(conf)
    run('i586/build.sh', 'bundle', f'linux-{case}', script, 'dross-unixd=unixd', *items, stdout=subprocess.DEVNULL)
    release = DROSS / 'target/i586-unknown-none/release'
    run(sys.executable, 'i586/check-instructions.py', release / 'init', release / 'serviced', release / 'unixd',
        stdout=subprocess.DEVNULL)


def judge(wanted, said, log):
    """What is wrong with a run, as a list: empty when the case passed. `said` is what run-qemu.sh reported."""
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
        raise SystemExit(f'usage: test-linux.py HOST DIR [{" | ".join(CASES)}]...')
    host, directory, cases = sys.argv[1], sys.argv[2], sys.argv[3:] or list(CASES)
    tcg = os.environ.get('ACCEL') == 'tcg'
    stamp = time.strftime('%Y%m%d-%H%M%S')
    failed = []
    for case in cases:
        conf, wanted = CASES[case]
        bundle(case, conf)
        log = OUT / f'{case}-{"tcg" if tcg else "kvm"}-{stamp}.log'
        said = subprocess.run([HERE / 'run-remote.sh', host, directory, f'linux-{case}', log], stderr=subprocess.PIPE,
                              text=True, env={'TIMEOUT': '900' if tcg else '240', **os.environ}).stderr
        problems = judge(wanted, said, log)
        unsupported = sorted(set(re.findall(r'Linux system call ([0-9]+) not supported', log.read_text(errors='replace'))),
                             key=int)
        print(f'{case}: {"FAILED" if problems else "passed"}; calls not served: {" ".join(unsupported) or "none"}; '
              f'{log.relative_to(DROSS)}')
        for problem in problems:
            print(f'  {problem}')
        if problems:
            failed.append(case)
    if failed:
        raise SystemExit(f'failed: {" ".join(failed)}')


if __name__ == '__main__':
    main()
