#!/usr/bin/env python3
"""Execute primary GIC pending primitive and actual owned-binding predicate."""
from pathlib import Path
import argparse,re,subprocess,json,hashlib
p=argparse.ArgumentParser();p.add_argument('--reference',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args();repo=Path(__file__).resolve().parents[3];ref=a.reference.resolve();out=a.out.resolve();out.mkdir(parents=True,exist_ok=True)
for x in json.loads((repo/'driver/qcom-mss/QMP-UPSTREAM.json').read_text()):
 b=(ref/x['owner']/x['path']).read_bytes();assert hashlib.sha256(b).hexdigest()==x['sha256']and len(b)==x['bytes']
linux=(ref/'linux/drivers/irqchip/irq-gic-v3.c').read_text();header=(ref/'linux/include/linux/irqchip/arm-gic-v3.h').read_text();gicpath=repo/'dross/kernel/src/platform/aarch64/gic.rs';gic=gicpath.read_text()
def body(text,pattern):
 m=re.search(pattern,text,re.M|re.S);assert m,pattern;i=m.end();depth=1
 while depth:depth+=(text[i]=='{')-(text[i]=='}');i+=1
 return text[m.start():i]
c='''#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <errno.h>
typedef uint32_t u32;
#define __iomem
struct irq_data{unsigned hwirq;};enum irqchip_irq_state{IRQCHIP_STATE_PENDING,IRQCHIP_STATE_ACTIVE,IRQCHIP_STATE_MASKED};
static unsigned char regs[4096];
static u32 convert_offset_index(struct irq_data*d,u32 offset,u32*index){if(d->hwirq<32||d->hwirq>1019)abort();*index=d->hwirq;return offset;}
static bool gic_irq_in_rdist(struct irq_data*d){(void)d;return false;}
static void *gic_data_rdist_sgi_base(void){abort();}
static void *gic_dist_base_alias(struct irq_data*d){(void)d;return regs;}
#define readl_relaxed(p) (*(u32*)(p))
'''
# Stub only the range adapter after checking exact SPI source semantics.
assert re.search(r'case SGI_RANGE:\s*case PPI_RANGE:\s*case SPI_RANGE:\s*\*index = d->hwirq;\s*return offset;',linux)
for name in ['GICD_ISPENDR','GICD_ISACTIVER','GICD_ISENABLER']:c+=re.search(r'^#define '+name+r'\s+.*',header,re.M).group()+'\n'
c+=body(linux,r'^static int gic_peek_irq\([^;]*?\n\{')+'\n'+body(linux,r'^static int gic_irq_get_irqchip_state\([^;]*?\n\{')+'\n'
c+='''int main(void){unsigned ids[]={32,298,1019};for(unsigned i=0;i<3;i++){struct irq_data d={ids[i]};u32 off=GICD_ISPENDR+(d.hwirq/32)*4,mask=1u<<(d.hwirq%32);*(u32*)(regs+off)=mask;bool val=false;if(gic_irq_get_irqchip_state(&d,IRQCHIP_STATE_PENDING,&val)||!val)return 2;*(u32*)(regs+off)=(mask>>1?mask>>1:mask<<1);if(gic_peek_irq(&d,GICD_ISPENDR))return 3;*(u32*)(regs+off)=0;if(gic_peek_irq(&d,GICD_ISPENDR))return 4;u32 active=GICD_ISACTIVER+(d.hwirq/32)*4;*(u32*)(regs+active)=mask;if(gic_irq_get_irqchip_state(&d,IRQCHIP_STATE_ACTIVE,&val)||!val)return 5;printf("source INTID%u pending offset%#x mask%#x; one read, no clear/ack\\n",ids[i],off,mask);}return 0;}
'''
(out/'source.c').write_text(c);subprocess.run(['cc','-std=gnu11','-O2',str(out/'source.c'),'-o',str(out/'source')],check=True);subprocess.run([str(out/'source')],check=True)
method=body(gic,r'^    pub\(super\) fn pending\(&self\)[^{]*\{')
# Check the actual delivery transition ordering that the masked receipt closes.
dispatch=body(gic,r'^pub fn dispatch\(\)[^{]*\{');assert dispatch.index('b.masked = true')<dispatch.index('eoi(id);',dispatch.index('b.masked = true'))<dispatch.index('n.signal(bits)')
const='\n'.join(re.search(r'^const '+name+r': u64 = .*?;',gic,re.M).group()for name in ['GICD_ISPENDR','GICD_ISACTIVER'])
s='''use std::sync::{Mutex as StdMutex,LazyLock,atomic::{AtomicU32,AtomicU64,Ordering::*}};
#[derive(Debug,Eq,PartialEq)]enum Error{AccessDenied}
struct Mutex<T>(StdMutex<T>);impl<T>Mutex<T>{fn lock(&self)->std::sync::MutexGuard<'_,T>{self.0.lock().unwrap()}}
struct Binding{masked:bool}static SOURCES:LazyLock<Mutex<Vec<Option<Binding>>>>=LazyLock::new(||Mutex(StdMutex::new((0..1020).map(|_|None).collect())));
static PENDING:AtomicU32=AtomicU32::new(0);static ACTIVE:AtomicU32=AtomicU32::new(0);static ADDRESS:AtomicU64=AtomicU64::new(0);static READS:AtomicU64=AtomicU64::new(0);
fn dist()->u64{0x100000}
mod io{use super::*;pub fn read32(a:u64)->u32{ADDRESS.store(a,Release);READS.fetch_add(1,AcqRel);if a-dist()>=0x300{ACTIVE.load(Acquire)}else{PENDING.load(Acquire)}}}
'''+const+'\nstruct Interrupt{source:u32}\nimpl Interrupt{'+method+'}\n'
s+='''#[test]fn pending_and_masked_delivery_are_continuously_observable(){for source in [32,298,1019]{READS.store(0,Release);let irq=Interrupt{source};SOURCES.lock()[source as usize]=Some(Binding{masked:false});let mask=1<<(source%32);PENDING.store(mask,Release);assert_eq!(irq.pending(),Ok(true));assert_eq!(ADDRESS.load(Acquire),0x100000+0x200+(source as u64/32)*4);
assert_eq!(READS.load(Acquire),1);READS.store(0,Release);ACTIVE.store(mask,Release);PENDING.store(0,Release);assert_eq!(irq.pending(),Ok(true));assert_eq!(READS.load(Acquire),2);assert_eq!(ADDRESS.load(Acquire),0x100000+0x300+(source as u64/32)*4);
ACTIVE.store(0,Release);READS.store(0,Release);assert_eq!(irq.pending(),Ok(false));assert_eq!(READS.load(Acquire),2);
// Dispatcher masks under the same lock before EOI clears hardware pending.
SOURCES.lock()[source as usize].as_mut().unwrap().masked=true;READS.store(0,Release);assert_eq!(irq.pending(),Ok(true));assert_eq!(READS.load(Acquire),0);
SOURCES.lock()[source as usize]=None;assert_eq!(irq.pending(),Err(Error::AccessDenied));assert_eq!(READS.load(Acquire),0);}}
'''
(out/'binding.rs').write_text('mod actual {\n'+s+'\n}');subprocess.run(['rustc','--edition=2024','--test',str(out/'binding.rs'),'-o',str(out/'binding')],check=True);subprocess.run([str(out/'binding')],check=True)
print(json.dumps({'gic_source_sha256':hashlib.sha256(gic.encode()).hexdigest(),'physical_reads':0,'checked':'actual binding predicate under source lock, hardware pending/active with IRQ masked, sticky dispatched masked state before Notification, refusal after ownership gone; actual Linux GIC primitive and pending register constants'},indent=2))
