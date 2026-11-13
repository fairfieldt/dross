#!/usr/bin/env python3
"""Compare exact OEM bounded Rust staging with compiled original R11 LOAD.

Only CPU arrays and file inputs execute. Neither side maps the phone, writes
SMEM, invokes SCM, authenticates firmware, or manufactures an Initialized owner.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference', type=Path, required=True)
p.add_argument('--firmware', type=Path, required=True)
p.add_argument('--out', type=Path, required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)
sha = lambda b: hashlib.sha256(b).hexdigest()
pin = next(v for v in json.loads((root/'driver/qcom-audio/ADSP-SHUTDOWN.json').read_text())['source'] if v['path']=='r11/peripheral-loader.c')
loader = (a.reference/pin['path']).read_bytes()
assert len(loader)==pin['bytes'] and sha(loader)==pin['sha256']
loader = loader.decode()
assets = json.loads((root/'driver/qcom-audio/ADSP-FIRMWARE.json').read_text())['assets']
for item in assets:
    data = (a.firmware/item['path']).read_bytes()
    assert len(data)==item['bytes'] and sha(data)==item['sha256']

def function(text, name):
    m = re.search(r'^static\s+int\s+'+name+r'\([^;]*?\n\{',text,re.M|re.S)
    assert m,name
    end,depth = m.end(),1
    while depth:
        depth += (text[end]=='{')-(text[end]=='}')
        end += 1
    return text[m.start():end]

functions = {n:function(loader,n) for n in ['segment_is_loadable','pil_load_seg']}
code = r'''#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
typedef uint64_t phys_addr_t;typedef uint8_t u8;
#define __iomem
#define ARRAY_SIZE(v) (sizeof(v)/sizeof((v)[0]))
#define PT_LOAD 1
#define SZ_1M 1048576
#define min_t(t,a,b) ((t)(a)<(t)(b)?(t)(a):(t)(b))
#define pil_err(...) ((void)0)
#define pil_memset_io(p,c,n) memset(p,c,n)
struct elf32_phdr{uint32_t p_type,p_offset,p_vaddr,p_paddr,p_filesz,p_memsz,p_flags,p_align;};
struct pil_priv{void*region;phys_addr_t region_start;};struct pil_desc;
struct ops{int(*verify_blob)(struct pil_desc*,phys_addr_t,size_t);};
struct pil_desc{unsigned long attrs;struct pil_priv*priv;void*dev;void*map_data;const char*fw_name;struct ops*ops;void*(*map_fw_mem)(phys_addr_t,size_t,void*);void(*unmap_fw_mem)(void*,size_t,void*);};
struct pil_seg{phys_addr_t paddr;size_t filesz,sz;int num;};
struct pil_map_fw_info{void*region;unsigned long attrs;phys_addr_t base_addr;void*dev;};
struct firmware{size_t size;};
static unsigned char*guarded,*image;static const char*directory;
static void*map(phys_addr_t pa,size_t bytes,void*ctx){(void)ctx;if(pa<0x8c500000 || pa+bytes>0x8df00000 || pa+bytes<pa)abort();return image+(pa-0x8c500000);}
static void unmap(void*p,size_t n,void*c){(void)p;(void)n;(void)c;}
static int request_firmware_into_buf(const struct firmware**fw,const char*name,void*dev,void*target,size_t bytes){
 (void)dev;char path[4096];snprintf(path,sizeof(path),"%s/%s",directory,name);FILE*f=fopen(path,"rb");if(!f)return -ENOENT;
 fseek(f,0,SEEK_END);size_t size=ftell(f);rewind(f);if(size>bytes){fclose(f);return -EINVAL;}
 if(fread(target,1,size,f)!=size)abort();fclose(f);struct firmware*entry=malloc(sizeof(*entry));entry->size=size;*fw=entry;return 0;}
static void release_firmware(const struct firmware*fw){free((void*)fw);}
'''
for name in ['segment_is_hash','IOMAP_SIZE']:
    code += re.search(r'^#define\s+'+name+r'(?:\([^)]*\))?[^\n]*',loader,re.M)[0]+'\n'
code += functions['segment_is_loadable']+'\n'+functions['pil_load_seg']+'\n'
code += r'''
int main(int argc,char**argv){
 if(argc!=3)return 2;directory=argv[1];char path[4096];snprintf(path,sizeof(path),"%s/adsp.mdt",directory);FILE*f=fopen(path,"rb");if(!f)return 3;
 unsigned char metadata[7452];if(fread(metadata,1,sizeof(metadata),f)!=sizeof(metadata))return 4;fclose(f);
 uint16_t count;uint32_t offset;memcpy(&count,metadata+44,2);memcpy(&offset,metadata+28,4);if(count!=15 || offset!=52)return 5;
 guarded=malloc(0x1a00000+8192);memset(guarded,0xa5,0x1a00000+8192);image=guarded+4096;
 struct pil_priv priv={image,0x8c500000};struct ops ops={0};struct pil_desc desc={.priv=&priv,.fw_name="adsp",.ops=&ops,.map_fw_mem=map,.unmap_fw_mem=unmap};
 size_t written=0;unsigned loads=0,files=0;
 for(unsigned n=0;n<count;n++){struct elf32_phdr ph;memcpy(&ph,metadata+offset+n*sizeof(ph),sizeof(ph));if(!segment_is_loadable(&ph))continue;
  if(ph.p_filesz>ph.p_memsz || ph.p_paddr<0x8c500000 || (uint64_t)ph.p_paddr+ph.p_memsz>0x8df00000)return 6;
  struct pil_seg segment={ph.p_paddr,ph.p_filesz,ph.p_memsz,(int)n};if(pil_load_seg(&desc,&segment))return 7;written+=ph.p_memsz;loads++;if(ph.p_filesz)files++;
 }
 if(loads!=13 || files!=12 || written!=27159252)return 8;
 for(size_t n=0;n<4096;n++)if(guarded[n]!=0xa5 || guarded[4096+0x1a00000+n]!=0xa5)return 9;
 snprintf(path,sizeof(path),"%s/c-staged.bin",argv[2]);f=fopen(path,"wb");fwrite(image,1,0x1a00000,f);fclose(f);free(guarded);
 printf("original R11 pil_load_seg:13LOADs/12files/%zu bytes; guard pages unchanged\n",written);return 0;
}
'''
(out/'original-load.c').write_text(code)
cc = ['cc','-std=gnu11','-O2','-Wall','-Wextra','-Werror',str(out/'original-load.c'),'-o',str(out/'original-load')]
subprocess.run(cc,check=True)
subprocess.run([str(out/'original-load'),str(a.firmware.resolve()),str(out)],check=True)
src = out/'src'
src.mkdir(exist_ok=True)
files = [root/'driver/qcom-audio/src'/n for n in ['adsp.rs','adsp_load.rs','adsp_load_bundle.rs']]+[root/'driver/qcom-audio/examples/adsp_load.rs']
before = {str(f.relative_to(root)):sha(f.read_bytes()) for f in files}
rust = 'extern crate alloc;extern crate self as qcom_audio;\n'
rust += '#[path='+json.dumps(str(files[0]))+']pub mod adsp;\n'
rust += '#[path='+json.dumps(str(files[1]))+']pub mod adsp_load;\n'
rust += files[-1].read_text().replace('//!','//')
(src/'main.rs').write_text(rust)
(out/'Cargo.toml').write_text('[package]\nname="adsp-load-original-oracle"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nsha2={version="0.10",default-features=false}\nqcom-mdt={path='+json.dumps(str(root/'driver/qcom-mdt'))+'}\n')
command = ['cargo','run','--offline','--release','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo'),'--',str(a.firmware.resolve()),str(out)]
stdout = subprocess.check_output(command,text=True)
record = json.loads(stdout.splitlines()[-1])
c = (out/'c-staged.bin').read_bytes()
assert c == (out/'rust-staged.bin').read_bytes()
assert all(sha((root/n).read_bytes())==h for n,h in before.items())
record.update(source=pin,actual_original_functions_sha256={n:sha(v.encode()) for n,v in functions.items()},
              source_sha256=before,compiler_command=cc,rust_command=command,
              staged_sha256=sha(c),staged_bytes=len(c),bundle_sha256=sha((out/'adsp-loads.bin').read_bytes()),
              bundle_bytes=(out/'adsp-loads.bin').stat().st_size,
              scope=__doc__,limits='Original individual LOAD/filter functions and actual Rust staging run on CPU arrays. Original full PIL allocation/reset/VMID/hardware code is not executed. Poison-preserved gaps and guards are source correctness, not physical NC/ownership or authenticated firmware proof.')
(out/'comparison.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps(record,indent=2))
