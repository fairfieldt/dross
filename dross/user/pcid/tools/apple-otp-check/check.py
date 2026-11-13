#!/usr/bin/env python3
"""Compile pinned EROM scanner/4387 OTP reader and compare Rust RAM vectors."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import struct
import zlib

ROOT=Path(__file__).resolve().parents[5]
PIN='fc0a069587a6588426d9d9a87b6ad45389ef629d'
SOURCES={
 'drivers/net/wireless/broadcom/brcm80211/brcmfmac/chip.c':'c9de47e55be3e45e5c26c8bf94d8b40f498266aaa63e6f0d289ce6aa67a4fdde',
 'drivers/net/wireless/broadcom/brcm80211/brcmfmac/pcie.c':'d22ce7f21610d6e23834e1de1dec948065025d77fbaa85a4df8ccef528633c94',
 'drivers/net/wireless/broadcom/brcm80211/include/chipcommon.h':'9f89cd7ef044bbf5473a6c61a701602034e149daec95e399c586097273461b24',
 'drivers/net/wireless/broadcom/brcm80211/include/brcm_hw_ids.h':'de58c78800df351ca4e2543699328ba617ae56bf638f1f1a56b217263775cbc5',
 'include/linux/bcma/bcma.h':'682b7c52be31171d18361d9d494def3cae49eaa37bc7148391dddf9531b3e24b',
}
def sha(p): return hashlib.sha256(p.read_bytes()).hexdigest()
def block(text, marker):
 start=text.index(marker);brace=text.index('{',start);end=brace+1;depth=1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[start:end]
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for name in ['reference','observed-snapshot','observed-snapshot-41','work','out']:p.add_argument('--'+name,type=Path,required=True)
 a=p.parse_args();work,out=a.work.resolve(),a.out.resolve()
 if work.exists() or not work.is_relative_to(ROOT/'target'):p.error('--work must be NEW under this checkout target/')
 if out.exists() or 'results' not in out.parts or 'target' in out.parts:p.error('--out must be NEW persistent results/')
 for name,expected in SOURCES.items():assert sha(a.reference/name)==expected,name
 texts={name:(a.reference/name).read_text()for name in SOURCES}
 chip,pcie,cc,ids,bcma=[texts[name]for name in SOURCES]
 defs=re.findall(r'^#define\s+DMP_[^\n]+',chip,re.M)
 defs.append(block(cc,'struct chipcregs {')+';')
 for name in ['BRCM_CC_4355_CHIP_ID','BRCM_CC_4364_CHIP_ID','BRCM_CC_4377_CHIP_ID','BRCM_CC_4378_CHIP_ID','BRCM_CC_4387_CHIP_ID','BRCM_CC_4388_CHIP_ID']:
  found=re.findall(r'^#define\s+'+name+r'\s+[^\n]+',ids,re.M);assert len(found)==1,name;defs+=found
 # The exact BCMA IDs are also checked against the independently pinned bcma.h.
 for name in ['BCMA_CORE_CHIPCOMMON','BCMA_CORE_GCI','BCMA_CORE_PMU']:
  found=re.findall(r'^#define\s+'+name+r'\s+[^\n]+',bcma,re.M);assert len(found)==1,name;defs+=found
 # These unused ChipCommon-only constants keep the whole read_otp function
 # compilable; the4387 fixture aborts if that branch is entered.
 defs+=['#define BCMA_CC_SROM_CONTROL_OTP_PRESENT 0x1','#define BCMA_CC_SROM_CONTROL_OTPSEL 0x2']
 funcs='\n'.join([block(chip,'static u32 brcmf_chip_dmp_get_desc('),block(chip,'static int brcmf_chip_dmp_get_regaddr('),block(chip,'static\nint brcmf_chip_dmp_erom_scan('),block(pcie,'static int brcmf_pcie_read_otp(')])+'\n'
 work.mkdir(parents=True);out.mkdir(parents=True)
 observed=a.observed_snapshot.read_bytes()
 assert hashlib.sha256(observed).hexdigest()=='7a7d71ed1005d3b67f2eb38e4a780764de0c2e1f0fcbefd7cd919a84e84a23f1'
 assert len(observed)==632 and observed[:4]==b'AWOT' and struct.unpack_from('<I',observed,12)[0]==1
 assert struct.unpack_from('<HH',observed,32)==(20,0) and struct.unpack_from('<I',observed,24)[0]==0x18105000
 assert zlib.crc32(observed[:-4])==struct.unpack_from('<I',observed,len(observed)-4)[0]
 prefix=struct.unpack_from('<20I',observed,96+452)
 (work/'observed-prefix.h').write_text('static const u32 observed_prefix[20]={'+','.join(hex(v)for v in prefix)+'};\n')
 observed41=a.observed_snapshot_41.read_bytes()
 assert hashlib.sha256(observed41).hexdigest()=='eafb8761650c66e8f221c57ff52197381057eb332b8a195fed58b886330e7e52'
 assert len(observed41)==1164 and observed41[:4]==b'AWOT' and struct.unpack_from('<I',observed41,12)[0]==1
 assert struct.unpack_from('<HH',observed41,32)==(153,0) and struct.unpack_from('<I',observed41,24)[0]==0x18105000
 assert zlib.crc32(observed41[:-4])==struct.unpack_from('<I',observed41,len(observed41)-4)[0]
 prefix41=struct.unpack_from('<153I',observed41,96+452)
 with(work/'observed-prefix.h').open('a')as file:file.write('static const u32 observed_prefix41[153]={'+','.join(hex(v)for v in prefix41)+'};\n')
 (work/'selected-defs.h').write_text('\n'.join(defs)+'\n');(work/'selected-functions.h').write_text(funcs)
 here=Path(__file__).resolve().parent
 ccmd=['cc','-std=c11','-O2','-Wall','-Wextra','-Werror','-Wno-unused-variable','-I',str(work),str(here/'fixture.c'),'-o',str(work/'c-check')]
 with(out/'compile.log').open('w')as log:result=subprocess.run(ccmd,stdout=log,stderr=subprocess.STDOUT)
 assert result.returncode==0,(out/'compile.log').read_text()
 c=subprocess.check_output([str(work/'c-check')]);(out/'c-vectors.log').write_bytes(c)
 rcmd=['cargo','run','--offline','--locked','--manifest-path',str(here/'Cargo.toml'),'--target-dir',str(work/'cargo'),'--','--vectors',str(a.observed_snapshot.resolve()),str(a.observed_snapshot_41.resolve())]
 with(out/'rust-build.log').open('w')as log:result=subprocess.run(rcmd,stdout=subprocess.PIPE,stderr=log)
 assert result.returncode==0,(out/'rust-build.log').read_text()
 (out/'rust-vectors.log').write_bytes(result.stdout);assert c==result.stdout,'Pinned C and Rust differ'
 (out/'result.json').write_text(json.dumps({'scope':'Actual pinned whole brcmfmac EROM scanner/get-regaddr/get-desc and4387 OTP reader over bounded RAM stubs. Comparisons include all256 revisions, master/slave wrappers, inline4K+adjacent8Kcoverage, explicit4K/8K-before-inline selection, exact368 real16-bit source loads. Dross cardinality/extent/deadline/group checks are extra guards, not Linux behavior. No physical availability or provenance proof.','pin':PIN,'inputs':{**SOURCES,'include/linux/bcma/bcma.h':sha(a.reference/'include/linux/bcma/bcma.h')},'selected':{n:sha(work/n)for n in ['selected-defs.h','selected-functions.h']},'fixture_sha256':sha(here/'fixture.c'),'commands':[ccmd,rcmd],'core_vectors':2560,'otp_halfword_vectors':368,'exact_match':True},indent=2)+'\n')
 (out/'observed-prefix-result.json').write_text(json.dumps({'scope':'Exact actual ticket40 prefix, no fabricated continuation or EOT. The pinned complete Linux scanner and production Rust both request next word20. Prefix remains incomplete and supplies no GCI/OTP authority.','snapshot':str(a.observed_snapshot),'sha256':sha(a.observed_snapshot),'retained_words':20,'next_word':20,'source_macro_payloads':'AD AG32 consumes upper address; explicit SD SG32 consumes upper size. Source Linux skips explicit descriptor for register-base selection.','base':1<<63,'bytes':1<<63,'exclusive_end':1<<64,'last_address':(1<<64)-1,'exact_match':True},indent=2)+'\n')
 (out/'observed-prefix-41-result.json').write_text(json.dumps({'scope':'Exact actual ticket41 prefix, no fabricated continuation or EOT. Pinned complete Linux scanner and production Rust both request next CIB word153. Prefix remains incomplete and supplies no GCI/OTP authority.','snapshot':str(a.observed_snapshot_41),'sha256':sha(a.observed_snapshot_41),'retained_words':153,'next_word':153,'component_CIA':'43b03101','component_CIB':'00080011','wrapper':'1810a085','source_rule':'BCMA skips NSP0 components before applying register-core wrapper-port workaround; brcmfmac consumes their metadata without that port-label check.','exact_match':True},indent=2)+'\n')
 print('PASS pinned scanner:2560 core vectors,368 OTP reads, actual prefixes next-word20/153')
if __name__=='__main__':main()
