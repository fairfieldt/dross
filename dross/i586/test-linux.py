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
  busybox   BusyBox 1.37.0 from unix/build.py's pinned source, its shell running linux/i386-busybox.sh's applets
  dynamic   linux/dyntest through musl's own i386 dynamic linker, built from musl 1.2.5's source, the musl Zig links
            the program against
"""
import hashlib
import importlib.util
import json
import os
import re
import subprocess
import sys
import tarfile
import time
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
DROSS = HERE.parent
OUT = DROSS / 'target/i586/linux'
ZIG = ['zig', 'cc', '-target', 'x86-linux-musl', '-mcpu=pentium']
WARNINGS = ['-Wall', '-Wextra', '-Werror']
# unix/build.py's BusyBox, and its configuration.
BUSYBOX = ('busybox-1.37.0', 'https://busybox.net/downloads/busybox-1.37.0.tar.bz2',
           '3311dff32e746499f4df0d5df04d7eb396382d7e108bb9250e7b519b837043a4')
# The musl Zig links against, whose own source has the dynamic linker that Zig's copy leaves out.
MUSL = ('musl-1.2.5', 'https://musl.libc.org/releases/musl-1.2.5.tar.gz',
        'a9a118bbe84d8764da0ea0d28b3ab3fae8477fc7e4085d90102b8596fc7c75e4')
CASES = {
    'static': ('''check i386-test 0
check linux-abi 0
reboot
''', ['i386-test: identity', 'i386-test: files', 'i386-test: time', 'i386-test: multiplexing', 'i386-test: memory',
      'i386-test: sockets', 'i386-test: signals', 'i386-test: threads', 'i386-test: PASSED failures=0',
      'linux-abi: PASSED failures=0', 'init: all checks passed']),
    'busybox': ('''check busybox 0 sh /i386-busybox.sh
reboot
''', ['i386-busybox: shell', 'i386-busybox: pipes', 'i386-busybox: files', 'i386-busybox: processes',
      'i386-busybox: PASSED', 'init: all checks passed']),
    'dynamic': ('''check dyntest 0
reboot
''', ['ok auxiliary vector', 'ok dlopen', 'ok thread-local storage', 'dyntest passed', 'init: all checks passed']),
}
# musl's i386 fenv functions reach MXCSR only when AT_HWCAP has SSE (src/fenv/i386/fenv.s), which unixd never offers.
GUARDED = re.compile(r' in (feclearexcept|__fesetround|fegetenv|fesetenv|fetestexcept)$')
# What a log never has when all went well.
FAILURES = re.compile('panic|FAIL|crash|ended the program')


def run(*command, **arguments):
    return subprocess.run([str(word) for word in command], **{'cwd': DROSS, 'check': True, **arguments})


def static(name, *sources):
    """A static program from C sources, for a Pentium."""
    output = OUT / name
    run(*ZIG, '-static', '-O2', '-pthread', *WARNINGS, *sources, '-o', output)
    return output


def fetch(name, url, digest):
    """The source tree of a release, downloaded once into OUT and checked by SHA-256."""
    archive = OUT / url.rsplit('/', 1)[1]
    if not archive.exists():
        urllib.request.urlretrieve(url, archive.with_suffix('.download'))
        archive.with_suffix('.download').replace(archive)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
        raise SystemExit(f'checksum mismatch: {archive}')
    source = OUT / name
    if not source.exists():
        with tarfile.open(archive) as tar:
            tar.extractall(OUT, filter='data')
    return source


def compiler():
    """A C compiler command for builds that take one: Zig for a Pentium, without GNU ld's diagnostic-only options,
    which Zig's linker lacks."""
    cc = OUT / 'pentium-cc'
    cc.write_text('#!/bin/sh\nfor arg in "$@"; do\n    shift\n    case "$arg" in -Wl,--verbose|-Wl,--warn-common|-Wl,-Map,*) ;;'
                  ' *) set -- "$@" "$arg" ;; esac\ndone\nexec ' + ' '.join(ZIG) + ' "$@"\n')
    cc.chmod(0o755)
    return cc


def busybox():
    """BusyBox for a Pentium, static, with unix/busybox.config's applets; and the paths of its applets' links."""
    source = fetch(*BUSYBOX)
    make = ['make', 'HOSTCC=cc', f'CC={compiler()}', 'ARCH=i386', 'AR=zig ar', 'SKIP_STRIP=y']
    if not (source / 'busybox').exists():
        run('make', 'allnoconfig', 'HOSTCC=cc', cwd=source, stdout=subprocess.DEVNULL)
        config = (source / '.config').read_text()
        # musl's off_t is 64 bits on i386 too, which BusyBox believes only of a build with large files.
        for line in (DROSS / 'unix/busybox.config').read_text().splitlines() + ['CONFIG_LFS=y']:
            if '=' in line:
                key = line.split('=', 1)[0]
                config = re.sub(rf'^(?:{key}=.*|# {key} is not set)$', line, config, flags=re.M)
        for key in ['CONFIG_SH_IS_NONE', 'CONFIG_BASH_IS_ASH', 'CONFIG_BASH_IS_HUSH']:
            config = re.sub(rf'^{key}=y$', f'# {key} is not set', config, flags=re.M)
        (source / '.config').write_text(config)
        run('make', 'oldconfig', 'HOSTCC=cc', cwd=source, input='\n' * 10000, text=True, stdout=subprocess.DEVNULL)
        with open(OUT / 'busybox-build.log', 'w') as log:
            run(*make, f'-j{os.cpu_count() or 2}', cwd=source, stdout=log, stderr=subprocess.STDOUT)
            run(*make, 'busybox.links', cwd=source, stdout=log, stderr=subprocess.STDOUT)
    return source / 'busybox', (source / 'busybox.links').read_text().split()


def musl():
    """musl's dynamic linker for i386 (its libc.so, which is ld-musl-i386.so.1), compiled by musl's own build for a
    Pentium. Zig's driver refuses the options with which musl's link keeps libc's own references inside it, so that
    link is made as musl's makes it but by Zig's lld itself, with a compiler runtime Zig builds position independent."""
    source = fetch(*MUSL)
    loader = source / 'lib/libc.so'
    if loader.exists():
        return loader
    runtime = OUT / 'compiler-rt-i386.a'
    lib = json.loads(subprocess.run(['zig', 'env'], capture_output=True, text=True, check=True).stdout)['lib_dir']
    (source / 'objects.mk').write_text('objects.txt: $(LOBJS) $(LDSO_OBJS)\n\t@echo $^ > $@\n')
    with open(OUT / 'musl-build.log', 'w') as log:
        quiet = {'cwd': source, 'stdout': log, 'stderr': subprocess.STDOUT}
        run('./configure', '--target=i386', '--disable-static', f'CC={compiler()}', **quiet)
        run('make', '-f', 'Makefile', '-f', 'objects.mk', f'-j{os.cpu_count() or 2}', 'objects.txt', **quiet)
        run('zig', 'build-lib', '-target', 'x86-linux-musl', '-mcpu=pentium', '-fPIC', '-O', 'ReleaseSmall', '--name',
            'compiler_rt', Path(lib) / 'compiler_rt.zig', f'-femit-bin={runtime}', **quiet)
        run('zig', 'ld.lld', '-m', 'elf_i386', '-shared', '-e', '_dlstart', '--sort-section=alignment', '--sort-common',
            '--gc-sections', '--hash-style=both', '--no-undefined', '--exclude-libs=ALL', '--dynamic-list=dynamic.list',
            '-o', loader, *(source / 'objects.txt').read_text().split(), runtime, **quiet)
    return loader


def rootfs(case, programs, links):
    """The root filesystem unixd serves: /etc as on the other ABIs, what the case's programs need of it, and `links`,
    paths that are symbolic links to /bin/busybox."""
    path = OUT / f'{case}-rootfs.tar'
    files = [name[1:] for name in programs if name.startswith('/')]
    with tarfile.open(path, 'w', format=tarfile.USTAR_FORMAT) as archive:
        archive.add(DROSS / 'linux/rootfs/etc', arcname='etc')
        for directory in sorted({str(Path(name).parent) for name in files + [link[1:] for link in links]} - {'.'}):
            entry = tarfile.TarInfo(directory)
            entry.type, entry.mode = tarfile.DIRTYPE, 0o755
            archive.addfile(entry)
        for name in files:
            archive.add(programs['/' + name], arcname=name)
        for name in links:
            if name != '/bin/busybox':
                entry = tarfile.TarInfo(name[1:])
                entry.type, entry.linkname = tarfile.SYMTYPE, '/bin/busybox'
                archive.addfile(entry)
    return path


def build(case):
    """The case's programs, boot modules by name and files of the root filesystem by path; and the paths of the root
    filesystem that link to BusyBox."""
    OUT.mkdir(parents=True, exist_ok=True)
    if case == 'static':
        return {'i386-test': static('i386-test', 'linux/i386-test.c'),
                'linux-abi': static('linux-abi', 'linux/abi-test.c')}, []
    if case == 'busybox':
        built, links = busybox()
        return {'busybox': built, '/bin/busybox': built, '/i386-busybox.sh': DROSS / 'linux/i386-busybox.sh'}, links
    loader = musl()
    library = OUT / 'libdrosstest.so'
    run(*ZIG, '-O2', '-shared', '-fPIC', *WARNINGS, 'linux/dyntest/lib.c', '-o', library)
    program = OUT / 'dyntest'
    run('zig', 'build-exe', '-target', 'x86-linux-musl', '-mcpu=pentium', '-dynamic', '-lc', '-O', 'ReleaseSmall',
        'linux/dyntest/main.c', f'-femit-bin={program}')
    return {'dyntest': program, '/lib/ld-musl-i386.so.1': loader, '/usr/lib/libdrosstest.so': library}, []


def pentium(paths):
    """Refuses the files if any has an instruction a Pentium lacks (check-instructions.py), but for GUARDED's."""
    checker = importlib.util.spec_from_file_location('check_instructions', HERE / 'check-instructions.py')
    module = importlib.util.module_from_spec(checker)
    checker.loader.exec_module(module)
    tool = module.objdump()
    lacking = [f'{path}: {place}: {instruction} ({reason})' for path in paths
               for place, instruction, reason in module.check(path, tool)[0]
               if not (GUARDED.search(place) and instruction.split()[0] in ('ldmxcsr', 'stmxcsr'))]
    if lacking:
        raise SystemExit('\n'.join(lacking))


def bundle(case, conf):
    """Builds target/i586/linux-CASE.bundle with its kernel."""
    programs, links = build(case)
    pentium(sorted({path for name, path in programs.items() if not name.endswith('.sh')}))
    items = [f'{name}={path}' for name, path in programs.items() if not name.startswith('/')]
    items.append(f'rootfs.tar={rootfs(case, programs, links)}')
    script = OUT / f'{case}.conf'
    script.write_text(conf)
    run('i586/build.sh', 'bundle', f'linux-{case}', script, 'dross-unixd=unixd', *items, stdout=subprocess.DEVNULL)
    release = DROSS / 'target/i586-unknown-none/release'
    pentium([release / 'init', release / 'serviced', release / 'unixd'])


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
