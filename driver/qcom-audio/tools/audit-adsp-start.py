#!/usr/bin/env python3
"""Compile pinned original R11 ADSP init/memsetup/auth bodies on CPU stubs.

This is an audit, not a START implementation. The original SCM transport runs
above a synthetic instruction boundary; no physical memory or SMC is accessed.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
sha = lambda b: hashlib.sha256(b).hexdigest()
pins = json.loads((root/'driver/qcom-audio/ADSP-SHUTDOWN.json').read_text())
texts = {}
for pin in pins['source']:
    b = (a.reference/pin['path']).read_bytes()
    assert len(b) == pin['bytes'] and sha(b) == pin['sha256']
    texts[pin['path']] = b.decode()

def function(text, name):
    m = re.search(r'^(?:static\s+)?int\s+'+name+r'\([^;]*?\n\{', text, re.M|re.S)
    assert m, name
    end, depth = m.end(), 1
    while depth:
        depth += (text[end] == '{') - (text[end] == '}')
        end += 1
    return text[m.start():end]

# Reuse the existing audited original SCM bodies, constants and explicit CPU
# instruction boundary. Only fixture structs/allocation decisions are adapted.
transport = out/'transport'
subprocess.run([sys.executable, str(Path(__file__).with_name('audit-adsp-stop.py')),
                '--reference', str(a.reference), '--out', str(transport)],
               check=True, stdout=subprocess.DEVNULL)
code = (transport/'original-shutdown.c').read_text().split('int main(void){')[0]
code = code.replace('if((d->arginfo&15)!=1)abort();',
                    'if((d->arginfo&15)<1 || (d->arginfo&15)>3)abort();')
code = code.replace('static int raw_transport;static u64 secure_result,frame[8];static unsigned issued;',
                    'static int raw_transport;static u64 secure_result,frame[8],frames[3][8];static unsigned issued;')
code = code.replace('issued++;*r1=secure_result;',
                    'if(issued>=3)abort();memcpy(frames[issued],frame,sizeof(frame));issued++;*r1=secure_result;')
code = code.replace('typedef uint32_t u32; typedef uint64_t u64;',
                    'typedef uint8_t u8;typedef uint32_t u32;typedef uint64_t u64;typedef uint64_t phys_addr_t;')
code = code.replace('struct pil_desc{void*dev;};', '''
struct pil_desc{void*dev;unsigned long attrs;void*map_data;
void*(*map_fw_mem)(phys_addr_t,size_t,void*);
void(*unmap_fw_mem)(void*,size_t,void*);};
struct pil_map_fw_info{void*region;unsigned long attrs;phys_addr_t base_addr;void*dev;};
''')
code += r'''
static int fail_bw,fail_map;static unsigned bw_calls,maps,unmaps;
static unsigned char metadata[7452],mapped[7452];
static int scm_pas_enable_bw(void){bw_calls++;return fail_bw?-EIO:0;}
static void scm_pas_disable_bw(void){}
static void*map_metadata(phys_addr_t pa,size_t n,void*ctx){
 struct pil_map_fw_info*c=ctx;
 if(pa!=0x90000000 || n!=sizeof(metadata) || c->base_addr!=pa)abort();
 maps++;return fail_map?NULL:mapped;
}
static void unmap_metadata(void*ptr,size_t n,void*ctx){
 (void)ctx;if(ptr!=mapped || n!=sizeof(metadata))abort();unmaps++;
}
'''
names = ['pil_init_image_trusted','pil_mem_setup_trusted','pil_auth_and_reset']
functions = {n:function(texts['r11/subsys-pil-tz.c'],n) for n in names}
code += '\n'.join(functions.values()) + '\n'
code += r'''
int main(void){
 (void)pil_shutdown_trusted; /* Shared oracle transport fixture, not invoked. */
 const char*names[]={"success","init-secure-error","mem-secure-error","auth-secure-error",
 "init-transport-error","mem-transport-error","auth-transport-error","no-auth-bypass",
 "metadata-map-failure","bandwidth-failure","unknown-positive-A0"};
 for(unsigned mode=0;mode<11;mode++){
  memset(&data,0,sizeof(data));memset(frames,0,sizeof(frames));memset(mapped,0,sizeof(mapped));
  for(size_t b=0;b<sizeof(metadata);b++)metadata[b]=(unsigned char)(b*13+7);
  data.pas_id=1;data.subsys_desc.no_auth=mode==7;
  fail_map=mode==8;fail_bw=mode==9;bw_calls=maps=unmaps=issued=0;power_sequence=0;
  fail_reg=fail_clock=fail_bus=0;
  int result=0;unsigned phases=0;
  struct pil_desc p={.map_fw_mem=map_metadata,.unmap_fw_mem=unmap_metadata};
  for(unsigned step=0;step<3;step++){
   raw_transport=(mode==step+4)?-4:(mode==10&&step==0)?2:0;
   secure_result=(mode==step+1)?7:0;
   if(step==0)result=pil_init_image_trusted(&p,metadata,sizeof(metadata),0x90000000,NULL);
   else if(step==1)result=pil_mem_setup_trusted(&p,0x8c500000,0x1a00000);
   else result=pil_auth_and_reset(&p);
   phases++;if(result)break;
  }
  printf("{\"case\":\"%s\",\"wrapper_result\":%d,\"issued\":%u,\"phases\":%u,\"maps\":%u,\"unmaps\":%u,\"copied_metadata\":%s,\"frames\":[",
   names[mode],result,issued,phases,maps,unmaps,memcmp(metadata,mapped,sizeof(metadata))?"false":"true");
  for(unsigned n=0;n<issued;n++){
   printf("%s[",n?",":"");for(unsigned k=0;k<8;k++)printf("%s%llu",k?",":"",(unsigned long long)frames[n][k]);printf("]");
  }puts("]}");
 }
}
'''
(out/'original-start.c').write_text(code)
command = ['cc','-std=gnu11','-Wall','-Wextra','-Werror',str(out/'original-start.c'),'-o',str(out/'original-start')]
subprocess.run(command,check=True)
rows = [json.loads(s) for s in subprocess.check_output([str(out/'original-start')],text=True).splitlines()]
fixed = [[0x42000201,0x82,1,0x90000000,0,0,0,0],
         [0x42000202,3,1,0x8c500000,0x1a00000,0,0,0],
         [0x42000205,1,1,0,0,0,0,0]]
for row in rows:
    assert row['frames'] == fixed[:row['issued']], row
    if row['case']=='success':
        assert row['issued']==3 and row['wrapper_result']==0 and row['copied_metadata'] and row['maps']==row['unmaps']==1
    elif row['case']=='no-auth-bypass':
        assert row['issued']==0 and row['wrapper_result']==0
    elif row['case'] in ['metadata-map-failure','bandwidth-failure']:
        assert row['issued']==0 and row['wrapper_result']!=0
    elif row['case']=='unknown-positive-A0':
        assert row['wrapper_result']==0 and row['issued']==3
    else:
        assert row['wrapper_result']!=0

boot = function(texts['r11/peripheral-loader.c'], 'pil_boot')
tokens = ['pil_notify_aop(desc, "on")','pil_proxy_vote(desc)',
          'desc->ops->init_image(desc','desc->ops->mem_setup(desc',
          'trace_pil_event("before_load_seg"','desc->ops->auth_and_reset(desc)']
positions = [boot.index(t) for t in tokens]
assert positions == sorted(positions)
assert 'PAS_SUPPORTED' not in boot and 'PAS_SUPPORTED' not in ''.join(functions.values())
record = {'pass':True,'scope':__doc__,'source':pins['source'],
    'original_functions_sha256':{n:sha(s.encode()) for n,s in functions.items()},
    'compiler_command':command,'rows':rows,'fixed_frames':fixed,
    'boot_order_tokens':tokens,'boot_order_positions':positions,
    'metadata_fixture':'7452 synthetic bytes copied into CPU array; not OEM signature or physical NC proof',
    'original_R11_metadata':'init copies MDT into allocated region_start, then PT_LOAD overwrites it. Proposed private NC metadata instead needs independently pinned modern MDT/SCM and actual NC owner proof.',
    'strict_result':'Future native START must require actual issued rawA0=0 and rawA1=0 separately per call; original wrapper normalizes positiveA0 and no-auth can bypass.',
    'limits':'Individual original routines and original SCM transport compiled, instruction/power/memory boundaries synthetic. pil_boot ordering checked textually, not compiled/executed. No native START/provider or hardware call.'}
(out/'audit.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps(record,indent=2))
