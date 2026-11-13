// SPDX-License-Identifier: GPL-2.0-only
//! Sole fixed AOP transport. Each client retains its own actual ACK generation.
//! No DSP, reset, SMEM, firmware, PAS or arbitrary message authority is created.
use dross_abi::Error;
use qcom_mss::{self as mss, qmp::{self, Load, Mailbox, Phase}};
use qcom_platform::{self as common, Registers};
use spin::Mutex;
use core::cell::Cell;
use super::qcom_power::OperationGuard;

#[derive(Clone, Copy, Eq, PartialEq)]
struct Resources { phandle: u32 }
struct State {
    resources: Option<Resources>,
    admitted: [bool; 2],
    mailbox: Option<Mailbox<OwnerIo>>,
    poisoned: bool,
}
static OWNER: Mutex<State> = Mutex::new(State {
    resources: None, admitted: [false; 2], mailbox: None, poisoned: false,
});
fn index(client: Load) -> usize { match client { Load::ModemLoadOn => 0, Load::AdspLoadOn => 1 } }
fn property(node: &fdt::node::FdtNode<'_, '_>, name: &str, expected: &[u8]) -> bool {
    node.property(name).is_some_and(|p| p.value == expected)
}
fn cells(node: &fdt::node::FdtNode<'_, '_>, name: &str, expected: &[u32]) -> bool {
    node.property(name).is_some_and(|p| p.value.len() == expected.len() * 4
        && p.value.chunks_exact(4).zip(expected).all(|(v,n)| v == n.to_be_bytes()))
}
/// Metadata only. Both profiles refer to this SAME actual channel; no second
/// mapping/transport/reset is instantiated by registering another client.
pub(super) fn register(tree: &fdt::Fdt<'_>, client: Load) -> Result<(), Error> {
    let aop = tree.find_node("/soc/qcom,qmp-aop@c300000").ok_or(Error::NotSupported)?;
    let phandle = aop.property("phandle").and_then(|p|p.as_usize())
        .and_then(|v|u32::try_from(v).ok()).filter(|&v|v!=0).ok_or(Error::NotSupported)?;
    let (path, name, compatible) = match client {
        Load::ModemLoadOn => ("/soc/qcom,mss@4080000", b"mss-pil\0".as_slice(), b"qcom,pil-q6v55-mss\0".as_slice()),
        Load::AdspLoadOn => ("/soc/qcom,lpass@17300000", b"adsp-pil\0".as_slice(), b"qcom,pil-tz-generic\0".as_slice()),
    };
    let node = tree.find_node(path).ok_or(Error::NotSupported)?;
    if !property(&aop,"compatible",b"qcom,qmp-mbox\0")
        || !cells(&aop,"reg",&[0xc300000,0x100000,0x1799000c,4])
        || !property(&aop,"reg-names",b"msgram\0irq-reg-base\0")
        || !cells(&aop,"qcom,irq-mask",&[1]) || !cells(&aop,"interrupts",&[0,389,1])
        || !cells(&aop,"mbox-desc-offset",&[0]) || !property(&node,"compatible",compatible)
        || !cells(&node,"mboxes",&[phandle,0]) || !property(&node,"mbox-names",name)
        || !property(&node,"qcom,signal-aop",b"") {
        return Err(Error::NotSupported);
    }
    let resources = Resources { phandle };
    let mut owner = OWNER.lock();
    if owner.mailbox.is_some() || owner.poisoned || owner.admitted[index(client)] { return Err(Error::Busy); }
    if owner.resources.is_some_and(|old| old != resources) { return Err(Error::NotSupported); }
    owner.resources = Some(resources);
    owner.admitted[index(client)] = true;
    Ok(())
}
/// Not constructible from a boolean/register read or another client's ACK.
pub(super) struct Receipt { ack: qmp::Receipt }
impl Receipt {
    pub(super) fn client(&self) -> Load { self.ack.client() }
    pub(super) fn generation(&self) -> u64 { self.ack.generation() }
}
fn guard_check(guard: &dyn OperationGuard) -> Result<(), Error> {
    guard.verify_deadline(crate::time::now_ns(), guard.deadline())
}
/// Called while the actual Coordinator and five-second operation guard are
/// retained. Guard checks cover waits and every actual QMP effect. The channel
/// is initialized once; later clients publish on that same acknowledged link.
pub(super) fn load_on<R: Registers>(io: &mut R, client: Load, guard: &dyn OperationGuard) -> Result<Receipt, Error> {
    guard_check(guard)?;
    let mut owner = OWNER.lock();
    if owner.poisoned || !owner.admitted[index(client)] { return Err(Error::NotSupported); }
    let resources = owner.resources.ok_or(Error::NotSupported)?;
    let exact_error = Cell::new(None);
    let mut check = || guard_check(guard).map_err(|error| {
        exact_error.set(Some(error)); mss::Error::Deadline
    });
    let start = io.now_us();
    // Preserve the accepted modem transaction bound inside the actual five
    // second profile guard; do not stretch source waits after a failure.
    let deadline = start.checked_add(2_000_000).ok_or(Error::TimedOut)?;
    let result = (|| {
        if owner.mailbox.is_none() {
            check().map_err(|_|exact_error.get().unwrap_or(Error::TimedOut))?;
            let mut aop = new_io(resources);
            let mut words = [0u32; 16];
            for (n,word) in words.iter_mut().enumerate() {
                check().map_err(|_|exact_error.get().unwrap_or(Error::TimedOut))?;
                *word = qmp::Registers::read32(&mut aop,n as u32 * 4).map_err(|_|Error::NotSupported)?;
            }
            crate::println!("qcom-aop: magic={:08x} v={} features={:08x}",words[0],words[1],words[2]);
            // SAFETY: this static owner is the only physical transport; actual
            // admitted resources and the live guard are retained throughout.
            owner.mailbox = Some(unsafe {Mailbox::new_for(aop,client)});
        }
        let mailbox = owner.mailbox.as_mut().ok_or(Error::NotSupported)?;
        let mapped = |error: mss::Error| exact_error.get().unwrap_or(match error {
            mss::Error::Deadline => Error::TimedOut,
            mss::Error::Format | mss::Error::Range => Error::NotSupported,
            _ => Error::Busy,
        });
        mailbox.begin_checked(client,io.now_us(),&mut check).map_err(mapped)?;
        let mut previous = mailbox.phase();
        for _ in 0..1_000_000 {
            check().map_err(mapped)?;
            let now = io.now_us();
            if now >= deadline { return Err(Error::TimedOut); }
            if mailbox.phase() == Phase::On {
                let ack = mailbox.receipt(client).map_err(mapped)?;
                mailbox.verify_receipt_checked(ack,&mut check).map_err(mapped)?;
                crate::println!("qcom-aop: {client:?} generation{} acknowledged",ack.generation());
                return Ok(Receipt {ack});
            }
            mailbox.step_checked(now,&mut check).map_err(mapped)?;
            if mailbox.phase() != previous {
                previous = mailbox.phase();
                crate::println!("qcom-aop: {client:?} {previous:?} elapsed_us={}",io.now_us().saturating_sub(start));
            }
            io.pause();
        }
        Err(Error::TimedOut)
    })();
    if result.is_err() {
        owner.poisoned = true;
        if let Some(mailbox)=&mut owner.mailbox {mailbox.poison();}
    }
    result
}
/// Corroborates a retained client-specific receipt. No new traffic or lease is
/// manufactured; shared uncertainty invalidates BOTH client receipts.
pub(super) fn verify(receipt: &Receipt) -> Result<(), Error> {
    verify_using(receipt,||Ok(()))
}
pub(super) fn verify_guarded(receipt:&Receipt,guard:&dyn OperationGuard)->Result<(),Error> {
    let error=Cell::new(None);
    verify_using(receipt,||guard_check(guard).map_err(|e|{error.set(Some(e));mss::Error::Deadline}))
        .map_err(|e|error.get().unwrap_or(e))
}
fn verify_using(receipt:&Receipt,check:impl FnMut()->mss::Result<()>)->Result<(),Error> {
    let mut owner=OWNER.lock();
    if owner.poisoned {return Err(Error::Busy);}
    let result=owner.mailbox.as_mut().ok_or(Error::AccessDenied)?
        .verify_receipt_checked(receipt.ack,check).map_err(|_|Error::Busy);
    if result.is_err() {owner.poisoned=true;if let Some(m)=&mut owner.mailbox{m.poison();}}
    result
}
pub(super) fn poison() {
    let mut owner=OWNER.lock();owner.poisoned=true;
    if let Some(m)=&mut owner.mailbox{m.poison();}
}
pub(super) fn kernel_mmio_owned(base:u64,bytes:u64)->bool {
    if OWNER.lock().resources.is_none() || bytes==0 {return false;}
    let end=base.checked_add(bytes).unwrap_or(u64::MAX);
    [(qmp::BASE,qmp::BYTES as u64),(qmp::IPC&!4095,4096)].iter()
        .any(|&(at,n)|base<at+n&&end>at)
}

/// Forwards only the Coordinator's actual scoped register owner and checks its
/// real operation guard before every RSC read/write. This grants no new scope.
pub(super) struct GuardedRegisters<'a,R> {
    io:&'a mut R,
    guard:&'a dyn OperationGuard,
    error:Cell<Option<Error>>,
}
impl<'a,R> GuardedRegisters<'a,R> {
    pub(super) fn new(io:&'a mut R,guard:&'a dyn OperationGuard)->Self{Self{io,guard,error:Cell::new(None)}}
    pub(super) fn guard_error(&self)->Option<Error>{self.error.get()}
    fn check(&self)->common::Result<()>{guard_check(self.guard).map_err(|e|{self.error.set(Some(e));common::Error::Mapping})}
}
impl<R:Registers> Registers for GuardedRegisters<'_,R> {
    fn read(&self,b:common::Block,o:u32)->common::Result<u32>{self.check()?;self.io.read(b,o)}
    fn write(&mut self,b:common::Block,o:u32,v:u32)->common::Result<()>{self.check()?;self.io.write(b,o,v)}
    fn now_us(&self)->u64{self.io.now_us()}
    fn pause(&mut self){self.io.pause()}
}

#[cfg(not(test))]
type OwnerIo = NativeIo;
#[cfg(not(test))]
struct NativeIo { _resources: Resources }
#[cfg(not(test))]
fn new_io(resources: Resources) -> OwnerIo { NativeIo {_resources:resources} }
#[cfg(not(test))]
impl qmp::Registers for NativeIo {
    fn read32(&mut self,offset:u32)->mss::Result<u32> {
        if offset&3!=0||offset>=qmp::BYTES{return Err(mss::Error::Range);}
        Ok(dross_abi::io::read32(crate::mem::map_mmio(qmp::BASE,qmp::BYTES as u64)+offset as u64))
    }
    fn write32(&mut self,offset:u32,value:u32)->mss::Result<()> {
        if offset&3!=0||offset>=qmp::BYTES{return Err(mss::Error::Range);}
        dross_abi::io::write32(crate::mem::map_mmio(qmp::BASE,qmp::BYTES as u64)+offset as u64,value);Ok(())
    }
    fn barrier(&mut self) {unsafe{core::arch::asm!("dsb sy",options(nostack,preserves_flags))}}
    fn kick(&mut self)->mss::Result<()> {
        self.barrier();
        dross_abi::io::write32(crate::mem::map_mmio(qmp::IPC&!4095,4096)+(qmp::IPC&4095),1);
        self.barrier();Ok(())
    }
}
#[cfg(test)]
type OwnerIo = tests::Io;
#[cfg(test)]
fn new_io(_:Resources)->OwnerIo {tests::io()}
#[cfg(test)]
#[path="qcom_aop_tests.rs"]
mod tests;
