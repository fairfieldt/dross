"""Rename only the GPU closure's unmangled OS symbols in real ELF objects.

Preprocessor aliases are unsuitable here: C++ members such as stream.read and
the C struct stat tag must keep their normal names. The shared native-gpu map
is applied after compilation, before an object can enter a static archive.
"""
import os
import shutil
from pathlib import Path
import re
import subprocess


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
    try:
        subprocess.run([str(tool), '--redefine-syms=' + str(mapping),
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
