"""Build/stage selection shared by the Unix userland scripts."""
from dataclasses import dataclass
from pathlib import Path
import subprocess
import sys
import tempfile

DROSS = Path(__file__).resolve().parent.parent


@dataclass(frozen=True)
class Architecture:
    name: str
    native: str
    linux: str
    machine: int
    # Alpine's minirootfs, for musl's dynamic linker. Empty where Alpine's programs need a newer CPU than this root's.
    alpine_sha256: str
    # The kernel's own target, where the architecture's native one uses registers the kernel keeps off.
    kernel_target: str = ''
    # Zig's target and CPU, where it does not call the architecture as this tree does (unix/cc has the same).
    zig_target: tuple = ()
    # musl's name for the architecture, in its dynamic linker's.
    musl: str = ''
    bits: int = 64
    # The folder of this tree's own specifications of the native targets, which Rust has no standard library for.
    target_specs: str = ''
    # A script that finds instructions the architecture's oldest machines lack in programs and libraries, by path.
    instruction_check: str = ''
    # Whether the root's programs go in without symbols and debug sections, for machines with little memory.
    strip: bool = False

    @property
    def kernel(self) -> str:
        return self.kernel_target or self.native

    @property
    def zig(self) -> list:
        return list(self.zig_target) or ['-target', f'{self.name}-linux-musl']

    @property
    def loader(self) -> str:
        return f'ld-musl-{self.musl or self.name}.so.1'

    def cargo_target(self, target: str) -> list:
        """Cargo's arguments to build for the native or kernel `target`."""
        if not self.target_specs:
            return ['--target', target]
        return ['--target', str(DROSS / self.target_specs / f'{target}.json'), '-Zjson-target-spec',
                '-Zbuild-std=core,alloc,compiler_builtins', '-Zbuild-std-features=compiler-builtins-mem']

    def output(self, here: Path) -> Path:
        # Existing x86 scripts and hardware staging keep their established path.
        return here / 'target' if self.name == 'x86_64' else here / 'target' / self.name

    def check_elf(self, data: bytes, name: str):
        """Refuses an ELF for another architecture. `data` may be only the file's first 20 bytes."""
        if data[:4] != b'\x7fELF':
            return
        if data[:6] != b'\x7fELF' + bytes([self.bits // 32, 1]) or int.from_bytes(data[18:20], 'little') != self.machine:
            raise SystemExit(f'{name}: expected {self.name} ELF{self.bits} little-endian executable')

    def check_instructions(self, programs: dict):
        """Refuses `programs` (name: an ELF's contents) if any has an instruction this architecture's machines lack."""
        if not self.instruction_check or not programs:
            return
        with tempfile.TemporaryDirectory() as folder:
            for name, data in programs.items():
                path = Path(folder, name)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
            run = subprocess.run([sys.executable, '-B', DROSS / self.instruction_check, *(Path(folder, name) for name in programs)],
                                 capture_output=True, text=True)
        if run.returncode:
            report = (run.stdout + run.stderr).replace(folder + '/', '')
            raise SystemExit(f'{self.name}: a program has instructions its machines lack ({self.instruction_check}):\n{report}')


ARCHITECTURES = {
    'x86_64': Architecture('x86_64', 'x86_64-unknown-none', 'x86_64-unknown-linux-musl', 62,
                         'f8e1cafba9b1b283b5d30d06f9885c8d2bc161ffe9083ade8e2e157813a53407'),
    'riscv64': Architecture('riscv64', 'riscv64gc-unknown-none-elf', 'riscv64gc-unknown-linux-musl', 243,
                          '9714553757e7bf645eff5dcc52bdd206f358a7bed77874842567852e8326a51d'),
    'aarch64': Architecture('aarch64', 'aarch64-unknown-none', 'aarch64-unknown-linux-musl', 183,
                          '4d3f80afaebd447c5591a63a73bde380a149fe8b2d85488cafabb2ff97551f50', 'aarch64-unknown-none-softfloat'),
    # 32-bit x86 for any Pentium (i586/README.md). Alpine's x86 is for a 686: its musl has FUCOMI and its BusyBox
    # SSE2, so unix/build.py builds musl's dynamic linker from source instead.
    'i586': Architecture('i586', 'i586-unknown-none', 'i586-unknown-linux-musl', 3, '',
                         kernel_target='i586-unknown-none-softfloat', zig_target=('-target', 'x86-linux-musl', '-mcpu=pentium'),
                         musl='i386', bits=32, target_specs='i586', instruction_check='i586/check-instructions.py',
                         strip=True),
}
