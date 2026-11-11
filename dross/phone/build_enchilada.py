#!/usr/bin/env python3
"""Build the finite native kernel/init boot tested on the OnePlus 6 A6003."""
import argparse
import os
from pathlib import Path
import subprocess
import sys

import abl_sim
import enchilada_dtb
import fdt
import mkboot

ROOT = Path(__file__).resolve().parents[1]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--stock-dtb', type=Path, required=True)
    p.add_argument('--mainline-dtb', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    out = a.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    tree = enchilada_dtb.adapt(fdt.parse(a.stock_dtb.read_bytes()),
                              fdt.parse(a.mainline_dtb.read_bytes()))
    (out / 'dross-enchilada.dtb').write_bytes(tree.pack())

    def run(*args, env=None):
        subprocess.run([str(v) for v in args], cwd=ROOT, env=env, check=True)

    # Keep artifacts in this task's output, including Cargo's intermediate files.
    env = dict(os.environ, CARGO_TARGET_DIR=str(out / 'cargo'))
    run('cargo', 'build', '--locked', '--release', '--target',
        'aarch64-unknown-none', '-p', 'init', env=env)
    run(sys.executable, 'rv64/module.py',
        out / 'cargo/aarch64-unknown-none/release/init', out / 'init.elf')
    env['DROSS_A64_INIT'] = str(out / 'init.elf')
    run('cargo', 'build', '--locked', '--release', '--target',
        'aarch64-unknown-none-softfloat', '-p', 'dross', env=env)
    run(sys.executable, 'aarch64/image.py',
        out / 'cargo/aarch64-unknown-none-softfloat/release/dross', out / 'dross.Image')
    (out / 'init.conf').write_text('sleep 15000\nreboot\n')
    # Generate new entropy on every invocation, including subsequent physical boots.
    run(sys.executable, 'rv64/pack.py', out / 'native.bundle',
        f'init={out / "init.elf"}', f'init.conf={out / "init.conf"}')
    image = mkboot.build((out / 'dross.Image').read_bytes(), tree.pack(),
                         (out / 'native.bundle').read_bytes())
    abl_sim.load(image, 8)
    target = out / 'dross-enchilada.img'
    target.write_bytes(image)
    print(f'{target}: {len(image)} bytes; no phone commands were run')


if __name__ == '__main__':
    main()
