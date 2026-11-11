#!/usr/bin/env python3
"""Compile pinned PCI/Broadcom functions, compare fixed Rust projections."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

ROOT=Path(__file__).resolve().parents[5]
PIN='fc0a069587a6588426d9d9a87b6ad45389ef629d'
SOURCES={
 'drivers/pci/setup-res.c':'33a5c06a64bd740946d834a09fd5afaea0ae9c1c41be9b15479fe4b29b535f2e',
 'drivers/pci/setup-bus.c':'0dafc25342fd6d86f8a3133164f9e7bec39805196e2612bbcc488426e0ed2552',
 'include/uapi/linux/pci_regs.h':'51d2a1344da2a56e913e9d69b3b5d90eaaf4fb0bf96e672a5674ea819182c69b',
 'drivers/net/wireless/broadcom/brcm80211/brcmfmac/pcie.c':'d22ce7f21610d6e23834e1de1dec948065025d77fbaa85a4df8ccef528633c94',
 'drivers/net/wireless/broadcom/brcm80211/include/chipcommon.h':'9f89cd7ef044bbf5473a6c61a701602034e149daec95e399c586097273461b24',
 'drivers/net/wireless/broadcom/brcm80211/include/soc.h':'7b74ceaf8afce6ec9c79f9f3053c5120d6e68a61c41f19a8cb6084a65046fbfa',
 'drivers/net/wireless/broadcom/brcm80211/include/brcm_hw_ids.h':'de58c78800df351ca4e2543699328ba617ae56bf638f1f1a56b217263775cbc5',
 'drivers/net/wireless/broadcom/brcm80211/brcmfmac/chip.c':'c9de47e55be3e45e5c26c8bf94d8b40f498266aaa63e6f0d289ce6aa67a4fdde',
}
def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()
def block(text,name):
 start=text.index(name);brace=text.index('{',start);depth=1;end=brace+1
 while depth:depth+=(text[end]=='{')-(text[end]=='}');end+=1
 return text[start:end]
def main():
 p=argparse.ArgumentParser(description=__doc__)
 for name in ['reference','work','out']:p.add_argument('--'+name,type=Path,required=True)
 a=p.parse_args();work,out=a.work.resolve(),a.out.resolve()
 if work.exists() or not work.is_relative_to(ROOT/'target'):p.error('--work must be NEW under this checkout target/')
 if out.exists() or 'results' not in out.parts or 'target' in out.parts:p.error('--out must be NEW persistent results/')
 for name,expected in SOURCES.items():assert sha(a.reference/name)==expected,name
 texts={name:(a.reference/name).read_text()for name in SOURCES}
 registers=texts['include/uapi/linux/pci_regs.h'];pcie=texts['drivers/net/wireless/broadcom/brcm80211/brcmfmac/pcie.c'];chip=texts['drivers/net/wireless/broadcom/brcm80211/include/chipcommon.h'];soc=texts['drivers/net/wireless/broadcom/brcm80211/include/soc.h']
 defines=[]
 for name,source in [('PCI_'+n,registers)for n in ['BASE_ADDRESS_0','BASE_ADDRESS_IO_MASK','BASE_ADDRESS_MEM_MASK','ROM_ADDRESS_MASK','ROM_ADDRESS_ENABLE','COMMAND','COMMAND_MEMORY','COMMAND_MASTER','MEMORY_BASE','PREF_MEMORY_BASE','PREF_BASE_UPPER32','PREF_LIMIT_UPPER32']]+[(n,pcie)for n in ['BRCMF_PCIE_BAR0_REG_SIZE','BRCMF_PCIE_BAR0_WINDOW']]+[(n,chip)for n in ['CID_ID_MASK','CID_REV_MASK','CID_REV_SHIFT','CID_PKG_MASK','CID_PKG_SHIFT','CID_CC_MASK','CID_CC_SHIFT','CID_TYPE_MASK','CID_TYPE_SHIFT','CHIPCREGOFFS']]+[('SI_ENUM_BASE_DEFAULT',soc),('BRCM_CC_4387_CHIP_ID',texts['drivers/net/wireless/broadcom/brcm80211/include/brcm_hw_ids.h']),('SOCI_AI',texts['drivers/net/wireless/broadcom/brcm80211/brcmfmac/chip.c'])]:
  found=re.findall(r'^#define\s+'+name+r'(?:\([^\n]*?\))?\s+[^\n]+',source,re.M);assert len(found)==1,name;defines+=found
 selected='\n'.join(defines+[block(chip,'struct chipcregs {')+';',block(texts['drivers/pci/setup-res.c'],'static void pci_std_update_resource('),block(texts['drivers/pci/setup-bus.c'],'static void pci_setup_bridge_mmio('),block(texts['drivers/pci/setup-bus.c'],'static void pci_setup_bridge_mmio_pref('),block(pcie,'static u32 brcmf_pcie_buscore_prep_addr(')])+'\n'
 work.mkdir(parents=True);out.mkdir(parents=True);(work/'selected.h').write_text(selected);here=Path(__file__).resolve().parent
 ccmd=['cc','-std=c11','-O2','-Wall','-Wextra','-Werror','-I',str(work),str(here/'fixture.c'),'-o',str(work/'c-check')]
 with(out/'compile.log').open('w')as log:compile_result=subprocess.run(ccmd,stdout=log,stderr=subprocess.STDOUT)
 assert compile_result.returncode==0
 c=subprocess.check_output([str(work/'c-check')]);(out/'c-vectors.log').write_bytes(c)
 rcmd=['cargo','run','--offline','--locked','--manifest-path',str(here/'Cargo.toml'),'--target-dir',str(work/'cargo')]
 with(out/'rust-build.log').open('w')as log:r=subprocess.run(rcmd,stdout=subprocess.PIPE,stderr=log)
 assert r.returncode==0;(out/'rust-vectors.log').write_bytes(r.stdout);assert c==r.stdout,'Pinned C and actual Rust projections differ'
 (out/'result.json').write_text(json.dumps({'scope':'Compiled actual pinned Linux PCI BAR/window/prefetch/selector functions over RAM. Projection omits redundant COMMAND-zero and already-zero PREF upper writes. MSE-only policy is checked against PCI width/masks, not a copied enable-device helper. No hardware, DMA or fabric-programming proof.','pin':PIN,'inputs':SOURCES,'selected_sha256':sha(work/'selected.h'),'fixture_sha256':sha(here/'fixture.c'),'commands':[ccmd,rcmd],'fixed_config_vectors':9,'bus_cpu_offset_vector':1,'chip_field_vectors':4096,'exact_c_rust_match':True},indent=2)+'\n')
 print('PASS pinned C functions:9 fixed values, bus/CPU address and4096 chip identities')
if __name__=='__main__':main()
