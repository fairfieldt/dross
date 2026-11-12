#!/usr/bin/env python3
"""Strict analysis-only observation framing; never create or repair a receipt."""
import argparse
import hashlib
import json
from pathlib import Path
import re

MARKER = b'URGENT_LOW_WINDOW_OBSERVED'
DEC = rb'(?:0|[1-9][0-9]{0,19})'
HEX = rb'0x(?:0|[1-9a-f][0-9a-f]{0,15})'
KMSG = re.compile(rb'6,('+DEC+rb'),('+DEC+rb'),-;(.*)')
RECEIPT = re.compile(MARKER+rb' epoch=('+DEC+rb') due=('+DEC+rb') pc=('+HEX+rb') pstate=('+HEX+rb') irq=('+DEC+rb') action=('+DEC+rb') readback=('+DEC+rb') frozen=('+DEC+rb') copies=('+DEC+rb')')
FIELDS = ('epoch','due','pc','pstate','irq','action','readback','frozen','copies')
MAX_INPUT = (1 << 20) + 16384
U64_MAX = (1 << 64) - 1

def sha(data): return hashlib.sha256(data).hexdigest()

def decode(data, kind='auto'):
    if isinstance(data,str):data=data.encode('utf-8')
    if not isinstance(data,bytes) or len(data)>MAX_INPUT:raise ValueError('Invalid or oversized observation input')
    data.decode('utf-8',errors='strict')
    if data and not data.endswith(b'\n'):raise ValueError('Incomplete observation line')
    lines=data.split(b'\n')
    if lines[-1]==b'':lines.pop()
    complete=data.endswith(b'\n')
    if kind=='auto':
        kind='kmsg'if any(KMSG.fullmatch(s) or re.match(rb'^[0-9]+,[^;]*;',s)for s in lines)else'raw'
    if kind not in ('raw','kmsg'):raise ValueError('Unknown observation format')
    records=[];last=None
    for number,line in enumerate(lines,1):
        terminated=number<len(lines)or complete
        header=None
        if kind=='kmsg':
            match=KMSG.fullmatch(line)
            if not terminated or match is None:raise ValueError('Malformed/incomplete kmsg record')
            seq,usec=map(int,match.group(1,2))
            if seq>U64_MAX or usec>U64_MAX:raise ValueError('Kmsg header exceeds u64')
            if last is not None and seq!=last+1:raise ValueError('Kmsg sequence duplicate, gap or reorder')
            last=seq;body=match[3]
            if b'\r'in body or b'\0'in body:raise ValueError('Noncanonical kmsg body')
            header={'level':6,'seq':seq,'usec':usec,'flags':'-'}
        else:
            body=line[:-1]if terminated and line.endswith(b'\r')else line
            if re.match(rb'^[0-9]+,[^;]*;',body):raise ValueError('Framed record in raw input')
        records.append(dict(line=number,body=body,complete=terminated,header=header,source_line_sha256=sha(line+(b'\n'if terminated else b''))))
    return kind,records

def receipt(records,required=True):
    found=[]
    for record in records:
        body=record['body']
        if MARKER not in body:continue
        match=RECEIPT.fullmatch(body)
        if not record['complete']or match is None:raise ValueError('Malformed, embedded or program-prefixed urgent marker')
        values={name:int(value,16 if value.startswith(b'0x')else 10)for name,value in zip(FIELDS,match.groups())}
        if any(value>U64_MAX for value in values.values()):raise ValueError('Receipt value exceeds u64')
        found.append((record,values))
    if len(found)>1 or required and len(found)!=1:raise ValueError('Expected one complete unique urgent receipt')
    return found[0]if found else None

def normalize(data,kind):
    # An explicit format is required for transformations. Auto is classification only.
    if kind not in ('raw','kmsg'):raise ValueError('Normalization requires an explicit input format')
    actual,records=decode(data,kind);receipt(records,required=False)
    if any(not r['complete']for r in records):raise ValueError('Cannot normalize incomplete input')
    output=b''.join(r['body']+b'\n'for r in records)
    transformations=[dict(line=r['line'],removed_header=r['header'],source_line_sha256=r['source_line_sha256'],body_sha256=sha(r['body']),CRLF_to_LF=actual=='raw'and r['source_line_sha256']!=sha(r['body']+b'\n'))for r in records]
    return output,dict(input_sha256=sha(data),output_sha256=sha(output),input_bytes=len(data),output_bytes=len(output),format=actual,records=len(records),transformations=transformations,operation='Strip only validated kmsg headers, or raw CRLF terminators; preserve every complete body/order and LF; no dedup/filter/field rewriting/receipt synthesis')

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--input',type=Path,required=True);p.add_argument('--output',type=Path,required=True)
    p.add_argument('--provenance',type=Path,required=True);p.add_argument('--format',choices=['raw','kmsg'],required=True)
    a=p.parse_args()
    if a.output.resolve()==a.input.resolve()or a.provenance.resolve()in(a.input.resolve(),a.output.resolve()):p.error('Use distinct preserved input/output/provenance paths')
    if a.output.exists()or a.provenance.exists():p.error('Analysis output/provenance must be new')
    try:output,record=normalize(a.input.read_bytes(),a.format)
    except (ValueError,UnicodeError)as error:p.error(str(error))
    record.update(input=str(a.input.resolve()),output=str(a.output.resolve()),adapter_sha256=sha(Path(__file__).read_bytes()))
    with a.output.open('xb')as f:f.write(output)
    with a.provenance.open('x')as f:json.dump(record,f,indent=2);f.write('\n')
if __name__=='__main__':main()
