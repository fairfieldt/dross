#!/usr/bin/env python3
"""Compile real Linux MDT loader routines and SCM descriptor/A6-resume vectors."""
import argparse,hashlib,json,re,subprocess
from pathlib import Path
HERE=Path(__file__).resolve().parent
p=argparse.ArgumentParser(description=__doc__);p.add_argument('--reference',type=Path,required=True);p.add_argument('--firmware',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
ref=a.reference.resolve();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
for item in json.loads((HERE.parent/'UPSTREAM.json').read_text()):
 b=(ref/item['path']).read_bytes()
 if len(b)!=item['bytes'] or hashlib.sha256(b).hexdigest()!=item['sha256']:raise ValueError(item['path'])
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
mdt=(ref/'drivers/soc/qcom/mdt_loader.c').read_text();scm=(ref/'drivers/firmware/qcom/qcom_scm.c').read_text();smc=(ref/'drivers/firmware/qcom/qcom_scm-smc.c').read_text();scmh=(ref/'drivers/firmware/qcom/qcom_scm.h').read_text();arm=(ref/'include/linux/arm-smccc.h').read_text();mdth=(ref/'include/linux/soc/qcom/mdt_loader.h').read_text()
code='''#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <stddef.h>
#include <stdbool.h>
#include <errno.h>
#include <sys/types.h>
typedef uint64_t phys_addr_t;typedef uint32_t u32;typedef uint64_t u64;
#define PHYS_ADDR_MAX UINT64_MAX
#define PT_LOAD 1
#define BIT(n) (1u<<(n))
#define ALIGN(v,n) (((v)+(n)-1)&~((n)-1))
#define SZ_4K 4096
#define GFP_KERNEL 0
#define kmalloc(n,g) malloc(n)
#define kfree free
#define kstrdup(s,g) strdup(s)
#define __free(x)
#define dev_err(d,...) fprintf(stderr,__VA_ARGS__)
#define IS_ERR(p) ((uintptr_t)(p)>=(uintptr_t)-4095)
#define PTR_ERR(p) ((intptr_t)(p))
#define ERR_PTR(v) ((void *)(intptr_t)(v))
struct device {int unused;};
struct firmware {size_t size;const unsigned char *data;};
struct elf32_hdr {unsigned char ident[16];uint16_t type,machine;uint32_t version,entry,phoff,shoff,flags;uint16_t ehsize,phentsize,e_phnum,shentsize,shnum,shstrndx;};
struct elf32_phdr {uint32_t p_type,p_offset,p_vaddr,p_paddr,p_filesz,p_memsz,p_flags,p_align;};
static unsigned char *readfile(const char *name,size_t *size) {FILE *f=fopen(name,"rb");if(!f)return NULL;fseek(f,0,SEEK_END);*size=ftell(f);rewind(f);unsigned char *p=malloc(*size);if(fread(p,1,*size,f)!=*size)exit(2);fclose(f);return p;}
static int request_firmware_into_buf(const struct firmware **fw,const char *name,struct device *dev,void *target,size_t size) {
 (void)dev;size_t n;unsigned char *p=readfile(name,&n);if(!p)return -ENOENT;if(n>size){free(p);return -EINVAL;}memcpy(target,p,n);free(p);struct firmware *f=calloc(1,sizeof(*f));f->size=n;*fw=f;return 0;}
static void release_firmware(const struct firmware *fw) {free((void *)fw);}
'''
code+=macros(mdth,r'QCOM_MDT_\w+')
for name in ['mdt_phdr_valid','mdt_load_split_segment','qcom_mdt_get_size','qcom_mdt_read_metadata','qcom_mdt_bins_are_split','__qcom_mdt_load']:code+=function(mdt,name)+'\n'
# Descriptor definitions and calling-convention constants come directly from source.
code+=macros(scmh,r'MAX_QCOM_SCM_\w+')
start=scmh.index('enum qcom_scm_arg_types');end=scmh.index('int qcom_scm_wait_for_wq_completion');code+=scmh[start:end]
code+=macros(scmh,r'(?:SCM_SMC_FNID|QCOM_SCM_SVC_INFO|QCOM_SCM_INFO_IS_CALL_AVAIL|QCOM_SCM_SVC_PIL|QCOM_SCM_PIL_PAS_\w+|QCOM_SCM_INTERRUPTED)')
code+='#define _AC(v,s) v##s\n'+macros(arm,r'ARM_SMCCC_(?:STD_CALL|FAST_CALL|SMC_64|OWNER_SIP|TYPE_SHIFT|CALL_CONV_SHIFT|OWNER_SHIFT|OWNER_MASK|FUNC_MASK|CALL_VAL)')
code+='''
struct arm_smccc_args {unsigned long args[8];};
struct arm_smccc_res {unsigned long a0,a1,a2,a3;};
#define ARM_SMCCC_QUIRK_QCOM_A6 1
struct arm_smccc_quirk {unsigned id;union {unsigned long a6;} state;};
static unsigned monitor_count;static unsigned long observed[2][8];
static void arm_smccc_smc_quirk(unsigned long a0,unsigned long a1,unsigned long a2,unsigned long a3,unsigned long a4,unsigned long a5,unsigned long a6,unsigned long a7,struct arm_smccc_res *res,struct arm_smccc_quirk *quirk) {
 unsigned long frame[8]={a0,a1,a2,a3,a4,a5,a6,a7};if(monitor_count>=2)exit(3);memcpy(observed[monitor_count],frame,sizeof(frame));
 res->a0=monitor_count==0?1:0;res->a1=42;quirk->state.a6=0xabcdef;monitor_count++;
}
'''+function(smc,'__scm_smc_do_quirk')+'\n'
code+='static void frames(const char *directory) {char path[4096];FILE *f;uint32_t peripheral=13;uint64_t addr=0x8c415000,size=4096;\n'
for method,stem in [('probe','probe'),('init_image','init'),('mem_setup','memory'),('auth_and_reset','auth'),('shutdown','shutdown'),('supported','support')]:
 name='qcom_scm_pas_'+method
 if method=='probe':body=re.search(r'static enum qcom_scm_convention __get_convention\(.*?\n\}',scm,re.S).group(0)
 else:body=function(scm,name) if method!='supported' else re.search(r'bool qcom_scm_pas_supported\(.*?\n\}',scm,re.S).group(0)
 desc=re.search(r'struct qcom_scm_desc desc = \{.*?\n\s*\};',body,re.S).group(0)
 code+='{'+desc
 if method=='init_image':code+='desc.args[1]=0x88000000;'
 call_type='ARM_SMCCC_FAST_CALL' if method=='probe' else 'ARM_SMCCC_STD_CALL'
 code+='unsigned long regs[8]={ARM_SMCCC_CALL_VAL('+call_type+',ARM_SMCCC_SMC_64,desc.owner,SCM_SMC_FNID(desc.svc,desc.cmd)),desc.arginfo,desc.args[0],desc.args[1],desc.args[2],desc.args[3],0,0};'
 code+=f'snprintf(path,sizeof(path),"%s/{stem}.bin",directory);f=fopen(path,"wb");fwrite(regs,1,sizeof(regs),f);fclose(f);'
 if method=='init_image':code+='struct arm_smccc_args args;memcpy(args.args,regs,sizeof(regs));struct arm_smccc_res result;__scm_smc_do_quirk(&args,&result);snprintf(path,sizeof(path),"%s/resume.bin",directory);f=fopen(path,"wb");fwrite(observed[1],1,sizeof(observed[1]),f);fclose(f);'
 code+='}\n'
code+='}\n'
code+='''int main(int argc,char **argv) {
 if(argc!=3)return 2;char path[4096],output[4096];frames(argv[2]);
 for(unsigned which=0;which<2;which++) {
 snprintf(path,sizeof(path),"%s/a630_zap.%s",argv[1],which?"mdt":"elf");size_t n;unsigned char *data=readfile(path,&n);if(!data)return 3;struct firmware fw={.data=data,.size=n};
 size_t metadata_size;void *metadata=qcom_mdt_read_metadata(&fw,&metadata_size,path,NULL);if(IS_ERR(metadata))return 4;
 snprintf(output,sizeof(output),"%s/%s-metadata.bin",argv[2],which?"split":"full");FILE *f=fopen(output,"wb");fwrite(metadata,1,metadata_size,f);fclose(f);free(metadata);
 unsigned char region[8192]={0};phys_addr_t relocation;
 if(__qcom_mdt_load(NULL,&fw,path,13,region,0x8c415000,sizeof(region),&relocation,false))return 5;
 snprintf(output,sizeof(output),"%s/%s-staged.bin",argv[2],which?"split":"full");f=fopen(output,"wb");fwrite(region,1,sizeof(region),f);fclose(f);free(data);
 printf("%s: metadata=%zu, span=%zd relocation=%llx\\n",which?"split":"full",metadata_size,qcom_mdt_get_size(&fw),(unsigned long long)relocation);
 }
 return 0;
}
'''
# Do not ask the source-size routine to inspect a freed firmware buffer.
code=code.replace('fclose(f);free(data);\n printf','fclose(f);\n printf').replace('(unsigned long long)relocation);','(unsigned long long)relocation);free(data);')
(out/'source.c').write_text(code)
subprocess.run(['cc','-std=gnu11','-O2',str(out/'source.c'),'-o',str(out/'source-check')],check=True)
subprocess.run([str(out/'source-check'),str(a.firmware.resolve()),str(out)],check=True)
