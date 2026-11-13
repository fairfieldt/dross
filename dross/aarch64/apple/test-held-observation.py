#!/usr/bin/env python3
"""Pure CPU gates and receipt parsing; synthetic input hashes are test-only."""
import copy,hashlib,importlib.util,json,struct,tempfile
from pathlib import Path
import held_observation as q
spec=importlib.util.spec_from_file_location('pack',q.ROOT/'rv64/pack.py');pack=importlib.util.module_from_spec(spec);spec.loader.exec_module(pack)
def main():
 checks=[]
 def good(name,fn):fn();checks.append(name)
 def bad(name,fn):
  try:fn()
  except (ValueError,KeyError,OSError):checks.append(name)
  else:raise AssertionError('accepted '+name)
 work=q.ROOT.parent/'target';work.mkdir(exist_ok=True)
 original=dict(q.DATA)
 with tempfile.TemporaryDirectory(prefix='held-observation-controls-',dir=work)as directory:
  out=Path(directory);image=out/'Image';bundle=out/'bundle';receipt=out/'receipt.json'
  header=bytearray(64);header[56:60]=b'ARM\x64';struct.pack_into('<Q',header,24,10);image.write_bytes(header+q.NORMAL)
  elf=bytearray(64);elf[:6]=b'\x7fELF\x02\x01';struct.pack_into('<HH',elf,16,2,183)
  parts={n:bytes(elf)for n in q.ELFS};parts.update({'init.conf':q.CONF.encode(),'boot-epoch':b'123456'})
  for name in q.DATA:parts[name]=('CPU-only synthetic '+name).encode()
  q.DATA={n:hashlib.sha256(parts[n]).hexdigest()for n in original}
  bundle.write_bytes(pack.encode(parts.items()))
  value={'purpose':q.PURPOSE,'cohort':'agx-observed-held','kernel_features':[],'actuator':'absent','runtime_seconds':0,'external_watchdog_seconds':60,'startup_allowance_seconds':5,'request_deadline_ns':2_000_000_000,'cpu_fixture':False,'source_projection_verified':True,'known_process_inventory':list(q.KNOWN),'global_process_census':False,'capture_transport':'existing-kmsg-gzip-v1','source_commit':'a'*40,'image_sha256':q.sha(image),'bundle_sha256':q.sha(bundle),'configuration_sha256':hashlib.sha256(q.CONF.encode()).hexdigest(),'modules':{n:hashlib.sha256(b).hexdigest()for n,b in parts.items()},'loader_sources':{n:q.sha(q.ROOT/n)for n in q.LOADERS}}
  def check(v=value):receipt.write_text(json.dumps(v));q.admit(image,bundle,receipt,0)
  good('exact held observation opt-in',check)
  bad('generic loader',lambda:q.admit(image,bundle))
  bad('runtime feeder',lambda:q.admit(image,bundle,receipt,1))
  for name,entry in [('actuator','sole-smc-after-matching-seal'),('cohort','agx-reset-after-seal'),('kernel_features',['apple-restart-qualification']),('known_process_inventory',[]),('global_process_census',True),('cpu_fixture',True),('source_projection_verified',False),('loader_sources',{}),('image_sha256','0'*64),('bundle_sha256','0'*64)]:
   v=copy.deepcopy(value);v[name]=entry;bad('reject '+name,lambda v=v:check(v))
  for name,change in [('extra owner',{'renderer':bytes(elf)}),('restart route',{'init.conf':q.CONF.replace('@ctl=terminal-control','@ctl=terminal-control @state=sealed-smc-restart').encode()}),('other config',{'init.conf':b'other'}),('swapped data',{'rootfs.tar':b'other'}),('bad elf',{'powerd':b'bad'})]:
   changed={**parts,**change};bundle.write_bytes(pack.encode(changed.items(),check_capacity=name!='restart route'));v=copy.deepcopy(value);v.update(bundle_sha256=q.sha(bundle),modules={n:hashlib.sha256(b).hexdigest()for n,b in changed.items()});bad(name,lambda v=v:check(v))
  bundle.write_bytes(pack.encode(parts.items()))
  for marker in q.FORBIDDEN:
   image.write_bytes(header+marker);v=copy.deepcopy(value);v['image_sha256']=q.sha(image);bad('qualification Image',lambda v=v:check(v))
  image.write_bytes(header+q.NORMAL)
  other=out/'ordinary';other.write_bytes(pack.encode([('init.conf',b'native init\n')]))
  good('ordinary graph unchanged',lambda:q.admit(image,other))
 q.DATA=original
 lines=[b'production-init: observed-held: commit epoch=1 records=14 live=12; custody retained before AGX IPC',b'production-init: observed-held: validated AGX acknowledgement epoch=1 status=CustodySealed; no stop proof',b'power-terminalcheck: terminal client: Ok(Reply { epoch: 1, status: ResetHeld }); all custody retained']
 capture={'passed':True,'decoded':{'integrity_passed':True}}
 assert q.receipts(b'\n'.join(lines),capture)['passed'];checks.append('matching ordered custody receipts')
 native=b'\n'.join((b'6,'+str(i).encode()+b',7934194,-;'+line.replace(b'production-init:',b'init:'))for i,line in enumerate(lines))
 assert q.receipts(native,capture)['passed'];checks.append('actual native init name and dev-kmsg frames')
 for name,plain,transport in [('missing seal',b'\n'.join([lines[0],lines[2]]),capture),('wrong epoch',b'\n'.join(lines).replace(b'epoch=1 status',b'epoch=2 status'),capture),('duplicate',b'\n'.join(lines+lines),capture),('reordered',b'\n'.join(lines[::-1]),capture),('partial',b'\n'.join(lines),{'passed':False}),('invalid gzip',b'\n'.join(lines),{'passed':True,'decoded':{'integrity_passed':False}})]:
  assert not q.receipts(plain,transport)['passed'],name;checks.append(name)
 assert q.DATA==original
 print(json.dumps({'passed':True,'cpu_fixture':True,'hardware_actions':0,'checks':checks,'physical_data_hashes_unchanged':original},indent=2))
if __name__=='__main__':main()
