#!/usr/bin/env python3
"""Exercise actual native TU CPU synchronization bodies, without a GPU."""
import argparse,subprocess
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--mesa',type=Path,required=True);p.add_argument('--target',type=Path,required=True);a=p.parse_args();out=a.target.resolve();out.mkdir(parents=True,exist_ok=True)
if 'target'not in out.parts:raise ValueError('task-owned target required')
source=Path(__file__).resolve().parents[1]/'mesa/tu_knl_dross.cc';s=source.read_text();body=s[s.index('struct native_sync {'):s.index('static VkResult device_init(')]
code=r'''
#include <atomic>
#include <cassert>
#include <chrono>
#include <cstdio>
#include <new>
#include <thread>
#include "vk_sync.h"
static std::atomic<int> health(0);
static int dross_adreno_status(){return health.load();}
static uint64_t dross_adreno_now_ns(){return std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch()).count();}
'''+body+r'''
int main(){
 native_sync a={},b={};sync_init(nullptr,&a.base,0);sync_init(nullptr,&b.base,0);
 assert(sync_wait(nullptr,&a.base,0,VK_SYNC_WAIT_COMPLETE,dross_adreno_now_ns())==VK_TIMEOUT);
 assert(sync_signal(nullptr,&a.base,0)==VK_SUCCESS);
 assert(sync_move(nullptr,&b.base,&a.base)==VK_SUCCESS);
 assert(sync_wait(nullptr,&b.base,0,VK_SYNC_WAIT_COMPLETE,0)==VK_SUCCESS);
 assert(sync_wait(nullptr,&a.base,0,VK_SYNC_WAIT_COMPLETE,0)==VK_TIMEOUT);
 sync_reset(nullptr,&b.base);assert(sync_wait(nullptr,&b.base,0,VK_SYNC_WAIT_COMPLETE,0)==VK_TIMEOUT);
 a.base.flags=VK_SYNC_IS_TIMELINE;sync_signal(nullptr,&a.base,4);
 assert(sync_wait(nullptr,&a.base,5,VK_SYNC_WAIT_COMPLETE,0)==VK_TIMEOUT);
 std::thread worker([&]{std::this_thread::sleep_for(std::chrono::milliseconds(5));assert(sync_signal(nullptr,&a.base,5)==VK_SUCCESS);});
 assert(sync_wait(nullptr,&a.base,5,VK_SYNC_WAIT_COMPLETE,dross_adreno_now_ns()+100000000)==VK_SUCCESS);worker.join();
 assert(sync_signal(nullptr,&a.base,4)==VK_ERROR_UNKNOWN);uint64_t value=0;sync_value(nullptr,&a.base,&value);assert(value==5);
 assert(sync_wait(nullptr,&a.base,0,VK_SYNC_WAIT_COMPLETE,0)==VK_SUCCESS);
 assert(sync_wait(nullptr,&a.base,6,VK_SYNC_WAIT_PENDING,0)==VK_ERROR_FEATURE_NOT_PRESENT);
 health.store(-19);assert(sync_wait(nullptr,&a.base,6,VK_SYNC_WAIT_COMPLETE,UINT64_MAX)==VK_ERROR_DEVICE_LOST);
 sync_finish(nullptr,&a.base);sync_finish(nullptr,&b.base);
 puts("PASS: actual CPU binary/timeline bodies, real concurrent signal, timeout, stale value, move/reset, health refusal; no GPU");
}
'''
(out/'sync.cc').write_text(code);mesa=a.mesa.resolve()
subprocess.run(['c++','-std=c++17','-pthread','-O2','-I'+str(mesa/'include'),'-I'+str(mesa/'src'),'-I'+str(mesa/'src/vulkan/runtime'),out/'sync.cc','-o',out/'sync'],check=True)
subprocess.run([out/'sync'],check=True)
