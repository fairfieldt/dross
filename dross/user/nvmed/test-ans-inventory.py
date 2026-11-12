#!/usr/bin/env python3
"""CPU-only FDT parser checks; no native binary, serial, MMIO or disk access."""
import argparse
from pathlib import Path
import subprocess

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--validator',type=Path,required=True)
    parser.add_argument('--out',type=Path,required=True)
    a=parser.parse_args();a.out.mkdir(parents=True,exist_ok=True)
    source=(Path(__file__).parent/'tests/ans-reference.dts').read_text()
    variants=[('source-fixture',source,True),
        ('irq',source.replace('0 724 4','0 725 4'),False),
        ('mailbox-link',source.replace('mboxes=<&mbox>','mboxes=<&sart>'),False),
        ('sart-link',source.replace('apple,sart=<&sart>','apple,sart=<&mbox>'),False),
        ('reset-link',source.replace('resets=<&ans>','resets=<&apcie>'),False),
        ('generation',source.replace('apple,t8112-nvme-ans2','apple,t8132-nvme-ans2'),False),
        ('extent',source.replace('0x7bcc0000 0 0x40000','0x7bcc0000 0 0x80000'),False),
        ('disabled',source.replace('nvme@27bcc0000 {','nvme@27bcc0000 {status="disabled";'),False),
        ('power-label',source.replace('label="apcie_st"','label="ans"'),False),
        ('power-arity',source.replace('#power-domain-cells=<0>','#power-domain-cells=<1>'),False),
        ('translation',source.replace('ranges;','ranges=<2 0 2 0 0 0x1000>;'),False),
        ('parent-link',source.replace('power-domains=<&imx>,<&pcie_ref>','power-domains=<&ans>,<&pcie_ref>'),False),
        ('ancestor-disabled',source.replace('pcie_ref: power-controller@198 {','pcie_ref: power-controller@198 {status="disabled";'),False)]
    for name,text,accepted in variants:
        dts=a.out/(name+'.dts');dtb=a.out/(name+'.dtb');dts.write_text(text)
        r=subprocess.run(['dtc','-q','-I','dts','-O','dtb','-o',str(dtb),str(dts)],capture_output=True)
        if r.returncode:raise RuntimeError(r.stderr.decode())
        r=subprocess.run([str(a.validator.resolve())],input=dtb.read_bytes(),capture_output=True)
        assert (r.returncode==0)==accepted,(name,r.stdout,r.stderr)
        print(name,'PASS')
    # Synthetic handoff tags exercise byte/hash binding only, never live custody.
    tagged=source.replace(' soc {',' chosen {dross,ans-boot-epoch=<0 11>; dross,ans-adt-sha256=['+'02 '*32+'];};\n soc {',1)
    dts=a.out/'bound.dts';dtb=a.out/'bound.dtb';dts.write_text(tagged)
    subprocess.run(['dtc','-q','-I','dts','-O','dtb','-o',str(dtb),str(dts)],check=True)
    for data,boot,digest,ok in [(dtb.read_bytes(),'11','02'*32,True),(dtb.read_bytes(),'12','02'*32,False),(dtb.read_bytes(),'11','03'*32,False),((a.out/'source-fixture.dtb').read_bytes(),'11','02'*32,False),(dtb.read_bytes()+b'x','11','02'*32,False)]:
        r=subprocess.run([str(a.validator.resolve()),'--bound',boot,digest],input=data,capture_output=True)
        assert (r.returncode==0)==ok,(boot,digest,r.stdout,r.stderr)
    print('handoff-tags-and-exact-fdt-bytes PASS')
    for data in [b'', b'bad', (a.out/'source-fixture.dtb').read_bytes()[:40], bytes(2*1024*1024+1)]:
        r=subprocess.run([str(a.validator.resolve())],input=data,capture_output=True)
        assert r.returncode==2,(len(data),r.returncode)
    print('malformed-and-oversized PASS')
if __name__=='__main__':main()
