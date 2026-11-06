"""Build/stage selection shared by the Unix userland scripts."""
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class Architecture:
    name: str
    native: str
    linux: str
    machine: int
    alpine_sha256: str
    # The kernel's own target, where the architecture's native one uses registers the kernel keeps off.
    kernel_target: str = ''

    @property
    def kernel(self) -> str:
        return self.kernel_target or self.native

    def output(self, here: Path) -> Path:
        # Existing x86 scripts and hardware staging keep their established path.
        return here / 'target' if self.name == 'x86_64' else here / 'target' / self.name

    def check_elf(self, data: bytes, name: str):
        if data[:4] != b'\x7fELF':
            return
        if data[:6] != b'\x7fELF\x02\x01' or int.from_bytes(data[18:20], 'little') != self.machine:
            raise SystemExit(f'{name}: expected {self.name} ELF64 little-endian executable')


ARCHITECTURES = {
    'x86_64': Architecture('x86_64', 'x86_64-unknown-none', 'x86_64-unknown-linux-musl', 62,
                         'f8e1cafba9b1b283b5d30d06f9885c8d2bc161ffe9083ade8e2e157813a53407'),
    'riscv64': Architecture('riscv64', 'riscv64gc-unknown-none-elf', 'riscv64gc-unknown-linux-musl', 243,
                          '9714553757e7bf645eff5dcc52bdd206f358a7bed77874842567852e8326a51d'),
    'aarch64': Architecture('aarch64', 'aarch64-unknown-none', 'aarch64-unknown-linux-musl', 183,
                          '4d3f80afaebd447c5591a63a73bde380a149fe8b2d85488cafabb2ff97551f50', 'aarch64-unknown-none-softfloat'),
}
