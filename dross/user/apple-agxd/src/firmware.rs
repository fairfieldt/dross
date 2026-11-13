// SPDX-License-Identifier: GPL-2.0-or-later
//! Bounded first firmware epoch. No job submission, reclaim or stop claim.
//! Sequence follows Aurora fc0a0695 Gpu::init; see apple-agx/OPERATIONAL.md.
use crate::{bootstrap::Graph, owner::Preflight, uat::Uat};
use alloc::{boxed::Box, rc::Rc};
use apple_agx::{identity::Identity, mailbox, uat::GpuVa};
use core::cell::RefCell;
use dross_abi::{Error, io, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, pci::DmaBuffer, println, sys};

#[derive(Clone, Copy, Debug)]
pub enum Stage {
    Inputs,
    Identity,
    TablesPrepared,
    GraphPrepared,
    RootsPublished,
    Management,
    Endpoints,
    Initdata,
    InitializeConsumed,
    IdleUpdateConsumed,
}

struct Allocator(Rc<RefCell<Uat>>);
impl apple_rtkit::DmaAllocator for Allocator {
    fn allocate(&mut self, bytes: usize, access: u64) -> Result<DmaBuffer, Error> {
        let buffer = self.0.borrow_mut().allocate_rtkit(bytes, access)?;
        println!(
            "agx firmware: RTKit requested={bytes:#x} owned={:#x} gpu={:#x}",
            buffer.owned_len(),
            buffer.gpu_address()
        );
        Ok(DmaBuffer {
            mem: buffer.memory(),
            domain: Handle(0), // UAT is managed by this owner, not kernel DART.
            ptr: buffer.cpu_address(),
            iova: buffer.gpu_address(),
            len: usize::try_from(buffer.owned_len()).map_err(|_| Error::OutOfRange)?,
        })
    }
}

/// Everything published in this epoch stays reachable until full machine reset.
/// Kernel PrivateDma pins also survive process failure. Dropping an RPC, handle,
/// or Rust value is never proof of firmware quiescence.
pub struct Probe {
    pub stage: Stage,
    pub error: Option<Error>,
    pub channel_events: u32,
    identity: Option<Identity>,
    space: Option<Rc<RefCell<Uat>>>,
    graph: Option<Graph>,
    kit: Option<apple_rtkit::Rtkit>,
    mailbox_memory: Option<Handle>,
    mailbox_address: u64,
}
impl Probe {
    pub(crate) fn identity(&self) -> Result<Identity, Error> {
        self.identity.ok_or(Error::NotFound)
    }
    pub(crate) fn with_ready<T>(
        &mut self,
        action: impl FnOnce(Rc<RefCell<Uat>>, &mut Graph, &mut apple_rtkit::Rtkit) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if self.error.is_some() || !matches!(self.stage, Stage::IdleUpdateConsumed) {
            return Err(Error::Busy);
        }
        action(
            self.space.as_ref().ok_or(Error::NotFound)?.clone(),
            self.graph.as_mut().ok_or(Error::NotFound)?,
            self.kit.as_mut().ok_or(Error::NotFound)?,
        )
    }
    fn new() -> Self {
        Self {
            stage: Stage::Inputs,
            error: None,
            channel_events: 0,
            identity: None,
            space: None,
            graph: None,
            kit: None,
            mailbox_memory: None,
            mailbox_address: 0,
        }
    }
    fn run(&mut self, b: &Bootstrap, report: &Preflight) -> Result<(), Error> {
        self.identity = Some(query_identity(b)?);
        self.stage = Stage::Identity;
        if b.value_u64("mailbox-base") != Some(0x206408000)
            || b.value_u64("mailbox-size") != Some(4096)
        {
            return Err(Error::NotSupported);
        }
        self.map_mailbox(b)?;
        let space = Rc::new(RefCell::new(Uat::prepare(b, report)?));
        self.space = Some(space.clone());
        self.stage = Stage::TablesPrepared;
        self.graph = Some(Graph::build(&mut space.borrow_mut(), b)?);
        self.stage = Stage::GraphPrepared;
        self.graph.as_ref().unwrap().log_layout();
        space.borrow_mut().publish_context0(report)?;
        self.stage = Stage::RootsPublished;
        println!(
            "agx firmware: context0 published; {} owned table pages, {:#x} pinned bytes",
            space.borrow().table_pages(),
            space.borrow().owned_bytes()
        );
        let token = self
            .graph
            .as_mut()
            .ok_or(Error::NotFound)?
            .queue_initialize(&mut space.borrow_mut())?;
        self.kit = Some(apple_rtkit::Rtkit::with_allocator(
            self.mailbox_address,
            Some(Box::new(Allocator(space.clone()))),
            (0, 0), // No firmware-provided address confers CPU mapping authority.
        ));
        self.stage = Stage::Management;
        self.kit.as_ref().unwrap().send(0, (6 << 52) | 0x220);
        let until = sys::after_ms(5000);
        loop {
            self.work()?;
            let kit = self.kit.as_ref().unwrap();
            if kit.ap == 0x20 && kit.iop == 0x20 {
                break;
            }
            if sys::clock() >= until {
                return Err(Error::TimedOut);
            }
            pause();
        }
        self.stage = Stage::Endpoints;
        let kit = self.kit.as_ref().unwrap();
        for endpoint in [mailbox::FIRMWARE_ENDPOINT, mailbox::DOORBELL_ENDPOINT] {
            kit.send(0, (5 << 52) | (u64::from(endpoint) << 32) | 2);
        }
        let graph = self.graph.as_ref().ok_or(Error::NotFound)?;
        let address = GpuVa::new(graph.initdata_gpu_address()).map_err(|_| Error::InvalidArgs)?;
        self.send(mailbox::initdata(address));
        self.stage = Stage::Initdata;
        self.send(mailbox::device_control());
        self.send(mailbox::kick_firmware());
        self.wait_consumed(token)?;
        self.stage = Stage::InitializeConsumed;
        println!("agx firmware: DeviceControl Initialize consumed at {token}");
        let token = self
            .graph
            .as_mut()
            .ok_or(Error::NotFound)?
            .queue_idle_timestamp_update(&mut space.borrow_mut())?;
        self.send(mailbox::device_control());
        self.send(mailbox::kick_firmware());
        self.wait_consumed(token)?;
        self.stage = Stage::IdleUpdateConsumed;
        println!(
            "agx firmware: UpdateIdleTS consumed at {token}, {} channel events; no GPU jobs submitted",
            self.channel_events
        );
        Ok(())
    }
    fn map_mailbox(&mut self, b: &Bootstrap) -> Result<(), Error> {
        let memory = sys::mem_physical(
            b.handle("mailbox").ok_or(Error::NotFound)?,
            0x206408000,
            4096,
        )?;
        self.mailbox_memory = Some(memory);
        self.mailbox_address = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE)?;
        Ok(())
    }
    /// The epoch for the next run (RESTART.md): the UAT with its settled client ledger, the graph and RTKit.
    /// Only a ready epoch, between RTKit messages.
    pub(crate) fn hand_over(&self, out: &mut dross_rt::service::Writer) -> Result<(), Error> {
        if self.error.is_some() || !matches!(self.stage, Stage::IdleUpdateConsumed) {
            return Err(Error::Busy);
        }
        self.space.as_ref().ok_or(Error::NotFound)?.borrow().export(out)?;
        self.graph.as_ref().ok_or(Error::NotFound)?.export(out);
        if !self.kit.as_ref().ok_or(Error::NotFound)?.hand_over(out) {
            return Err(Error::Busy);
        }
        Ok(())
    }
    /// The epoch an earlier run handed over, on its still-running firmware (preflight_adopted). Nothing is
    /// started or published again; one UpdateIdleTS proves the firmware answers before any client is admitted.
    fn adopt(&mut self, b: &Bootstrap, report: &Preflight, from: &mut dross_rt::service::Reader) -> Result<(), Error> {
        self.identity = Some(query_identity(b)?);
        self.stage = Stage::Identity;
        if b.value_u64("mailbox-base") != Some(0x206408000) || b.value_u64("mailbox-size") != Some(4096) {
            return Err(Error::NotSupported);
        }
        self.map_mailbox(b)?;
        let space = Rc::new(RefCell::new(Uat::adopt(b, report, from)?));
        self.space = Some(space.clone());
        self.stage = Stage::TablesPrepared;
        self.graph = Some(Graph::adopt(&space.borrow(), from)?);
        self.stage = Stage::RootsPublished;
        let storage = |iova: u64, len: usize| {
            let buffer = space.borrow().recorded(iova).ok()?;
            Some(DmaBuffer {
                mem: buffer.memory(),
                domain: Handle(0),
                ptr: buffer.cpu_address(),
                iova: buffer.gpu_address(),
                len: usize::try_from(buffer.owned_len()).ok().filter(|owned| *owned == len)?,
            })
        };
        let allocator = Some(Box::new(Allocator(space.clone())) as Box<dyn apple_rtkit::DmaAllocator>);
        self.kit = Some(apple_rtkit::Rtkit::resume_owned(self.mailbox_address, allocator, (0, 0), from, storage).ok_or(Error::InvalidArgs)?);
        self.stage = Stage::InitializeConsumed;
        let token = self
            .graph
            .as_mut()
            .ok_or(Error::NotFound)?
            .queue_idle_timestamp_update(&mut space.borrow_mut())?;
        self.send(mailbox::device_control());
        self.send(mailbox::kick_firmware());
        self.wait_consumed(token)?;
        self.stage = Stage::IdleUpdateConsumed;
        println!("agx firmware: adopted epoch answers; UpdateIdleTS consumed at {token}");
        Ok(())
    }
    fn send(&self, message: mailbox::Message) {
        self.kit
            .as_ref()
            .expect("prepared RTKit")
            .send(message.endpoint(), message.word());
    }
    fn work(&mut self) -> Result<(), Error> {
        let kit = self.kit.as_mut().ok_or(Error::NotFound)?;
        kit.work();
        while let Some((endpoint, word)) = kit.receive() {
            if !mailbox::is_channel_event(endpoint, word) {
                println!("agx firmware: unsupported application message {endpoint:#x}:{word:#x}");
                return Err(Error::NotSupported);
            }
            self.channel_events = self
                .channel_events
                .checked_add(1)
                .ok_or(Error::OutOfRange)?;
        }
        Ok(())
    }
    fn wait_consumed(&mut self, token: u32) -> Result<(), Error> {
        let until = sys::after_ms(5000);
        loop {
            self.work()?;
            if self
                .graph
                .as_ref()
                .ok_or(Error::NotFound)?
                .device_control_consumed(&self.space.as_ref().unwrap().borrow(), token)?
            {
                return Ok(());
            }
            if sys::clock() >= until {
                return Err(Error::TimedOut);
            }
            pause();
        }
    }
}
fn pause() {
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
}
fn readonly_page(b: &Bootstrap, name: &str, physical: u64) -> Result<u64, Error> {
    let memory = b.handle(name).ok_or(Error::NotFound)?;
    if b.value_u64(&alloc::format!("{name}-base")) != Some(physical)
        || b.value_u64(&alloc::format!("{name}-size")) != Some(4096)
        || sys::mem_size(memory)? != 4096
    {
        return Err(Error::InvalidArgs);
    }
    match sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE) {
        Err(Error::AccessDenied) => {}
        Ok(at) => {
            let _ = sys::vm_unmap(at, 4096);
            return Err(Error::AccessDenied);
        }
        Err(error) => return Err(error),
    }
    sys::vm_map(memory, 0, 4096, 0, vm::READ)
}
fn query_identity(b: &Bootstrap) -> Result<Identity, Error> {
    let id_page = readonly_page(b, "gpu-id", 0x204d04000)?;
    let registers = [0, 8, 0x10, 0x14, 0x18, 0x1c].map(|offset| io::read32(id_page + offset));
    sys::vm_unmap(id_page, 4096)?;
    let cores = readonly_page(b, "gpu-cores", 0x204d01000)?;
    let masks = [io::read32(cores + 0x500), io::read32(cores + 0x514)];
    sys::vm_unmap(cores, 4096)?;
    // ASC/PPL readiness does not establish that the GPU core domain is powered.
    // Reading SGX fault status here caused an external abort in the first native
    // epoch; query that domain only after its power prerequisites are proven.
    println!("agx identity: registers={registers:#x?} masks={masks:#x?}; query pages deny writes");
    let identity = Identity::decode(
        registers[0],
        registers[2],
        registers[3],
        registers[5],
        masks,
    )
    .map_err(|_| Error::NotSupported)?;
    println!("agx identity: {identity:?}");
    Ok(identity)
}
/// A restarted owner's epoch: the one an earlier run handed over (RESTART.md).
pub fn adopt(b: &Bootstrap, report: &Preflight, from: &mut dross_rt::service::Reader) -> Probe {
    let mut probe = Probe::new();
    probe.error = probe.adopt(b, report, from).err();
    println!("agx firmware: adopted stage={:?} error={:?}", probe.stage, probe.error);
    probe
}
pub fn probe(b: &Bootstrap, report: &Preflight) -> Probe {
    let mut probe = Probe::new();
    probe.error = probe.run(b, report).err();
    println!(
        "agx firmware: stage={:?} error={:?}; retaining epoch until full watchdog reset",
        probe.stage, probe.error
    );
    probe
}
