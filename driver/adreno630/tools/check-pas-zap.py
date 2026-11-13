#!/usr/bin/env python3
"""Compile exact R11 trusted PIL bodies; compare fixed ZAP lifecycle to Rust.

The C recorder replaces SCM/power/mapping effects, never authenticates firmware,
and supplies no hardware success evidence. Real source control flow and complete
descriptor frames are compared, including rejection before later calls/staging.
"""
import argparse,hashlib,json,re,subprocess,urllib.request
from pathlib import Path
PACKAGE=Path(__file__).resolve().parents[1];ROOT=PACKAGE.parents[1]
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--target',type=Path,required=True);p.add_argument('--firmware',type=Path,required=True);a=p.parse_args();out=a.target.resolve()
if 'target'not in out.parts:raise ValueError('use task-owned target output')
out.mkdir(parents=True,exist_ok=True);refs=out/'reference';refs.mkdir(exist_ok=True)
inputs=json.loads((PACKAGE/'PAS-UPSTREAM.json').read_text());texts={}
for entry in inputs:
 key=('linux/'if entry.get('flavor')=='linux'else'r11/')+entry['path'];f=refs/key;f.parent.mkdir(parents=True,exist_ok=True)
 if not f.exists():f.write_bytes(urllib.request.urlopen(entry['url']).read())
 b=f.read_bytes();assert len(b)==entry['bytes']and hashlib.sha256(b).hexdigest()==entry['sha256'],key;texts[key]=b.decode()
def function(text,name):
 m=re.search(r'^(?:static\s+)?(?:void(?:\s*\*)?|ssize_t|int|bool)\s*'+name+r'\([^;]*?\n\{',text,re.M|re.S)
 if not m:raise ValueError(name)
 end=m.end();depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[m.start():end]
def macros(text,pattern):
 lines=iter(text.splitlines());result=''
 for line in lines:
  if re.match('#define '+pattern+r'\b',line):
   result+=line+'\n'
   while line.rstrip().endswith(chr(92)):line=next(lines);result+=line+'\n'
 return result
pil=texts['r11/drivers/soc/qcom/subsys-pil-tz.c'];loader=texts['r11/drivers/soc/qcom/peripheral-loader.c'];header=texts['r11/include/soc/qcom/scm.h'];scm=texts['r11/drivers/soc/qcom/scm.c']
assert not re.search(r'PAS_IS_SUPPORTED|pas_supported|SCM_SVC_INFO|scm_is_call_available',pil)
assert not re.search(r'pas_supported|PAS_IS_SUPPORTED',loader)
assert loader.index('desc->ops->init_image(desc,')<loader.index('desc->ops->mem_setup(desc,')<loader.index('desc->ops->auth_and_reset(desc)')
adreno=texts['linux/drivers/gpu/drm/msm/adreno/adreno_gpu.c'];mdt=texts['linux/drivers/soc/qcom/mdt_loader.c']
assert 'pas_supported'not in function(adreno,'zap_shader_load_mdt')
assert 'pas_supported'not in mdt
assert adreno.index('qcom_mdt_load(')<adreno.index('qcom_scm_pas_auth_and_reset(')
assert mdt.index('qcom_scm_pas_init_image(')<mdt.index('qcom_scm_pas_mem_setup(')
code='''#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
typedef uint8_t u8;typedef uint32_t u32;typedef uint64_t u64;typedef uint64_t phys_addr_t;
'''+macros(header,r'(SCM_SVC_PIL|SCM_SIP_FNID|MAX_SCM_ARGS|MAX_SCM_RETS|SCM_ARGS_IMPL|SCM_ARGS)')+macros(scm,r'SMC64_MASK')
code+=re.search(r'enum scm_arg_types \{.*?\n\};',header,re.S).group()+'\n'+re.search(r'struct scm_desc \{.*?\n\};',header,re.S).group()+'\n'
code+=re.search(r'enum scm_cmd \{.*?\n\};',pil,re.S).group()+'''
struct pil_desc {void *dev,*map_data;unsigned long attrs;void *(*map_fw_mem)(phys_addr_t,size_t,void*);void(*unmap_fw_mem)(void*,size_t,void*);};
struct pil_tz_data {struct pil_desc desc;struct {bool no_auth;}subsys_desc;u32 pas_id;void *regs,*clks;int reg_count,clk_count;};
#define desc_to_data(p) ((struct pil_tz_data*)(p))
'''+re.search(r'struct pil_map_fw_info \{.*?\n\};',pil,re.S).group()+'''
#define dev_err(...) ((void)0)
#define enable_regulators(...) 0
#define prepare_enable_clocks(...) 0
#define disable_regulators(...) ((void)0)
#define disable_unprepare_clocks(...) ((void)0)
static int scm_pas_enable_bw(void){return 0;}static void scm_pas_disable_bw(void){}
static int is_scm_armv8(void){return 1;}
static int scm_call(u32 s,u32 c,const void *b,size_t n,void *r,size_t z){abort();}
static unsigned calls,fail;
static int scm_call2(u32 id,struct scm_desc *desc){
 unsigned long long regs[8]={id|SMC64_MASK,desc->arginfo,desc->args[0],desc->args[1],desc->args[2],0,0,0};
 printf("PAS");for(unsigned i=0;i<8;i++)printf(" %016llx",regs[i]);puts("");
 desc->ret[0]=++calls==fail?7:0;return 0;
}
'''
for name in ['pil_init_image_trusted','pil_mem_setup_trusted','pil_auth_and_reset']:code+=function(pil,name)+'\n'
code+='''static unsigned char storage[8192];
static void *map_fw(phys_addr_t address,size_t bytes,void *data){return storage;}
static void unmap_fw(void *p,size_t bytes,void *data){}
int main(int argc,char**argv){fail=atoi(argv[1]);struct pil_tz_data d={.pas_id=13};
 d.desc.map_fw_mem=map_fw;d.desc.unmap_fw_mem=unmap_fw;
 unsigned char metadata[6684]={0};
 if(pil_init_image_trusted(&d.desc,metadata,sizeof(metadata),0x88000000,NULL))return 0;
 if(pil_mem_setup_trusted(&d.desc,0x8c415000,4096))return 0;
 puts("STAGE");if(pil_auth_and_reset(&d.desc))return 0;puts("AUTH_OK");return 0;}
'''
(out/'r11.c').write_text(code);subprocess.run(['cc','-std=gnu11','-O2',out/'r11.c','-o',out/'r11'],check=True)
cases=[]
for fail in range(4):
 expected=subprocess.check_output([str(out/'r11'),str(fail)],text=True)
 actual=subprocess.check_output(['cargo','run','--quiet','--manifest-path',str(PACKAGE/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--example','pas-zap-sequence','--',str(a.firmware.resolve()),str(fail)],cwd=ROOT,text=True)
 (out/f'case-{fail}-c.txt').write_text(expected);(out/f'case-{fail}-rust.txt').write_text(actual)
 assert actual==expected,(fail,expected,actual);cases.append({'failure_call':fail,'lines':actual.splitlines()})
print(json.dumps({'pass':True,'hardware_operations':0,'r11_callbacks_compiled_unmodified':True,'r11_and_linux_zap_path_has_no_supported_query':True,'inputs':inputs,'cases':cases},indent=2))
