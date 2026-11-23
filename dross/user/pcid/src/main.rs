//! pcid: owns PCI configuration space (ECAM) and hands PCI functions to drivers.
//!
//! Each client (a channel from init) can open functions it then owns: their config space through filtered
//! reads and writes, their BARs as memory objects, a DMA domain with only the function attached, and MSIs or
//! MSI-X vectors programmed by pcid. (A driver maps the BAR that holds its MSI-X table, so it could rewrite it;
//! without interrupt remapping a device can write any MSI anyway, so this is no further exposure.) A driver can't move its BARs, retarget its MSIs or touch another function. When a client
//! goes away, pcid stops its functions' bus mastering and MSIs and drops their domains, which blocks their DMA.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use dross_abi::{rights, vm, Error};
use dross_rt::bootstrap::Bootstrap;
use dross_rt::owned::OwnedHandle;
use dross_rt::pci::{self, op, Bar, Info, Request};
use dross_rt::{println, sys, Handle, FOREVER};
use pcid::interrupts::{self, Caps, Config, Lease};

dross_rt::main!(main);
mod board;

struct Function {
    info: Info,
    lease: Lease<OwnedHandle>,
    /// pcid's own mapping of the MSI-X table.
    msix_table: Option<u64>,
    caps: Caps,
}

struct ConfigPage(Option<u64>);

impl Config for ConfigPage {
    fn read(&self, off: u16, size: u8) -> u32 {
        // SAFETY: configuration space is mapped one page per function.
        let v = self.0.map_or(u32::MAX, |base| unsafe {
            ((base + u64::from(off & !3)) as *const u32).read_volatile()
        }) >> ((off & 3) * 8);
        match size {
            1 => v & 0xff,
            2 => v & 0xffff,
            _ => v,
        }
    }

    fn write(&self, off: u16, size: u8, value: u32) {
        // Adjacent status may contain W1C bits; use the actual bus width.
        if let Some(base) = self.0 {
            // SAFETY: the requested naturally aligned register is within the mapped function.
            unsafe { pcid::ecam::write(base + u64::from(off), size, value); }
        }
    }
}

struct Pcid {
    /// Mapped runs of the ECAM window: (offset from its base, length, address), in order.
    ecam: Vec<(u64, u64, u64)>,
    first_bus: u8,
    last_bus: u8,
    physical: Handle,
    irq: Handle,
    iommu: Handle,
    functions: Vec<Function>,
    kernel_owned: Vec<u16>,
    power: pcid::power::Session,
    acp_parent: pcid::acp_parent::Observer,
}

impl Pcid {
    fn acp_parent_request(&mut self, client: usize, bytes: &[u8], handles: &[Handle]) -> Option<Vec<u8>> {
        use pcid::acp_parent::{Bar, Bridge, Context, LEAF, Leaf};
        if !pcid::acp_parent::is_request(bytes) {
            return None;
        }
        // Metadata only. This exact client must already own0405; no OPEN,
        // borrowed bridge lease, generation claim or resource change follows.
        let leaf = self.functions.iter().find(|f| f.info.bdf == LEAF);
        let bridges: Vec<_> = self.functions.iter().filter(|f| f.info.class >> 8 == 0x0604)
            .map(|f| Bridge {
                bdf: f.info.bdf,
                id: ((f.info.device as u32) << 16) | f.info.vendor as u32,
                class: f.info.class,
            }).collect();
        let context = Context {
            client, owner: leaf.and_then(|f| f.lease.owner),
            domain: leaf.and_then(|f| f.lease.domain.as_ref().map(|h| h.as_handle().as_raw().0)),
            irq_count: leaf.map_or(0, |f| f.lease.irqs.len()),
            running: self.power.running(), power_epoch: self.power.epoch(), saved_count: self.power.count(),
            first_bus: self.first_bus, last_bus: self.last_bus,
            leaf: leaf.map(|f| Leaf {
                bdf: f.info.bdf, id: ((f.info.device as u32) << 16) | f.info.vendor as u32,
                class: f.info.class,
                bars: f.info.bars.map(|b| Bar { phys: b.phys, size: b.size, flags: b.flags }),
            }),
            bridges: &bridges,
        };
        let mut observer = core::mem::take(&mut self.acp_parent);
        let reply = observer.route(&mut AcpParentHost(self), &context, bytes, handles.len());
        self.acp_parent = observer;
        // Reject-message aliases only; original owned resources remain held.
        for &handle in handles { let _ = sys::close(handle); }
        reply.map(|r| r.to_vec())
    }
    /// The mapped address of a function's configuration register, or None for a function the kernel keeps
    /// (its page was refused, so it reads as absent and ignores writes).
    fn config(&self, bdf: u16) -> ConfigPage {
        let at = (((bdf >> 8) as u64) - self.first_bus as u64) << 20 | ((bdf & 0xff) as u64) << 12;
        let Some(i) = self.ecam.partition_point(|&(start, _, _)| start <= at).checked_sub(1) else {
            return ConfigPage(None);
        };
        let (start, len, mapped) = self.ecam[i];
        ConfigPage((at < start + len).then(|| mapped + at - start))
    }
    fn r32(&self, bdf: u16, off: u16) -> u32 {
        self.read(bdf, off & !3, 4)
    }
    fn w32(&self, bdf: u16, off: u16, v: u32) {
        self.write(bdf, off & !3, 4, v);
    }
    fn read(&self, bdf: u16, off: u16, size: u8) -> u32 {
        self.config(bdf).read(off, size)
    }
    fn write(&self, bdf: u16, off: u16, size: u8, value: u32) {
        self.config(bdf).write(off, size, value);
    }

    fn capability(&self, bdf: u16, id: u8) -> Option<u16> {
        if self.read(bdf, 6, 2) & 0x10 == 0 {
            return None;
        }
        let mut p = self.read(bdf, 0x34, 1) as u16 & !3;
        for _ in 0..48 {
            if p < 0x40 {
                return None;
            }
            if self.read(bdf, p, 1) as u8 == id {
                return Some(p);
            }
            p = self.read(bdf, p + 1, 1) as u16 & !3;
        }
        None
    }

    /// Sizes the BARs of a type-0 function with decoding off.
    fn bars(&self, bdf: u16) -> [Bar; 6] {
        let mut bars = [Bar::default(); 6];
        let cmd = self.read(bdf, 4, 2);
        self.write(bdf, 4, 2, cmd & !3);
        let mut i = 0;
        while i < 6 {
            let off = 0x10 + i as u16 * 4;
            let orig = self.r32(bdf, off);
            self.w32(bdf, off, u32::MAX);
            let probe = self.r32(bdf, off);
            self.w32(bdf, off, orig);
            if probe == 0 {
                i += 1;
                continue;
            }
            if orig & 1 != 0 {
                let size = (!(probe & !3) & 0xffff) + 1;
                bars[i] = Bar { phys: (orig & !3) as u64, size: size as u64, flags: Bar::IO };
                i += 1;
                continue;
            }
            let is64 = orig >> 1 & 3 == 2;
            let mut phys = (orig & !0xf) as u64;
            let mut mask = (probe & !0xf) as u64 | 0xffff_ffff_0000_0000;
            if is64 && i < 5 {
                let hi = self.r32(bdf, off + 4);
                self.w32(bdf, off + 4, u32::MAX);
                let phi = self.r32(bdf, off + 4);
                self.w32(bdf, off + 4, hi);
                phys |= (hi as u64) << 32;
                mask = (phi as u64) << 32 | (probe & !0xf) as u64;
            }
            let size = (!mask).wrapping_add(1);
            let mut flags = if is64 { Bar::MEM64 } else { 0 };
            if orig & 8 != 0 {
                flags |= Bar::PREFETCH;
            }
            bars[i] = Bar { phys, size, flags };
            i += if is64 { 2 } else { 1 };
        }
        self.write(bdf, 4, 2, cmd);
        bars
    }

    fn enumerate(&mut self, last_bus: u8) {
        for bus in self.first_bus..=last_bus {
            for dev in 0..32u16 {
                for f in 0..8u16 {
                    let bdf = (bus as u16) << 8 | dev << 3 | f;
                    let id = self.r32(bdf, 0);
                    if id & 0xffff == 0xffff {
                        // A kernel-kept function 0 still leaves its siblings to look for.
                        if f == 0 && self.config(bdf).0.is_some() {
                            break;
                        }
                        continue;
                    }
                    let header = self.read(bdf, 0xe, 1) as u8;
                    let class_revision = self.r32(bdf, 8);
                    let class = class_revision >> 8;
                    let bars = if self.kernel_owned.contains(&bdf) {
                        [Bar::default(); 6]
                    } else {
                        pcid::enumeration::standard_bars(id, class_revision, header,
                            || self.bars(bdf)).unwrap_or([Bar::default(); 6])
                    };
                    let info = Info { bdf, vendor: id as u16, device: (id >> 16) as u16, class, bars };
                    let caps = Caps { msi: self.capability(bdf, 0x05), msix: self.capability(bdf, 0x11) };
                    self.functions.push(Function { info, lease: Lease::new(), msix_table: None, caps });
                    if f == 0 && header & 0x80 == 0 {
                        break;
                    }
                }
            }
        }
    }

    fn find(&self, bdf: u32) -> Result<usize, Error> {
        self.functions.iter().position(|f| f.info.bdf as u32 == bdf).ok_or(Error::NotFound)
    }

    fn owned(&self, bdf: u32, client: usize) -> Result<usize, Error> {
        let i = self.find(bdf)?;
        if self.functions[i].lease.owner != Some(client) {
            return Err(Error::AccessDenied);
        }
        Ok(i)
    }

    /// Config writes a driver may make: not the IDs, BARs, ROM, or the MSI and MSI-X capabilities.
    fn write_allowed(&self, f: &Function, off: u16, size: u8) -> bool {
        let end = off + size as u16;
        let overlaps = |s: u16, e: u16| off < e && end > s;
        if overlaps(0, 4) || overlaps(0x10, 0x28) || overlaps(0x30, 0x34) || end > 0x1000 {
            return false;
        }
        if let Some(c) = f.caps.msi {
            // 10 bytes, 14 with 64-bit addresses, 10 more with per-vector masking: device registers may follow
            // right after it (the BCM57762's MISC_HOST_CTRL does).
            let ctl = self.read(f.info.bdf, c + 2, 2);
            let len = if ctl & 0x80 != 0 { 14 } else { 10 } + if ctl & 0x100 != 0 { 10 } else { 0 };
            if overlaps(c, c + len) {
                return false;
            }
        }
        if let Some(c) = f.caps.msix {
            if overlaps(c, c + 12) {
                return false;
            }
        }
        true
    }

    fn handle(&mut self, client: usize, r: Request, sent: &[Handle]) -> (Vec<u8>, Vec<Handle>) {
        if !self.power.running() && !matches!(r.op,op::LIST|op::FIND|op::CONFIG_READ) {
            for &handle in sent {let _=sys::close(handle);}
            return (pci::reply(Err(Error::Busy),&[]),Vec::new());
        }
        let mut out = Vec::new();
        let res = self.handle_inner(client, r, sent, &mut out);
        match res {
            Ok((v, payload)) => (pci::reply(Ok(v), &payload), out),
            Err(e) => (pci::reply(Err(e), &[]), out),
        }
    }

    fn handle_inner(&mut self, client: usize, r: Request, sent: &[Handle], out: &mut Vec<Handle>) -> Result<(u64, Vec<u8>), Error> {
        match r.op {
            op::LIST => Ok((self.functions.len() as u64, self.functions.iter().flat_map(|f| f.info.encode()).collect())),
            op::FIND => {
                let matches = |f: &&Function| {
                    if r.a >> 63 != 0 {
                        f.info.class == r.a as u32 & 0xff_ffff
                    } else {
                        (f.info.vendor as u64) << 16 | f.info.device as u64 == r.a
                    }
                };
                let f = self.functions.iter().filter(matches).nth(r.b as usize).ok_or(Error::NotFound)?;
                Ok((f.info.bdf as u64, Vec::new()))
            }
            op::OPEN => {
                let i = self.find(r.bdf)?;
                if self.kernel_owned.contains(&self.functions[i].info.bdf) {return Err(Error::AccessDenied);}
                let f = &mut self.functions[i];
                match f.lease.owner {
                    Some(o) if o != client => return Err(Error::Busy),
                    _ => f.lease.owner = Some(client),
                }
                Ok((0, f.info.encode()))
            }
            op::CONFIG_READ => {
                let i = self.owned(r.bdf, client)?;
                if ![1, 2, 4].contains(&r.b) || r.a>0x1000-r.b || r.a % r.b != 0 {
                    return Err(Error::InvalidArgs);
                }
                Ok((self.read(self.functions[i].info.bdf, r.a as u16, r.b as u8) as u64, Vec::new()))
            }
            op::CONFIG_WRITE => {
                let i = self.owned(r.bdf, client)?;
                if ![1, 2, 4].contains(&r.b) || r.a % r.b != 0 || r.a>0x1000-r.b {
                    return Err(Error::InvalidArgs);
                }
                if !self.write_allowed(&self.functions[i], r.a as u16, r.b as u8) {
                    return Err(Error::AccessDenied);
                }
                self.write(self.functions[i].info.bdf, r.a as u16, r.b as u8, r.c as u32);
                Ok((0, Vec::new()))
            }
            op::MAP_BAR => {
                let i = self.owned(r.bdf, client)?;
                let bar = *self.functions[i].info.bars.get(r.a as usize).ok_or(Error::InvalidArgs)?;
                if bar.size == 0 || bar.flags & Bar::IO != 0 {
                    return Err(Error::InvalidArgs);
                }
                let base = bar.phys & !0xfff;
                let size = (bar.phys + bar.size - base).next_multiple_of(4096);
                out.push(sys::mem_physical(self.physical, base, size)?);
                Ok((0, Vec::new()))
            }
            op::DOMAIN => {
                let i = self.owned(r.bdf, client)?;
                let f = &mut self.functions[i];
                if f.lease.domain.is_none() {
                    // SAFETY: a fresh handle returned by DMA_DOMAIN_CREATE.
                    let domain = unsafe { OwnedHandle::from_raw(sys::dma_domain_create(self.iommu)?) };
                    sys::dma_attach(domain.as_handle().as_raw(), self.iommu, f.info.bdf)?;
                    f.lease.domain = Some(domain);
                }
                out.push(f.lease.domain.as_ref().unwrap().try_duplicate(rights::ALL)?.into_raw());
                Ok((0, Vec::new()))
            }
            op::MSI => {
                let result = if let [notification] = *sent {
                    self.program_irq(client, r, notification)
                } else {
                    Err(Error::InvalidArgs)
                };
                for &handle in sent { let _ = sys::close(handle); }
                out.push(result?.into_raw());
                Ok((0, Vec::new()))
            }
            op::RELEASE_ALL => {
                let result = (|| {
                    if sent.len() != 1 { return Err(Error::InvalidArgs); }
                    // Any exit status: a run that crashed is the usual reason to release.
                    sys::process_wait(sent[0], sys::clock())?;
                    let (released, retained) = self.release(client);
                    if retained != 0 { return Err(Error::Busy); }
                    Ok((op::RELEASED | u64::from(released), Vec::new()))
                })();
                for &handle in sent { let _ = sys::close(handle); }
                result
            }
            op::RELEASE => {
                let result = (|| {
                    let i = self.owned(r.bdf, client)?;
                    if sent.len() != 1 { return Err(Error::InvalidArgs); }
                    if sys::process_wait(sent[0], sys::clock())? != 0 { return Err(Error::Busy); }
                    self.quiesce(i, true)?;
                    Ok((0, Vec::new()))
                })();
                for &handle in sent { let _ = sys::close(handle); }
                result
            }
            op::DISABLE_IRQS => {
                let i = self.owned(r.bdf, client)?;
                self.quiesce(i, false)?;
                Ok((0, Vec::new()))
            }
            _ => Err(Error::BadSyscall),
        }
    }

    fn program_irq(&mut self, client: usize, r: Request, notification: Handle) -> Result<OwnedHandle, Error> {
        let i = self.owned(r.bdf, client)?;
        let bdf = self.functions[i].info.bdf;
        let caps = self.functions[i].caps;
        let cfg = self.config(bdf);
        let msix = if caps.msi.is_some() {
            None
        } else {
            let cap = caps.msix.ok_or(Error::NotFound)?;
            let ctl = cfg.read(cap + 2, 2);
            if ctl == u16::MAX as u32 {
                return Err(Error::Busy);
            }
            if r.c > u64::from(ctl & 0x7ff) {
                return Err(Error::OutOfRange);
            }
            self.map_msix_table(i)?;
            Some((cap, ctl, self.functions[i].msix_table.unwrap()))
        };

        // Allocate the proposed route and reply handle before disturbing the old route.
        let (irq, address, data) = sys::irq_msi(self.irq, notification, r.a, r.b, Some(bdf))?;
        // SAFETY: a fresh handle returned by IRQ_MSI.
        let irq = unsafe { OwnedHandle::from_raw(irq) };
        let reply = irq.try_duplicate(rights::ALL)?;
        let lease = &mut self.functions[i].lease;
        if let Some((cap, ctl, table)) = msix {
            use interrupts::{MSIX_ENABLE, MSIX_MASK};

            cfg.write(cap + 2, 2, ctl | MSIX_ENABLE | MSIX_MASK);
            if !interrupts::control_is(&cfg, cap + 2, MSIX_MASK, MSIX_MASK) {
                return Err(Error::Busy);
            }
            let entry = (table + r.c * 16) as *mut u32;
            // SAFETY: entry r.c of the table pcid mapped above.
            unsafe {
                entry.add(3).write_volatile(1);
                entry.write_volatile(address as u32);
                entry.add(1).write_volatile((address >> 32) as u32);
                entry.add(2).write_volatile(data);
                let matches = entry.read_volatile() == address as u32
                    && entry.add(1).read_volatile() == (address >> 32) as u32
                    && entry.add(2).read_volatile() == data;
                if !matches {
                    return Err(Error::Busy);
                }
                lease.irqs.push(irq);
                entry.add(3).write_volatile(0);
                if entry.add(3).read_volatile() & 1 != 0 {
                    return Err(Error::Busy);
                }
            }
            cfg.write(cap + 2, 2, (ctl | MSIX_ENABLE) & !MSIX_MASK);
            if !interrupts::control_is(&cfg, cap + 2, MSIX_ENABLE | MSIX_MASK, MSIX_ENABLE) {
                return Err(Error::Busy);
            }
        } else {
            lease.replace_msi(&cfg, caps, irq, address, data)?;
        }
        let cmd = cfg.read(4, 2);
        cfg.write(4, 2, cmd | 1 << 10);
        Ok(reply)
    }

    fn quiesce(&mut self, i: usize, release: bool) -> Result<(), Error> {
        let bdf = self.functions[i].info.bdf;
        let cfg = self.config(bdf);
        let f = &mut self.functions[i];
        f.lease.quiesce(&cfg, f.caps, release)?;
        if release {
            println!("{} released", pci::bdf_string(bdf));
        }
        Ok(())
    }
    /// Quiesce this connection's functions. A failed readback preserves ownership and DMA backing.
    fn release(&mut self, client: usize) -> (u32, u32) {
        if !self.power.running() {
            let retained = self.functions.iter().filter(|f| f.lease.owner == Some(client)).count() as u32;
            if retained != 0 { self.power.disconnected(); }
            return (0, retained);
        }
        let (mut released, mut retained) = (0, 0);
        for i in 0..self.functions.len() {
            if self.functions[i].lease.owner != Some(client) { continue; }
            if self.quiesce(i, true).is_ok() {
                released += 1;
            } else {
                retained += 1;
                println!("{} remains quarantined", pci::bdf_string(self.functions[i].info.bdf));
            }
        }
        (released, retained)
    }

    fn map_msix_table(&mut self,i:usize)->Result<(),Error> {
        if self.functions[i].msix_table.is_some(){return Ok(());}
        let f=&self.functions[i];let cap=f.caps.msix.ok_or(Error::NotFound)?;
        let ctl=self.read(f.info.bdf,cap+2,2);
        let table=self.r32(f.info.bdf,cap+4);
        let bar=f.info.bars.get((table&7) as usize).ok_or(Error::OutOfRange)?;
        let offset=(table&!7) as u64;let bytes=((ctl&0x7ff) as u64+1)*16;
        if bar.flags&Bar::IO!=0 || offset.checked_add(bytes).is_none_or(|end|end>bar.size){return Err(Error::OutOfRange);}
        let at=bar.phys.checked_add(offset).ok_or(Error::OutOfRange)?;
        let base=at&!0xfff;let size=(at.checked_add(bytes).ok_or(Error::OutOfRange)?-base).next_multiple_of(4096);
        let memory=sys::mem_physical(self.physical,base,size)?;
        let mapped=sys::vm_map(memory,0,size,0,vm::READ|vm::WRITE);
        let _=sys::close(memory);
        self.functions[i].msix_table=Some(mapped?+(at-base));Ok(())
    }
    fn power_request(&mut self,bytes:&[u8])->[u8;pcid::power::REPLY_LEN] {
        let Some(request)=pcid::power::Request::decode(bytes) else {return self.power.reply(Error::InvalidArgs as i64);};
        if request.opcode==1 && self.power.running() {
            for i in 0..self.functions.len() {
                let f=&self.functions[i];
                if f.lease.owner.is_some() && f.caps.msix.is_some_and(|at|self.read(f.info.bdf,at+2,2)&0x8000!=0) {
                    if let Err(error)=self.map_msix_table(i){return self.power.reply(error as i64);}
                }
            }
        }
        let inventory=self.functions.iter().map(|f|pcid::power::Function {
            bdf:f.info.bdf,kernel_owned:self.kernel_owned.contains(&f.info.bdf),
            retention:pcid::power::Retention {owner:f.lease.owner,domain:f.lease.domain.as_ref().map(|h|h.as_handle().as_raw().0),irqs:f.lease.irqs.iter().map(|h|h.as_handle().as_raw().0).collect()},
        }).collect::<Vec<_>>();
        let mut session=core::mem::take(&mut self.power);
        let result=session.command(&mut PowerHost(self),&inventory,request);
        let status=result.map_or_else(|e| {
            println!("power: {:?} stage {:?} {:04x} offset {:#x}: {:?}; resources retained",session.state(),session.stage(),e.bdf,e.offset,e.error);
            if request.opcode==1 && session.stage()==pcid::power::Stage::Preflight {
                self.log_bus_masters("unowned",true);
            }
            Error::Busy as i64
        },|()|0);
        if status==0 && request.opcode!=4 {println!("power: epoch {} {:?}, {} functions; IRQ/domain allocations retained",session.epoch(),session.state(),session.count());}
        let reply=session.reply(status);self.power=session;reply
    }
    fn log_bus_masters(&self,label:&str,unowned_only:bool) {
        let mut count=0;
        for f in &self.functions {
            if (unowned_only&&f.lease.owner.is_some())||self.kernel_owned.contains(&f.info.bdf){continue;}
            let command=self.read(f.info.bdf,4,2);
            if command&4==0 {continue;}
            if count<64 {
                println!("power: {label} BME {:04x} id{:08x} class{:06x} command{command:#06x}{}",f.info.bdf,self.r32(f.info.bdf,0),self.r32(f.info.bdf,8)>>8,
                    if self.read(f.info.bdf,0xe,1)&0x7f==1&&f.info.class==0x060400 {" (pcid bridge)"}else{""});
            }
            count+=1;
        }
        if count>64 {println!("power: {label} {} additional bus masters omitted",count-64);}
    }

}

/// This adapter exposes configuration reads/clock only. It cannot map a BAR,
/// touch an MSI-X table, allocate resources or invoke the power Host writer.
struct AcpParentHost<'a>(&'a Pcid);
impl pcid::acp_parent::Host for AcpParentHost<'_> {
    fn now_ns(&mut self) -> u64 { sys::clock() }
    fn read(&mut self, bdf: u16, offset: u16, width: u8) -> u32 {
        self.0.read(bdf, offset, width)
    }
}
struct PowerHost<'a>(&'a Pcid);
impl pcid::power::Host for PowerHost<'_> {
    fn root_bus(&self)->u8 {self.0.first_bus}
    fn read(&mut self,bdf:u16,offset:u16,width:u8)->u32 {self.0.read(bdf,offset,width)}
    fn write(&mut self,bdf:u16,offset:u16,width:u8,value:u32) {self.0.write(bdf,offset,width,value);}
    fn table_read(&mut self,bdf:u16,entry:u16,word:u8)->Option<u32> {
        let i=self.0.find(bdf as u32).ok()?;let f=&self.0.functions[i];
        if word>3 || entry as u32>self.0.read(bdf,f.caps.msix?+2,2)&0x7ff {return None;}
        let at=f.msix_table?+entry as u64*16+word as u64*4;
        Some(unsafe{(at as *const u32).read_volatile()})
    }
    fn table_write(&mut self,bdf:u16,entry:u16,word:u8,value:u32)->bool {
        let Ok(i)=self.0.find(bdf as u32)else{return false;};let f=&self.0.functions[i];
        let (Some(table),Some(cap))=(f.msix_table,f.caps.msix)else{return false;};
        if word>3 || entry as u32>self.0.read(bdf,cap+2,2)&0x7ff {return false;}
        unsafe{((table+entry as u64*16+word as u64*4) as *mut u32).write_volatile(value)};true
    }
    fn delay_ms(&mut self,ms:u32) {
        let end=sys::after_ms(ms as u64);
        while sys::clock()<end {sys::yield_now();}
    }
}

fn class_name(class: u32) -> &'static str {
    match class >> 8 {
        0x0106 => "SATA",
        0x0200 => "Ethernet",
        0x0280 => "network",
        0x0300 => "VGA",
        0x0403 => "audio",
        0x0600 => "host bridge",
        0x0601 => "ISA bridge",
        0x0604 => "PCI bridge",
        0x0805 => "SD host",
        0x0880 => "system",
        0x0c03 => "USB",
        0x0c05 => "SMBus",
        0x00ff => "unclassified",
        _ => "",
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bootstrap");
    // A device-tree board's host, as its kernel describes it (kernel/src/platform/rv64/devices.rs).
    if matches!(b.value("platform"), Some("fu740-pcie" | "pci-ecam")) {
        return board::main(b);
    }
    let ecam_res = b.handle("resource/ecam").expect("ecam");
    let base = b.value_u64("ecam").expect("ecam base");
    let buses: Vec<u8> = b.value("ecam-buses").unwrap_or("0 0").split(' ').filter_map(|v| v.parse().ok()).collect();
    let (first, last) = (buses[0], buses[1]);
    let size = ((last - first) as u64 + 1) << 20;
    // The kernel refuses the AMD IOMMU function's page: map around it. Kernel-owned functions still mapped (the
    // Deck's LPC bridge) are filtered through kernel-owned-bdfs as before.
    let ecam: Vec<_> = sys::map_physical_runs(ecam_res, base, size, vm::READ | vm::WRITE).expect("ecam map")
        .into_iter().map(|(phys, len, at)| (phys - base, len, at)).collect();
    let refused = (size - ecam.iter().map(|r| r.1).sum::<u64>()) / 4096;
    if refused != 0 {
        println!("{refused} configuration pages kept by the kernel");
    }
    let mut p = Pcid {
        ecam,
        first_bus: first,
        last_bus: last,
        physical: b.handle("resource/physical").expect("physical"),
        irq: b.handle("resource/irq").expect("irq"),
        iommu: b.handle("resource/iommu").expect("iommu"),
        functions: Vec::new(),
        kernel_owned:b.value("kernel-owned-bdfs").unwrap_or("").split_whitespace().map(|v| {
            v.strip_prefix("0x").map_or_else(||v.parse::<u16>(),|hex|u16::from_str_radix(hex,16)).expect("kernel-owned BDF")
        }).collect(),
        power:pcid::power::Session::default(),
        acp_parent:pcid::acp_parent::Observer::default(),
    };
    // Apply the LPC platform default before serving any PCI clients.
    if first == 0 {
        use pcid::chipset::{C600_LPC, GEN_PMCON_3, restore_on_ac_return};
        if let Some((before, after)) = restore_on_ac_return(
            p.r32(C600_LPC, 0),
            || {
                // SAFETY: the bridge ID was read from this mapped ECAM page.
                unsafe { ((p.config(C600_LPC).0.unwrap() + u64::from(GEN_PMCON_3)) as *const u8).read_volatile() }
            },
            |value| p.write(C600_LPC, GEN_PMCON_3, 1, u32::from(value)),
        ) {
            if after & 1 == 0 {
                println!("chipset: power on after power loss (GEN_PMCON_3 {before:#x} -> {after:#x})");
            } else {
                println!("chipset: power-on after AC loss readback failed (GEN_PMCON_3 {before:#x} -> {after:#x})");
            }
        }
    }
    let t0 = sys::clock();
    p.enumerate(last);
    if b.handle("power").is_some() {
        println!("power: trusted kernel-owned PCI BDFs {:04x?}",p.kernel_owned);
        p.log_bus_masters("firmware",false);
    }
    println!("{} functions on buses {}-{} in {} us", p.functions.len(), first, last, (sys::clock() - t0) / 1000);
    for f in &p.functions {
        let mut bars = String::new();
        for (i, bar) in f.info.bars.iter().enumerate().filter(|(_, b)| b.size != 0) {
            bars.push_str(&alloc::format!(
                " bar{i} {}{:#x}+{:#x}",
                if bar.flags & Bar::IO != 0 { "io " } else { "" },
                bar.phys,
                bar.size
            ));
        }
        println!(
            "{} {:04x}:{:04x} class {:06x} {}{}{}{}",
            pci::bdf_string(f.info.bdf),
            f.info.vendor,
            f.info.device,
            f.info.class,
            class_name(f.info.class),
            if f.caps.msi.is_some() { " msi" } else { "" },
            if f.caps.msix.is_some() { " msi-x" } else { "" },
            bars
        );
    }

    let clients: Vec<Handle> = b.handles.iter().filter(|(n, _)| n.starts_with("client/")).map(|(_, h)| *h).collect();
    let mut power=b.handle("power");
    assert!(clients.len()<=if power.is_some(){63}else{64},"pcid client notification bits");
    let n = sys::notify_create().unwrap();
    for (i, &c) in clients.iter().enumerate() {
        sys::channel_bind(c, n, 1 << i).unwrap();
    }
    if let Some(channel)=power {sys::channel_bind(channel,n,1u64<<63).expect("private power bind");}
    let mut live: u64 = if clients.len() == 64 { u64::MAX } else { (1 << clients.len()) - 1 };
    let mut buf = alloc::vec![0u8; 256];
    let mut hs = [Handle(0); 4];
    // A failed last-client release must leave the broker alive to keep the quarantined leases.
    while live != 0 || power.is_some() || !p.power.running() || p.functions.iter().any(|f| f.lease.owner.is_some()) {
        let bits = sys::notify_wait(n, FOREVER).unwrap();
        // Process the trusted gate before any public request in the same batch.
        if bits&(1u64<<63)!=0 {
            if let Some(channel)=power {
                loop {match sys::channel_read(channel,&mut buf,&mut hs,0) {
                    Ok((nb,nh))=>{
                        for &h in &hs[..nh]{let _=sys::close(h);}
                        let reply=if nh==0 {p.power_request(&buf[..nb])}else{p.power.reply(Error::InvalidArgs as i64)};
                        let _=sys::channel_write(channel,&reply,&[]);
                    }
                    Err(Error::PeerClosed)=>{p.power.disconnected();power=None;let _=sys::close(channel);break;}
                    Err(_)=>break,
                }}
            }
        }
        for (i, &c) in clients.iter().enumerate() {
            if bits & live & 1 << i == 0 {
                continue;
            }
            loop {
                match sys::channel_read(c, &mut buf, &mut hs, 0) {
                    Ok((nb, nh)) => {
                        let request = Request::decode(&buf[..nb]);
                        if request.is_some_and(|r| r.op == op::RELEASE_FOR_RESTART) {
                            pcid::restart::reply(&hs[..nh], || {
                                if !p.power.running() { return Err(Error::Busy); }
                                let (released, retained) = p.release(i);
                                Ok(if retained == 0 {
                                    pci::ReleaseAll::Released(released)
                                } else {
                                    pci::ReleaseAll::Quarantined(retained)
                                })
                            });
                            continue;
                        }
                        let acp_frame = pcid::acp_parent::is_request(&buf[..nb]);
                        let reply = if let Some(bytes) = p.acp_parent_request(i, &buf[..nb], &hs[..nh]) {
                            (bytes, Vec::new())
                        } else {
                            match request {
                                Some(r) => p.handle(i, r, &hs[..nh]),
                                None => {
                                    for &h in &hs[..nh] { let _ = sys::close(h); }
                                    (pci::reply(Err(Error::InvalidArgs), &[]), Vec::new())
                                }
                            }
                        };
                        if sys::channel_write(c, &reply.0, &reply.1).is_err() {
                            for &handle in &reply.1 { let _ = sys::close(handle); }
                            if acp_frame {
                                p.acp_parent.delivery_failed(i);
                            }
                        }
                    }
                    Err(Error::PeerClosed) => {
                        p.release(i);
                        live &= !(1 << i);
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
    }
    0
}
