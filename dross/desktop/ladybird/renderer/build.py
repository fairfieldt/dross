#!/usr/bin/env python3
"""Build Ladybird's pinned Skia raster and Ganesh GL backends for native Dross."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import subprocess
import sys
import zipfile

HERE = Path(__file__).resolve().parent
SDK = HERE.parents[2]/'toolchain'
sys.path.insert(0, str(HERE.parent))
from dependencies import fetch, unpack, native_toolchain_identity, native_toolchain_flag

REVISION = 'e7c90ecca9444fe09598f1630ab7cee2c0ee027a'
SOURCE_SHA = 'f52286fcac1d1b2b45046d7df72cee384b664f0b512c4b4a76bca743747f2113fef6991059b4e71ad804d0209103003ba0f01aa90afac786de20a52e8484018d'
GN_REVISION = 'b2afae122eeb6ce09c52d63f67dc53fc517dbdc8'
GN_HASHES = {
    'mac-arm64':'cbb260f2cf999f7d74da96b3828a061299c6337354dd6db642e778828576025c',
    'linux-amd64':'6a3bfc53d825bccac5e5b4b7bdcc10ce9396a04a689ac684ec3308ca5c7f3d9c',
}
DEPENDENCIES = [
    ('freetype', 'freetype', 'https://chromium.googlesource.com/chromium/src/third_party/freetype2/+archive/264b5fbf5b912b39f98d038bf75d39be0a73f21b.tar.gz', 'a0a5e195dc8740ca68fd6cb01c57ea3c34d430b12b360cbaffd77bf84c18b3ae'),
    ('libpng', 'libpng', 'https://skia.googlesource.com/third_party/libpng/+archive/d5515b5b8be3901aac04e5bd8bd5c89f287bcd33.tar.gz', 'b7a416787b5a1389027bbe366a130ef96646f2302f1d1a02850aa721b34fb8a2'),
    ('zlib', 'zlib', 'https://chromium.googlesource.com/chromium/src/third_party/zlib/+archive/646b7f569718921d7d4b5b8e22572ff6c76f2596.tar.gz', '862c112acd8bad507a2916b960e266044454306ac50292bc34029c51a6c2428b'),
]


def run(command, cwd=None):
    print(' '.join(map(str, command)), flush=True)
    subprocess.run(list(map(str, command)), cwd=cwd, check=True)


def write(path, content, executable=False):
    if not path.exists() or path.read_text() != content:
        path.write_text(content)
    if executable:
        path.chmod(0o755)


def build(arch, out, jobs=4):
    out = Path(out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    archive = fetch(f'https://codeload.github.com/google/skia/tar.gz/{REVISION}', out/'source.tar.gz', SOURCE_SHA)
    source = unpack(archive, out/('skia-'+REVISION), 'skia-'+REVISION+'/', [HERE/'native.patch'])
    for name, directory, url, sha in DEPENDENCIES:
        archive = fetch(url, out/(name+'.tar.gz'), sha)
        unpack(archive, source/'third_party/externals'/directory)
    host = {'Darwin':'mac', 'Linux':'linux'}[platform.system()]+'-'+{'arm64':'arm64','aarch64':'arm64','x86_64':'amd64'}[platform.machine()]
    if host not in GN_HASHES:
        raise SystemExit(f'No authenticated GN binary recorded for host {host}')
    archive = fetch(f'https://chrome-infra-packages.appspot.com/dl/gn/gn/{host}/+/git_revision:{GN_REVISION}', out/f'gn-{host}.zip', GN_HASHES[host])
    gn = out/'tools/gn'
    gn.parent.mkdir(exist_ok=True)
    with zipfile.ZipFile(archive) as packed:
        data = packed.read('gn')
        if not gn.exists() or gn.read_bytes() != data:
            gn.write_bytes(data)
    gn.chmod(0o755)
    build_dir = out/('build-'+arch)
    build_dir.mkdir(exist_ok=True)
    wrappers = out/('tools-'+arch)
    wrappers.mkdir(exist_ok=True)
    for name in ['cc','cxx','ar']:
        if name == 'ar':
            content = '#!/usr/bin/env python3\nimport os,sys\nos.execvp("zig", ["zig", "ar"]+sys.argv[1:])\n'
        else:
            command = [str(SDK/'mesa/compiler.py'), *(['--cxx'] if name == 'cxx' else []), '--dross-arch='+arch]
            content = '#!/usr/bin/env python3\nimport os,sys\ncmd='+repr(command)+'\n'
            # Zig 0.14.1 uses an LLVM CPU name and explicit EVEX enablement.
            # Runtime Skia dispatch still checks CPU features before selecting it.
            content += 'args=["-mcpu=skylake_avx512" if a=="-march=skylake-avx512" else a for a in sys.argv[1:]]\n'
            content += 'if any(a.startswith("-mavx512") or a=="-mcpu=skylake_avx512" for a in args): args += ["-mevex512"]\n'
            content += 'os.execv(cmd[0],cmd+args)\n'
        write(wrappers/name, content, True)
    args = {'target_os':'dross', 'target_cpu':{'x86_64':'x64','aarch64':'arm64','riscv64':'riscv64'}[arch],
            'cc':str(wrappers/'cc'), 'cxx':str(wrappers/'cxx'), 'ar':str(wrappers/'ar'),
            'is_official_build':True, 'is_debug':False,
            'extra_cflags':['-fno-pic', '-ffunction-sections', '-fdata-sections', native_toolchain_flag()]+(['-mno-red-zone'] if arch=='x86_64' else [])}
    for option in ['enable_tools','enable_pdf','enable_svg','enable_skottie','enable_fontmgr_empty','enable_fontmgr_custom_directory',
                   'enable_fontmgr_android','use_fontconfig','use_harfbuzz','use_icu','use_expat','use_piex','use_wuffs','use_x11',
                   'use_egl','use_vulkan','use_perfetto','enable_graphite','use_libjpeg_turbo_decode','use_libjpeg_turbo_encode',
                   'use_libwebp_decode','use_libwebp_encode','use_system_freetype2','use_system_libpng','use_system_zlib']:
        args['skia_'+option] = False
    for option in ['use_gl','enable_ganesh','use_freetype','use_zlib','use_libpng_decode','use_libpng_encode']:
        args['skia_'+option] = True
    write(build_dir/'args.gn', ''.join(name+'='+json.dumps(value)+'\n' for name,value in args.items()))
    run([gn, 'gen', build_dir], cwd=source)
    run(['ninja', '-C', build_dir, '-j', str(jobs), 'skia'], cwd=source)
    manifest = {'arch':arch, 'revision':REVISION, 'sha512':SOURCE_SHA, 'source':str(source), 'gn_revision':GN_REVISION,
                'toolchain':native_toolchain_identity(),
                'args':args, 'dependencies':DEPENDENCIES, 'definitions':['SK_GANESH','SK_GL'],
                'archives':{name:str(build_dir/('lib'+name+'.a')) for name in ['skia','freetype2','png','zlib','skcms']},
                'port_files':{p.name:hashlib.sha256(p.read_bytes()).hexdigest() for p in [HERE/'native.patch',Path(__file__)]}}
    (build_dir/'build.json').write_text(json.dumps(manifest, indent=2)+'\n')
    return manifest


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch', choices=['x86_64','aarch64','riscv64'], default='x86_64')
    parser.add_argument('--out', type=Path, default=HERE.parent/'target/skia')
    parser.add_argument('-j', '--jobs', type=int, default=4)
    args = parser.parse_args()
    build(args.arch, args.out, args.jobs)
