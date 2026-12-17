#!/usr/bin/env python3
"""The shared toolkit: one copy of the code every native desktop program links (the toolkit, the runtime, core,
alloc), at a fixed address, which the kernel maps into each process that runs one of them (TOOLKIT.md, "Sharing").

    toolkit.py link --arch ARCH --release DIR --out OUT PROGRAM...

cargo builds the programs as it always has, each a whole static executable, through desktop/tools/link-record, which
keeps what each link took. From those records this makes, in OUT:

  oscar-toolkit   the toolkit: every section of the toolkit's crates that any of the PROGRAMS uses, linked on its own at
                  dross_abi::layout::TOOLKIT_BASE, with a `Dross` TOOLKIT_ID note naming it
  PROGRAM         each program again, from its own objects and its private crates, with the toolkit's symbols at their
                  addresses and a `Dross` TOOLKIT_NOTE that names the toolkit it needs
  toolkit.json    what went where, for the image's manifest and the census

The toolkit's crates are those every program using oscar-ui links (an intersection of dependency closures, so the set is
closed: nothing in the toolkit needs a crate it lacks). A program links none of them itself, and all of what it uses of
them is in the toolkit, so it has one copy of each of their statics, the toolkit's. Nothing is relocated when a program
starts: the toolkit is linked where it is mapped, and each program is linked against those addresses."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))

DESKTOP = Path(__file__).resolve().parents[1]
DROSS = DESKTOP.parent
# Where the toolkit is linked and mapped, the same on every architecture (dross_abi::layout::TOOLKIT_BASE): above
# every program's image, which starts at 4 MiB, and close enough to it for AArch64's direct calls (128 MiB).
TOOLKIT_BASE = 0x0400_0000
# The crate every program that defines the toolkit's set links.
DEFINING_CRATE = 'oscar_ui'
# dross_abi::layout's note types: a program's toolkit, and the toolkit's own identity.
TOOLKIT_NOTE, TOOLKIT_ID_NOTE = 2, 3
ID_BYTES = 16
OBJCOPY_FORMAT = {'i586': 'elf32-i386', 'x86_64': 'elf64-x86-64', 'aarch64': 'elf64-littleaarch64',
                  'riscv64': 'elf64-littleriscv', 'riscv32': 'elf32-littleriscv'}
# The ELF header flags a note object needs to link with the compiler's objects: RISC-V's linker refuses to mix float
# ABIs, and objcopy's object from raw bytes has none (riscv64gc-unknown-none-elf: RVC, double-float lp64d;
# riscv32imac-unknown-none-elf: RVC, soft-float ilp32).
OBJECT_FLAGS = {'riscv64': 0x5, 'riscv32': 0x1}


def tool(name):
    """One of rustc's LLVM tools (rust-lld, llvm-nm, llvm-objcopy), from the toolchain cargo uses."""
    sysroot = subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip()
    host = re.search(r'host: (\S+)', subprocess.check_output(['rustc', '-vV'], text=True))[1]
    return str(Path(sysroot) / 'lib/rustlib' / host / 'bin' / name)


def run(command, **kwargs):
    result = subprocess.run([str(word) for word in command], **kwargs)
    if result.returncode:
        raise SystemExit(f'{Path(str(command[0])).name} failed ({result.returncode})')
    return result


def crate_of(path):
    m = re.match(r'lib(.+)-[0-9a-f]{16}\.rlib$', Path(path).name)
    return m and m.group(1)


class Record:
    """One program's link, as link-record kept it."""
    def __init__(self, directory):
        self.directory = directory
        record = json.loads((directory / 'link.json').read_text())
        # rustc names the flavour first; lld() names it again.
        args = record['args']
        self.args = args[2:] if args[:2] == ['-flavor', 'gnu'] else args
        self.output = record['output']
        self.sha256 = record['sha256']

    @property
    def rlibs(self):
        return {crate_of(a): a for a in self.args if a.endswith('.rlib')}

    def without(self, crates, drop=('-o', '-Map')):
        """The arguments less the toolkit's crates and less the output and map."""
        kept, skip = [], False
        for word in self.args:
            if skip:
                skip = False
                continue
            if word == '-o':
                skip = True
                continue
            if word.startswith('-Map') or (word.endswith('.rlib') and crate_of(word) in crates):
                continue
            kept.append(word)
        return kept


def find_records(release, programs):
    """{program: Record} for each program in RELEASE: the record whose link wrote the file cargo has there now."""
    by_digest = {}
    for directory in (release / 'link-records').iterdir():
        if (directory / 'link.json').is_file():
            record = Record(directory)
            by_digest[record.sha256] = record
    found = {}
    for program in programs:
        with (release / program).open('rb') as file:
            digest = hashlib.file_digest(file, 'sha256').hexdigest()
        if digest not in by_digest:
            raise SystemExit(f'{release / program}: no link record for it; build it with DROSS_LINK_RECORDS set '
                             '(desktop/tools/link-record)')
        found[program] = by_digest[digest]
    return found


def lld(args, cwd=None):
    run([tool('rust-lld'), '-flavor', 'gnu', *args], cwd=cwd)


def nm_defined(path, extern_only=False):
    """{name: address} of the symbols an ELF file or archive defines; with `extern_only`, only its global ones. A
    linked executable has made its inputs' hidden globals (all of Rust's but `#[no_mangle]` items) local, so what was
    global there is found from the inputs (`linked_globals`)."""
    out = subprocess.run([tool('llvm-nm'), '--defined-only', '--no-demangle', '--no-sort',
                          *(['--extern-only'] if extern_only else []), str(path)],
                         capture_output=True, text=True, check=True).stdout
    found = {}
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 3 and parts[1] not in 'aANn':
            found.setdefault(parts[2], []).append(int(parts[0], 16))
    return found


def linked_globals(paths):
    """The names the objects and archives at `paths` define as globals."""
    names = set()
    for path in paths:
        names |= set(nm_defined(path, extern_only=True))
    return names


MAP_LINE = re.compile(r'^\s*([0-9a-f]+)\s+([0-9a-f]+)\s+([0-9a-f]+)\s+(\d+)\s(.*)$')


def live_toolkit_symbols(record, crates, globals_, work):
    """The global symbols defined in the toolkit crates' sections that the program's own link keeps: its link again
    with a map, the toolkit's crates included, as cargo made it. `globals_`: the toolkit crates' global names."""
    out = work / 'full'
    lld([*record.without(()), '-o', out, f'-Map={work}/full.map', '--no-demangle'])
    symbols, in_toolkit = set(), False
    for line in (work / 'full.map').read_text(errors='replace').splitlines():
        m = MAP_LINE.match(line)
        if not m:
            continue
        text = m.group(5)
        if not text.startswith(' '):
            in_toolkit = False  # an output section
            continue
        text = text.strip()
        if ':(' in text and text.endswith(')'):
            origin = text.rsplit(':(', 1)[0]
            rlib = re.search(r'([^/]+\.rlib)\(', origin)
            in_toolkit = bool(rlib) and crate_of(rlib.group(1)) in crates
        elif in_toolkit and text in globals_:
            symbols.add(text)
    return symbols, out


# The toolkit script's loaded output sections.
LOADED = ('.text', '.rodata', '.data', '.init_array', '.bss')


def crate_bytes(map_path):
    """{crate: bytes} of what a link map puts in the output's sections, by the crate each input section came from
    (`(own)` for objects of no crate's rlib, `(linker)` for what the linker made)."""
    found, output = {}, None
    for line in Path(map_path).read_text(errors='replace').splitlines():
        m = MAP_LINE.match(line)
        if not m:
            continue
        text = m.group(5)
        if not text.startswith(' '):
            output = text.strip().split()[0]
            continue
        text = text.strip()
        if output not in LOADED or ':(' not in text or not text.endswith(')'):
            continue
        origin = text.rsplit(':(', 1)[0]
        rlib = re.search(r'([^/]+\.rlib)\(', origin)
        crate = crate_of(rlib.group(1)) if rlib else ('(linker)' if origin == '<internal>' else '(own)')
        found[crate] = found.get(crate, 0) + int(m.group(3), 16)
    return dict(sorted(found.items(), key=lambda item: -item[1]))


def note(kind, descriptor):
    """A `Dross` ELF note (dross_rt::StackNote's layout)."""
    name = b'Dross\0'
    return (struct.pack('<III', len(name), len(descriptor), kind) + name.ljust(8, b'\0') + descriptor
            + b'\0' * (-len(descriptor) % 4))


def note_object(path, arch, kind, descriptor):
    """An object holding one note in `.note.dross`, which user/user.ld puts in a program's PT_NOTE."""
    raw = path.with_suffix('.bin')
    raw.write_bytes(note(kind, descriptor))
    run([tool('llvm-objcopy'), '-I', 'binary', '-O', OBJCOPY_FORMAT[arch], '--rename-section',
         '.data=.note.dross,alloc,load,readonly,data,contents', '--set-section-alignment', '.note.dross=4',
         '--strip-all', raw, path])
    data = bytearray(path.read_bytes())
    if arch in OBJECT_FLAGS:
        struct.pack_into('<I', data, 48 if data[4] == 2 else 36, OBJECT_FLAGS[arch])
    # objcopy's section from raw bytes is plain data. As a note (SHT_NOTE) that --gc-sections keeps (SHF_GNU_RETAIN),
    # a program linked without user/user.ld, which names .note.dross, has it too, in a PT_NOTE of the linker's own.
    wide = data[4] == 2
    shoff, = struct.unpack_from('<Q' if wide else '<I', data, 40 if wide else 32)
    shentsize, shnum, shstrndx = struct.unpack_from('<HHH', data, 58 if wide else 46)
    strings, = struct.unpack_from('<Q' if wide else '<I', data, shoff + shstrndx * shentsize + (24 if wide else 16))
    for i in range(shnum):
        at = shoff + i * shentsize
        name, = struct.unpack_from('<I', data, at)
        if data[strings + name:].split(b'\0', 1)[0] == b'.note.dross':
            struct.pack_into('<I', data, at + 4, 7)
            flags, = struct.unpack_from('<Q' if wide else '<I', data, at + 8)
            struct.pack_into('<Q' if wide else '<I', data, at + 8, flags | 0x200000)
            break
    else:
        raise SystemExit(f'{path}: no .note.dross')
    path.write_bytes(data)


def program_notes(path):
    """The `Dross` notes in path's PT_NOTE segments, as (type, descriptor)."""
    data = Path(path).read_bytes()
    wide = data[4] == 2
    phoff, = struct.unpack_from('<Q' if wide else '<I', data, 32 if wide else 28)
    phentsize, phnum = struct.unpack_from('<HH', data, 54 if wide else 42)
    found = []
    for i in range(phnum):
        at = phoff + i * phentsize
        if struct.unpack_from('<I', data, at)[0] != 4:
            continue
        offset, filesz = (struct.unpack_from('<QQQQ', data, at + 8)[::3] if wide else
                          struct.unpack_from('<IIII', data, at + 4)[::3])
        notes, j = data[offset:offset + filesz], 0
        while j + 12 <= len(notes):
            size, length, kind = struct.unpack_from('<III', notes, j)
            body = j + 12 + (-(-size // 4) * 4)
            if notes[j + 12:j + 12 + size] == b'Dross\0':
                found.append((kind, notes[body:body + length]))
            j = body + (-(-length // 4) * 4)
    return found


def toolkit_script(path):
    path.write_text(f"""/* The shared toolkit (desktop/tools/toolkit.py): linked where every process maps it. */
PHDRS {{
    text PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
    note PT_NOTE FLAGS(4);
}}
SECTIONS {{
    . = {TOOLKIT_BASE:#x};
    .text : ALIGN(4K) {{ *(.text .text.*) }} :text
    .rodata : ALIGN(4K) {{ *(.rodata .rodata.*) }} :rodata
    .note.dross : ALIGN(4) {{ KEEP(*(.note.dross)) }} :rodata :note
    .data : ALIGN(4K) {{ *(.data .data.*) *(.got .got.*) }} :data
    .init_array : ALIGN(4K) {{ KEEP(*(.init_array .init_array.*)) }} :data
    .bss : ALIGN(4K) {{ *(.bss .bss.*) *(COMMON) }} :data
    /DISCARD/ : {{ *(.eh_frame*) *(.comment) *(.note*) }}
}}
""")


def loadable_digest(path, *, zero_id=None):
    """The toolkit's identity: SHA-256 of its loadable bytes and where they go, with its own ID note zeroed."""
    data = bytearray(Path(path).read_bytes())
    wide = data[4] == 2
    if zero_id is not None:
        entry = note(TOOLKIT_ID_NOTE, zero_id)
        where = data.find(entry)
        if where < 0 or data.find(entry, where + 1) >= 0:
            raise SystemExit(f'{path}: expected a single toolkit identity note')
        data[where:where + len(entry)] = note(TOOLKIT_ID_NOTE, bytes(ID_BYTES))
    fmt = '<QQQQQQ' if wide else '<IIIIII'
    phoff, phentsize, phnum = ((struct.unpack_from('<Q', data, 32)[0], *struct.unpack_from('<HH', data, 54)) if wide
                               else (struct.unpack_from('<I', data, 28)[0], *struct.unpack_from('<HH', data, 42)))
    digest = hashlib.sha256()
    for i in range(phnum):
        at = phoff + i * phentsize
        kind = struct.unpack_from('<I', data, at)[0]
        if wide:
            _, flags, offset, vaddr, _, filesz, memsz, _ = struct.unpack_from('<IIQQQQQQ', data, at)
        else:
            _, offset, vaddr, _, filesz, memsz, flags, _ = struct.unpack_from('<IIIIIIII', data, at)
        if kind == 1:
            digest.update(struct.pack('<QQQQ', vaddr, filesz, memsz, flags))
            digest.update(data[offset:offset + filesz])
    return digest.digest()[:ID_BYTES]


def set_id(path, identity):
    """Writes the identity into the toolkit's TOOLKIT_ID note, which it was linked with zeroed."""
    data = bytearray(Path(path).read_bytes())
    placeholder = note(TOOLKIT_ID_NOTE, b'\0' * ID_BYTES)
    at = data.find(placeholder)
    if at < 0 or data.find(placeholder, at + 1) >= 0:
        raise SystemExit(f'{path}: no single TOOLKIT_ID note to fill')
    data[at:at + len(placeholder)] = note(TOOLKIT_ID_NOTE, identity)
    Path(path).write_bytes(data)


def sections(path):
    """{name: size} of an ELF file's sections."""
    out = subprocess.run([tool('llvm-readobj'), '--sections', str(path)], capture_output=True, text=True,
                         check=True).stdout
    found = {}
    for block in out.split('Section {')[1:]:
        name = re.search(r'Name: (\S+) \(', block)
        size = re.search(r'Size: (\d+)', block)
        if name and size:
            found[name[1]] = found.get(name[1], 0) + int(size[1])
    return found


def segments(path):
    out = subprocess.run([tool('llvm-readobj'), '--program-headers', str(path)], capture_output=True, text=True,
                         check=True).stdout
    found = []
    for block in out.split('ProgramHeader {')[1:]:
        if 'PT_LOAD' not in block:
            continue
        address = int(re.search(r'VirtualAddress: (0x[0-9A-Fa-f]+)', block)[1], 16)
        filesz = int(re.search(r'FileSize: (\d+)', block)[1])
        memsz = int(re.search(r'MemSize: (\d+)', block)[1])
        found.append((address, filesz, memsz))
    return found


def package_features(manifest=DESKTOP / 'Cargo.toml'):
    """{package: its features} of the desktop's workspace."""
    metadata = json.loads(subprocess.run(['cargo', 'metadata', '--format-version', '1', '--no-deps', '--manifest-path',
                                          str(manifest)], capture_output=True, text=True, check=True).stdout)
    return {package['name']: set(package['features']) for package in metadata['packages']}


def cargo_command(arch, programs, features_of=None):
    """The one cargo command that builds every program in `programs` ({program: the cargo arguments that build it on
    its own: `-p PACKAGE [--no-default-features] [--features F,...] (--bin NAME | --bins)`}), each with the features it
    asks for, so that cargo builds each crate once, with the union of those features: a toolkit holds one build of a
    crate. A package's default features stay on unless its own arguments turn them off."""
    import app_catalog
    features_of = features_of if features_of is not None else package_features()
    packages, features, bins, config = [], set(), [], []
    for program, args in sorted(programs.items()):
        package = args[args.index('-p') + 1]
        if package not in packages:
            packages.append(package)
        if '--no-default-features' not in args and 'default' in features_of.get(package, ()):
            features.add(f'{package}/default')
        if '--features' in args:
            features |= {f if '/' in f else f'{package}/{f}' for f in args[args.index('--features') + 1].split(',') if f}
        # `--bins` builds the package's every program; the toolkit's build only the one asked for.
        bins.append(program)
    if arch in ('riscv64', 'riscv32'):
        config = ['--config', 'profile.release.debug=0']
    return ['cargo', 'build', '--locked', '--manifest-path', 'desktop/Cargo.toml', '--release', *config,
            *app_catalog.native_target(arch), '--no-default-features', *[w for p in packages for w in ('-p', p)],
            *(['--features', ','.join(sorted(features))] if features else []), *[w for b in bins for w in ('--bin', b)]]


def release_directory(arch):
    import app_catalog
    return DESKTOP / 'target' / app_catalog.NATIVE_TARGET[arch] / 'release'


def linker_environment(arch, release):
    """What makes cargo link through link-record, keeping each link's record under RELEASE/link-records."""
    import app_catalog
    triple = Path(app_catalog.NATIVE_TARGET[arch]).name.upper().replace('-', '_')
    return {f'CARGO_TARGET_{triple}_LINKER': str(DESKTOP / 'tools/link-record'),
            'DROSS_LINK_RECORDS': str(release / 'link-records')}


def build(arch, programs, out, environment=None, run_command=subprocess.run):
    """Builds `programs` (as cargo_command takes them) in one cargo invocation and links them against one toolkit in
    OUT; returns {program: its file in OUT}, with oscar-toolkit among them."""
    import app_catalog
    release = release_directory(arch)
    command = cargo_command(arch, programs)
    env = {**os.environ, **(environment or {}), **app_catalog.native_environment(arch), **linker_environment(arch, release)}
    print('$', ' '.join(command), flush=True)
    run_command(command, cwd=DROSS, check=True, env=env)
    summary = link(arch, release, Path(out).resolve(), sorted(programs))
    size = lambda segs: sum(filesz for address, filesz, memsz in segs if filesz)
    print(f'oscar-toolkit {summary["id"]}: {size(summary["toolkit"]) >> 10} KiB, {len(summary["crates"])} crates; '
          + ', '.join(f'{program} {size(entry["static"]) >> 10} -> {size(entry["segments"]) >> 10} KiB'
                      for program, entry in sorted(summary['programs'].items())), flush=True)
    return {name: Path(out).resolve() / name for name in [*programs, 'oscar-toolkit']}


def link(arch, release, out, programs):
    out.mkdir(parents=True, exist_ok=True)
    records = find_records(release, programs)
    defining = [r for r in records.values() if DEFINING_CRATE in r.rlibs]
    if not defining:
        raise SystemExit(f'none of {", ".join(programs)} links {DEFINING_CRATE}: no toolkit to make')
    crates = set.intersection(*(set(r.rlibs) for r in defining))
    # One build of each: two programs with different builds of a crate (cargo built them in separate invocations, with
    # different features) would each need their own, and a toolkit holds one.
    builds = {}
    for program, record in records.items():
        for crate, path in record.rlibs.items():
            if crate in crates and builds.setdefault(crate, (path, program))[0] != path:
                raise SystemExit(f'{crate}: {program} links {Path(path).name}, {builds[crate][1]} '
                                 f'{Path(builds[crate][0]).name}; build the programs in one cargo invocation')
    with tempfile.TemporaryDirectory(prefix='toolkit-') as temporary:
        work = Path(temporary)
        rlibs = {}
        for record in records.values():
            rlibs.update({crate: path for crate, path in record.rlibs.items() if crate in crates})
        # The allocator's error handler and its marker are made for each program, not by a crate: the toolkit takes
        # one program's (they are the same for every program one compiler links).
        shim = next((word for record in records.values() for word in record.args if word.endswith('.o')
                     and any('___rust_alloc_error_handler' in name for name in nm_defined(word, extern_only=True))), None)
        globals_ = linked_globals([*rlibs.values(), *([shim] if shim else [])])
        roots = set()
        for program, record in records.items():
            (work / program).mkdir()
            symbols, full = live_toolkit_symbols(record, crates, globals_, work / program)
            roots |= symbols
        toolkit_script(work / 'toolkit.ld')
        note_object(work / 'id.o', arch, TOOLKIT_ID_NOTE, b'\0' * ID_BYTES)
        (work / 'roots').write_text(''.join(f'-u\n{name}\n' for name in sorted(roots)))
        toolkit = out / 'oscar-toolkit'
        lld(['--gc-sections', '-O1', '-z', 'noexecstack', '-z', 'max-page-size=4096', '--no-undefined', '--entry=0',
             f'-Map={out / "oscar-toolkit.map"}', '-T', work / 'toolkit.ld',
             '-o', toolkit, f'@{work / "roots"}', work / 'id.o', *([shim] if shim else []), '--start-group',
             *sorted(rlibs.values()), '--end-group'])
        # Nothing runs a toolkit's constructors, and its statics are each process's plain data: a crate that needs
        # either can't be in it.
        unsupported = [name for name, size in sections(toolkit).items() if size and (
            name.startswith(('.init_array', '.fini_array', '.ctors', '.dtors', '.tdata', '.tbss')))]
        if unsupported:
            raise SystemExit(f'{toolkit}: {", ".join(unsupported)}: constructors or thread-local data, which a toolkit '
                             'cannot have')
        identity = loadable_digest(toolkit)
        set_id(toolkit, identity)
        exported = {name: addresses for name, addresses in nm_defined(toolkit).items() if name in globals_}
        twice = sorted(name for name, addresses in exported.items() if len(set(addresses)) > 1)
        if twice:
            raise SystemExit(f'{toolkit}: {len(twice)} global names at two addresses, such as {twice[0]}')
        imports = work / 'toolkit-imports.ld'
        imports.write_text(''.join(f'PROVIDE("{name}" = {addresses[0]:#x});\n' for name, addresses in sorted(exported.items())))
        shutil.copyfile(imports, out / 'toolkit-imports.ld')
        note_object(work / 'needs.o', arch, TOOLKIT_NOTE, identity)
        top = min(address for address, _, _ in segments(toolkit))
        summary = {'arch': arch, 'base': TOOLKIT_BASE, 'id': identity.hex(), 'crates': sorted(crates),
                   'toolkit': segments(toolkit), 'crate_bytes': crate_bytes(out / 'oscar-toolkit.map'), 'programs': {}}
        for program, record in records.items():
            path = out / program
            lld([*record.without(crates), '-o', path, work / 'needs.o', imports])
            if (TOOLKIT_NOTE, identity) not in program_notes(path):
                raise SystemExit(f'{program}: no TOOLKIT note in its PT_NOTE: the kernel would start it without the '
                                 'toolkit it calls')
            end = max(address + memsz for address, _, memsz in segments(path))
            if end > top:
                raise SystemExit(f'{program} reaches {end:#x}, past the toolkit at {top:#x}')
            summary['programs'][program] = {'segments': segments(path),
                                            'static': segments(work / program / 'full')}
    (out / 'toolkit.json').write_text(json.dumps(summary, indent=1) + '\n')
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest='command', required=True)
    p = sub.add_parser('link')
    p.add_argument('--arch', choices=sorted(OBJCOPY_FORMAT), required=True)
    p.add_argument('--release', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('programs', nargs='+')
    args = parser.parse_args()
    summary = link(args.arch, args.release.resolve(), args.out.resolve(), args.programs)
    size = lambda segs: sum(filesz for address, filesz, memsz in segs if filesz)
    print(f'oscar-toolkit {summary["id"]}: {size(summary["toolkit"]) >> 10} KiB loaded, {len(summary["crates"])} crates')
    for program, entry in summary['programs'].items():
        print(f'  {program}: {size(entry["segments"]) >> 10} KiB, was {size(entry["static"]) >> 10} KiB')


if __name__ == '__main__':
    main()
