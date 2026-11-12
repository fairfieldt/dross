"""CPU-only guard, failed-preparation and controller state-machine checks."""
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
from ram_guard import arm,preserved,ALARM,BASE
from check_payload_loader import function
from m1n1_guard import GUARD
spec=importlib.util.spec_from_file_location("ram_driver",Path(__file__).with_name("run-standalone-ram.py"))
driver=importlib.util.module_from_spec(spec);spec.loader.exec_module(driver)
ROOT=Path(__file__).resolve().parents[3]

class Proxy:
    def __init__(self):self.reg={BASE+0x1c:0,BASE+0x14:0,BASE+0x10:0};self.writes=[]
    def get_chipid(self):return 0x8112
    def read32(self,p):return self.reg[p]
    def write32(self,p,v):self.writes.append((p,v));self.reg[p]=v

class IO:
    primary='primary';secondary='secondary'
    def __init__(self,phase=1,broken=None):self.t=0;self.phase=phase;self.broken=broken;self.saved=None
    def launch(self,case):return {'monotonic':0,'timer':{'control':4,'alarm':ALARM,'counter':0}}
    def now(self):return self.t
    def pause(self):self.t+=10
    def ports_ready(self):return self.phase!=4 or self.t>=60
    def stop_capture(self):pass
    def save_cycle(self,result):self.saved=result
    def snapshot(self,port):
        if self.t>=60:
            return {'base':1,'code_sha256':'installed','guard_probe_sha256':'old' if not(self.broken=='secondary' and port==self.secondary) else 'bad','nop':True}
        return {'base':1,'code_sha256':'new','guard_probe_sha256':'guard','nop':True,'phase':9 if self.broken=='phase' else self.phase,
                'timer':{'control':0 if self.broken=='disable' else 4,'alarm':ALARM+1 if self.broken=='alarm' else ALARM,'counter':0 if self.broken=='rewind' and self.t>=20 else self.t*24000000}}

class GuardTests(unittest.TestCase):
    def test_live_adt_moves_inside_the_same_raw_copy_stream(self):
        from types import SimpleNamespace
        from ram_payload_client import relocate_adt_in_stream
        writes=[];firmware=[]
        utils=SimpleNamespace(base=0x800000000,ba=SimpleNamespace(devtree=0xffff000010000000,virt_base=0xffff000000000000,phys_base=0x800000000,devtree_size=1000),adt=SimpleNamespace(build=lambda:b'current-live-ADT'))
        original_devtree=utils.ba.devtree
        bootmem=SimpleNamespace(find_boot_blobs=lambda props,names,base:([('SEPFW',0x123,100,base)],base+16384),copy_boot_blobs=lambda proxy,blobs:firmware.extend(blobs))
        layout=relocate_adt_in_stream(utils,SimpleNamespace(writemem=lambda address,data:writes.append((address,data))),bootmem,lambda n:(n+16383)&~16383)
        blobs,end=bootmem.find_boot_blobs({},(),325000000)
        self.assertEqual(blobs[-1][0],'DrossADT');self.assertGreater(end,325000000)
        staging=0x900000000
        bootmem.copy_boot_blobs(None,[(name,src,size,staging+off) for name,src,size,off in blobs])
        utils.push_adt()
        self.assertEqual([b[0] for b in firmware],['SEPFW'])
        self.assertEqual(writes[0][0],staging+layout['offset']);self.assertEqual(writes[0][1][:len(b'current-live-ADT')],b'current-live-ADT')
        self.assertNotEqual(utils.ba.devtree,original_devtree)
        self.assertEqual(utils.ba.devtree-utils.ba.virt_base+utils.ba.phys_base,utils.base+layout['offset'])

    def test_exact_arm_and_no_rearm(self):
        p=Proxy();first=arm(p)
        self.assertEqual(p.writes,[(BASE+0x14,ALARM),(BASE+0x10,0),(BASE+0x1c,4)])
        with self.assertRaises(ValueError):arm(p)
        self.assertEqual(len(p.writes),3)
        self.assertTrue(preserved(first,dict(first,counter=5)))
        self.assertFalse(preserved(dict(first,counter=5),first))
    def test_guard_proxy_is_not_installed_recovery(self):
        for case,phase in [('before',1),('prepare-fail',3),('after',2),('boot',None)]:
            io=IO(phase or 4);baseline={p:{'base':1,'code_sha256':'installed','guard_probe_sha256':'old','nop':True} for p in ('primary','secondary')}
            result=driver.cycle(io,case,phase,baseline,'guard')
            self.assertEqual(result['recovery_seconds'],60);self.assertTrue(result['installed_recovered']);self.assertFalse(result['native_boot_accepted'])
    def test_controls_reject_counter_and_recovery_failures(self):
        baseline={p:{'base':1,'code_sha256':'installed','guard_probe_sha256':'old','nop':True} for p in ('primary','secondary')}
        for fault in ('disable','alarm','rewind','phase','secondary'):
            with self.subTest(fault=fault),self.assertRaises(RuntimeError):driver.cycle(IO(broken=fault),'before',1,baseline,'guard')
    def test_pinned_native_c_watchdog_and_payload_flow(self):
        host=ROOT/'dross/target/guard-tools/host-tools.json'
        if not host.exists():self.skipTest('full pinned guarded tools required')
        manifest=json.loads(host.read_text());source=Path(manifest['source_cache'])/'src'
        self.assertEqual(manifest['dross_ram_guard'],GUARD)
        work=ROOT/'target/guard-c-tests';work.mkdir(parents=True,exist_ok=True)
        with tempfile.TemporaryDirectory(dir=work) as temporary:
            tmp=Path(temporary)
            def run(name,body):
                path=tmp/(name+'.c');path.write_text(body)
                subprocess.run(['cc','-std=gnu11','-Wall','-Wextra','-Werror',path,'-o',tmp/name],check=True)
                subprocess.run([tmp/name],check=True)
            text=re.sub(r'^#include[^\n]*','',(source/'wdt.c').read_text(),flags=re.M)
            run('watchdog',r'''
#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stddef.h>
#include <assert.h>
typedef unsigned long u64;typedef uint32_t u32;
#define T8112 0x8112
static int chip_id=T8112;static void *adt;static u32 alarm=1440000000,ctl=4,count=123;static int writes;
static int adt_path_offset_trace(void *a,const char *s,int *p){(void)a;(void)s;*p=0;return 0;}
static int adt_get_reg(void *a,int *p,const char *s,int index,u64 *base,void *size){(void)a;(void)p;(void)s;(void)size;*base=index?0x99:0x23d2b0000;return 0;}
#define ADT_GETPROP(a,n,k,out) (*(out)=2,0)
static u32 read32(u64 p){if(p==0x23d2b0014)return alarm;if(p==0x23d2b001c)return ctl;assert(p==0x23d2b0010);return count;}
static void write32(u64 p,u32 value){(void)p;(void)value;writes++;}
'''+text+r'''
int main(void){wdt_disable();assert(wdt_dross_guard_ready()&&!writes&&count==123);wdt_reboot();assert(!writes&&alarm==1440000000&&ctl==4);count+=24;wdt_disable();assert(!writes&&count==147);ctl=0;wdt_disable();assert(writes==2);return 0;}
''')
            actual=function((source/'payload.c').read_text(),'payload_run').replace('static int payload_run','int payload_run') if 'static int payload_run' in (source/'payload.c').read_text() else (source/'payload.c').read_text()[(source/'payload.c').read_text().index('int payload_run(void)'):]
            run('flow',r'''
#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <string.h>
#include <stdio.h>
#include <ctype.h>
#include <assert.h>
typedef uint8_t u8;typedef unsigned long u64;
#define MAX_CPUS 1
#define MAX_VAR_NAME 64
static int boot_cpu_idx;static int calls,prepared,booted,phase;static bool ready=true;static int prep_result;static const char *fault;
static void *adt;static char expect_compatible[256];static char *chainload_spec;static char *chosen[16];static size_t chosen_cnt;static bool enable_tso;
static unsigned char _payload_start[64]={0xd0,0x0d,0xfe,0xed};static const unsigned char fdt_magic[]={0xd0,0x0d,0xfe,0xed};static void *kernel,*fdt;
static bool wdt_dross_guard_ready(void){return ready;}static void wdt_dross_phase(u64 p){phase=p;}
static bool dross_installed;static int dross_installed_admit(void){return 0;}
static const char *adt_getprop(void *a,int n,const char *s,void *p){(void)a;(void)n;(void)s;(void)p;return "J413";}
static void *load_one_payload(void *p,size_t size){(void)p;(void)size;calls++;kernel=fdt=_payload_start;return NULL;}
static int chainload_load(const char *s,char **v,size_t n){(void)s;(void)v;(void)n;return -1;}
static const char *fdt_getprop(void *f,int n,const char *s,int *len){(void)f;(void)n;(void)s;*len=fault?strlen(fault)+1:0;return fault;}
static void cpufreq_init(void){}static void smp_start_secondaries(void){}static void mitigations_perform(void){}static void do_enable_tso(void){}static int smp_is_alive(int i){(void)i;return 0;}static void smp_call0(int i,void (*f)(void)){(void)i;(void)f;}static void smp_wait(int i){(void)i;}
static int kboot_set_chosen(const char *a,const char *b){(void)a;(void)b;return 0;}
static int kboot_prepare_dt(void *p){(void)p;assert(ready);prepared++;return prep_result;}
static int kboot_boot(void *p){(void)p;assert(ready);booted++;return 0;}
'''+actual+r'''
static void reset(void){calls=prepared=booted=phase=prep_result=0;kernel=fdt=NULL;ready=true;fault=NULL;}
int main(void){reset();ready=false;assert(payload_run()==-1&&!calls&&!prepared&&!booted);reset();fault="before";assert(payload_run()==-1&&phase==1&&!prepared&&!booted);reset();fault="after";assert(payload_run()==-1&&phase==2&&prepared==1&&!booted);reset();fault="prepare-fail";assert(payload_run()==-1&&phase==3&&prepared==1&&!booted);reset();prep_result=-1;assert(payload_run()==-1&&phase==3&&!booted);reset();assert(payload_run()==0&&phase==4&&prepared==1&&booted==1);return 0;}
''')

if __name__=='__main__':unittest.main()
