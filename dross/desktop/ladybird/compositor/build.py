#!/usr/bin/env python3
"""Build Ladybird's compositor with native IPC and Skia's software renderer."""
import argparse
import concurrent.futures
import importlib.util
import json
from pathlib import Path
import re
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SDK = ROOT.parents[1]/'toolchain'
spec = importlib.util.spec_from_file_location('web_builder', ROOT/'web/build.py')
web = importlib.util.module_from_spec(spec)
spec.loader.exec_module(web)


def replace(text, before, after):
    if text.count(before) != 1:
        raise RuntimeError('upstream compositor context changed: '+before[:100])
    return text.replace(before, after)


def prepare(source, out):
    destination = out/'source/Compositor'
    destination.mkdir(parents=True, exist_ok=True)
    for original in (source/'Services/Compositor').glob('*'):
        if original.suffix not in ['.cpp', '.h']:
            continue
        text = original.read_text()
        if original.name == 'SkiaBackendContext.cpp':
            start = 'static void invoke_async_flush_callback(void* context)'
            end = 'void SkiaBackendContext::initialize_gpu_backend('
            text = replace(text, start, '#ifdef SK_GANESH\n'+start)
            software = '''#else
// A software-only build never creates a GPU context. CPU surfaces draw
// synchronously; callers only submit GPU work when they hold a context.
void SkiaBackendContext::check_async_work_completion() { VERIFY_NOT_REACHED(); }
void SkiaBackendContext::flush_and_submit(PaintingSurface&) { VERIFY_NOT_REACHED(); }
void SkiaBackendContext::flush_and_submit_async(PaintingSurface&, Function<void()>&&) { VERIFY_NOT_REACHED(); }
void SkiaBackendContext::flush_and_submit_async(Function<void()>&&) { VERIFY_NOT_REACHED(); }
void SkiaBackendContext::perform_post_flush_cleanup() { VERIFY_NOT_REACHED(); }
size_t SkiaBackendContext::resource_cache_bytes() const { return 0; }
bool SkiaBackendContext::can_hold_texture_of_size(IntSize) const { return false; }
#endif

'''
            text = replace(text, end, software+end)
        elif original.name == 'PaintingSurface.cpp':
            text = replace(text, '    if (context) {\n        // NB: Dynamic MSAA', '#ifdef SK_GANESH\n    if (context) {\n        // NB: Dynamic MSAA')
            text = replace(text, '    auto bitmap = TRY(Bitmap::create(color_type, alpha_type, size));', '#else\n    VERIFY(!context);\n#endif\n    auto bitmap = TRY(Bitmap::create(color_type, alpha_type, size));')
        elif original.name == 'DisplayListRasterCache.cpp':
            text = replace(text, '    auto* gr_context = skia_backend_context ? skia_backend_context->sk_context() : nullptr;', '#ifdef SK_GANESH\n    auto* gr_context = skia_backend_context ? skia_backend_context->sk_context() : nullptr;')
            text = replace(text, '    if (texture_image)\n        return texture_image;\n    return raster_image;', '    if (texture_image)\n        return texture_image;\n#endif\n    return raster_image;')
        elif original.name == 'VideoFrameSkia.cpp':
            statement = '    auto surface = gr_context ? SkSurfaces::RenderTarget(gr_context, skgpu::Budgeted::kYes, image_info) : SkSurfaces::Raster(image_info);'
            text = replace(text, statement, '#ifdef SK_GANESH\n'+statement+'\n#else\n    VERIFY(!gr_context);\n    auto surface = SkSurfaces::Raster(image_info);\n#endif')
            text = replace(text, '    if (!image && gr_context && yuv_data.has_value()) {', '#ifdef SK_GANESH\n    if (!image && gr_context && yuv_data.has_value()) {')
            text = replace(text, '    if (!image) {\n        // Without a GPU', '#endif\n    if (!image) {\n        // Without a GPU')
            statement = '        if (gr_context)\n            image = SkImages::TextureFromImage(gr_context, raster_image.get(), skgpu::Mipmapped::kNo, skgpu::Budgeted::kYes);'
            text = replace(text, statement, '#ifdef SK_GANESH\n'+statement+'\n#endif')
        target = destination/original.name
        if not target.exists() or target.read_text() != text:
            target.write_text(text)
    return destination


def build(args):
    out = args.out.resolve()
    source = args.source.resolve()
    generated = prepare(source, out)
    gc = args.gc_build or ROOT/'target'/({'x86_64':'gc','aarch64':'gc-arm','riscv64':'gc-rv'}[args.arch])
    js = args.js_build or ROOT/'target'/({'x86_64':'js-cpp','aarch64':'js-cpp-arm','riscv64':'js-cpp-rv'}[args.arch])
    ipc = args.ipc_build or ROOT/'target'/('ipc-cpp' if args.arch == 'x86_64' else 'ipc-cpp-'+args.arch)
    clients = args.clients_build or ROOT/'target'/('clients' if args.arch == 'x86_64' else 'clients-'+args.arch)
    manifests = {name: path.resolve()/'build.json' for name, path in [('gc',gc),('js',js),('ipc',ipc),('clients',clients)]}
    for name, path in manifests.items():
        if json.loads(path.read_text())['arch'] != args.arch:
            raise ValueError(f'{name} architecture mismatch: {path}')
    web_out = args.web_out.resolve() if args.web_out else ROOT/'target/web'/args.arch
    includes = [out/'source', gc/'ak/source', gc/'source', ipc/'source',
                clients/'source', js/'source', web_out/'source', web_out/'codegen',
                web_out/'codegen/Services', web_out/'Services']
    rust_headers = sorted((ROOT/'target/runtime-js/cargo'/f'{args.arch}-unknown-dross/release/build').glob('compositor_core-*/out/CompositorCoreRustFFI.h'))
    if not rust_headers or len({path.read_bytes() for path in rust_headers}) != 1:
        raise SystemExit('build runtime-js compositor package first (all generated FFI headers must agree)')
    shutil.copy2(rust_headers[0], generated/rust_headers[0].name)
    includes += [rust_headers[0].parent]
    skia = ROOT/'target/skia/skia-e7c90ecca9444fe09598f1630ab7cee2c0ee027a'
    includes += [skia, skia/'include', skia/'modules', ROOT/'target/native-deps'/args.arch/'install/include',
                 source/'Libraries', source/'Services', source]
    for record in args.dependency:
        manifest = json.loads(record.read_text())
        includes += list(map(Path, manifest.get('includes', manifest.get('include_dirs', []))))
    flags = ['-std=c++23','-O2','-fno-exceptions','-frtti','-fno-pic','-fno-omit-frame-pointer',
             '-D_GNU_SOURCE','-DNDEBUG','-DLIBJS_STATIC_DEFINE','-Wno-user-defined-literals',
             '-Wno-unknown-warning-option', *['-I'+str(path) for path in includes]]
    if args.arch == 'x86_64': flags += ['-mno-red-zone']
    cmake = (source/'Services/Compositor/CMakeLists.txt').read_text()
    names = re.search(r'set\(SOURCES(.*?)\n\)', cmake, re.S).group(1).split()
    paths = [generated/name for name in names]
    # WOFF font loading uses the engine's zlib stream adapters.
    paths += [source/'Libraries/LibCompress'/name for name in ['GenericZlib.cpp','Zlib.cpp']]
    paths += sorted((web_out/'codegen/Services/Compositor').glob('*.cpp'))
    jobs = []
    for index, path in enumerate(paths):
        obj = out/'objects'/f'{index}-{path.stem}.o'
        obj.parent.mkdir(parents=True, exist_ok=True)
        command = list(map(str, [SDK/'mesa/compiler.py','--cxx','--dross-arch='+args.arch,*flags,
                                '-MMD','-MF',obj.with_suffix('.d'),'-c',path,'-o',obj]))
        jobs.append((command,obj,obj.with_suffix('.log')))
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        list(pool.map(web.compile_one, jobs))
    archive = out/'libcompositorservice.a'
    archive.unlink(missing_ok=True)
    subprocess.run(['zig','ar','rcs',str(archive),*[str(job[1]) for job in jobs]],check=True)
    manifest = {'arch':args.arch,'source':str(source),'includes':list(map(str, includes)),
                'dependencies':{name:str(path) for name,path in manifests.items()},
                'archives':{'compositorservice':str(archive)},'commands':[job[0] for job in jobs]}
    (out/'build.json').write_text(json.dumps(manifest,indent=2)+'\n')
    print(archive)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--arch',choices=['x86_64','aarch64','riscv64'],default='x86_64')
    parser.add_argument('--source',type=Path,default=ROOT/'target/upstream')
    parser.add_argument('--out',type=Path)
    parser.add_argument('--web-out',type=Path,help='generated, architecture-independent C++ web and IPC headers')
    for name in ['gc','js','ipc','clients']:
        parser.add_argument('--'+name+'-build',type=lambda value:Path(value).resolve(),help='native C++ build directory')
    parser.add_argument('--dependency',type=Path,action='append',default=[])
    parser.add_argument('-j','--jobs',type=int,default=4)
    args = parser.parse_args()
    args.out = args.out or ROOT/'target/compositor'/args.arch
    build(args)
