#!/usr/bin/env python3
"""Compile original fixed PAS1 shutdown command/transport on CPU stubs only.

This oracle installs no Rust/native lifecycle implementation or provider.
Original R11 command ordering, SMC64 frame selection and return propagation run;
power/locks/SMC are instrumented CPU decisions, not physical ownership proof.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
pins = json.loads((root/'driver/qcom-audio/ADSP-SHUTDOWN.json').read_text())
texts = {}
for pin in pins['source']:
    data = (a.reference/pin['path']).read_bytes()
    assert len(data) == pin['bytes'] and hashlib.sha256(data).hexdigest() == pin['sha256']
    texts[pin['path']] = data.decode()
pil = texts['r11/subsys-pil-tz.c']
scm = texts['r11-scm/scm.c']
header = texts['r11-scm/scm.h']

def function(text, name):
    m = re.search(r'^(?:static\s+)?int\s+'+name+r'\([^;]*?\n\{', text, re.M|re.S)
    assert m, name
    end, depth = m.end(), 1
    while depth:
        depth += (text[end] == '{') - (text[end] == '}')
        end += 1
    return text[m.start():end]

functions = {name:function(scm, name) for name in ['scm_remap_error','__scm_call2','scm_call2']}
functions['pil_shutdown_trusted'] = function(pil, 'pil_shutdown_trusted')
assert 'of_property_read_bool(pdev->dev.of_node, "qcom,pil-no-auth")' in pil
assert 'desc->ops->shutdown(desc)' in texts['r11/peripheral-loader.c']
# The actual assembly continuation preserves firmware A6, starting at zero;
# this oracle replaces the instruction boundary and tests definitive returns.
arm64 = scm[scm.index('static int __scm_call_armv8_64'):scm.index('static int __scm_call_armv8_32')]
assert 'register u64 r6 asm("x6") = 0;' in arm64
assert '} while (r0 == SCM_INTERRUPTED);' in arm64
code = r'''#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
typedef uint32_t u32; typedef uint64_t u64;
#define unlikely(x) (x)
#define pr_err(...) ((void)0)
#define pr_warn(...) ((void)0)
#define dev_err(...) ((void)0)
#define WARN(x,...) ((void)(x))
#define trace_scm_call_start(...) ((void)0)
#define trace_scm_call_end(...) ((void)0)
#define GFP_NOIO 0
#define kfree free
static int scm_lock,scm_lmh_lock;
static void mutex_lock(int *p){(void)p;}
static void mutex_unlock(int *p){(void)p;}
static void msleep(unsigned n){(void)n;}
'''
for name in ['SCM_SVC_PIL','SCM_SVC_LMH','SCM_SIP_FNID','SCM_SVC_ID','MAX_SCM_ARGS','MAX_SCM_RETS']:
    code += re.search(r'^#define\s+'+name+r'(?:\([^)]*\))?\s+[^\n]+',header,re.M)[0]+'\n'
code += header[header.index('enum scm_arg_types'):header.index('/**',header.index('enum scm_arg_types'))]
code += re.search(r'struct scm_desc \{.*?\n\};',header,re.S)[0]+'\n'
for name in ['SCM_ENOMEM','SCM_EOPNOTSUPP','SCM_EINVAL_ADDR','SCM_EINVAL_ARG','SCM_ERROR','SCM_EBUSY','SCM_V2_EBUSY','SCM_EBUSY_WAIT_MS','SCM_EBUSY_MAX_RETRY','N_REGISTER_ARGS','MAX_SCM_ARGS','N_EXT_SCM_ARGS']:
    found = re.search(r'^#define\s+'+name+r'(?:\([^)]*\))?\s+[^\n]+',scm,re.M)
    if found: code += found[0]+'\n'
code += re.search(r'enum scm_cmd \{.*?\n\};',pil,re.S)[0]+'\n'
code += r'''
enum {SCM_ARMV8_32=2,SCM_ARMV8_64=3};
static int scm_version=SCM_ARMV8_64;static u64 scm_version_mask=0x40000000;
static int is_scm_armv8(void){return 1;}
static int allocate_extra_arg_buffer(struct scm_desc*d,int g){(void)g;if((d->arginfo&15)!=1)abort();d->x5=d->args[3];return 0;}
static int raw_transport;static u64 secure_result,frame[8];static unsigned issued;
static int __scm_call_armv8_64(u64 a,u64 b,u64 c,u64 d,u64 e,u64 f,u64*r1,u64*r2,u64*r3){
 frame[0]=a;frame[1]=b;frame[2]=c;frame[3]=d;frame[4]=e;frame[5]=f;frame[6]=frame[7]=0;
 issued++;*r1=secure_result;*r2=*r3=0;return raw_transport;
}
static int __scm_call_armv8_32(u32 a,u32 b,u32 c,u32 d,u32 e,u32 f,u64*r1,u64*r2,u64*r3){(void)a;(void)b;(void)c;(void)d;(void)e;(void)f;(void)r1;(void)r2;(void)r3;abort();}
'''
code += '\n'.join(functions[n] for n in ['scm_remap_error','__scm_call2','scm_call2'])+'\n'
code += r'''
struct pil_desc{void*dev;};struct subsystem{bool no_auth;const char*name;};
struct pil_tz_data{struct subsystem subsys_desc;u32 pas_id,bus_client;bool enable_bus_scaling;void**proxy_regs,**regs,**proxy_clks,**clks;int proxy_reg_count,reg_count,proxy_clk_count,clk_count;};
static struct pil_tz_data data;static int fail_bus,fail_reg,fail_clock;static unsigned power_sequence;
static struct pil_tz_data*desc_to_data(struct pil_desc*p){(void)p;return &data;}
static int msm_bus_scale_client_update_request(u32 client,int value){(void)client;if(value)power_sequence=power_sequence*10+1;return value&&fail_bus?-EIO:0;}
static int enable_regulators(struct pil_tz_data*d,void*dev,void**regs,int count,bool proxy){(void)d;(void)dev;(void)regs;(void)count;(void)proxy;power_sequence=power_sequence*10+2;return fail_reg?-ENOMEM:0;}
static int prepare_enable_clocks(void*dev,void**clks,int count){(void)dev;(void)clks;(void)count;power_sequence=power_sequence*10+3;return fail_clock?-EINVAL:0;}
static void disable_unprepare_clocks(void**clks,int count){(void)clks;(void)count;}
static void disable_regulators(struct pil_tz_data*d,void**regs,int count,bool proxy){(void)d;(void)regs;(void)count;(void)proxy;}
static int scm_call(u32 svc,u32 cmd,const void*request,unsigned n,void*ret,unsigned bytes){(void)svc;(void)cmd;(void)request;(void)n;(void)ret;(void)bytes;abort();}
'''+functions['pil_shutdown_trusted']+r'''
int main(void){
 const char*names[]={"success","secure-failure","transport-unsupported","no-auth-bypass","bus-failure","regulator-failure","clock-failure","unknown-positive-A0","actual-DT-no-optional-bus"};
 for(unsigned n=0;n<9;n++){
  memset(&data,0,sizeof(data));memset(frame,0,sizeof(frame));issued=power_sequence=0;
  fail_bus=n==4;fail_reg=n==5;fail_clock=n==6;raw_transport=n==2?-4:n==7?2:0;secure_result=n==1?7:0;
  data.pas_id=1;data.bus_client=n==8?0:1;data.proxy_reg_count=data.proxy_clk_count=1;data.subsys_desc.no_auth=n==3;data.subsys_desc.name="adsp";
  struct pil_desc p={0};int result=pil_shutdown_trusted(&p);
  printf("{\"case\":\"%s\",\"wrapper_result\":%d,\"issued\":%u,\"raw_A0\":%d,\"raw_A1\":%llu,\"power_prefix\":%u,\"frame\":[",names[n],result,issued,raw_transport,(unsigned long long)secure_result,power_sequence);
  for(unsigned k=0;k<8;k++)printf("%s%llu",k?",":"",(unsigned long long)frame[k]);puts("]}");
 }
 return 0;
}
'''
(out/'original-shutdown.c').write_text(code)
command = ['cc','-std=gnu11','-Wall','-Wextra','-Werror',str(out/'original-shutdown.c'),'-o',str(out/'original-shutdown')]
subprocess.run(command,check=True)
rows = [json.loads(line) for line in subprocess.check_output([str(out/'original-shutdown')],text=True).splitlines()]
by_name = {row['case']:row for row in rows}
fixed = [0x42000206,1,1,0,0,0,0,0]
for row in rows:
    if row['issued']:
        assert row['frame'] == fixed and row['power_prefix'] == (23 if row['case']=='actual-DT-no-optional-bus' else 123)
    row['strict_stopped_receipt_admissible'] = row['issued'] == 1 and row['raw_A0'] == 0 and row['raw_A1'] == 0
assert [row['case'] for row in rows if row['strict_stopped_receipt_admissible']] == ['success','actual-DT-no-optional-bus']
assert by_name['secure-failure']['wrapper_result'] == 7
assert by_name['transport-unsupported']['wrapper_result'] == -95 or by_name['transport-unsupported']['wrapper_result'] == -102
assert by_name['no-auth-bypass']['wrapper_result'] == 0 and by_name['no-auth-bypass']['issued'] == 0
assert by_name['unknown-positive-A0']['wrapper_result'] == 0
record = dict(pass_=True,scope=__doc__,original_functions_sha256={n:hashlib.sha256(v.encode()).hexdigest() for n,v in functions.items()},
    source=pins['source'],compiler_command=command,rows=rows,hardware_operations=0,
    limits='SMC instruction/continuation, resource effects and locks are CPU stubs. This CPU oracle does not invoke/register a native PAS1 handler or construct an opaque stopped capability. The fixed native boundary must refuse wrapper-only success.')
record['pass']=record.pop('pass_')
(out/'audit.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps(record,indent=2))
