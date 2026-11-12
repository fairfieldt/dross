#!/usr/bin/env python3
"""Reproduce the OEM locator-before-RFS gate from unchanged public firmware.

No OEM code executes. A temporary ELF section view exposes unchanged .b12 bytes
for the LLVM Hexagon disassembler; it is never a boot/staging input.
"""
import argparse,hashlib,json,re,struct,subprocess,tempfile
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--firmware',type=Path,required=True);p.add_argument('--llvm-objdump',type=Path,required=True);a=p.parse_args()
pins={'modem.mdt':'922cd488c6e7e883c723c5bdd632749d06b754df242be2870ee4547e2b9c854c','modem.b12':'7105686128a5046374d3d155b3aed761ad3bc419b1fd1cbe20dc8b86ceb31307','modem.b16':'6b67f780789c9735aa2937285f92b85c223b07ff059ad2dd89349066287434b9','modem.b17':'f254006265f5114d6ad44db295554954eee944440c6360b996b07eb892fbf9d9','modemuw.jsn':'e75d94b61df3e86c5b3f7a976d93f726cb85f2b897a8ea80a0924b9bb9c1a3bf'}
files={n:(a.firmware/n).read_bytes() for n in pins}
for n,b in files.items():assert hashlib.sha256(b).hexdigest()==pins[n],n
mdt=files['modem.mdt'];assert mdt[:7]==b'\x7fELF\x01\x01\x01'
programs=[struct.unpack_from('<8I',mdt,52+i*32) for i in range(struct.unpack_from('<H',mdt,44)[0])]
assert programs[12][2]==0xc04af000 and programs[12][4]==len(files['modem.b12'])
def read(addr,n):
 for index in [12,16,17]:
  base=programs[index][2];b=files[f'modem.b{index:02}']
  if base<=addr and addr+n<=base+len(b):return b[addr-base:addr-base+n]
 raise AssertionError(f'Unbacked address {addr:x}')
def u32(a):return struct.unpack('<I',read(a,4))[0]
def string(a):return read(a,180).split(b'\0')[0].decode()
assert string(u32(0xc1386af8))=='eloader_init' and u32(0xc1386b04)==0xc064ad30
assert string(u32(0xc138ac50))=='rfs' and u32(0xc138ac5c)==0xc05c9ff0
assert string(u32(0xc1386ab4))=='efs_rcinit_group_3_func' and u32(0xc1386ac0)==0xc05ab900
expected=['msm/modem/wlan_pd','wlan_process','wlanmdsp.mbn','/readonly/firmware/image/wlanmdsp.mbn','/readonly/vendor/firmware_mnt/image/wlanmdsp.mbn','/readonly/vendor/firmware/wlanmdsp.mbn']
assert [string(u32(0xc2be43f0+4*i)) for i in range(6)]==expected
assert string(0xc2be43d8)=='kernel/elf_loader'
assert string(0xc13f5ae8)=='/readwrite/server_check.txt'
assert string(0xc13f5b04)=='hello'
option_names=['blksize','timeout','tsize','seek','append','unlink','wsize','timeoutms','rsize','null']
assert [(u32(0xc13f6c70+8*i),string(u32(0xc13f6c74+8*i)))for i in range(10)]==list(enumerate(option_names))
# A compact read-only disassembly view. Its only allocatable section contains
# unchanged file-backed executable bytes from the authenticated public bundle.
text=files['modem.b12'];names=b'\0.text\0.shstrtab\0';shoff=(52+len(text)+len(names)+3)&~3
hdr=b'\x7fELF\x01\x01\x01'+bytes(9)+struct.pack('<HHIIIIIHHHHHH',2,164,1,0,0,shoff,0,52,0,0,40,3,2)
view=hdr+text+names;view+=bytes(shoff-len(view));view+=bytes(40)
view+=struct.pack('<10I',1,1,6,0xc04af000,52,len(text),0,0,4,0)
view+=struct.pack('<10I',7,3,0,0,52+len(text),len(names),0,0,1,0)
checks=[]
with tempfile.TemporaryDirectory(prefix='oem-locator-') as tmp:
 image=Path(tmp)/'analysis-only.elf';image.write_bytes(view)
 def dis(start,end):return subprocess.check_output([str(a.llvm_objdump),'-d','--no-show-raw-insn',f'--start-address={start:#x}',f'--stop-address={end:#x}',str(image)],text=True)
 def check(name,start,end,patterns):
  body=dis(start,end)
  for pattern in patterns:assert re.search(pattern,body), (name,pattern)
  checks.append(dict(name=name,start=hex(start),end=hex(end),checked_operations=patterns))
 check('OEM TFTP default exact service/raw instance',0xc05cd150,0xc05cd1bc,[r'r17 = ##-0x3c3a2570',r'r6 = #0x1000',r'r7 = #0x1',r'memw\(r17\+#0x20\) = r6',r'memw\(r17\+#0x24\) = r7'])
 check('WLAN loader registers actual locator context',0xc064ab88,0xc064abe0,[r'r0 = r19',r'memw\(r19\+#0x0\) = r2',r'memw\(r19\+#0x4\) = ##-0x3d41bc28',r'memw\(r19\+#0x8\) = ##-0x3f9b52c4',r'call 0xc04c6fd0',r'memw\(r19\+#0xc\) = r1'])
 check('Actual locator context preserved before availability call',0xc04c6fd0,0xc04c7038,[r'call 0xc04c082c',r'r16 = r0',r'call 0xc04c07fc',r'combine\(r16,##-0x3fb39040\)',r'jump 0xc04b8ee8'])
 check('Locator worker requests context service and matches domain',0xc04c6edc,0xc04c6fbc,[r'call 0xc04bfea8',r'r0 = memw\(r17\+#0x4\)',r'r20 = memw\(r17\+#0x0\)',r'call 0xc061fb98',r'combine\(r17,#0x1\)',r'callr r2'])
 check('Actual domain-list QMI request21',0xc04c0020,0xc04c004c,[r'r1 = #0x21',r'call 0xc04f6bec'])
 check('Locator callback signals matched vs failed',0xc064ad3c,0xc064ad70,[r'cmp.eq\(r0,#0x1\)',r'combine\(#0x1,r2\)',r'combine\(#0x4,r2\)'])
 check('Loader waits success before first RFS stat',0xc064abe0,0xc064ac80,[r'r1 = #0x5',r'call 0xc0025d4c',r'tstbit\(r18,#0\)',r'jump:nt 0xc064ace0',r'call 0xc05c9e84'])
 check('RFS stat first requires successful server check',0xc05cc954,0xc05cc984,[r'call 0xc05caee4',r'cmp.eq\(r0,#0x1\)',r'jump:nt 0xc05ccd8c'])
 check('Fixed server check pathname passed to WRQ helper',0xc05cb014,0xc05cb064,[r'combine\(##-0x3ec0a518,r17\)',r'call 0xc05ceb04'])
 check('Server check calls actual WRQ packet encoder',0xc05cebd8,0xc05cebe4,[r'call 0xc05d16b4',r'r2 = add\(r16,#0x18c\)'])
 check('Server check writes exact five-byte hello payload',0xc05cb2d4,0xc05cb2f4,[r'call 0xc05d0e80',r'##-0x3ec0a4fc',r'call 0xc05cf9dc',r'r2 = r0'])
 check('WRQ opcode2 reaches common encoder',0xc05d16b4,0xc05d16bc,[r'combine\(r2,#0x2\)',r'jump 0xc05d1474'])
print(json.dumps(dict(inputs=[dict(name=n,bytes=len(files[n]),sha256=h)for n,h in pins.items()],mapping=expected,checks=checks,option_table=option_names,server_check='/readwrite/server_check.txt',conclusion='Actual WLAN loader waits for a matching kernel/elf_loader locator result before RFS stat. Default TFTP service4096/raw1 matches Dross. A missing locator64 is a concrete pre-RRQ dependency; no claim that it is the only prerequisite or that the remote reached this gate in the camera cohort.',scope='Read-only public OEM binary disassembly/data checks, no code execution or physical operations.'),indent=2))
