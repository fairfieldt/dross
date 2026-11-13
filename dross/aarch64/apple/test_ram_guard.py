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

class GuardOffsetTests(unittest.TestCase):
    def test_recorded_offsets_point_at_the_guard_in_the_binary(self):
        # m1n1.bin starts above ELF address 0; the offsets host-setup records must be from the load base.
        host=ROOT/'dross/target/independent-tools/host-tools.json'
        if not host.exists():self.skipTest('host-setup.py --out dross/target/independent-tools')
        manifest=json.loads(host.read_text())
        build=Path(manifest['source_cache'])/'build'
        from m1n1_symbols import symbols,file_bytes
        elf=(build/'m1n1.elf').read_bytes();binary=(build/'m1n1.bin').read_bytes()
        address,size=symbols(build/'m1n1.elf')['wdt_dross_guard_ready']
        at=manifest['dross_guard_code_offset']
        self.assertEqual(manifest['dross_guard_code_size'],size)
        self.assertEqual(binary[at:at+size],file_bytes(elf,address,size))
        self.assertEqual(at-manifest['dross_ram_phase_offset'],address-symbols(build/'m1n1.elf')['dross_ram_phase'][0])

class PanicCounterTests(unittest.TestCase):
    """iBoot sends the Mac to Recovery Assistant after enough uncleared watchdog resets; every chainload clears it."""

    class Pmu:
        def __init__(self,events,count=3,stuck=False):
            from types import SimpleNamespace
            self.events=events;self.primary=True;self.bus_type='spmi';self.reg=0xe;self.count=count;self.stuck=stuck
            self.node=SimpleNamespace(info_leg__scrpad=[0x40])
            self.spmi=SimpleNamespace(read8=lambda reg,at:(self.events.append(('read',reg,at)),self.count)[1])
        def reset_panic_counter(self):
            self.events.append('reset')
            if not self.stuck:self.count=0

    def test_reset_reads_back_zero(self):
        from ram_guard import reset_panic_counter
        events=[]
        self.assertEqual(reset_panic_counter(self.Pmu(events)),{'before':3,'after':0})
        self.assertEqual(events,[('read',0xe,0x42),'reset',('read',0xe,0x42)])
        with self.assertRaises(ValueError):reset_panic_counter(self.Pmu([],stuck=True))

    def test_ram_client_resets_before_arming_and_dispatch(self):
        import hashlib,sys,types
        import ram_payload_client as client
        events=[];pmu_events=[]
        test=self
        class Proxy:
            P_VECTOR=0x123
            def __init__(self,iface,debug=False):self.reg={BASE+0x1c:0,BASE+0x14:0,BASE+0x10:0}
            def iodev_whoami(self):return 'usb'
            def get_chipid(self):return 0x8112
            def read32(self,a):return self.reg[a]
            def write32(self,a,v):
                if a==BASE+0x1c and v==4:events.append('arm')
                self.reg[a]=v
            def request(self,op,*args):events.append('vector')
        class Iface:
            def __init__(self,port):self.dev=types.SimpleNamespace(timeout=0,close=lambda:None)
            def nop(self):pass
            def writemem(self,address,data):pass
        class Adt(dict):
            def build(self):return b'adt'
        def utils_factory(proxy):
            u=types.SimpleNamespace(base=0x800000000,adt=Adt({'/arm-io/wdt':types.SimpleNamespace(get_reg=lambda i:(BASE,0x4000))}))
            u.ba=types.SimpleNamespace(revision=1,devtree=0xffff000010000000,virt_base=0xffff000000000000,phys_base=0x800000000,devtree_size=1000)
            return u
        def pmu_factory(u):
            events.append('reset');return test.Pmu(pmu_events,count=2)
        bootmem=types.SimpleNamespace(find_boot_blobs=lambda props,names,base:([],base),copy_boot_blobs=lambda proxy,blobs:None)
        fakes={'m1n1':types.ModuleType('m1n1'),'m1n1.proxy':types.SimpleNamespace(UartInterface=Iface,M1N1Proxy=Proxy,ProxyCommandError=Exception,IODEV=types.SimpleNamespace(UART='uart')),
               'm1n1.proxyutils':types.SimpleNamespace(ProxyUtils=utils_factory),'m1n1.utils':types.SimpleNamespace(align=lambda n:(n+16383)&~16383),
               'm1n1.hw':types.ModuleType('m1n1.hw'),'m1n1.hw.pmu':types.SimpleNamespace(PMU=pmu_factory)}
        fakes['m1n1'].bootmem=bootmem
        script=(b"from m1n1.setup import *\nfrom m1n1 import bootmem\nblobs,end=bootmem.find_boot_blobs({},(),0x100000)\n"
                b"bootmem.copy_boot_blobs(p,[(n,s,z,0x900000000+o) for n,s,z,o in blobs])\nu.push_adt()\n"
                b"p.reload(0x910000000,0,0x900000000,0x800000000,0x10000000)\n")
        with tempfile.TemporaryDirectory() as temporary:
            tools=Path(temporary);chain=tools/'vendor/m1n1/proxyclient/tools/chainload.py';chain.parent.mkdir(parents=True);chain.write_bytes(script)
            (tools/'host-tools.json').write_text(json.dumps({'proxy_linker_dir':'/tmp/'}))
            payload=tools/'boot.bin';payload.write_bytes(b'payload');armed=tools/'armed.json'
            saved=(dict(sys.modules),sys.argv,client.CHAINLOAD_SHA,list(sys.path))
            sys.modules.update(fakes);client.CHAINLOAD_SHA=hashlib.sha256(script).hexdigest()
            sys.argv=['client','--tools',str(tools),'--payload',str(payload),'--expected-sha',hashlib.sha256(b'payload').hexdigest(),'--port','/dev/null','--armed',str(armed)]
            try:
                with self.assertRaises(SystemExit):client.main()
            finally:
                sys.modules.clear();sys.modules.update(saved[0]);sys.argv=saved[1];client.CHAINLOAD_SHA=saved[2];sys.path[:]=saved[3]
            receipt=json.loads(armed.read_text())
        self.assertEqual(events,['reset','arm','vector'])
        self.assertEqual(receipt['panic_counter'],{'before':2,'after':0})

    def test_every_chainload_path_clears_the_counter(self):
        here=Path(__file__).parent
        users=sorted(p.name for p in here.glob('*.py') if 'chainload.py' in p.read_text() and not p.name.startswith('test'))
        # run.py runs the stock tool, which imports stock m1n1.setup and so clears the counter itself;
        # ram_payload_client.py replaces that setup and must clear it (tested above); ram_guard.py only pins its hash.
        # chainload-probe.py only reads through a proxy that the stock chainload.py started; it dispatches nothing.
        probe=(here/'chainload-probe.py').read_text()
        self.assertNotIn('P_VECTOR',probe);self.assertNotIn('.reload(',probe)
        self.assertEqual(users,['chainload-probe.py','ram_guard.py','ram_payload_client.py','run.py'])
        run=(here/'run.py').read_text()
        self.assertNotIn('m1n1.setup',run)
        self.assertIn("proxyclient/tools/chainload.py'",run)
        self.assertIn('reset_panic_counter(PMU(utils))',(here/'ram_payload_client.py').read_text())

class IndependentRunTests(unittest.TestCase):
    def test_a_boot_that_does_not_return_stops_the_run(self):
        spec=importlib.util.spec_from_file_location('independent_ram',Path(__file__).with_name('run-independent-ram.py'))
        module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module)
        calls=[]
        def boot(case,payload,out):
            calls.append(case)
            return {'case':case,'recovered_seconds':None if case=='first' else 300}
        plan=[('first','a','1'),('repeat','a','2'),('installed-gate','b','3')]
        summary,completed=module.run_boots(plan,boot)
        self.assertFalse(completed);self.assertEqual(calls,['first']);self.assertIn('stopped',summary[-1])
        def failing(case,payload,out):
            calls.append(case);raise RuntimeError('installed proxy did not return')
        calls.clear();summary,completed=module.run_boots(plan,failing)
        self.assertFalse(completed);self.assertEqual(calls,['first'])
        calls.clear();summary,completed=module.run_boots(plan,lambda c,p,o:(calls.append(c),{'recovered_seconds':1})[1])
        self.assertTrue(completed);self.assertEqual(calls,['first','repeat','installed-gate'])

if __name__=='__main__':unittest.main()
