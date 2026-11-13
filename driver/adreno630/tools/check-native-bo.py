#!/usr/bin/env python3
"""Exercise the actual TU native final-reference body; no GPU or DMA."""
import argparse,subprocess
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--mesa',type=Path,required=True);p.add_argument('--target',type=Path,required=True);a=p.parse_args();out=a.target.resolve()
if 'target'not in out.parts:raise ValueError('task-owned target required')
out.mkdir(parents=True,exist_ok=True);source=Path(__file__).resolve().parents[1]/'mesa/tu_knl_dross.cc';s=source.read_text();body=s[s.index('static void bo_finish('):s.index('struct native_submit {')]
code=r'''
#include <cassert>
#include <cstdint>
#include <cstdio>
#define USE_GCC_ATOMIC_BUILTINS
#include "util/u_atomic.h"
struct tu_device {struct {int alloc;}vk;};
struct tu_bo {int32_t refcnt;uint32_t gem_handle;};
static unsigned retires,frees,debug_removals,losses;static int retirement_result;
static int dross_adreno_bo_retire(uint32_t id){assert(id==17);retires++;return retirement_result;}
static void vk_free(const void *,void *){frees++;}
static void tu_debug_bos_del(tu_device *,tu_bo *){debug_removals++;}
static int lost(tu_device *,const char *){losses++;return -1;}
'''+body+r'''
int main(){
 tu_device dev={};tu_bo bo={3,17};
 bo_finish(&dev,&bo);assert(bo.refcnt==2&&retires==0&&frees==0);
 bo_finish(&dev,&bo);assert(bo.refcnt==1&&retires==0&&frees==0);
 bo_finish(&dev,&bo);assert(bo.refcnt==0&&retires==1&&frees==1&&debug_removals==1&&losses==0);
 retires=frees=debug_removals=losses=0;retirement_result=-19;bo={1,17};
 bo_finish(&dev,&bo);assert(bo.refcnt==0&&retires==1&&frees==0&&debug_removals==0&&losses==1);
 puts("PASS actual native BO body:3refs retire/free exactlyonce, final-retirement failure retains object; no GPU");
}
'''
(out/'bo.cc').write_text(code);subprocess.run(['c++','-std=c++17','-O2','-I'+str(a.mesa.resolve()/'include'),'-I'+str(a.mesa.resolve()/'src'),out/'bo.cc','-o',out/'bo'],check=True);subprocess.run([out/'bo'],check=True)
