#!/usr/bin/env python3
"""Make a synthetic parser fixture, never an authorized boot device tree."""
import argparse
import hashlib
import pathlib
import shutil
import subprocess

ROOT = pathlib.Path(__file__).resolve().parents[5]
BASELINE_SHA256 = 'b1ad35f2a9b8b012112429e0c789261dc37d88bec2c24d3d1df291f1530d2577'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--input', type=pathlib.Path, required=True)
    parser.add_argument('--output', type=pathlib.Path, required=True)
    args = parser.parse_args()
    source, output = args.input.resolve(), args.output.resolve()
    if not output.is_relative_to(ROOT / 'target') or output.exists() or output == source:
        parser.error('--output must be a NEW fixture under this checkout target/')
    if hashlib.sha256(source.read_bytes()).hexdigest() != BASELINE_SHA256:
        parser.error('input must be the qualified legacy J413 DTB')
    tool = shutil.which('fdtput')
    if not tool:
        parser.error('install dtc/fdtput for this host-only parser fixture')
    output.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, output)
    for node, name, values in [
        ('/soc/smc@23e400000/gpio', 'phandle', ['f0000013']),
        ('/soc/pcie@690000000/pci@0,0', 'pwren-gpios', ['f0000013', 'd', '0']),
        ('/soc/pcie@690000000', 'power-domains', ['7e', '6d']),
    ]:
        subprocess.run([tool, '-t', 'x', str(output), node, name, *values], check=True)
    print('Synthetic parser fixture SHA256 ' + hashlib.sha256(output.read_bytes()).hexdigest())


if __name__ == '__main__':
    main()
