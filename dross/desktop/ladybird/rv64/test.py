#!/usr/bin/env python3
"""Differential-test portable Flap against upstream native assembly on this host."""
import argparse, importlib.util, platform, re, shutil, subprocess
from pathlib import Path
HERE=Path(__file__).resolve().parent
ROOT=HERE.parent

def run(command, **kw):
    print('+', ' '.join(map(str,command)), flush=True)
    subprocess.run(list(map(str,command)),check=True,**kw)

def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--source',type=Path,default=ROOT/'target/upstream');p.add_argument('--out',type=Path,default=ROOT/'target/rv64');a=p.parse_args()
    out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
    flap=out/'flap'
    if flap.exists():shutil.rmtree(flap/'src')
    shutil.copytree(a.source/'Libraries/LibJS/Flap',flap,dirs_exist_ok=True)
    manifest=flap/'Cargo.toml';manifest.write_text(manifest.read_text()+'\n[workspace]\n')
    spec=importlib.util.spec_from_file_location('portable_prepare',HERE/'prepare.py');m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m);m.install_flap(flap)
    source=a.source/'Libraries/LibJS/Interpreter/interpreter.flap';layout=flap/'tests/interpreter-layout.conf'
    cargo=['cargo','run','--manifest-path',manifest]
    run(cargo+['--example','portable','--',source,layout,out/'interpreter.c'])
    arch={'arm64':'aarch64','aarch64':'aarch64','x86_64':'x86_64'}[platform.machine()]
    object_format='macho' if platform.system()=='Darwin' else 'elf'
    run(cargo+['--','--arch',arch,'--object-format',object_format,'--enable-assertions','--input',source,'--constants',layout,'--output',out/'reference.S'])
    assembly=out/'reference.S';assembly.write_text(assembly.read_text().replace('js_interpreter','reference_interpreter'))
    test=(HERE/'test.c').read_text();stubs=[]
    binary_names=re.findall(r'BINARY\((\w+)\)',test)
    implemented=set(re.findall(r'\b(asm_\w+)\s*\(',test))|{'asm_slow_path_'+n+'_values' for n in binary_names}
    for ret,name,args in re.findall(r'^extern (\w+) (asm_\w+)\(([^)]*)\);',(out/'interpreter.c').read_text(),re.M):
        if name in implemented:continue
        params=','.join(f'{ty} a{i}' for i,ty in enumerate(args.split(',')))
        stubs.append(f'{ret} {name}({params}){{fprintf(stderr,"unexpected runtime call: {name}\\n");abort();}}')
    (out/'unused-stubs.h').write_text('\n'.join(stubs)+'\n')
    # Undefined-behavior instrumentation covers all portable arithmetic and memory traffic.
    run(['clang','-std=c11','-O2','-g','-fsanitize=undefined','-fno-sanitize-recover=all','-I',out,HERE/'test.c',out/'reference.S','-lm','-o',out/'differential'])
    result=subprocess.check_output([out/'differential'],text=True)
    print(result,end='')
    digest=re.search(r'digest=([0-9a-f]+)',result).group(1)
    (out/'expected.h').write_text(f'#define EXPECTED_DIGEST UINT64_C(0x{digest})\n')
    run([ROOT.parents[1]/'toolchain/mesa/compiler.py','--dross-arch=riscv64','-D_GNU_SOURCE','-std=c11','-O2','-c',out/'interpreter.c','-o',out/'interpreter-rv64.o'])
    run(cargo+['--example','portable','--',source,layout,out/'interpreter-profiling.c','--profiling'])
    run([ROOT.parents[1]/'toolchain/mesa/compiler.py','--dross-arch=riscv64','-D_GNU_SOURCE','-std=c11','-O2','-c',out/'interpreter-profiling.c','-o',out/'interpreter-profiling-rv64.o'])
if __name__=='__main__':main()
