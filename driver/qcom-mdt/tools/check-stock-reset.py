#!/usr/bin/env python3
"""Verify reviewed reset instructions in the exact OxygenOS11.1.2.2 boot image.

These checks use original raw Image bytes, not relocated/reconstructed ELF bytes.
Instruction locations were independently recovered from compressed kallsyms and
disassembled with LLVM. No file is flashed, no command reaches the handset.
"""
import argparse, gzip, hashlib, json, struct, zlib
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__);p.add_argument('boot',type=Path);p.add_argument('--probe-vector',type=Path);p.add_argument('--availability-vector',type=Path);p.add_argument('--fallback-vector',type=Path);a=p.parse_args()
b=a.boot.read_bytes()
assert hashlib.sha256(b).hexdigest()=='b2399e505d3471c259ae7dfef03aa212bce2ccd2b2fc2b8a1bc2f45186ccb7a6'
assert b[:8]==b'ANDROID!'
size=struct.unpack_from('<I',b,8)[0];page=struct.unpack_from('<I',b,36)[0]
image=zlib.decompress(b[page:page+size],31)
assert hashlib.sha256(image).hexdigest()=='a18398441f4d7360abd7ece7c3051e39f88be0ac0b18576e1ae316b55354cac1'
base=0xffffff8008080000
assert struct.unpack_from('<Q',image,0xffffff8009dae7d0-base)[0]==32765
# Decode the actual stock MOVZ/MOVK immediate fields, independently of Rust's
# constants. Verify the reviewed instructions/registers first below.
def immediate(address):return (struct.unpack_from('<I',image,address-base)[0]>>5)&0xffff
probe_a0=immediate(0xffffff8008546480)|(immediate(0xffffff8008546488)<<16)
probe_a2=immediate(0xffffff8008546484)|(immediate(0xffffff800854648c)<<16)
stock_probe=[probe_a0,1,probe_a2,0,0,0,0,0]
if a.probe_vector:assert a.probe_vector.read_bytes()==struct.pack('<8Q',*stock_probe)
stock_availability=[immediate(0xffffff8008547258)|(immediate(0xffffff8008547268)<<16)|0x40000000,1,0x02000110,0,0,0,0,0]
stock_fallback=[immediate(0xffffff8008547184)|(immediate(0xffffff8008547190)<<16)|0xc0000000,2,0x01fd3000,0,0,0,0,0]
if a.availability_vector:assert a.availability_vector.read_bytes()==struct.pack('<8Q',*stock_availability)
if a.fallback_vector:assert a.fallback_vector.read_bytes()==struct.pack('<8Q',*stock_fallback)
# Exact original words at control/data-flow points, not heuristic byte searches.
checks={
 0xffffff8008b435a0:(0x1a9f1114,'OFF selects WZR as dload argument'),
 0xffffff8008b435b0:(0xa900a3ff,'zero arginfo/padding and store selected first argument'),
 0xffffff8008b435b4:(0x52800048,'arginfo2'),
 0xffffff8008b435d0:(0x52802200,'DLOAD fn low0x110'),
 0xffffff8008b435d8:(0x72a04000,'SIP owner0x02000000'),
 0xffffff8008b435dc:(0x97e80ccb,'call atomic wrapper'),
 0xffffff8008546950:(0x320102aa,'wrapper OR FAST bit31'),
 0xffffff8008546960:(0x52a80008,'wrapper64 mask bit30'),
 0xffffff800854696c:(0xaa0a0112,'combine function and convention'),
 0xffffff8008546984:(0xa9408e62,'load descriptor args0/1 into A2/A3'),
 0xffffff8008546994:(0xd4000003,'SMC instruction'),
 0xffffff8008b43d4c:(0x52802133,'inlined SDI fn low0x109'),
 0xffffff8008b43d5c:(0x72a04013,'inlined SDI SIP owner'),
 0xffffff8008b44200:(0x52800028,'SDI arg0=1'),
 0xffffff8008b44210:(0xa900a3ff,'SDI descriptor arg0=1'),
 0xffffff8008b44214:(0x52800048,'SDI arginfo2'),
 0xffffff8008b44224:(0xa901ffff,'SDI arg1=0'),
 0xffffff8008b4423c:(0x97e809b3,'SDI atomic call'),
 0xffffff80085470d8:(0x5280a020,'secure IO read fn low0x501'),
 0xffffff80085470dc:(0x52800028,'secure IO arginfo1'),
 0xffffff8008547104:(0xa900cfff,'secure IO physical-address argument'),
 0xffffff800854710c:(0x97fffdff,'secure IO atomic call'),
 0xffffff8008547110:(0xb94063e0,'returns ret0, ignores transport result'),
 0xffffff8008546488:(0x72b84000,'stock probe A0=c2000601'),
 0xffffff800854648c:(0x72b04002,'stock probe A2=82000601'),
 0xffffff800854b5f0:(0x91005108,'actual bite register offset0x14'),
 0xffffff800854b5f4:(0xb9000109,'write bite1'),
 0xffffff800854b5f8:(0xd5033f9f,'DSB before reset'),
 0xffffff800854b604:(0x91001108,'actual reset register offset0x04'),
 0xffffff800854b608:(0xb9000109,'write reset1'),
 0xffffff800854b60c:(0xd5033f9f,'DSB after reset'),
 0xffffff8008547184:(0x5280a040,'IO write fn low0x502'),
 0xffffff8008547188:(0x52800048,'IO write arginfo2'),
 0xffffff8008547190:(0x72a04000,'IO write SIP owner'),
 0xffffff80085471b0:(0xa900d3ff,'IO write address into args0'),
 0xffffff80085471b8:(0xa901ffe9,'IO write zero-extended32 value into args1'),
 0xffffff80085471bc:(0x97fffdd3,'IO write calls actual atomic wrapper'),
 0xffffff8008547254:(0x12001e89,'availability target command low8 bits'),
 0xffffff8008547258:(0x5280c020,'availability INFO fn low0x601'),
 0xffffff800854725c:(0x33181e69,'availability target service bits15:8'),
 0xffffff8008547260:(0x52800028,'availability arginfo1'),
 0xffffff8008547264:(0x32070129,'availability target SIP owner0x02000000'),
 0xffffff8008547268:(0x72a04000,'availability INFO SIP owner'),
 0xffffff800854727c:(0x97fffcb5,'availability calls standard __scm_call2'),
 0xffffff8008547284:(0xb94063e0,'availability returns low32 of ret0 as int'),
 0xffffff80085465bc:(0x52a80009,'standard wrapper convention64 mask40000000'),
 0xffffff80085465dc:(0x2a150115,'standard wrapper ORs convention mask without FAST'),
 0xffffff8008b43688:(0x52800020,'restart probe requests BOOT1 availability'),
 0xffffff8008b4368c:(0x52800201,'restart probe requests DLOAD command16'),
 0xffffff8008b4369c:(0x97e80edb,'restart probe calls source availability helper'),
 0xffffff8008b436a0:(0x7100041f,'restart probe compares signed result with1'),
 0xffffff8008b436a4:(0x5400006b,'signed less than1 skips support flag'),
 0xffffff8008b436ac:(0x39316514,'positive result sets dynamic support flag'),
}
rows=[]
for address,(word,meaning) in checks.items():
 actual=struct.unpack_from('<I',image,address-base)[0]
 assert actual==word,(hex(address),hex(actual),hex(word))
 rows.append(dict(virtual_address=hex(address),image_offset=hex(address-base),word=hex(actual),meaning=meaning))
print(json.dumps(dict(image_sha256=hashlib.sha256(image).hexdigest(),base=hex(base),stock_wdt_hz=32765,stock_probe_frame=[hex(v)for v in stock_probe],rust_probe_compared=bool(a.probe_vector),stock_availability_frame=[hex(v)for v in stock_availability],source_availability_compared=bool(a.availability_vector),stock_fallback_frame=[hex(v)for v in stock_fallback],source_fallback_compared=bool(a.fallback_vector),checks=rows),indent=2))
