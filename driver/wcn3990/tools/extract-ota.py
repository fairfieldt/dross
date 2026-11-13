#!/usr/bin/env python3
"""Extract named full-OTA partitions with payload, metadata, operation and image hash checks.

Schema: AOSP update_engine android-11.0.0_r48/update_metadata.proto.
This reads an existing local ZIP. It neither contacts nor writes a handset.
"""
import argparse,base64,bz2,hashlib,json,lzma,re,struct,zipfile
from pathlib import Path


def fields(data):
    at=0;out={}
    def varint():
        nonlocal at
        value=0
        for shift in range(0,70,7):
            if at>=len(data):raise ValueError('truncated protobuf varint')
            b=data[at];at+=1;value|=(b&127)<<shift
            if not b&128:
                if value>=1<<64:raise ValueError('overflow protobuf varint')
                return value
        raise ValueError('overlong protobuf varint')
    while at<len(data):
        key=varint();number,kind=key>>3,key&7
        if number==0:raise ValueError('protobuf field zero')
        if kind==0:value=varint()
        elif kind in (1,2,5):
            n=varint() if kind==2 else (8 if kind==1 else 4)
            if n>len(data)-at:raise ValueError('truncated protobuf field')
            value=data[at:at+n];at+=n
        else:raise ValueError('unsupported protobuf wire kind')
        out.setdefault(number,[]).append(value)
    return out


def one(message,key,default=None):
    values=message.get(key,[])
    if not values:return default
    if len(values)!=1:raise ValueError(f'duplicate field {key}')
    return values[0]


def digest_file(path):
    h=hashlib.sha256()
    with path.open('rb') as f:
        while b:=f.read(8<<20):h.update(b)
    return h.digest()


def main():
    p=argparse.ArgumentParser(description=__doc__.split('\n')[0])
    p.add_argument('--ota',type=Path,required=True)
    p.add_argument('--out',type=Path,required=True)
    p.add_argument('--partition',action='append',required=True)
    p.add_argument('--manifest',type=Path,required=True,help='new evidence JSON path; refuses overwrite')
    a=p.parse_args()
    if a.manifest.exists():p.error('evidence manifest already exists')
    if any(not re.fullmatch('[a-z0-9_]+',n) for n in a.partition):p.error('invalid partition name')
    a.out.mkdir(parents=True,exist_ok=True)
    records=[]
    with zipfile.ZipFile(a.ota) as z:
        props=dict(line.split('=',1) for line in z.read('payload_properties.txt').decode().splitlines() if '=' in line)
        info=z.getinfo('payload.bin')
        if info.compress_type!=zipfile.ZIP_STORED:raise ValueError('requires stored payload entry for bounded random access')
        h=hashlib.sha256()
        with z.open(info) as f:
            header=f.read(24)
            magic,version,mlen,slen=struct.unpack('>4sQQI',header)
            if magic!=b'CrAU' or version!=2 or mlen>16<<20:raise ValueError('unsupported payload header')
            metadata=header+f.read(mlen)
            if len(metadata)!=24+mlen:raise ValueError('truncated manifest')
            if len(metadata)!=int(props['METADATA_SIZE']) or hashlib.sha256(metadata).digest()!=base64.b64decode(props['METADATA_HASH']):raise ValueError('metadata hash mismatch')
            f.seek(0)
            while b:=f.read(8<<20):h.update(b)
        if info.file_size!=int(props['FILE_SIZE']) or h.digest()!=base64.b64decode(props['FILE_HASH']):raise ValueError('payload hash mismatch')
        # Reading through EOF above also verifies the ZIP entry CRC.
        manifest=fields(metadata[24:]);block=one(manifest,3,4096)
        if block!=4096 or one(manifest,12,0)!=0:raise ValueError('requires full 4096-byte-block OTA')
        partitions={}
        for raw in manifest.get(13,[]):
            part=fields(raw);name=one(part,1).decode('ascii')
            if name in partitions:raise ValueError('duplicate partition')
            partitions[name]=part
        print('partitions: '+', '.join(partitions),flush=True)
        with a.ota.open('rb') as source:
            source.seek(info.header_offset);local=source.read(30)
            if local[:4]!=b'PK\x03\x04':raise ValueError('invalid local ZIP header')
            name_bytes,extra=struct.unpack_from('<HH',local,26)
            entry_start=info.header_offset+30+name_bytes+extra
            data_start=entry_start+len(metadata)+slen
            for name in a.partition:
                part=partitions[name];image_info=fields(one(part,7));size=one(image_info,1);expected=one(image_info,2)
                if not isinstance(size,int) or size<=0 or size>8<<30 or len(expected)!=32:raise ValueError('invalid target partition size/hash')
                target=a.out/(name+'.img')
                if target.exists():
                    if target.stat().st_size!=size or digest_file(target)!=expected:raise ValueError('existing output differs: '+str(target))
                    records.append({'partition':name,'bytes':size,'sha256':expected.hex(),'reused_verified':True});continue
                temporary=target.with_suffix('.img.partial')
                if temporary.exists():raise ValueError('partial output already exists: '+str(temporary))
                ranges=[];opcount=0
                with temporary.open('xb') as dest:
                    dest.truncate(size)
                    for raw in part.get(8,[]):
                        op=fields(raw);kind=one(op,1);offset=one(op,2,0);length=one(op,3,0)
                        if kind not in (0,1,6,8):raise ValueError(f'non-full operation {kind}')
                        extents=[]
                        for ext in op.get(6,[]):
                            ext=fields(ext);at=one(ext,1)*block;n=one(ext,2)*block
                            if n<=0 or at<0 or at+n>size or any(at<old_end and old_start<at+n for old_start,old_end in ranges):raise ValueError('target extent overlap/range')
                            ranges.append((at,at+n));extents.append((at,n))
                        want=sum(n for _,n in extents)
                        if not want:raise ValueError('operation has no destination')
                        if offset+length>info.file_size-len(metadata)-slen:raise ValueError('operation source outside payload')
                        source.seek(data_start+offset);blob=source.read(length)
                        if len(blob)!=length:raise ValueError('truncated operation')
                        blob_hash=one(op,8,b'')
                        if blob_hash and hashlib.sha256(blob).digest()!=blob_hash:raise ValueError('operation hash mismatch')
                        if kind==0:data=blob
                        elif kind in (1,8):
                            decoder=bz2.BZ2Decompressor() if kind==1 else lzma.LZMADecompressor()
                            data=decoder.decompress(blob,max_length=want+1)
                            if not decoder.eof or decoder.unused_data:raise ValueError('compressed operation length/stream')
                        else:
                            if blob:raise ValueError('ZERO operation carries data')
                            data=bytes(want)
                        if len(data)!=want:raise ValueError('operation output length mismatch')
                        cursor=0
                        for at,n in extents:dest.seek(at);dest.write(data[cursor:cursor+n]);cursor+=n
                        opcount+=1
                if digest_file(temporary)!=expected:raise ValueError('partition hash mismatch')
                temporary.replace(target)
                record={'partition':name,'bytes':size,'sha256':expected.hex(),'operations_verified':opcount,'path':str(target)}
                records.append(record);print(json.dumps(record),flush=True)
    record={'ota':str(a.ota),'payload_sha256':h.hexdigest(),'payload_bytes':info.file_size,'metadata_sha256':hashlib.sha256(metadata).hexdigest(),'metadata_bytes':len(metadata),'zip_crc_verified':True,'signature_verification':'not performed; these are integrity checks against the official OTA inputs','partitions':records}
    a.manifest.parent.mkdir(parents=True,exist_ok=True)
    with a.manifest.open('x') as f:json.dump(record,f,indent=2);f.write('\n')


if __name__=='__main__':main()
