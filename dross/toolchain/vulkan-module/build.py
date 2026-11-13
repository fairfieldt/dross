#!/usr/bin/env python3
"""Build a Vulkan driver module: this crate as a position-independent static library, linked with the family's
Mesa archives into one shared object that imports only dross_host_* (../driver-module/DESIGN.md).

    build.py --arch aarch64 --family probe --out FILE
    build.py --arch aarch64 --family honeykrisp --out FILE   (with DROSS_HONEYKRISP_* as for native-honeykrisp)
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
TOOLCHAIN = HERE.parent
sys.path.insert(0, str(TOOLCHAIN))
import prepare  # noqa: E402

FAMILIES = {'probe': ['aarch64', 'x86_64', 'riscv64'], 'honeykrisp': ['aarch64'], 'radv': ['x86_64']}
ENTRY = 'dross_driver_module_v1'
# Relocation types the loader applies (driver-module/src/elf.rs, `action`).
RELOCATIONS = {
    'aarch64': {'R_AARCH64_NONE', 'R_AARCH64_RELATIVE', 'R_AARCH64_ABS64', 'R_AARCH64_GLOB_DAT',
                'R_AARCH64_JUMP_SLOT'},
    'x86_64': {'R_X86_64_NONE', 'R_X86_64_RELATIVE', 'R_X86_64_64', 'R_X86_64_GLOB_DAT', 'R_X86_64_JUMP_SLOT'},
    'riscv64': {'R_RISCV_NONE', 'R_RISCV_RELATIVE', 'R_RISCV_64', 'R_RISCV_JUMP_SLOT'},
}


def llvm(tool):
    sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
    found = list(sysroot.glob(f'lib/rustlib/*/bin/{tool}'))
    if len(found) != 1:
        raise SystemExit(f'install the Rust llvm-tools component for {tool}')
    return found[0]


def host_imports():
    """The names in host_imports! in ../driver-module/src/lib.rs."""
    text = (TOOLCHAIN / 'driver-module/src/lib.rs').read_text()
    body = text.split('host_imports! {', 1)[1].split('}', 1)[0]
    return set(re.findall(r'dross_host_\w+', body))


def static_library(arch, family, env):
    command = ['cargo', 'build', '--release', '--message-format=json', '--manifest-path', str(HERE / 'Cargo.toml'),
               '--features', family, '--target', str(prepare.OUT / f'{arch}-unknown-dross.json'),
               '-Zjson-target-spec', '-Zbuild-std=std,panic_abort', '-Zbuild-std-features=compiler-builtins-mem']
    library = None
    with subprocess.Popen(command, env=env, stdout=subprocess.PIPE, text=True) as process:
        for line in process.stdout:
            message = json.loads(line)
            if message.get('reason') == 'compiler-artifact' and message['target']['name'] == 'dross_vulkan_module':
                library = next(Path(f) for f in message['filenames'] if f.endswith('.a'))
            elif message.get('reason') == 'compiler-message':
                print(message['message'].get('rendered', ''), file=sys.stderr, end='')
        if process.wait():
            raise SystemExit(process.returncode)
    return library


def plan_archives(plan, arguments, out):
    """(path, whole) from a Cargo link plan (native-honeykrisp/plan.py), which verifies the archives."""
    lines = subprocess.check_output([sys.executable, plan, *arguments, '--out-dir', out], text=True,
                                    env=dict(os.environ, PYTHONDONTWRITEBYTECODE='1')).splitlines()
    search, archives = [], []
    for line in lines:
        if line.startswith('cargo:rustc-link-search=native='):
            search.append(Path(line.split('=', 2)[2]))
        elif line.startswith('cargo:rustc-link-lib=static:'):
            modifiers, name = line.removeprefix('cargo:rustc-link-lib=static:').split('=', 1)
            path = next(d / f'lib{name}.a' for d in search if (d / f'lib{name}.a').is_file())
            archives.append((path, '+whole-archive' in modifiers))
    return archives


def family_archives(family, out):
    """(path, whole) for the family's Mesa."""
    if family == 'probe':
        return []
    if family == 'honeykrisp':
        roots = [os.environ.get(name) for name in ['DROSS_HONEYKRISP_ROOT', 'DROSS_HONEYKRISP_RECORD',
                                                    'DROSS_AGX_MESA_ROOT']]
        if not all(roots):
            raise SystemExit('set DROSS_HONEYKRISP_ROOT, DROSS_HONEYKRISP_RECORD and DROSS_AGX_MESA_ROOT '
                             '(desktop/gpu/build-m2.py builds them)')
        return plan_archives(TOOLCHAIN / 'native-honeykrisp/plan.py',
                             ['--root', roots[0], '--record', roots[1]], out)
    if family == 'radv':
        # toolchain/mesa/build.py's tree. RADV's dispatch tables refer weakly to its entry points, so its own
        # archive goes in whole; the rest by ordinary extraction.
        root = TOOLCHAIN / 'target/native-graphics'
        mesa = sorted((root / 'build-mesa/src').rglob('*.a'))
        if not mesa:
            raise SystemExit('build RADV first: toolchain/mesa/build.py')
        extra = [root / 'cxx/libnativecxx.a', root / 'stage/usr/lib/libdrm_amdgpu.a', root / 'stage/usr/lib/libdrm.a']
        return [(path, path.name == 'libvulkan_radeon.a') for path in mesa + extra]
    raise SystemExit(f'no Mesa archives for {family}')


def check(module, arch):
    """Imports only dross_host_*, one export, only relocations the loader applies, no NEEDED or TEXTREL."""
    nm = llvm('llvm-nm')
    undefined = set(subprocess.check_output([nm, '-D', '--undefined-only', '--format=just-symbols', module],
                                            text=True).split())
    extra = undefined - host_imports()
    if extra:
        raise SystemExit(f'{module} imports what a program doesn\'t provide: {" ".join(sorted(extra))}')
    exported = set(subprocess.check_output([nm, '-D', '--defined-only', '--format=just-symbols', module],
                                           text=True).split())
    if exported != {ENTRY}:
        raise SystemExit(f'{module} exports {sorted(exported)}, expected only {ENTRY}')
    readobj = llvm('llvm-readobj')
    dynamic = subprocess.check_output([readobj, '--dynamic-table', module], text=True)
    for tag in ['NEEDED', 'TEXTREL', 'RELR', 'INTERP']:
        if re.search(rf'\b{tag}\b', dynamic):
            raise SystemExit(f'{module} has {tag}')
    relocations = subprocess.check_output([readobj, '--relocations', module], text=True)
    kinds = set(re.findall(r'\bR_[A-Z0-9_]+', relocations))
    if kinds - RELOCATIONS[arch]:
        raise SystemExit(f'{module} has relocations the loader refuses: {" ".join(sorted(kinds - RELOCATIONS[arch]))}')
    headers = subprocess.check_output([readobj, '--program-headers', module], text=True)
    if 'PT_TLS' in headers or 'PT_INTERP' in headers:
        raise SystemExit(f'{module} has a TLS segment or an interpreter')
    return {'imports': sorted(undefined), 'relocations': sorted(kinds), 'bytes': module.stat().st_size}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--arch', choices=['x86_64', 'aarch64', 'riscv64'], required=True)
    parser.add_argument('--family', choices=sorted(FAMILIES), required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    if args.arch not in FAMILIES[args.family]:
        parser.error(f'{args.family} is a module for {", ".join(FAMILIES[args.family])}')
    library_source = prepare.prepare()
    env = dict(os.environ, RUSTC_BOOTSTRAP='1', __CARGO_TESTS_ONLY_SRC_ROOT=str(library_source))
    # Its own directory: every crate, std included, is built position-independent.
    env['CARGO_TARGET_DIR'] = str(prepare.OUT / 'module-build')
    env['RUSTFLAGS'] = '-C relocation-model=pic ' + prepare.overlay_rustflags()
    library = static_library(args.arch, args.family, env)
    out = args.out.resolve()
    out.parent.mkdir(parents=True, exist_ok=True)
    script = out.with_suffix('.exports')
    script.write_text(f'{{ global: {ENTRY}; local: *; }};\n')
    command = [llvm('rust-lld'), '-flavor', 'gnu', '-shared', '-o', out, '--version-script', script,
               '-u', ENTRY, '-Bsymbolic', '-z', 'now', '-z', 'relro', '-z', 'text', '-z', 'noexecstack',
               '-z', 'max-page-size=4096', '-z', 'separate-loadable-segments', '-z', 'start-stop-visibility=hidden', '--hash-style=sysv', '--gc-sections',
               '--build-id=sha1', '--eh-frame-hdr', '--strip-debug']
    for archive, whole in family_archives(args.family, out.with_suffix('.plan')):
        command += ['--whole-archive', archive, '--no-whole-archive'] if whole else [archive]
    command.append(library)
    # lld resolves references between archives in any order: Mesa calls the C runtime, the crate calls Mesa.
    subprocess.run([str(c) for c in command], check=True)
    script.unlink()
    record = check(out, args.arch)
    record.update(arch=args.arch, family=args.family)
    out.with_suffix('.json').write_text(json.dumps(record, indent=2) + '\n')
    print(f'{out}: {record["bytes"]} bytes, imports {len(record["imports"])} host functions')


if __name__ == '__main__':
    main()
