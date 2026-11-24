"""Rename the GPU closure's unmangled OS and public GL symbols in real ELF objects.

Preprocessor aliases are unsuitable here: C++ members such as stream.read and
the C struct stat tag must keep their normal names. The shared native-gpu map
is applied after compilation, before an object can enter a static archive.
"""
import os
import shutil
from pathlib import Path
import re
import subprocess
import struct


def is_public_gl_name(name):
    return re.fullmatch(r'gl[A-Z][A-Za-z_0-9]*', name) is not None


def public_gl_symbols(path):
    """Global/weak GL definitions and references, never strings or C++ names.

    Reading the real relocatable ELF avoids a subprocess for every Mesa object.
    All supported architectures use ELF64; ELF32 remains supported by this
    shared object boundary. Reject malformed tables before producing an archive.
    """
    require_elf_object(path)
    data = path.read_bytes()
    wide = data[4] == 2
    order = '<' if data[5] == 1 else '>'

    def fields(fmt, offset):
        size = struct.calcsize(order + fmt)
        if offset < 0 or offset + size > len(data):
            raise ValueError(f'{path}: truncated ELF table')
        return struct.unpack_from(order + fmt, data, offset)

    section_offset = fields('Q' if wide else 'I', 40 if wide else 32)[0]
    section_size, section_count = fields('HH', 58 if wide else 46)
    expected_section_size = 64 if wide else 40
    if section_size != expected_section_size or not section_offset:
        raise ValueError(f'{path}: unsupported ELF section table')

    def section(index):
        entry = section_offset + index * section_size
        return fields('IIQQQQIIQQ' if wide else 'IIIIIIIIII', entry)

    if section_count == 0:
        section_count = section(0)[5]
    if not section_count or section_count > (len(data) - section_offset) // section_size:
        raise ValueError(f'{path}: invalid ELF section count')

    def contents(offset, size):
        if offset > len(data) or size > len(data) - offset:
            raise ValueError(f'{path}: truncated ELF section')
        return data[offset:offset + size]

    result = set()
    for index in range(section_count):
        entry = section(index)
        if entry[1] != 2:  # SHT_SYMTAB
            continue
        offset, size, link, entry_size = entry[4], entry[5], entry[6], entry[9]
        if entry_size != (24 if wide else 16) or size % entry_size or link >= section_count:
            raise ValueError(f'{path}: invalid ELF symbol table')
        strings = section(link)
        if strings[1] != 3:  # SHT_STRTAB
            raise ValueError(f'{path}: invalid ELF symbol string table')
        names = contents(strings[4], strings[5])
        contents(offset, size)
        for at in range(offset, offset + size, entry_size):
            name_offset = fields('I', at)[0]
            binding = data[at + (4 if wide else 12)] >> 4
            if binding not in (1, 2):  # STB_GLOBAL, STB_WEAK
                continue
            end = names.find(b'\0', name_offset)
            if name_offset >= len(names) or end < 0:
                raise ValueError(f'{path}: invalid ELF symbol name')
            name = names[name_offset:end]
            if re.fullmatch(rb'gl[A-Z][A-Za-z_0-9]*', name):
                result.add(name.decode('ascii'))
    return result


def read_map(path):
    path = Path(path)
    if not path.is_absolute() or not path.is_file():
        raise ValueError('GPU symbol map must be an existing absolute path')
    pairs = []
    for number, line in enumerate(path.read_text().splitlines(), 1):
        line = line.partition('#')[0].strip()
        if not line:
            continue
        fields = line.split()
        if (len(fields) != 2 or
                any(not re.fullmatch(r'[A-Za-z_][A-Za-z_0-9]*', field) for field in fields) or
                not fields[1].startswith('dross_gpu_')):
            raise ValueError(f'{path}:{number}: expected OS-symbol dross_gpu_symbol')
        pairs.append(tuple(fields))
    if not pairs or len({p[0] for p in pairs}) != len(pairs) or len({p[1] for p in pairs}) != len(pairs):
        raise ValueError('GPU symbol map must be nonempty with unique source and destination names')
    if {p[0] for p in pairs} & {p[1] for p in pairs}:
        raise ValueError('GPU symbol map must not contain rename chains')
    return pairs


def build_objcopy():
    """The objcopy the Mesa builds rename GPU symbols with: Homebrew's LLVM 20 on the Mac, else objcopy_tool()."""
    homebrew = Path('/opt/homebrew/opt/llvm@20/bin/llvm-objcopy')
    return objcopy_tool(homebrew if homebrew.is_file() else None)


def objcopy_tool(selected=None):
    if selected is None:
        sysroot = Path(subprocess.check_output(['rustc', '--print', 'sysroot'], text=True).strip())
        choices = list(sysroot.glob('lib/rustlib/*/bin/llvm-objcopy'))
        if len(choices) > 1:
            raise ValueError('more than one llvm-objcopy in the Rust sysroot; specify --dross-gpu-objcopy')
        selected = choices[0] if choices else shutil.which('llvm-objcopy')
        if selected is None:
            raise ValueError('install the pinned Rust llvm-tools component, or llvm-objcopy, or specify --dross-gpu-objcopy')
    tool = Path(selected)
    if not tool.is_absolute() or not tool.is_file() or not os.access(tool, os.X_OK):
        raise ValueError('GPU objcopy must be an existing absolute executable path')
    return tool.resolve()


def object_output(arguments):
    """Configuration/link probes are unchanged; only explicit -c outputs rename."""
    if '-c' not in arguments or any(flag in arguments for flag in ['-E', '-S', '-fsyntax-only']):
        return None
    if any(flag == '-emit-llvm' or flag == '-flto' or flag.startswith('-flto=') for flag in arguments):
        raise ValueError('GPU object namespacing requires ordinary ELF objects, without LTO')
    outputs = []
    for index, flag in enumerate(arguments):
        if flag == '-o':
            if index + 1 == len(arguments):
                raise ValueError('-o requires a path')
            outputs.append(arguments[index + 1])
        elif flag.startswith('-o') and len(flag) > 2:
            outputs.append(flag[2:])
    if len(outputs) != 1 or outputs[0] == '-':
        raise ValueError('GPU compilation requires exactly one explicit -o object path')
    return Path(outputs[0])


def require_elf_object(path):
    with path.open('rb') as stream:
        header = stream.read(20)
    if (len(header) != 20 or header[:4] != b'\x7fELF' or header[4] not in [1, 2] or
            header[5] not in [1, 2] or
            int.from_bytes(header[16:18], 'little' if header[5] == 1 else 'big') != 1):
        raise ValueError(f'{path}: GPU namespace input must be a relocatable ELF object')


def rewrite_object(output, mapping, tool):
    require_elf_object(output)
    temporary = output.with_name(f'.{output.name}.gpu-{os.getpid()}')
    gl_mapping = temporary.with_name(temporary.name + '.map')
    try:
        # Mesa's public GL ABI is private to its provider. ANGLE retains the
        # application's gl* entry points; native Mesa consumers use getproc.
        # Rename both definitions and undefined references in every object, so
        # dispatch-table function pointers follow the same boundary as calls.
        names = public_gl_symbols(output)
        selected = mapping
        if names:
            pairs = read_map(mapping)
            mapped = {before for before, _ in pairs}
            pairs += [(name, 'dross_gpu_' + name) for name in sorted(names - mapped)]
            gl_mapping.write_text(''.join(f'{before} {after}\n' for before, after in pairs))
            selected = gl_mapping
        subprocess.run([str(tool), '--redefine-syms=' + str(selected),
                        str(output), str(temporary)], check=True)
        require_elf_object(temporary)
        temporary.replace(output)
    except BaseException:
        # A failed namespace step must never leave an apparently usable object
        # with unprefixed calls to the application's file or VM implementation.
        output.unlink(missing_ok=True)
        raise
    finally:
        temporary.unlink(missing_ok=True)
        gl_mapping.unlink(missing_ok=True)
