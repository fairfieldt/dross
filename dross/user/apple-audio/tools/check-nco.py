#!/usr/bin/env python3
"""Compare passive Rust NCO images with the pinned Linux C functions in RAM."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

PIN = 'f2817387b055fe8839baf0d71d0bdb1176bf190f9333b1675e686dface12262b'


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


p = argparse.ArgumentParser()
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--work', type=Path, required=True)
p.add_argument('--evidence', type=Path, required=True)
args = p.parse_args()
root = Path(__file__).resolve().parents[4]
reference, work, evidence = args.reference.resolve(), args.work.resolve(), args.evidence.resolve()
assert reference.is_relative_to(root) and work.is_relative_to(root/'target')
assert sha(reference) == PIN, 'wrong pinned clk-apple-nco.c'
work.mkdir(parents=True, exist_ok=False)
evidence.mkdir(parents=True, exist_ok=False)
module = root/'dross/user/apple-audio/src/nco.rs'
before = {str(x.relative_to(root)): sha(x) for x in [module, Path(__file__).resolve()]}
source = reference.read_text()
# Retain the real definitions and functions verbatim. Stub only Linux's host
# types, MMIO and locking; every fake register is ordinary local RAM.
block = source[source.index('#define NCO_CHANNEL_STRIDE'):source.index('static int applnco_determine_rate')]
c_source = r'''
#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stddef.h>
#include <stdlib.h>
typedef uint32_t u32;
typedef uint16_t u16;
typedef uint64_t u64;
typedef int spinlock_t;
struct clk_hw { int unused; };
#define __iomem
#define BIT(x) (1u << (x))
#define GENMASK(h,l) (((~0u) >> (31-(h))) & (~0u << (l)))
#define FIELD_PREP(mask,value) (((u32)(value) << __builtin_ctz(mask)) & (mask))
#define FIELD_GET(mask,value) (((value) & (mask)) >> __builtin_ctz(mask))
#define container_of(ptr,type,member) ((type *)((char *)(ptr)-offsetof(type,member)))
#define spin_lock_irqsave(lock,flags) ((void)(lock), (flags)=0)
#define spin_unlock_irqrestore(lock,flags) ((void)(lock), (void)(flags))
#define WARN_ON(value) (!!(value))
#define EINVAL 22
static u32 readl_relaxed(void *address) { return *(u32 *)address; }
static void writel_relaxed(u32 value,void *address) { *(u32 *)address=value; }
static uint64_t div64_u64(uint64_t n,uint64_t d) { return n/d; }
_Static_assert(sizeof(unsigned long)==8,"AArch64 unsigned-long domain required");
''' + block + r'''
int main(void) {
    struct applnco_tables tables;
    applnco_compute_tables(&tables);
    char line[160];
    while (fgets(line,sizeof(line),stdin)) {
        char mode;
        u32 a,b,c;
        if (sscanf(line,"%c %u %u %u",&mode,&a,&b,&c)<2) return 2;
        u32 regs[5]={0};
        struct applnco_channel channel={.base=regs,.tbl=&tables};
        if (mode=='E') {
            /* clk framework excludes zero; our passive API explicitly rejects it. */
            int rc=a ? applnco_set_rate(&channel.hw,a,900000000ul) : -EINVAL;
            unsigned long actual=rc ? 0 : applnco_recalc_rate(&channel.hw,900000000ul);
            printf("E %u %d %u %u %u %u %lu\n",a,rc,regs[1],regs[2],regs[3],regs[4],actual);
        } else if (mode=='R') {
            regs[1]=a;regs[2]=b;regs[3]=c;
            unsigned long actual=applnco_recalc_rate(&channel.hw,900000000ul);
            printf("R %u %u %u %d %lu\n",a,b,c,actual ? 0 : -EINVAL,actual);
        } else return 2;
    }
    return 0;
}
'''
(work/'reference.c').write_text(c_source)
rust_source = '#[path='+json.dumps(str(module))+'] mod nco;\n' + r'''
use std::io::{self,BufRead};
fn main() {
    for line in io::stdin().lock().lines() {
        let line=line.unwrap();let parts:Vec<_>=line.split_whitespace().collect();
        let a:u32=parts[1].parse().unwrap();
        if parts[0]=="E" {
            match nco::Image::for_j413_rate(a) {
                Ok(image)=>{let [d,i,j,k]=image.words();let actual=nco::readback_j413(d,i,j).unwrap();
                    println!("E {a} 0 {d} {i} {j} {k} {}",actual.floor_hz());},
                Err(_)=>println!("E {a} -22 0 0 0 0 0"),
            }
        } else {
            let b:u32=parts[2].parse().unwrap();let c:u32=parts[3].parse().unwrap();
            match nco::readback_j413(a,b,c) {
                Ok(rate)=>println!("R {a} {b} {c} 0 {}",rate.floor_hz()),
                Err(_)=>println!("R {a} {b} {c} -22 0"),
            }
        }
    }
}
'''
(work/'actual.rs').write_text(rust_source)
rates = {0,1,219512,219513,225000000,225000001,0xffffffff}
for divisor in range(8,8201):
    rates.update([1800000000//divisor,1800000000//divisor+1])
for hz in [8000,16000,32000,44100,48000,88200,96000,176400,192000]:
    rates.update(hz*ratio for ratio in [64,128,256])
lines = [f'E {hz}' for hz in sorted(rates)]
# Every encoded coarse/fine combination, finite rational and accumulator edges.
for div in range(0x2000):
    for inc1,inc2 in [(0,(-3072000)&0xffffffff),(1,0xffffffff),(0x7fffffff,0x80000000)]:
        lines.append(f'R {div} {inc1} {inc2}')
for div,inc1,inc2 in [(0,0,0),(0,0x80000000,0xffffffff),(0,1,0x7fffffff)]:
    lines.append(f'R {div} {inc1} {inc2}')
data=('\n'.join(lines)+'\n').encode();(work/'inputs.txt').write_bytes(data)
commands=[]


def run(name,command,stdin=None,output=None):
    with (evidence/(name+'.log')).open('wb') as log:
        if output:
            with output.open('wb') as stdout:
                result=subprocess.run(command,input=stdin,stdout=stdout,stderr=log)
        else:
            result=subprocess.run(command,input=stdin,stdout=log,stderr=subprocess.STDOUT)
    commands.append({'name':name,'command':command,'status':result.returncode})
    (evidence/'commands.json').write_text(json.dumps(commands,indent=2)+'\n')
    assert result.returncode==0,(name,result.returncode)


# Linux's unchanged 1<<31 comparison triggers host -Wsign-compare; preserve
# that source rather than rewriting the reference to resemble the Rust code.
run('compile-c',['cc','-std=c11','-Wall','-Wextra','-Werror','-Wno-sign-compare',str(work/'reference.c'),'-o',str(work/'reference')])
run('compile-rust',['rustc','--edition','2024',str(work/'actual.rs'),'-o',str(work/'actual')])
run('run-c',[str(work/'reference')],data,work/'reference.txt')
run('run-rust',[str(work/'actual')],data,work/'actual.txt')
c_lines=(work/'reference.txt').read_text().splitlines();rust_lines=(work/'actual.txt').read_text().splitlines()
differences=[{'index':i,'reference':c,'actual':r} for i,(c,r) in enumerate(zip(c_lines,rust_lines)) if c!=r]
after={path:sha(root/path) for path in before}
result={'scope':'Passive register math/C differential only; fake RAM, no device or audio output',
        'reference_sha256':PIN,'reference_block_sha256':hashlib.sha256(block.encode()).hexdigest(),
        'sources_before':before,'sources_after':after,'commands':commands,
        'vectors':len(lines),'encode_vectors':len(rates),'readback_vectors':len(lines)-len(rates),
        'input_sha256':sha(work/'inputs.txt'),'reference_output_sha256':sha(work/'reference.txt'),
        'actual_output_sha256':sha(work/'actual.txt'),'differences':differences[:20],
        'source_changes':[p for p in before if before[p]!=after[p]],
        'cc_version':subprocess.check_output(['cc','--version'],text=True),
        'rustc_version':subprocess.check_output(['rustc','-vV'],text=True),
        'policy_difference':'Rust separately rejects reserved DIV bits; differential covers source-admitted DIV bits. Zero-rate guard is explicit because Linux framework must exclude division by zero.',
        'passed':c_lines==rust_lines and len(c_lines)==len(lines) and before==after}
(evidence/'result.json').write_text(json.dumps(result,indent=2)+'\n')
print(json.dumps(result,indent=2))
raise SystemExit(0 if result['passed'] else 1)
