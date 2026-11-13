#!/usr/bin/env python3
"""Hash-check primary sources, execute their watchdog writes, and test kernel helper."""
import argparse, hashlib, json, re, subprocess, urllib.request
from pathlib import Path
p=argparse.ArgumentParser(description=__doc__)
p.add_argument('--reference',type=Path,required=True)
p.add_argument('--out',type=Path,required=True)
p.add_argument('--fetch',action='store_true',help='Download missing pinned public source files')
a=p.parse_args(); here=Path(__file__).resolve().parent
out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
for item in json.loads((here.parent/'WATCHDOG-UPSTREAM.json').read_text()):
    source=a.reference/item['owner']/item['path']
    if not source.exists() and a.fetch:
        b=urllib.request.urlopen(item['url']).read()
        assert len(b)==item['bytes'] and hashlib.sha256(b).hexdigest()==item['sha256'],item['path']
        source.parent.mkdir(parents=True,exist_ok=True);source.write_bytes(b)
    b=source.read_bytes()
    assert len(b)==item['bytes'] and hashlib.sha256(b).hexdigest()==item['sha256'],item['path']
linux=(a.reference/'linux/drivers/watchdog/qcom-wdt.c').read_text()
oem=(a.reference/'oneplus/drivers/soc/qcom/watchdog_v2.c').read_text()
def function(name):
    m=re.search(r'^static int '+name+r'\([^;]*?\n\{',linux,re.M|re.S)
    assert m,name
    end=m.end(); depth=1
    while depth:
        depth+=(linux[end]=='{')-(linux[end]=='}');end+=1
    return linux[m.start():end]
offsets=re.search(r'static const u32 reg_offset_data_kpss\[\] = \{.*?\n\};',linux,re.S).group()
assert re.search(r'static long WDT_HZ = 32765;',oem)
for name,value in [('WDT0_RST',4),('WDT0_EN',8),('WDT0_STS',12),('WDT0_BARK_TIME',16),('WDT0_BITE_TIME',20)]:
    match=re.search(r'#define\s+'+name+r'\s+(0x[0-9a-fA-F]+)',oem)
    assert match and int(match[1],16)==value,name
code='''#include <stdint.h>
#include <stdio.h>
#include <stddef.h>
typedef uint32_t u32;
enum wdt_reg {WDT_RST,WDT_EN,WDT_STS,WDT_BARK_TIME,WDT_BITE_TIME};
struct watchdog_device {unsigned timeout,pretimeout;};
struct qcom_wdt {struct watchdog_device wdd;unsigned long rate;void *base;const u32 *layout;};
#define QCOM_WDT_ENABLE 1
#define to_qcom_wdt(p) ((struct qcom_wdt *)(p))
static unsigned n;static unsigned offsets[7],values[7];
static void *wdt_addr(struct qcom_wdt *w,enum wdt_reg r) {return (void *)(uintptr_t)w->layout[r];}
static void writel(unsigned v,void *p) {if(n>=7)__builtin_trap();offsets[n]=(uintptr_t)p;values[n++]=v;}
'''+offsets+'\n'+'\n'.join(function(n) for n in ['qcom_wdt_start','qcom_wdt_ping','qcom_wdt_stop'])+'''
int main(void) {
 struct qcom_wdt w={.wdd={18,3},.rate=32765,.layout=reg_offset_data_kpss};
 qcom_wdt_start(&w.wdd);qcom_wdt_ping(&w.wdd);qcom_wdt_stop(&w.wdd);
 unsigned expect_o[]={8,4,16,20,8,4,8},expect_v[]={0,1,491475,589770,1,1,0};
 if(n!=7)return 1;
 for(unsigned i=0;i<n;i++) {if(offsets[i]!=expect_o[i]||values[i]!=expect_v[i])return 2;printf("%u:%u\\n",offsets[i],values[i]);}
 return 0;
}
'''
(out/'source.c').write_text(code)
subprocess.run(['cc','-std=gnu11','-O2',str(out/'source.c'),'-o',str(out/'source')],check=True)
subprocess.run([str(out/'source')],check=True)
# The actual module now also contains FDT admission/inventory. Compile the
# existing owner tests with its real FDT dependency; a panic-only mapping stub
# keeps accidental hardware entry visible rather than deleting source methods.
harness=out/'owner-tests';harness.mkdir(exist_ok=True)
(harness/'Cargo.toml').write_text('[package]\nname="watchdog-source-owner-tests"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dev-dependencies]\nfdt="=0.1.5"\n[[test]]\nname="owner"\npath='+json.dumps(str(here/'watchdog-tests.rs'))+'\n')
subprocess.run(['cargo','test','--offline','--manifest-path',str(harness/'Cargo.toml'),'--target-dir',str(out/'cargo')],check=True)
print('Primary Linux writes and OnePlus offsets/rate match the kernel helper tests.')
