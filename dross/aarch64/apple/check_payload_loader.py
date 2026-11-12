#!/usr/bin/env python3
"""Execute pinned native payload scanner, gzip decoder and initrd alignment on a held package.

CPU-only host harness; kboot_set_initrd is a recording stub. No Apple execution.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

ROOT=Path(__file__).resolve().parents[3]


def function(text,name):
    # Identify the definition rather than its forward declaration.
    import re
    match=re.search(r'static [^;{}\n]*\b'+re.escape(name)+r'\([^;{}]*\)\s*\{',text)
    if not match:raise ValueError('missing source function '+name)
    start=match.start();at=match.end();depth=1
    while depth:
        if text[at]=='{':depth+=1
        if text[at]=='}':depth-=1
        at+=1
    return text[start:at]+'\n'


def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--tools',type=Path,required=True);p.add_argument('--package',type=Path,required=True);p.add_argument('--work',type=Path,required=True);p.add_argument('--evidence',type=Path,required=True);a=p.parse_args()
    tools=a.tools.resolve();work=a.work.resolve();package=a.package.resolve()
    if not work.is_relative_to(ROOT/'target') or work.exists() or not tools.is_relative_to(ROOT/'dross/target') or not package.is_relative_to(ROOT/'dross/target'):raise ValueError('owned inputs/new work required')
    work.mkdir(parents=True);a.evidence.mkdir(parents=True,exist_ok=False)
    source=tools/'vendor/m1n1/src';text=(source/'payload.c').read_text()
    manifest=json.loads((tools/'host-tools.json').read_text())
    if hashlib.sha256(text.encode()).hexdigest()!=manifest['payload_source_sha256']:raise ValueError('loader source differs from build receipt')
    prefix=r'''
#include <assert.h>
#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "libfdt.h"
#include "tinf.h"
typedef uint8_t u8;typedef uint32_t u32;typedef unsigned long u64;
#define SZ_16K 16384
struct kernel_header {uint32_t code[2];u64 text_offset,image_size,flags,res2,res3,res4;uint32_t magic,res5;};
static unsigned char *heap;static size_t used;
static void *heapblock_alloc_aligned(size_t size,size_t align){size_t at=(used+align-1)&~(align-1);assert(at+size<=1024UL*1024*1024);used=at+size;return heap+at;}
static void *initrd;static size_t initrd_size;
static void kboot_set_initrd(void *p,size_t size){initrd=p;initrd_size=size;}
static bool check_var(u8 **p){(void)p;return false;}
static void *decompress_xz(void *p,size_t size){(void)p;(void)size;assert(!"XZ is outside this package format");return NULL;}
'''
    constants=text[text.index('// Kernels must'):text.index('static char *chainload_spec')]
    code=prefix+constants+'\nstatic void *load_one_payload(void*,size_t);\n'
    for name in ('finalize_uncompression','decompress_gz','load_fdt','load_cpio','load_kernel','load_one_payload'):
        code+=function(text,name)
    code+=r'''
int main(int argc,char **argv){
    assert(argc==3);FILE *file=fopen(argv[1],"rb");assert(file);assert(!fseek(file,0,SEEK_END));long total=ftell(file);long skip=strtol(argv[2],NULL,10);assert(total>skip+64);assert(!fseek(file,skip,SEEK_SET));size_t size=total-skip;
    u8 *stream=malloc(size+64);assert(stream);memset(stream+size,0,64);assert(fread(stream,1,size,file)==size);fclose(file);
    assert(!posix_memalign((void**)&heap,KERNEL_ALIGN,1024UL*1024*1024));strcpy(expect_compatible,"apple,j413");
    void *p=stream;int count=0;while(p){assert((u8*)p>=stream&&(u8*)p<stream+size);assert(++count<16);p=load_one_payload(p,0);}
    assert(kernel&&fdt&&initrd&&initrd_size>=4096);assert(!((uintptr_t)kernel&(KERNEL_ALIGN-1)));assert(!((uintptr_t)initrd&(SZ_16K-1)));assert(!memcmp(initrd,"DROSSRV1",8));assert(!fdt_check_header(fdt));
    assert(kernel->text_offset==0x200000&&(kernel->flags>>1&3)==1);assert(count==4);
    puts("native payload scanner: real held DTB, opaque DROSSRV1 aligned copy, pinned gzip Image decoder and terminator PASS");free(stream);free(heap);return 0;
}
'''
    harness=work/'loader.c';harness.write_text(code);binary=work/'loader'
    sources=[*sorted((source/'libfdt').glob('*.c')),*sorted((source/'tinf').glob('*.c'))]
    command=['cc','-include','stdlib.h','-std=gnu11','-Wall','-Wextra','-Werror','-Wno-sign-compare','-I'+str(source/'libfdt'),'-I'+str(source/'tinf'),str(harness),*map(str,sources),'-o',str(binary)]
    with (a.evidence/'compile.log').open('wb') as log:subprocess.run(command,stdout=log,stderr=subprocess.STDOUT,check=True)
    boot=tools/'vendor/m1n1/build/m1n1.bin'
    result=subprocess.run([binary,package/'boot.bin',str(boot.stat().st_size)],capture_output=True,text=True)
    (a.evidence/'loader.log').write_text(result.stdout+result.stderr);result.check_returncode()
    (a.evidence/'manifest.json').write_text(json.dumps(dict(loader_source_sha256=manifest['payload_source_sha256'],boot_sha256=hashlib.sha256((package/'boot.bin').read_bytes()).hexdigest(),scope='Pinned scanner/decompressor host execution; no kboot/device/firmware execution'),indent=2)+'\n')

if __name__=='__main__':main()
