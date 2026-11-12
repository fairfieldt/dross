#!/usr/bin/env python3
"""Exercise actual native TU synchronization/queue bodies, without a GPU.

The queue test uses explicit mock CP callbacks. It proves CPU publication order,
not hardware execution. The unmodified Mesa validator checks its real contract.
"""
import argparse, resource, subprocess
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--mesa',type=Path,required=True);p.add_argument('--target',type=Path,required=True);a=p.parse_args();out=a.target.resolve();out.mkdir(parents=True,exist_ok=True)
if 'target'not in out.parts:raise ValueError('task-owned target required')
source=Path(__file__).resolve().parents[1]/'mesa/tu_knl_dross.cc';s=source.read_text();body=s[s.index('struct native_sync {'):s.index('static VkResult device_init(')]
mesa=a.mesa.resolve();runtime=(mesa/'src/vulkan/runtime/vk_sync.c').read_text();validator=runtime[runtime.index('static void\nvk_sync_type_validate('):runtime.index('\nVkResult\nvk_sync_init(')]
submit_struct=s[s.index('struct native_submit {'):s.index('static void *submit_create(')]
queue=s[s.index('static VkResult queue_submit('):s.index('static VkResult queue_wait(')]
code=r'''
#include <atomic>
#include <cassert>
#include <chrono>
#include <cstdio>
#include <new>
#include <thread>
#include "vk_sync.h"
#include "tu_native_owner.h"
static std::atomic<int> health(0);
int dross_adreno_status(){return health.load();}
uint64_t dross_adreno_now_ns(){return std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch()).count();}
'''+body+validator+r'''
// CPU-only opaque queue/device stand-ins. Actual native queue body below is
// unchanged; the CP callback is explicitly a mock and never executes packets.
struct vk_device {};
struct tu_device { vk_device vk; };
struct tu_queue { tu_device *device; uint32_t fence; };
struct tu_u_trace_submission_data;
static VkResult lost(tu_device *,const char *){return VK_ERROR_DEVICE_LOST;}
VkResult vk_sync_wait_many(vk_device *d,uint32_t count,const struct vk_sync_wait *waits,vk_sync_wait_flags flags,uint64_t deadline){
 for(uint32_t i=0;i<count;i++){VkResult r=waits[i].sync->type->wait(d,waits[i].sync,waits[i].wait_value,flags,deadline);if(r!=VK_SUCCESS)return r;}return VK_SUCCESS;
}
VkResult vk_sync_signal(vk_device *d,vk_sync *s,uint64_t value){return s->type->signal(d,s,value);}
static native_sync *must_still_be_unsignaled=nullptr;
static uint32_t cp_calls=0;
static bool cp_fail=false;
int dross_adreno_submit(const dross_adreno_ib *,uint32_t count,uint32_t *receipt){
 assert(count==1);assert(must_still_be_unsignaled->value.load()==0);
 cp_calls++;if(cp_fail)return -1;*receipt=cp_calls;return 0;
}
'''+submit_struct+queue+r'''
int main(int argc,char **){
 if(argc>1){vk_sync_type invalid=native_sync_type;invalid.features=vk_sync_features(invalid.features & ~VK_SYNC_FEATURE_WAIT_PENDING);vk_sync_type_validate(&invalid);return 9;}
 vk_sync_type_validate(&native_sync_type);
 assert(native_sync_type.features & VK_SYNC_FEATURE_WAIT_PENDING);
 assert(!(native_sync_type.features & VK_SYNC_FEATURE_WAIT_BEFORE_SIGNAL));
 native_sync a={},b={};a.base.type=b.base.type=&native_sync_type;
 sync_init(nullptr,&a.base,0);sync_init(nullptr,&b.base,0);
 assert(sync_wait(nullptr,&a.base,0,VK_SYNC_WAIT_COMPLETE,0)==VK_TIMEOUT);
 assert(sync_wait(nullptr,&a.base,0,VK_SYNC_WAIT_PENDING,0)==VK_TIMEOUT);
 assert(sync_signal(nullptr,&a.base,0)==VK_SUCCESS);
 assert(sync_wait(nullptr,&a.base,0,VK_SYNC_WAIT_PENDING,0)==VK_SUCCESS);
 assert(sync_move(nullptr,&b.base,&a.base)==VK_SUCCESS);
 assert(sync_wait(nullptr,&b.base,0,VK_SYNC_WAIT_PENDING,0)==VK_SUCCESS);
 assert(sync_wait(nullptr,&a.base,0,VK_SYNC_WAIT_PENDING,0)==VK_TIMEOUT);
 sync_reset(nullptr,&b.base);assert(sync_wait(nullptr,&b.base,0,VK_SYNC_WAIT_COMPLETE,0)==VK_TIMEOUT);
 a.base.flags=VK_SYNC_IS_TIMELINE;sync_signal(nullptr,&a.base,4);
 assert(sync_wait(nullptr,&a.base,5,VK_SYNC_WAIT_PENDING,0)==VK_TIMEOUT);
 std::thread worker([&]{std::this_thread::sleep_for(std::chrono::milliseconds(5));assert(sync_signal(nullptr,&a.base,5)==VK_SUCCESS);});
 assert(sync_wait(nullptr,&a.base,5,VK_SYNC_WAIT_PENDING,dross_adreno_now_ns()+100000000)==VK_SUCCESS);worker.join();
 assert(sync_wait(nullptr,&a.base,5,VK_SYNC_WAIT_COMPLETE,0)==VK_SUCCESS);
 assert(sync_signal(nullptr,&a.base,4)==VK_ERROR_UNKNOWN);uint64_t value=0;sync_value(nullptr,&a.base,&value);assert(value==5);
 health.store(-19);assert(sync_wait(nullptr,&a.base,6,VK_SYNC_WAIT_PENDING,UINT64_MAX)==VK_ERROR_DEVICE_LOST);health.store(0);
 native_sync relay1={},relay2={},timeline={},never={};
 for(auto *n:{&relay1,&relay2,&timeline,&never}){n->base.type=&native_sync_type;sync_init(nullptr,&n->base,0);}
 timeline.base.flags=VK_SYNC_IS_TIMELINE;
 tu_device dev={};tu_queue q={&dev,0};native_submit submit={};submit.count=1;
 struct vk_sync_signal signals1[]={{&relay1.base,0,0},{&timeline.base,0,1}};
 must_still_be_unsignaled=&relay1;
 assert(queue_submit(&q,&submit,nullptr,0,signals1,2,nullptr)==VK_SUCCESS);assert(cp_calls==1&&q.fence==1);
 // Exact assisted-mode admission predicate before a second relay wait:
 assert(sync_wait(nullptr,&relay1.base,0,VK_SYNC_WAIT_PENDING,0)==VK_SUCCESS);
 struct vk_sync_wait waits[]={{&relay1.base,0,0}};
 struct vk_sync_signal signals2[]={{&relay2.base,0,0},{&timeline.base,0,2}};
 must_still_be_unsignaled=&relay2;
 assert(queue_submit(&q,&submit,waits,1,signals2,2,nullptr)==VK_SUCCESS);assert(cp_calls==2&&q.fence==2&&timeline.value.load()==2);
 sync_reset(nullptr,&relay1.base);
 assert(sync_wait(nullptr,&relay1.base,0,VK_SYNC_WAIT_PENDING,0)==VK_TIMEOUT);
 // A failed mock CP callback must not publish either a binary or timeline
 // completion. This checks the actual native queue body's ordering.
 cp_fail=true;must_still_be_unsignaled=&never;
 struct vk_sync_signal failed[]={{&never.base,0,0},{&timeline.base,0,3}};
 assert(queue_submit(&q,&submit,nullptr,0,failed,2,nullptr)==VK_ERROR_DEVICE_LOST);
 assert(never.value.load()==0&&timeline.value.load()==2&&q.fence==2);
 sync_finish(nullptr,&a.base);sync_finish(nullptr,&b.base);
 for(auto *n:{&relay1,&relay2,&timeline,&never})sync_finish(nullptr,&n->base);
 puts("PASS: actual Mesa sync-type validator; actual native pending/complete bodies, zero-poll/real concurrent signal/reset/move/health; actual two-submission queue body with explicit mock CP callbacks and failure-no-signal; no GPU");
}
'''
(out/'sync.cc').write_text(code)
subprocess.run(['c++','-std=c++17','-pthread','-O2','-I'+str(source.parent),'-I'+str(mesa/'include'),'-I'+str(mesa/'src'),'-I'+str(mesa/'src/vulkan/runtime'),out/'sync.cc','-o',out/'sync'],check=True)
subprocess.run([out/'sync'],check=True)
def no_core():resource.setrlimit(resource.RLIMIT_CORE,(0,0))
negative=subprocess.run([out/'sync','missing-pending'],stdout=subprocess.PIPE,stderr=subprocess.PIPE,preexec_fn=no_core)
assert negative.returncode<0, 'real Mesa validator failed to reject missing pending contract'
print('PASS: negative control missing WAIT_PENDING rejected by actual Mesa validator')
