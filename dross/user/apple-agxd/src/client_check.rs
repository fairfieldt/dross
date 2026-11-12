// SPDX-License-Identifier: GPL-2.0-or-later
//! Reset-bounded native VM/BO/cache-retirement check. No GPU job is exposed.
//! This proves metadata transport and idle unmap, not shader isolation or
//! reclamation after execution. Failure keeps every uncertain pin until reset.
use crate::{
    bo,
    bootstrap::Graph,
    firmware::Probe as Firmware,
    owner::Preflight,
    uat::{self, Uat},
};
use alloc::rc::Rc;
use apple_agx::mailbox;
use core::cell::RefCell;
use dross_abi::{Error, rights, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};

const PAGE: u64 = 16384;
const BYTES: u64 = (16 << 20) + PAGE;
const ADDRESS: u64 = 0x1500000000;

#[derive(Clone, Copy, Debug)]
pub enum Stage {
    Inputs,
    Backing,
    Contexts,
    Mappings,
    Alias,
    Retirement,
    Verified,
}
pub struct Check {
    pub stage: Stage,
    pub error: Option<Error>,
}

fn import(space: &mut Uat, scope: Handle, bytes: u64) -> Result<uat::BackingId, Error> {
    let value = match bo::Buffer::prepare(&mut bo::Native, scope, bytes) {
        Ok(value) => value,
        Err(failure) => {
            // Private pin custody survives this reset-bounded check. Do not
            // turn a fallible preparation into an implicit reclaim.
            let error = failure.error;
            core::mem::forget(failure.backing);
            return Err(error);
        }
    };
    space.import_bo(value).map_err(|failure| {
        let error = failure.error;
        core::mem::forget(failure.backing);
        error
    })
}
fn send(kit: &apple_rtkit::Rtkit, message: mailbox::Message) {
    kit.send(message.endpoint(), message.word());
}
fn pump(kit: &mut apple_rtkit::Rtkit) -> Result<(), Error> {
    kit.work();
    while let Some((endpoint, word)) = kit.receive() {
        if !mailbox::is_channel_event(endpoint, word) {
            return Err(Error::NotSupported);
        }
    }
    Ok(())
}
fn retire(
    space: &Rc<RefCell<Uat>>,
    graph: &mut Graph,
    kit: &mut apple_rtkit::Rtkit,
    report: &Preflight,
    id: uat::UnmapId,
) -> Result<(), Error> {
    let deadline = sys::after_ms(2000);
    let mut pending = None;
    loop {
        pump(kit)?;
        if let Some(request) = pending {
            let consumer = graph.firmware_control_consumer(&space.borrow())?;
            space
                .borrow_mut()
                .observe_firmware_flush_consumer(request, consumer)?;
        }
        let progress = space.borrow_mut().advance_unmap(report, id)?;
        match progress {
            uat::UnmapProgress::Complete => return Ok(()),
            uat::UnmapProgress::NeedsFirmwareFlush(request) => {
                if pending.is_some_and(|old: uat::FlushRequest| old.sequence == request.sequence) {
                    return Err(Error::InvalidArgs);
                }
                let target =
                    graph.queue_firmware_control(&mut space.borrow_mut(), request.packet)?;
                space.borrow_mut().firmware_flush_queued(request, target)?;
                println!(
                    "agx clients: actual FWCtl queued seq={} slot={} bytes={:#x} consumer-target={target}",
                    request.sequence, request.slot, request.bytes
                );
                pending = Some(request);
                send(kit, mailbox::firmware_control());
                send(kit, mailbox::kick_firmware());
            }
            uat::UnmapProgress::WaitingFirmware => (),
        }
        if sys::clock() >= deadline {
            space.borrow_mut().quarantine_unmap(id, Error::TimedOut)?;
            return Err(Error::TimedOut);
        }
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
    }
}
impl Check {
    fn run(
        &mut self,
        b: &Bootstrap,
        report: &Preflight,
        space: Rc<RefCell<Uat>>,
        graph: &mut Graph,
        kit: &mut apple_rtkit::Rtkit,
    ) -> Result<(), Error> {
        let scope = b.handle("dma").ok_or(Error::NotFound)?;
        let config = uat::VmConfig::new(0x4000000000, 0x4020000000)?;
        let (a, bv, ba, bb, client, cpu, meta, stamp);
        {
            let mut memory = space.borrow_mut();
            a = memory.create_vm(config)?;
            bv = memory.create_vm(config)?;
            if a.slot() == bv.slot() || a.slot() == 0 || bv.slot() == 0 {
                return Err(Error::InvalidArgs);
            }
            ba = import(&mut memory, scope, BYTES)?;
            bb = import(&mut memory, scope, BYTES)?;
            let ca = memory.backing_cpu_address(ba)?;
            let cb = memory.backing_cpu_address(bb)?;
            // SAFETY: the actual ordinary Memory views span the complete BOs;
            // no queue or firmware pointer refers to either buffer.
            unsafe {
                core::slice::from_raw_parts_mut(ca as *mut u8, BYTES as usize).fill(0x19);
                core::slice::from_raw_parts_mut(cb as *mut u8, BYTES as usize).fill(0x52);
            }
            memory.publish_backing(ba, 0, BYTES)?;
            memory.publish_backing(bb, 0, BYTES)?;
            self.stage = Stage::Backing;
            for (id, backing) in [(a, ba), (bv, bb)] {
                memory.map_bo(
                    id,
                    backing,
                    uat::MapRequest {
                        address: ADDRESS,
                        offset: 0,
                        bytes: BYTES,
                        access: uat::GpuAccess::ReadWrite,
                        single_page: false,
                    },
                )?;
            }
            self.stage = Stage::Mappings;
            memory.publish_vm(report, a)?;
            memory.publish_vm(report, bv)?;
            self.stage = Stage::Contexts;
            println!(
                "agx clients: two owned VM slots {}/{} use equal VA{ADDRESS:#x} and distinct composed{}B backing; no GPU job",
                a.slot(),
                bv.slot(),
                BYTES
            );
            client = sys::dup(
                memory.ordinary_memory(ba)?,
                rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
            )?;
            cpu = sys::vm_map(client, 0, BYTES, 0, vm::READ)?;
            stamp = memory.map_timestamp(ba, 16 << 20, PAGE)?;
            meta = memory.allocate_firmware_owner(0x80, PAGE, uat::OwnerRole::FirmwarePrivate)?;
            memory.write_owner(meta, 0, &[0xa6; 0x80])?;
            memory.publish_owner(meta, 0, 0x80)?;
            self.stage = Stage::Alias;
            graph.begin_device_operation(&mut memory)?;
        }
        self.stage = Stage::Retirement;
        let ma = space.borrow_mut().begin_unmap(a, ADDRESS, BYTES)?;
        retire(&space, graph, kit, report, ma)?;
        if space.borrow_mut().release_backing(ba) != Err(Error::Busy) {
            return Err(Error::InvalidArgs);
        }
        let ts = space.borrow_mut().begin_owner_unmap(stamp.mapping)?;
        retire(&space, graph, kit, report, ts)?;
        space.borrow_mut().release_backing(ba)?;
        // The separate ordinary read-only client reference remains valid after
        // UAT removal and private-pin release, including the composed tail.
        // SAFETY: this still-live client mapping owns its ordinary Memory refs.
        if unsafe { core::slice::from_raw_parts(cpu as *const u8, BYTES as usize) }
            .iter()
            .any(|v| *v != 0x19)
        {
            return Err(Error::InvalidArgs);
        }
        sys::vm_unmap(cpu, BYTES)?;
        sys::close(client)?;
        let mb = space.borrow_mut().begin_unmap(bv, ADDRESS, BYTES)?;
        retire(&space, graph, kit, report, mb)?;
        space.borrow_mut().release_backing(bb)?;
        let m = space.borrow_mut().begin_owner_unmap(meta.mapping())?;
        retire(&space, graph, kit, report, m)?;
        space.borrow_mut().release_backing(meta.backing())?;
        // Keep the same live VM and warmed VA paths. This exercises existing
        // same-tree reuse, never reuse of a retired VM's physical tables.
        let retained = (space.borrow().table_pages(), space.borrow().owned_bytes());
        for cycle in 0..16 {
            let backing = import(&mut space.borrow_mut(), scope, BYTES)?;
            space.borrow_mut().map_bo(
                a,
                backing,
                uat::MapRequest {
                    address: ADDRESS,
                    offset: 0,
                    bytes: BYTES,
                    access: uat::GpuAccess::ReadWrite,
                    single_page: false,
                },
            )?;
            let unmap = space.borrow_mut().begin_unmap(a, ADDRESS, BYTES)?;
            retire(&space, graph, kit, report, unmap)?;
            space.borrow_mut().release_backing(backing)?;
            let owner = space.borrow_mut().allocate_firmware_owner(
                0x80,
                PAGE,
                uat::OwnerRole::FirmwarePrivate,
            )?;
            space.borrow_mut().write_owner(owner, 0, &[0x73; 0x80])?;
            space.borrow_mut().publish_owner(owner, 0, 0x80)?;
            let unmap = space.borrow_mut().begin_owner_unmap(owner.mapping())?;
            retire(&space, graph, kit, report, unmap)?;
            space.borrow_mut().release_backing(owner.backing())?;
            let memory = space.borrow();
            if (memory.table_pages(), memory.owned_bytes()) != retained {
                return Err(Error::InvalidArgs);
            }
            println!(
                "agx clients: stable VM cycle={cycle} slot={} tables={} retained-bytes={}",
                a.slot(),
                retained.0,
                retained.1
            );
        }
        space.borrow_mut().retire_vm(report, a)?;
        space.borrow_mut().retire_vm(report, bv)?;
        graph.owner_finish_device_operation(&mut space.borrow_mut())?;
        self.stage = Stage::Verified;
        println!(
            "agx clients: PASS idle VM/BO aliases, composed tail, real slot64 FWCtl/state2 teardown and ordinary client lifetime; no GPU execution/isolation proof, epoch retained until reset"
        );
        Ok(())
    }
}
pub fn probe(b: &Bootstrap, report: &Preflight, firmware: &mut Firmware) -> Check {
    let mut check = Check {
        stage: Stage::Inputs,
        error: None,
    };
    check.error = firmware
        .with_ready(|space, graph, kit| check.run(b, report, space, graph, kit))
        .err();
    println!(
        "agx clients: stage={:?} error={:?}; all uncertainty retained until full watchdog reset",
        check.stage, check.error
    );
    check
}
