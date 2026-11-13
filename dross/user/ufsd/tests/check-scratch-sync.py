#!/usr/bin/env python3
"""Compile pinned sg3_utils SYNCHRONIZE CACHE10 construction versus actual Rust."""
import argparse,pathlib,json,hashlib,re,ctypes,subprocess
p=argparse.ArgumentParser();p.add_argument('--reference',type=pathlib.Path,required=True);p.add_argument('--out',type=pathlib.Path,required=True);p.add_argument('--pin',type=pathlib.Path,required=True);p.add_argument('--record',type=pathlib.Path,required=True);a=p.parse_args();root=pathlib.Path(__file__).resolve().parents[4];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
pin=json.loads(a.pin.read_text());s=a.reference.read_text();assert hashlib.sha256(a.reference.read_bytes()).hexdigest()==pin['sha256']
body=s[s.index('sg_ll_sync_cache_10('):];begin=body.index('    if (sync_nv)');end=body.index('    if (verbose)');code=body[begin:end]
c='''#include <stdint.h>
#include <string.h>
#define GRPNUM_MASK 31
#define pr2ws(...) ((void)0)
void sg_put_unaligned_be32(uint32_t v,uint8_t*p){for(int i=3;i>=0;i--){p[i]=v;v>>=8;}}
void sg_put_unaligned_be16(uint16_t v,uint8_t*p){p[0]=v>>8;p[1]=v;}
int oracle(uint8_t*out){int sync_nv=0,immed=0,group=0;unsigned lba=1550144,count=2048;uint8_t sc_cdb[10]={0x35};
'''+code+'''memcpy(out,sc_cdb,10);return 0;}'''
(out/'oracle.c').write_text(c);subprocess.run(['cc','-shared','-fPIC',str(out/'oracle.c'),'-o',str(out/'oracle.dylib')],check=True)
lib=ctypes.CDLL(str(out/'oracle.dylib'));buf=(ctypes.c_ubyte*16)();assert lib.oracle(buf)==0
actual=(root/'dross/user/ufsd/src/scratch.rs').read_text();start=actual.index('fn range_sync()');at=actual.index('{',start);depth=1;end=at+1
while depth:depth+=(actual[end]=='{')-(actual[end]=='}');end+=1
rust=actual[start:end]
test='type Cdb=[u8;16];const FIRST:u64=1550144;const BLOCKS:u64=2048;mod scsi{pub const SYNCHRONIZE_CACHE_10:u8=0x35;}\n'+rust+'\n#[test]fn actual_sg_constructor_matches(){assert_eq!(range_sync(),'+str(list(buf))+');}'
(out/'test.rs').write_text(test);subprocess.run(['rustc','--test',str(out/'test.rs'),'-o',str(out/'test')],check=True);subprocess.run([str(out/'test')],check=True)
record={'pass':True,'source_pin':pin,'actual_rust_source_sha256':hashlib.sha256(actual.encode()).hexdigest(),'compiled_primary_C_constructor_sha256':hashlib.sha256(code.encode()).hexdigest(),'cdb':bytes(buf).hex(),'semantics':'FixedLBA1550144/count2048; IMMED0/SYNC_NV0/group0/control0. Actual primary source compiles; no device durability support inferred.'};a.record.write_text(json.dumps(record,indent=2)+'\n');print(json.dumps(record,indent=2))
