#!/usr/bin/env python3
"""Compare per-opcode native VM corpus digests against the upstream assembly interpreter."""
import argparse,hashlib,json,re
from pathlib import Path
HERE=Path(__file__).resolve().parent

def read(path):
    raw=path.read_text();text=''.join(re.findall(r'^(?:a64|rv)-init: (.*)$',raw,re.M))
    assert 'ladybird-wasm: numeric corpus passed' in text and 'ladybird-wasm: upstream execution suite passed' in text and 'std-supervisor: exit=0' in text, 'VM did not finish its suites'
    data=re.search(r'wasm-corpus ([0-9a-f]+)',text).group(1)
    assert len(data)%16==0
    return [data[i:i+16] for i in range(0,len(data),16)]
def main():
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--reference',type=Path,required=True);p.add_argument('--portable',type=Path,required=True);p.add_argument('--out',type=Path,required=True);p.add_argument('--upstream',type=Path,default=HERE.parent/'target/upstream');a=p.parse_args()
    source=a.upstream/'Libraries/LibWasm/Interpreter/interpreter.flap';text=source.read_text()
    names=[f'scalar_{i:02x}' for i in range(0x45,0xc5)]
    for name,opcode in re.findall(r'^handler (\w+)\(\) @opcode\(0xfd, ([^)]+)\)',text,re.M):
        if not any(part in name for part in ['Load','Store','Lane','Const','Shuffle','Relaxed']):names.append(name)
    ref=read(a.reference);portable=read(a.portable);assert len(ref)==len(portable)==len(names)
    differences=[{'opcode':name,'reference':x,'portable':y} for name,x,y in zip(names,ref,portable) if x!=y]
    result={'opcodes':len(names),'cases_per_opcode':96,'cases':len(names)*96,'reference':str(a.reference.resolve()),'portable':str(a.portable.resolve()),'upstream_interpreter_sha256':hashlib.sha256(source.read_bytes()).hexdigest(),'differences':differences,'digests':dict(zip(names,portable))}
    a.out.write_text(json.dumps(result,indent=2)+'\n');print(json.dumps({k:v for k,v in result.items() if k!='digests'},indent=2));return bool(differences)
if __name__=='__main__':raise SystemExit(main())
