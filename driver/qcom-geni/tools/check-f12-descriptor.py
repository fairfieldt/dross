#!/usr/bin/env python3
"""Compile pinned Linux's actual descriptor parser and compare bounded valid Rust corpus."""
import argparse,ctypes,hashlib,json,pathlib,random,subprocess
p=argparse.ArgumentParser();p.add_argument('--reference',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);a=p.parse_args();root=pathlib.Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
s=(a.reference/'linux-rmi_driver.c').read_text();h=(a.reference/'linux-rmi_driver.h').read_text()
assert hashlib.sha256(s.encode()).hexdigest()=="32f71b9a8a756b44676aeb29e39f437e510a91281c3a97773dcde43a9b3e68d0"
assert hashlib.sha256(h.encode()).hexdigest()=="b8dbcc28122724c0f6b52f2f883566604d95d61fbf9db0dc83bd12e6c53b1717"
# Source identity is reported below; actual function text is compiled unchanged.
def extract(s,needle):
 start=s.index(needle);at=s.index('{',start);depth=1;end=at+1
 while depth:depth+=(s[end]=='{')-(s[end]=='}');end+=1
 return s[start:end]
parser=extract(s,'int rmi_read_register_desc(')
structs='\n'.join(extract(h,n)+';'for n in ['struct rmi_register_desc_item {','struct rmi_register_descriptor {'])
c=r'''
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <stdio.h>
typedef uint8_t u8;typedef uint16_t u16;
#define RMI_REG_DESC_PRESENSE_BITS 256
#define RMI_REG_DESC_SUBPACKET_BITS 256
#define BITS_TO_LONGS(n) (((n)+63)/64)
#define DECLARE_BITMAP(name,bits) unsigned long name[4]
#define GFP_KERNEL 0
#define RMI_DEBUG_CORE 0
#define rmi_dbg(...) ((void)0)
#define devm_kcalloc(dev,n,s,f) calloc(n,s)
#define kzalloc(n,f) calloc(1,n)
#define kfree(p) free(p)
void bitmap_set(unsigned long*b,int n,int count){for(int i=n;i<n+count;i++)b[i/64]|=1ul<<(i%64);}
int bitmap_weight(unsigned long*b,int n){int c=0;for(int i=0;i<n;i++)c+=(b[i/64]>>(i%64))&1;return c;}
int find_next_bit(unsigned long*b,int n,int at){while(at<n&&!((b[at/64]>>(at%64))&1))at++;return at;}
int find_first_bit(unsigned long*b,int n){return find_next_bit(b,n,0);}
struct rmi_device {int dev;};static const u8*pres,*body;static int plen,blen;
int rmi_read(struct rmi_device*d,u16 a,u8*b){if(a!=0)return -EINVAL;*b=plen;return 0;}
int rmi_read_block(struct rmi_device*d,u16 a,u8*b,int n){if(a==1&&n==plen)memcpy(b,pres,n);else if(a==2&&n==blen)memcpy(b,body,n);else return -EINVAL;return 0;}
'''+structs+'\n'+parser+r'''
int oracle(const u8*p,int pn,const u8*s,int sn,uint64_t*out){pres=p;body=s;plen=pn;blen=sn;struct rmi_device dev={0};struct rmi_register_descriptor d={0};int e=rmi_read_register_desc(&dev,0,&d);if(e)return e;for(int i=0;i<d.num_registers;i++){struct rmi_register_desc_item*r=&d.registers[i];out[5*i]=r->reg;out[5*i+1]=i;out[5*i+2]=r->reg_size;out[5*i+3]=r->subpacket_map[0];out[5*i+4]=r->subpacket_map[1];}free(d.registers);return d.num_registers;}
'''
(out/'oracle.c').write_text(c);subprocess.run(['cc','-shared','-fPIC','-O2',str(out/'oracle.c'),'-o',str(out/'oracle.dylib')],check=True)
f=ctypes.CDLL(str(out/'oracle.dylib')).oracle;f.argtypes=[ctypes.c_void_p,ctypes.c_int,ctypes.c_void_p,ctypes.c_int,ctypes.c_void_p];f.restype=ctypes.c_int
rng=random.Random(3706);rows=[]
for case in range(256):
 regs=sorted(rng.sample(range(32),rng.randint(1,12)));body=bytearray();expected=[];bitmap=bytearray(4)
 for reg in regs:
  bitmap[reg//8]|=1<<(reg%8);size=rng.choice([1,2,3,4,8,15,80,255,256,512]);body+=bytes([size])if size<=255 else bytes([0,size&255,size>>8]);mask=rng.randrange(1,1<<12);tmp=mask
  while tmp>=128:body.append((tmp&127)|128);tmp>>=7
  body.append(tmp)
 presence=bytes([len(body)])+bitmap
 output=(ctypes.c_uint64*(5*len(regs)))();n=f(ctypes.create_string_buffer(presence),len(presence),ctypes.create_string_buffer(bytes(body)),len(body),output);assert n==len(regs)
 for i in range(n):expected.append(list(output[i*5:i*5+5]))
 rows.append((presence,body,expected))
(out/'Cargo.toml').write_text(f'[package]\nname="f12-source-oracle"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nqcom-geni={{path={json.dumps(str(root/"driver/qcom-geni"))}}}\n');(out/'src').mkdir(exist_ok=True)
rust='#[test] fn actual_linux_rust_valid_descriptor_corpus(){\n'
for presence,body,expected in rows:
 rust+='let p=&'+str(list(presence))+';let s=&'+str(list(body))+';\n'
 for reg,offset,size,lo,hi in expected:
  rust+=f'let i=qcom_geni::rmi4::descriptor_item(p,s,{reg}).unwrap();assert_eq!((i.offset,i.size,i.subpackets),({offset},{size},{lo}u128|({hi}u128<<64)));\n'
rust+='}\n';(out/'src/lib.rs').write_text(rust)
r=subprocess.run(['cargo','test','--offline','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')]);print(json.dumps({'linux_source_sha256':hashlib.sha256(s.encode()).hexdigest(),'actual_function_sha256':hashlib.sha256(parser.encode()).hexdigest(),'valid_descriptors':256,'scope':'actual pinned Linux C parser versus actual Rust parser; malformed cases run separately in Rust'},indent=2));raise SystemExit(r.returncode)
