#!/usr/bin/env python3
"""Run actual init alias/Module-size bodies and inspect packed MDT padding."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--out', type=Path, required=True)
p.add_argument('--config', type=Path, required=True)
p.add_argument('--bundle', type=Path, required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[3]
out = a.out.resolve()
out.mkdir(parents=True, exist_ok=True)

def body(text, prefix):
    start = text.index(prefix)
    end = text.index('{', start)+1
    depth = 1
    while depth:
        depth += (text[end]=='{')-(text[end]=='}')
        end += 1
    return text[start:end]

take = body((root/'dross/user/init/src/main.rs').read_text(), 'fn take_ends(')
module = body((root/'dross/kernel/src/memory.rs').read_text(), 'pub fn module(')
immutable = body((root/'dross/kernel/src/memory.rs').read_text(), 'pub fn is_immutable(')
conf = a.config.read_text()
words = next(s.split()[3:] for s in conf.splitlines() if s.startswith('native-check '))
assert words.count('@module/adsp-mdt=mdt') == 1 and '@mdt=module/adsp-mdt' not in words
source = r'''extern crate alloc;
use alloc::{string::String,vec::Vec,sync::Arc};
type Handle=u32;type Channels=Vec<(String,Vec<Handle>)>;
#[derive(Default)]struct Args{values:Vec<(String,String)>,handles:Vec<(String,Handle)>,argv:Vec<String>}
struct Bootstrap{handles:Vec<(String,Handle)>,values:Vec<(String,String)>}
impl Bootstrap{fn handle(&self,n:&str)->Option<Handle>{self.handles.iter().find(|(s,_)|s==n).map(|(_,h)|*h)}fn value(&self,n:&str)->Option<&str>{self.values.iter().find(|(s,_)|s==n).map(|(_,v)|v.as_str())}}
mod rights{pub const ALL:u64=u64::MAX;}mod sys{pub fn dup(h:u32,_:u64)->Result<u32,()>{Ok(h)}}
fn acpi_vfct(_: &Bootstrap)->Option<(Handle,u64)>{None}fn from_file(_: &Bootstrap,_:&str)->Option<Handle>{None}
const PAGE:u64=4096;
enum Kind{Module(u64),Slice(Arc<Memory>,u64),View(()),Other}
struct Memory{paged:bool,depth:usize,_metadata:Option<()>,_lease:Option<()>,size:u64,kind:Kind,writable:bool,_charge:Option<()>}
'''
source += take+'\nimpl Memory{'+module+'\n'+immutable+'}\n'
source += 'fn main(){let b=Bootstrap{handles:vec![("module/adsp-mdt".into(),42),("resource/qcom-adsp-power".into(),1),("resource/qcom-adsp-prepare".into(),2)],values:vec![]};\n'
source += 'let words:&[&str]=&'+json.dumps(words)+';let mut channels=vec![];let args=take_ends(&b,&mut channels,words);assert_eq!(args.handles.iter().filter(|(n,_)|n=="mdt").count(),1);assert!(args.handles.contains(&("mdt".into(),42)));assert_eq!(args.handles.len(),3);\n'
source += r'''let reversed=take_ends(&b,&mut channels,&["@mdt=module/adsp-mdt"]);assert!(reversed.handles.is_empty());
let absent=Bootstrap{handles:vec![],values:vec![]};assert!(take_ends(&absent,&mut channels,words).handles.is_empty());
for bytes in [1u64,4095,4096,4097,7452,8192]{let m=Memory::module(0xa1000000,bytes);assert_eq!(m.size,bytes.next_multiple_of(4096));assert!(!m.writable);assert!(m.is_immutable());if bytes==7452{assert_eq!(m.size,8192);}}
}
'''
(out/'actual-config.rs').write_text(source)
command = ['rustc','--edition=2024','-Awarnings',str(out/'actual-config.rs'),'-o',str(out/'actual-config')]
subprocess.run(command,check=True)
subprocess.run([str(out/'actual-config')],check=True)
packed = a.bundle.read_bytes()
assert packed[:8] == b'DROSSRV1'
found = []
for i in range(struct.unpack_from('<Q',packed,8)[0]):
    at = 16+i*80
    name = packed[at:at+64].split(b'\0')[0]
    if name == b'adsp-mdt':
        offset, logical = struct.unpack_from('<QQ',packed,at+64)
        assert offset % 4096 == 0 and logical == 7452
        data = packed[offset:offset+logical]
        assert hashlib.sha256(data).hexdigest() == 'cbb454a45ba52683b6b6e6d05276a244e561069c9d6044ea4ccc8c8c1106db0b'
        assert packed[offset+logical:offset+8192] == bytes(740)
        found.append({'offset':offset,'logical_bytes':logical,'Memory_module_bytes':8192,'zero_tail_bytes':740})
assert len(found) == 1
record = {'pass':True,'command':command,'actual_take_ends_sha256':hashlib.sha256(take.encode()).hexdigest(),
          'actual_Module_constructor_sha256':hashlib.sha256(module.encode()).hexdigest(),
          'config':{'path':str(a.config),'bytes':len(conf.encode()),'sha256':hashlib.sha256(conf.encode()).hexdigest()},
          'bundle':{'path':str(a.bundle),'sha256':hashlib.sha256(packed).hexdigest()},
          'actual_packed_module':found,'source_semantics':'@SOURCE=DESTINATION; exactactualtake_ends emitsmdt frommodule/adsp-mdt; reversedandabsent inputs emitnomdt. ActualMemory::module rounds7452to8192 andisreadonly/immutable.',
          'limits':'Handledup/Bootstrap lookup are explicit CPU fixtures. Packed bytes are actual captured bundle; no native handle publication, NC allocation, PAS or device proof.'}
(out/'validation.json').write_text(json.dumps(record,indent=2)+'\n')
print(json.dumps(record,indent=2))
