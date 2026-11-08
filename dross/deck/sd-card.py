#!/usr/bin/env python3
"""Prepare the exact SH64G card layout; writes require a reviewed manifest.

No command selects a generic disk. Provisioning opens only the exact observed
O2/SH64G through an exclusive block FD, never a path from the manifest.
"""
from pathlib import Path
import argparse, fcntl, hashlib, json, os, re, stat, struct, subprocess, time, uuid, zlib
BLOCKS=124735488; SECTOR=512; ESP_START=2048; DATA_START=4196352; DATA_END=124733440
CID='035344534836344780ee729b5e018500'; CSD='400e0032db790001dbd37f800a404000'
FS_UUID='ea51d279-682c-45ac-bc9f-e19915151515'
DISK='f7606b4a-3530-4f5c-a5d6-73ed519c96c7'; ESP='bd10c55e-79cb-4482-acd2-1ff9d69b9c21'; DATA='e5f639d9-f8f0-45f2-bc1d-8012dc8b942a'
def digest(path):
 h=hashlib.sha256()
 with path.open('rb') as f:
  while b:=f.read(8<<20):h.update(b)
 return h.hexdigest()
def tables():
 e=bytearray(16384)
 for i,kind,guid,start,end,name in [(0,'c12a7328-f81f-11d2-ba4b-00a0c93ec93b',ESP,ESP_START,DATA_START,'DROSS ESP'),(1,'0fc63daf-8483-4772-8e79-3d69d8477de4',DATA,DATA_START,DATA_END,'DROSS DATA')]:
  at=i*128;e[at:at+16]=uuid.UUID(kind).bytes_le;e[at+16:at+32]=uuid.UUID(guid).bytes_le
  struct.pack_into('<QQQ',e,at+32,start,end-1,0);text=name.encode('utf-16le');e[at+56:at+56+len(text)]=text
 def header(backup):
  h=bytearray(512);h[:8]=b'EFI PART';struct.pack_into('<IIIIQQQQ',h,8,0x10000,92,0,0,BLOCKS-1 if backup else 1,1 if backup else BLOCKS-1,34,BLOCKS-34)
  h[56:72]=uuid.UUID(DISK).bytes_le;struct.pack_into('<QIII',h,72,BLOCKS-33 if backup else 2,128,128,zlib.crc32(e));struct.pack_into('<I',h,16,zlib.crc32(h[:92]));return h
 m=bytearray(512);m[447:450]=bytes([0,2,0]);m[450]=0xee;m[451:454]=b'\xff'*3;struct.pack_into('<II',m,454,1,BLOCKS-1);m[510:]=b'\x55\xaa'
 return bytes(m+header(False)+e),bytes(e+header(True))
def plan():
 p,b=tables()
 return dict(card=dict(cid=CID,csd=CSD,blocks=BLOCKS,bytes=BLOCKS*512,pci='0000:02:00.0'),disk_guid=DISK,filesystem_uuid=FS_UUID,
  esp=dict(start=ESP_START,blocks=DATA_START-ESP_START,bytes=(DATA_START-ESP_START)*512,guid=ESP),
  data=dict(start=DATA_START,blocks=DATA_END-DATA_START,bytes=(DATA_END-DATA_START)*512,guid=DATA),
  primary=dict(lba=0,bytes=len(p),sha256=hashlib.sha256(p).hexdigest()),backup=dict(lba=BLOCKS-33,bytes=len(b),sha256=hashlib.sha256(b).hexdigest()))
def prepare(args):
 out=args.out.resolve();out.mkdir(exist_ok=False)
 assert re.fullmatch('[0-9a-f]{40}',args.source_sha)
 efi=args.efi.resolve(strict=True);data=args.data_image.resolve(strict=True)
 assert efi.is_file() and 4096<=efi.stat().st_size<1<<30 and data.is_file()
 assert data.stat().st_size%512==0 and 1<<20<=data.stat().st_size<=(DATA_END-DATA_START)*512
 with data.open('rb') as f:f.seek(1024);sb=f.read(1024)
 assert sb[56:58]==b'\x53\xef' and sb[104:120]==uuid.UUID(FS_UUID).bytes,'wrong ext4 fixture UUID'
 p,b=tables();(out/'gpt-primary.bin').write_bytes(p);(out/'gpt-backup.bin').write_bytes(b)
 fat=out/'esp-fat32.img'
 with fat.open('xb') as f:f.truncate((DATA_START-ESP_START)*512)
 subprocess.run(['/usr/sbin/mkfs.vfat','-F','32','-n','DROSS_ESP','-i','53443634',str(fat)],check=True)
 tools=args.mtools.resolve(strict=True)
 for argv in [[tools/'mmd','-i',fat,'::/EFI','::/EFI/BOOT'],[tools/'mcopy','-i',fat,efi,'::/EFI/BOOT/BOOTX64.EFI']]:subprocess.run([str(x) for x in argv],check=True)
 # Keep inputs together; provision validates every byte before opening the card.
 import shutil
 shutil.copyfile(data,out/'data-ext4.img')
 meta=dict(source=args.source_sha,layout=plan(),efi=dict(bytes=efi.stat().st_size,sha256=digest(efi)),files={})
 for name,lba in [('esp-fat32.img',ESP_START),('data-ext4.img',DATA_START),('gpt-backup.bin',BLOCKS-33),('gpt-primary.bin',0)]:
  f=out/name;meta['files'][name]=dict(lba=lba,bytes=f.stat().st_size,sha256=digest(f))
 (out/'manifest.json').write_text(json.dumps(meta,indent=2)+'\n');print(json.dumps(meta,indent=2))
def identity():
 assert 'ID=steamos' in Path('/etc/os-release').read_text() or 'ID="steamos"' in Path('/etc/os-release').read_text()
 pci=Path('/sys/bus/pci/devices/0000:02:00.0')
 for name,value in [('vendor','0x1217'),('device','0x8621'),('revision','0x01'),('subsystem_vendor','0x1e44'),('subsystem_device','0x1776')]:assert (pci/name).read_text().strip()==value
 cards=[p for p in Path('/sys/bus/mmc/devices').glob('mmc*:*') if pci.name in p.resolve().parts]
 assert len(cards)==1;card=cards[0]
 assert (card/'cid').read_text().strip()==CID and (card/'csd').read_text().strip()==CSD
 blocks=[p for p in Path('/sys/class/block').glob('mmcblk*') if re.fullmatch(r'mmcblk\d+',p.name) and card.resolve() in p.resolve().parents]
 assert len(blocks)==1;block=blocks[0];assert int((block/'size').read_text())==BLOCKS
 descendants=[p for p in Path('/sys/class/block').glob(block.name+'*')];numbers={(p/'dev').read_text().strip() for p in descendants}
 assert not any(line.split()[2] in numbers for line in Path('/proc/self/mountinfo').read_text().splitlines()),'owned card mounted'
 assert all(not list((p/'holders').iterdir()) for p in descendants)
 return block,(block/'dev').read_text().strip()
def provision(args):
 root=args.manifest.resolve(strict=True).parent;encoded=args.manifest.read_bytes()
 assert hashlib.sha256(encoded).hexdigest()==args.run_reviewed
 meta=json.loads(encoded);assert meta['layout']==plan();assert re.fullmatch('[0-9a-f]{40}',meta['source'])
 expected={'esp-fat32.img':(ESP_START,(DATA_START-ESP_START)*512),'data-ext4.img':(DATA_START,None),'gpt-backup.bin':(BLOCKS-33,16896),'gpt-primary.bin':(0,17408)}
 assert set(meta['files'])==set(expected)
 opened=[];fd=None;began=time.monotonic()
 try:
  for name,(lba,size) in expected.items():
   m=meta['files'][name];path=root/name;assert not path.is_symlink() and path.is_file() and m['lba']==lba
   assert m['bytes']==path.stat().st_size and m['bytes']%512==0 and (size is None or size==m['bytes'])
   assert lba*512+m['bytes']<=(DATA_END*512 if name=='data-ext4.img' else BLOCKS*512)
   assert name!='data-ext4.img' or 1<<20<=m['bytes']<=(DATA_END-DATA_START)*512
   assert digest(path)==m['sha256'];h=os.open(path,os.O_RDONLY|os.O_CLOEXEC|os.O_NOFOLLOW);assert stat.S_ISREG(os.fstat(h).st_mode);opened.append((name,h,m))
  with (root/'data-ext4.img').open('rb') as f:f.seek(1024);sb=f.read(1024)
  assert sb[56:58]==b'\x53\xef' and sb[104:120]==uuid.UUID(FS_UUID).bytes
  # Verify GPT bytes independently of manifest before any device open.
  assert (root/'gpt-primary.bin').read_bytes()==tables()[0] and (root/'gpt-backup.bin').read_bytes()==tables()[1]
  block,number=identity();fd=os.open('/dev/'+block.name,os.O_RDWR|os.O_EXCL|os.O_CLOEXEC|os.O_NOFOLLOW|os.O_SYNC)
  st=os.fstat(fd);assert stat.S_ISBLK(st.st_mode) and f'{os.major(st.st_rdev)}:{os.minor(st.st_rdev)}'==number
  assert struct.unpack('Q',fcntl.ioctl(fd,0x80081272,bytes(8)))[0]==BLOCKS*512
  assert struct.unpack('I',fcntl.ioctl(fd,0x1268,bytes(4)))[0]==512
  for name,h,m in opened:
   at=0
   while at<m['bytes']:
    assert time.monotonic()-began<240,'provision deadline; retain lease on failure'
    current,n=identity();assert current==block and n==number
    data=os.pread(h,min(8<<20,m['bytes']-at),at);assert data
    written=os.pwrite(fd,data,m['lba']*512+at);assert written==len(data);at+=written
   os.fsync(fd)
   actual=hashlib.sha256();at=0
   while at<m['bytes']:
    assert time.monotonic()-began<300,'readback deadline; retain lease on failure'
    current,n=identity();assert current==block and n==number
    data=os.pread(fd,min(8<<20,m['bytes']-at),m['lba']*512+at);assert data;actual.update(data);at+=len(data)
   assert actual.hexdigest()==m['sha256'];print(json.dumps(dict(written_verified=name,bytes=at,sha256=actual.hexdigest())),flush=True)
  os.fsync(fd);fcntl.ioctl(fd,0x1261);identity()
  # No BLKRRPART: do not provoke automount while preparing the native boot.
  print(json.dumps(dict(provisioned=True,cid=CID,manifest_sha256=args.run_reviewed,seconds=time.monotonic()-began,card_closed_after_return=True)))
 finally:
  if fd is not None:os.close(fd)
  for _,h,_ in opened:os.close(h)
def main():
 p=argparse.ArgumentParser(description=__doc__);sub=p.add_subparsers(dest='command',required=True)
 sub.add_parser('plan');a=sub.add_parser('prepare');a.add_argument('--out',type=Path,required=True);a.add_argument('--source-sha',required=True);a.add_argument('--efi',type=Path,required=True);a.add_argument('--data-image',type=Path,required=True);a.add_argument('--mtools',type=Path,required=True)
 a=sub.add_parser('provision');a.add_argument('--manifest',type=Path,required=True);a.add_argument('--run-reviewed',required=True)
 args=p.parse_args()
 if args.command=='plan':print(json.dumps(plan(),indent=2))
 elif args.command=='prepare':prepare(args)
 else:provision(args)
if __name__=='__main__':main()
