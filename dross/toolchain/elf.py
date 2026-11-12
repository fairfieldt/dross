"""Check the native loader contract and retain equivalent compact boot images."""
import hashlib
import importlib.util
from pathlib import Path
import struct
import subprocess

MACHINE = {'x86_64': 62, 'aarch64': 183, 'riscv64': 243}
NATIVE_TARGET = {'x86_64': 'x86_64-unknown-none', 'aarch64': 'aarch64-unknown-none',
                 'riscv64': 'riscv64gc-unknown-none-elf'}


def check(path, arch):
    identity = load_identity(path, arch)
    return {'machine': identity['machine'], 'entry': identity['entry'],
            'load_segments': len(identity['segments'])}


def load_identity(path, arch):
    """Identify everything the native ELF loader maps, excluding file offsets."""
    path = Path(path)
    data = path.read_bytes()
    if len(data) < 64 or data[:6] != b'\x7fELF\x02\x01':
        raise ValueError(f'{path}: expected a little-endian ELF64 image')
    kind, machine = struct.unpack_from('<HH', data, 16)
    if kind != 2 or machine != MACHINE[arch]:
        raise ValueError(f'{path}: expected ET_EXEC for {arch}')
    entry, phoff = struct.unpack_from('<QQ', data, 24)
    width, count = struct.unpack_from('<HH', data, 54)
    if width != 56 or count == 0 or count > 64 or phoff + width * count > len(data):
        raise ValueError(f'{path}: invalid program header table')
    executable_entry = False
    loads = []
    for index in range(count):
        tag, flags, offset, address, physical, filesz, memsz, alignment = struct.unpack_from('<IIQQQQQQ', data, phoff + index * width)
        if tag in (2, 3):
            raise ValueError(f'{path}: native images cannot require a dynamic loader')
        if tag == 1:
            if filesz > memsz or offset + filesz > len(data):
                raise ValueError(f'{path}: invalid load segment')
            loads.append({'address': address, 'physical_address': physical,
                          'flags': flags, 'file_bytes': filesz, 'memory_bytes': memsz,
                          'alignment': alignment,
                          'content_sha256': hashlib.sha256(data[offset:offset + filesz]).hexdigest()})
            executable_entry |= flags & 1 != 0 and address <= entry < address + memsz
    if not executable_entry:
        raise ValueError(f'{path}: entry point is outside executable load segments')
    return {'ident': data[:16].hex(), 'kind': kind, 'machine': machine,
            'version': struct.unpack_from('<I', data, 20)[0], 'entry': entry,
            'flags': struct.unpack_from('<I', data, 48)[0], 'segments': loads}


def compare_loads(original, staged, arch):
    """Reject a staging transform that changes native loading or execution."""
    identity = load_identity(original, arch)
    if load_identity(staged, arch) != identity:
        raise ValueError(f'{staged}: stripped image changed native ELF load semantics')
    return identity


def stage_stripped(original, staged, arch):
    """Strip into a new retained copy, never modifying the original executable."""
    original, staged = Path(original).resolve(), Path(staged).resolve()
    if original == staged or staged.exists():
        raise ValueError(f'{staged}: staging requires a new path distinct from the original')
    check(original, arch)
    original_bytes = original.read_bytes()
    original_sha = hashlib.sha256(original_bytes).hexdigest()
    staged.parent.mkdir(parents=True, exist_ok=True)
    namespace_path = Path(__file__).parent / 'mesa/gpu_namespace.py'
    spec = importlib.util.spec_from_file_location('native_elf_objcopy', namespace_path)
    namespace = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(namespace)
    tool = namespace.objcopy_tool()
    command = [str(tool), '--strip-all', str(original), str(staged)]
    # Use the selected Rust toolchain's prebuilt LLVM tool. Zig's objcopy builds
    # a host helper on first use and depends on the host platform's C SDK.
    subprocess.run(command, check=True)
    if hashlib.sha256(original.read_bytes()).hexdigest() != original_sha:
        raise ValueError(f'{original}: original executable changed during staging')
    identity = compare_loads(original, staged, arch)
    staged_bytes = staged.read_bytes()
    return {'command': command, 'original': str(original), 'staged': str(staged),
            'tool': {'path': str(tool), 'sha256': hashlib.sha256(tool.read_bytes()).hexdigest(),
                     'version': subprocess.check_output([str(tool), '--version'], text=True)},
            'original_sha256': original_sha,
            'staged_sha256': hashlib.sha256(staged_bytes).hexdigest(),
            'original_bytes': len(original_bytes), 'staged_bytes': len(staged_bytes),
            'load_identity': identity}
