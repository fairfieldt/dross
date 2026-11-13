#!/usr/bin/env python3
"""Compare exact OTA ADSP plans with compiled original Linux MDT routines.

No hardware or SMC instructions execute. References use qcom-mdt/UPSTREAM.json;
firmware integrity uses ADSP-FIRMWARE.json. Outputs belong in a task target.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--firmware', type=Path, required=True)
p.add_argument('--r11-loader', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
ref, firmware, out = a.reference.resolve(), a.firmware.resolve(), a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
sha = lambda b: hashlib.sha256(b).hexdigest()
assets = json.loads((HERE.parent / 'ADSP-FIRMWARE.json').read_text())['assets']
for item in assets:
    b = (firmware / item['path']).read_bytes()
    assert len(b) == item['bytes'] and sha(b) == item['sha256'], item['path']
upstream = json.loads((ROOT / 'driver/qcom-mdt/UPSTREAM.json').read_text())
for name in ['drivers/soc/qcom/mdt_loader.c', 'include/linux/soc/qcom/mdt_loader.h']:
    item = next(i for i in upstream if i['path'] == name)
    b = (ref / name).read_bytes()
    assert len(b) == item['bytes'] and sha(b) == item['sha256'], name
pin = next(i for i in json.loads((HERE.parent / 'PROVENANCE.json').read_text())['platform']['files'] if i['path'] == 'drivers/soc/qcom/peripheral-loader.c')
raw = a.r11_loader.read_bytes()
assert len(raw) == pin['bytes'] and sha(raw) == pin['sha256']
r11 = raw.decode()

def function(text, name):
    m = re.search(r'^(?:static\s+)?(?:void(?:\s*\*)?|ssize_t|int|bool)\s*' + name + r'\([^;]*?\n\{', text, re.M | re.S)
    if not m:
        raise ValueError(name)
    end, depth = m.end(), 1
    while depth:
        depth += (text[end] == '{') - (text[end] == '}')
        end += 1
    return text[m.start():end]

mdt = (ref / 'drivers/soc/qcom/mdt_loader.c').read_text()
header = (ref / 'include/linux/soc/qcom/mdt_loader.h').read_text()
code = r'''#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <stddef.h>
#include <stdbool.h>
#include <errno.h>
#include <sys/types.h>
typedef uint64_t phys_addr_t; typedef uint32_t u32;
#define PHYS_ADDR_MAX UINT64_MAX
#define PT_LOAD 1
#define BIT(n) (1u << (n))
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
code += '\n'.join(line for line in header.splitlines() if line.startswith('#define QCOM_MDT_')) + '\n'
for name in ['mdt_phdr_valid', 'mdt_load_split_segment', 'qcom_mdt_get_size', 'qcom_mdt_read_metadata', 'qcom_mdt_bins_are_split', '__qcom_mdt_load']:
    code += function(mdt, name) + '\n'
code += re.search(r'(?m)^#define MAX_LEN\s+\d+', r11)[0] + '\n'
code += r'''
struct qmp_pkt {size_t size;void *data;};
struct pil_desc {bool signal_aop;const char *name;void *mbox;};
static unsigned aop_calls;static const char *output_dir;
static int mbox_send_message(void *mbox,struct qmp_pkt *packet) {
 if(mbox!=(void *)1 || packet->size!=96)return -EINVAL;
 size_t bytes=strnlen(packet->data,packet->size)+1;if(bytes>96)return -EINVAL;
 char path[4096];snprintf(path,sizeof(path),"%s/c-aop-prefix.bin",output_dir);
 FILE *f=fopen(path,"wb");fwrite(packet->data,1,bytes,f);fclose(f);aop_calls++;return 0;
}
'''
code += function(r11, 'pil_notify_aop') + '\n'
code += r'''
int main(int argc,char **argv) {
 if(argc!=3)return 2;char path[4096],output[4096];
 output_dir=argv[2];struct pil_desc desc={.signal_aop=false,.name="adsp",.mbox=(void *)1};
 if(pil_notify_aop(&desc,"on") || aop_calls)return 9;
 desc.signal_aop=true;if(pil_notify_aop(&desc,"on") || aop_calls!=1)return 10;
 snprintf(path,sizeof(path),"%s/adsp.mdt",argv[1]);size_t n;unsigned char *data=readfile(path,&n);if(!data)return 3;
 struct firmware fw={.data=data,.size=n};size_t size;void *metadata=qcom_mdt_read_metadata(&fw,&size,path,NULL);if(IS_ERR(metadata))return 4;
 if(size!=7452 || qcom_mdt_get_size(&fw)!=0x1a00000)return 5;
 snprintf(output,sizeof(output),"%s/c-metadata.bin",argv[2]);FILE *f=fopen(output,"wb");fwrite(metadata,1,size,f);fclose(f);
 size_t bytes=0x1a00000;unsigned char *guarded=malloc(bytes+8192);memset(guarded,0x5a,bytes+8192);unsigned char *region=guarded+4096;memset(region,0,bytes);phys_addr_t relocation;
 if(__qcom_mdt_load(NULL,&fw,path,1,region,0x8c500000,bytes,&relocation,false))return 6;
 if(relocation!=0x8c500000)return 7;
 for(size_t i=0;i<4096;i++)if(guarded[i]!=0x5a || guarded[4096+bytes+i]!=0x5a)return 8;
 snprintf(output,sizeof(output),"%s/c-staged.bin",argv[2]);f=fopen(output,"wb");fwrite(region,1,bytes,f);fclose(f);
 printf("compiled original Linux MDT loader: metadata=%zu span=%zu relocation=%llx guardpages=unchanged\n",size,bytes,(unsigned long long)relocation);
 free(metadata);free(guarded);free(data);return 0;
}
'''
(out / 'adsp-source.c').write_text(code)
subprocess.run(['cc', '-std=gnu11', '-O2', str(out / 'adsp-source.c'), '-o', str(out / 'adsp-source')], check=True)
subprocess.run([str(out / 'adsp-source'), str(firmware), str(out)], check=True)
rust = subprocess.check_output(['cargo', 'run', '--quiet', '--manifest-path', str(ROOT / 'driver/Cargo.toml'), '-p', 'qcom-audio', '--example', 'adsp_plan', '--target-dir', str(out / 'cargo'), '--', str(firmware), str(out)], text=True)
record = json.loads(rust)
for name in ['metadata', 'staged']:
    b = (out / f'rust-{name}.bin').read_bytes()
    assert b == (out / f'c-{name}.bin').read_bytes(), name
    record[name] = {'bytes': len(b), 'sha256': sha(b)}
packet = (out / 'rust-aop.bin').read_bytes()
prefix = (out / 'c-aop-prefix.bin').read_bytes()
assert len(packet) == 96 and packet[:len(prefix)] == prefix and not any(packet[len(prefix):])
record['original_R11_AOP_body_and_size_match'] = True
record['AOP_padding'] = 'Rust zeroes unused bytes; original C leaves unused tail unspecified'
record['original_C_source_sha256'] = sha(code.encode())
record['exact_OEM_assets_checked'] = len(assets)
record['C_guard_pages_unchanged'] = True
record['staged_scope'] = 'host-only zero-initialized comparison buffer; native writes still require separate actual PAS1 quiescence/power/allocator/recovery custody'
(out / 'comparison.json').write_text(json.dumps(record, indent=2) + '\n')
print(json.dumps(record, indent=2))
