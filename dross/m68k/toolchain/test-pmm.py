#!/usr/bin/env python3
"""Reproduce the optimized shared-PMM failure, using the pinned local LLVM on q800."""
import json
import os
from pathlib import Path
import shlex
import subprocess
import tempfile

DROSS = Path(__file__).resolve().parents[2]
TOOLCHAIN = DROSS/'m68k/toolchain'
GNU = DROSS/'m68k/kernel'

PROBE = r'''
#![no_std]
#![no_main]
use pmm::{Frames, FRAME};
unsafe extern "C" {
    fn print(text: *const u8);
    fn hex(n: u32);
    fn halt() -> !;
    fn serial_init();
}
fn say(text: &[u8]) { unsafe { print(text.as_ptr()); } }
#[unsafe(no_mangle)]
extern "C" fn kernel_main(_: u32) -> ! {
    unsafe { serial_init(); }
    let mut bits = [0; Frames::words_for(128 * FRAME)];
    let mut f = Frames::new(&mut bits);
    f.release(33 * FRAME, 126 * FRAME);
    f.reserve(124 * FRAME, 126 * FRAME);
    let free = f.free_frames();
    say(b"q800: PMM free=\0");
    unsafe { hex(free as u32); }
    let address = f.alloc(1, FRAME, u64::MAX);
    say(b"; allocated=\0");
    unsafe { hex(address.unwrap_or(u64::MAX) as u32); }
    if free == 91 && address == Some(33 * FRAME) {
        say(b"\nPASS pmm\n\0");
    } else {
        say(b"\nFAIL pmm\n\0");
    }
    unsafe { halt() }
}
#[unsafe(no_mangle)] extern "C" fn syscall() {}
#[unsafe(no_mangle)] extern "C" fn fault() -> ! { unsafe { halt() } }
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! { unsafe { halt() } }
'''


def main():
    version = subprocess.check_output(['python3', TOOLCHAIN/'llvm.py', '--version'], text=True).strip()
    build = DROSS/'target/q800-llvm'/f'build-{version}'
    stamp = build/'patch.version'
    if not (build/'lib/libLLVM.dylib').is_file() or not stamp.exists() or stamp.read_text().strip() != version:
        raise SystemExit('build the local LLVM first: python3 m68k/toolchain/llvm.py')
    with tempfile.TemporaryDirectory(prefix='q800-pmm-', dir=DROSS/'target') as directory:
        work = Path(directory)
        (work/'src').mkdir()
        (work/'src/main.rs').write_text(PROBE)
        (work/'Cargo.toml').write_text(f'''[package]
name = "q800-pmm-check"
version = "0.1.0"
edition = "2024"
[workspace]
[dependencies]
pmm = {{ path = {json.dumps(str(DROSS/'pmm'))} }}
[profile.release]
panic = "abort"
codegen-units = 1
''')
        objects = []
        for name in ['start.S', 'quadra.c']:
            obj = work/(name + '.o')
            subprocess.run(['m68k-elf-gcc', '-m68040', '-Os', '-ffreestanding', '-c', GNU/name, '-o', obj],
                           check=True)
            objects.append(obj)
        link = ['-m68040', '-nostdlib', f'-T{GNU/"link.ld"}', *objects]
        flags = ['-C', 'target-cpu=M68040', '-C', 'code-model=large', '-C', 'linker=m68k-elf-gcc']
        for arg in link:
            flags.extend(['-C', f'link-arg={arg}'])
        env = os.environ | {'CARGO_TARGET_DIR': str(work/'build'),
                            'CARGO_ENCODED_RUSTFLAGS': '\x1f'.join(flags),
                            'DROSS_M68K_LLVM': str(build/'lib'),
                            'RUSTC_WRAPPER': str(TOOLCHAIN/'rustc-wrapper.sh')}
        subprocess.run(['cargo', '+nightly-2026-12-12', 'build', '--manifest-path', work/'Cargo.toml',
                        '--release', '--target', 'm68k-unknown-none-elf',
                        '-Zbuild-std=core', '-Zbuild-std-features=compiler-builtins-mem'], check=True, env=env)
        binary = work/'build/m68k-unknown-none-elf/release/q800-pmm-check'
        command = ['qemu-system-m68k', '-M', 'q800', '-cpu', 'm68040', '-accel', 'tcg', '-m', '32M',
                   '-display', 'none', '-monitor', 'none', '-serial', 'stdio', '-serial', 'null',
                   '-nic', 'none', '-no-reboot', '-kernel', binary]
        print('+', shlex.join(map(str, command)), flush=True)
        with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as vm:
            try:
                log = vm.communicate(timeout=2)[0]
            except subprocess.TimeoutExpired:
                vm.terminate()
                try:
                    log = vm.communicate(timeout=2)[0]
                except subprocess.TimeoutExpired:
                    vm.kill()
                    log = vm.communicate()[0]
        print(log.decode(errors='replace'))
        if b'PASS pmm' not in log:
            raise SystemExit('optimized shared PMM did not pass on q800')


if __name__ == '__main__':
    main()
