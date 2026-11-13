#!/usr/bin/env python3
"""Compare the actual typed physical transcript with the pure fixed policy.

No raw GPT entry fixture is synthesized. No media or calibration bytes are read.
"""
import argparse,hashlib,json,re,subprocess,zlib
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--observations',type=Path,required=True);p.add_argument('--lun-alias',type=Path,required=True);p.add_argument('--storage-inventory',type=Path,required=True);p.add_argument('--rmtfs-source',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
root=Path(__file__).resolve().parents[3];out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
f=json.loads((root/'driver/qcom-rmtfs/fixtures/nv_lun5_metadata.json').read_text());b=a.observations.read_bytes();assert hashlib.sha256(b).hexdigest()==f['source']['sha256'];o=json.loads(b)
for k,v in f.items():
 if k!='source':assert o[k]==v,k
for owner,raw,crc in [(o,'disk_guid_raw_hex','disk_guid_crc32')]+[(p,r,c)for p in o['partitions']for r,c in [('type_guid_raw_hex','type_guid_crc32'),('unique_guid_raw_hex','unique_guid_crc32')]]:
 assert zlib.crc32(bytes.fromhex(owner[raw]))==int(owner[crc],16)
for part in o['partitions']:assert part['bytes']==(part['last_lba']-part['first_lba']+1)*o['block_bytes']
alias=json.loads(a.lun_alias.read_text());prefix='/sys/devices/platform/soc/1d84000.ufshc/host0/target0:0:0/0:0:0:5';assert alias['stdout'].splitlines()==[prefix]+[prefix+f'/block/sdf/sdf{n}'for n in range(2,6)]
source=a.rmtfs_source.read_bytes();pin=next(x for x in json.loads((root/'driver/qcom-rmtfs/SOURCE.json').read_text())if x['path']=='rmtfs/storage.c');assert len(source)==pin['bytes']and hashlib.sha256(source).hexdigest()==pin['sha256']
inventory=a.storage_inventory.read_text()
for path,name,n in [('modem_fs1','modemst1',2),('modem_fs2','modemst2',3),('modem_fsg','fsg',4),('modem_fsc','fsc',5)]:
 assert f'{{ "/boot/{path}", "{path}", "{name}" }}'in source.decode()
 assert re.search(r'\b'+name+rf' -> /dev/block/sdf{n}\s*$',inventory,re.M)
def arr(h):return '['+','.join(str(x)for x in bytes.fromhex(h))+']'
s='#[cfg(test)]mod capture{use qcom_rmtfs::metadata::*;use qcom_rmtfs::wire::Path;\n#[test]fn actual_captured_typed_metadata_and_aliases(){let parts=[\n'
for x in o['partitions']:s+=f'Partition{{name:{json.dumps(x["name"])},first:{x["first_lba"]},last:{x["last_lba"]},attributes:0x{x["attributes_hex"]},kind:{arr(x["type_guid_raw_hex"])},unique:{arr(x["unique_guid_raw_hex"])}}},\n'
s+=f'];let m=Metadata{{lun:5,block_bytes:{o["block_bytes"]},blocks:{o["blocks"]},entry_count:{o["entry_count"]},entry_array_crc32:0x{o["entry_array_crc32"]},usable_first:{o["usable_first_lba"]},usable_last:{o["usable_last_lba"]},disk:{arr(o["disk_guid_raw_hex"])},partitions:&parts}};let v=validate(&m).unwrap();\n'
for path,name in [('Fs1','modemst1'),('Fs2','modemst2'),('Fsg','fsg'),('Fsc','fsc')]:
 x=next(p for p in o['partitions']if p['name']==name);s+=f'assert_eq!(v.partition(Path::{path}),"{name}");assert_eq!(v.span(Path::{path}),Span{{lun:5,first:{x["first_lba"]},blocks:{x["last_lba"]-x["first_lba"]+1},bytes:{x["bytes"]}}});\n'
s+='}}\n';(out/'lib.rs').write_text(s);(out/'Cargo.toml').write_text('[package]\nname="rmtfs-metadata-check"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\nqcom-rmtfs={path='+json.dumps(str(root/'driver/qcom-rmtfs'))+'}\n[lib]\npath="lib.rs"\n')
subprocess.run(['cargo','test','--manifest-path',str(out/'Cargo.toml'),'--target-dir',str(out/'cargo')],check=True)
print('PASS: typed metadata, all11 raw GUID CRCs, four daemon aliases, Android partition links and actual LUN5 links; no raw GPT reconstruction or NV read')
print(json.dumps({'inputs':[{'path':str(p),'sha256':hashlib.sha256(p.read_bytes()).hexdigest()}for p in [a.observations,a.lun_alias,a.storage_inventory,a.rmtfs_source]]},indent=2))
