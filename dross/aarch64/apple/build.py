#!/usr/bin/env python3
"""Build RAM-loaded Oscar for J413's inherited framebuffer."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'rv64'))
from pack import pack
from module import compact


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, default=ROOT / 'target/apple-m2-os')
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)

    def run(*command):
        subprocess.run(command, cwd=ROOT, check=True)

    run('sh', 'aarch64/build.sh', 'rv-smoke')
    run('cargo', 'build', '--locked', '--release', '--target', 'aarch64-unknown-none', '-p', 'init', '-p', 'dross-serviced')
    packages = [('oscar-desktop-native', 'native'), ('oscar-launcher', 'native'), ('oscar-resources', 'native'),
                ('oscar-notepad', 'app'), ('oscar-scrawl', 'app'), ('oscar-ui-native', 'native')]
    for package, feature in packages:
        run('cargo', 'build', '--locked', '--release', '--manifest-path', 'desktop/Cargo.toml',
            '--target', 'aarch64-unknown-none', '-p', package, '--features', feature, '--bins')
    programs = ['oscar-session', 'oscar-windowd', 'oscar-launcher', 'oscar-resourced', 'oscar-notepad', 'oscar-scrawl',
                'oscar-controls']
    modules = [('init', ROOT / 'target/aarch64-unknown-none/release/init'),
               ('serviced', ROOT / 'target/aarch64-unknown-none/release/serviced')]
    modules += [(name, ROOT / 'desktop/target/aarch64-unknown-none/release' / name) for name in programs]
    images = []
    for name, path in modules:
        header = path.read_bytes()[:20]
        if header[:6] != b'\x7fELF\x02\x01' or int.from_bytes(header[18:20], 'little') != 183:
            raise SystemExit(f'{name}: expected an AArch64 ELF executable')
        image = out / 'modules' / (name + '.elf')
        image.parent.mkdir(exist_ok=True)
        image.write_bytes(compact(path.read_bytes()))
        images.append((name, image))
    modules = images
    fonts = sorted([*(ROOT / 'desktop/fonts').glob('*.ttf'), *(ROOT / 'desktop/fonts').glob('*.otf')])
    modules += [(font.name, font) for font in fonts]
    # The resource service's files besides the fonts (desktop_graph.resources_pack): the CA roots and the word list.
    sys.path.insert(0, str(ROOT / 'desktop/tools'))
    import desktop_graph
    (out / 'resources.pack').write_bytes(desktop_graph.resources_pack())
    modules += [('resources.pack', out / 'resources.pack')]
    grants = ' '.join(f'@module/{name}=module/{name}' for name in ('oscar-notepad', 'oscar-scrawl', 'oscar-controls'))
    font_args = ' '.join(f'@module/{font.name}=file/{font.name}' for font in fonts)
    # Native apps and immutable modules need no Unix personality or mass-storage driver for initial display bring-up.
    # The apps' fonts and word list come from the resource service, through the launcher's view of it.
    configuration = f'''channel seat
channel launch
channel services
channel resourcesadmin
broker @services=view/desktop %rules/desktop=desktop/resources:resources @resourcesadmin=admin/resources
service oscar-resourced @resourcesadmin=admin @module/resources.pack=pack {font_args}
native oscar-session @module/oscar-windowd=module/oscar-windowd @display=display @seat=input @launch=launcher %app=none %width=$display-width %height=$display-height %stride=$display-stride %offset=$display-offset %format=$display-format %scale=2
native oscar-launcher @launch=windowd @services=services {grants} {font_args} %start=notepad %epoch=$boot-epoch
sleep 604800000
reboot
'''
    conf = out / 'init.conf'
    conf.write_text(configuration)
    modules += [('init.conf', conf)]
    # Require m1n1's fresh firmware entropy on every load, rather than reusing entropy from a stored bundle.
    pack(out / 'desktop.bundle', modules, include_entropy=False)
    shutil.copyfile(ROOT / 'target/dross-aarch64.Image', out / 'kernel.Image')
    manifest = {
        'source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
        'dirty': bool(subprocess.check_output(['git', 'status', '--porcelain'], cwd=ROOT, text=True)),
        'board': 'apple,j413', 'display': 'inherited framebuffer, 10-bit conversion, scale 2',
        'modules': {name: {'bytes': path.stat().st_size, 'sha256': hashlib.sha256(path.read_bytes()).hexdigest()}
                    for name, path in modules},
        'files': {name: {'bytes': (out / name).stat().st_size, 'sha256': hashlib.sha256((out / name).read_bytes()).hexdigest()}
                  for name in ('kernel.Image', 'desktop.bundle')},
    }
    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    print(out, flush=True)


if __name__ == '__main__':
    main()
