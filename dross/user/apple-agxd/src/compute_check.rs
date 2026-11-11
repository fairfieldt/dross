// SPDX-License-Identifier: GPL-2.0-or-later
//! Reset-bounded first compute job. No renderer admission or DMA reclamation.
use crate::{
    bootstrap::{ComputeKick, Graph},
    firmware::Probe as Firmware,
    owner::Preflight,
    payload::Payload,
    uat::{Buffer, Uat},
};
use alloc::{rc::Rc, vec::Vec};
use apple_agx::{
    bootstrap::Region,
    compute, event, mailbox, queue,
    uat::{ContextId, GpuVa},
};
use core::cell::RefCell;
use dross_abi::{Error, io, vm};
use dross_rt::{bootstrap::Bootstrap, println, sys};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug)]
pub enum Stage {
    Payload,
    Execution,
    Queue,
    Encoded,
    Published,
    Completed,
    Verified,
    Denied,
}
pub struct Check {
    pub stage: Stage,
    pub error: Option<Error>,
    pub event_seen: bool,
    pub stamp: u32,
    pub may_be_visible: bool,
}
fn protocol<T>(v: Result<T, apple_agx::Error>) -> Result<T, Error> {
    v.map_err(|_| Error::InvalidArgs)
}
fn upload(memory: &mut Uat, buffer: Buffer, bytes: &[u8]) -> Result<(), Error> {
    memory.write(buffer, 0, bytes)?;
    memory.publish_buffer(buffer, 0, bytes.len() as u64)
}
fn subregion(buffer: Buffer, offset: u64, bytes: u64) -> Result<Region, Error> {
    if offset
        .checked_add(bytes)
        .is_none_or(|end| end > buffer.len())
    {
        return Err(Error::OutOfRange);
    }
    protocol(Region::new(
        protocol(GpuVa::new(buffer.gpu_address() + offset))?,
        bytes,
    ))
}
fn payload(b: &Bootstrap) -> Result<Vec<u8>, Error> {
    let memory = b.handle("payload").ok_or(Error::NotFound)?;
    let size = sys::mem_size(memory)?;
    if !(400..=4096).contains(&size) {
        return Err(Error::InvalidArgs);
    }
    let at = sys::vm_map(memory, 0, size, 0, vm::READ)?;
    // SAFETY: the exact bounded module mapping covers this fixture; it is never DMA backing.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, 400) }.to_vec();
    sys::vm_unmap(at, size)?;
    let digest = Sha256::digest(&bytes);
    if digest[..]
        != [
            0x79, 0x75, 0xfe, 0x50, 0x79, 0x4b, 0x92, 0xfa, 0x81, 0x7a, 0xf2, 0x45, 0x93, 0x7d,
            0xb9, 0xba, 0x43, 0x28, 0xa1, 0x2d, 0x81, 0x68, 0xfe, 0x47, 0xa5, 0x04, 0xea, 0xd8,
            0xc9, 0xc6, 0xe2, 0x1a,
        ]
    {
        return Err(Error::InvalidArgs);
    }
    println!("agx compute: pinned Mesa fill payload sha256={digest:x}");
    Ok(bytes)
}
/// Called only after this epoch's queue produced an event while our pending
/// submission vote is still held. Early ASC/PPL readiness is insufficient.
fn fault_after_job(b: &Bootstrap) -> Result<Option<apple_agx::fault::Fault>, Error> {
    let memory = b.handle("gpu-fault-after-job").ok_or(Error::NotFound)?;
    if b.value_u64("gpu-fault-after-job-base") != Some(0x204017000)
        || b.value_u64("gpu-fault-after-job-size") != Some(4096)
        || sys::mem_size(memory)? != 4096
    {
        return Err(Error::InvalidArgs);
    }
    let at = sys::vm_map(memory, 0, 4096, 0, vm::READ)?;
    let word = io::read64(at + 0x30);
    sys::vm_unmap(at, 4096)?;
    let fault = apple_agx::fault::g14g(word);
    println!("agx compute: post-job fault-status={word:#x} decoded={fault:?}");
    Ok(fault)
}
impl Check {
    fn run(
        &mut self,
        b: &Bootstrap,
        report: &Preflight,
        identity: apple_agx::identity::Identity,
        space: Rc<RefCell<Uat>>,
        graph: &mut Graph,
        kit: &mut apple_rtkit::Rtkit,
    ) -> Result<(), Error> {
        let bytes = payload(b)?;
        let payload = Payload::parse(&bytes).map_err(|_| Error::InvalidArgs)?;
        {
            let memory = space.borrow();
            let mut a = alloc::vec![0; apple_agx::bootstrap::HW_CAL_A_BYTES];
            let mut c = alloc::vec![0; apple_agx::bootstrap::HW_CAL_B_BYTES];
            let mut globals = alloc::vec![0; apple_agx::bootstrap::GLOBALS_BYTES];
            memory.read_bytes(graph.calibration_a(), 0, &mut a)?;
            memory.read_bytes(graph.calibration_b(), 0, &mut c)?;
            memory.read_bytes(graph.globals(), 0, &mut globals)?;
            let calibration = protocol(apple_agx::params::Calibration::decode(&a, &c, &globals))?;
            let parameters = protocol(apple_agx::params::Parameters::new(identity, calibration))?;
            println!(
                "agx compute: actual G14G mask={:#x}, calibrated max={}kHz soft-faults={} params={}B sha256={:x}; no renderer admission",
                identity.core_mask,
                calibration.max_frequency_khz,
                calibration.shader_soft_faults,
                parameters.bytes().len(),
                Sha256::digest(parameters.bytes())
            );
        }
        let timestamp = b.handle("timestamp").ok_or(Error::NotFound)?;
        let cpu_before = sys::clock();
        let physical_before = sys::device_timestamp(timestamp)?;
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10));
        let physical_after = sys::device_timestamp(timestamp)?;
        let cpu_after = sys::clock();
        let elapsed = physical_after
            .checked_sub(physical_before)
            .ok_or(Error::OutOfRange)?;
        if !(1_000_000..500_000_000).contains(&elapsed)
            || elapsed.abs_diff(cpu_after - cpu_before) > 5_000_000
        {
            return Err(Error::OutOfRange);
        }
        println!(
            "agx compute: PASS scoped physical timestamp ns {physical_before}->{physical_after}, delta={elapsed}, scheduler-delta={}; counter controls unchanged",
            cpu_after - cpu_before
        );
        let deny = match b.value("compute-case") {
            None | Some("fill") => false,
            Some("unmapped-guard") => true,
            _ => return Err(Error::InvalidArgs),
        };
        // The pinned m1n1 builder requests soft shader faults. Such stores are
        // discarded without a Fault event or valid FAULT_INFO. Read the actual
        // copied firmware input; never infer this mode from the completion flag.
        let fault_control = space.borrow().read32(
            graph.globals(),
            apple_agx::bootstrap::GLOBALS_FAULT_CONTROL as u64,
        )?;
        if fault_control != 0xb {
            return Err(Error::NotSupported);
        }
        println!(
            "agx compute: actual Globals.fault_control={fault_control:#x}; shader soft faults enabled"
        );
        let slot = protocol(event::Slot::new(0))?;
        let expected = slot.initial_stamp().next();
        let priority = protocol(queue::Priority::new(2))?; // Aurora's default medium queue.
        let layout = protocol(queue::RingLayout::new(0x500))?;
        let generation = 1;
        let (
            output,
            preempt,
            state,
            ring,
            list,
            threshold,
            notifier,
            scratch,
            context,
            info,
            command,
            microsequence,
            shared_stamps,
            firmware_stamps,
            timestamps,
        );
        {
            let mut memory = space.borrow_mut();
            memory.prepare_execution()?;
            let shader = memory.allocate_execution_code(payload.sections[0].bytes.len())?;
            let pipeline = memory.allocate_execution_code(payload.sections[1].bytes.len())?;
            output = memory.allocate_execution_data(160)?;
            let args = memory.allocate_execution_data(payload.sections[2].bytes.len())?;
            let cdm = memory.allocate_execution_data(payload.sections[3].bytes.len())?;
            for (buffer, section) in [shader, pipeline, args, cdm]
                .into_iter()
                .zip(payload.sections)
            {
                if buffer.gpu_address() != section.address || buffer.owned_len() != 16384 {
                    return Err(Error::InvalidArgs);
                }
                upload(&mut memory, buffer, section.bytes)?;
            }
            if output.gpu_address() != payload.output
                || memory.execution_usc_base() != payload.usc_base
            {
                return Err(Error::InvalidArgs);
            }
            if deny {
                let guard = memory.execution_guard(output)?;
                let mut denied_args = payload.sections[2].bytes.to_vec();
                denied_args[..8].copy_from_slice(&(guard + 16).to_le_bytes());
                upload(&mut memory, args, &denied_args)?;
                println!(
                    "agx compute: paired single-job guard test; PTE0 confirmed, requested output={:#x}",
                    guard + 16
                );
            }
            upload(&mut memory, output, &[payload.initial; 160])?;
            preempt = memory.allocate_execution_data(compute::PREEMPT_BYTES)?;
            self.stage = Stage::Execution;
            state = memory.allocate_firmware_shared(queue::RING_STATE_BYTES)?;
            ring = memory.allocate_firmware_shared(layout.ring_bytes() as usize)?;
            context = memory.allocate_firmware_shared(queue::CONTEXT_BYTES)?;
            list = memory.allocate_firmware_shared(queue::NOTIFIER_LIST_BYTES)?;
            threshold = memory.allocate_firmware_shared(queue::THRESHOLD_BYTES)?;
            notifier = memory.allocate_firmware_private(queue::NOTIFIER_BYTES)?;
            scratch = memory.allocate_firmware_private(queue::QUEUE_SCRATCH_BYTES)?;
            info = memory.allocate_firmware_private(queue::QUEUE_INFO_BYTES)?;
            command = memory.allocate_gpu_readonly(compute::COMMAND_BYTES)?;
            microsequence = memory.allocate_firmware_private(compute::MICROSEQUENCE_BYTES)?;
            shared_stamps = memory.allocate_firmware_shared(event::STAMP_ARRAY_BYTES)?;
            firmware_stamps = memory.allocate_firmware_private(event::STAMP_ARRAY_BYTES)?;
            timestamps = memory.allocate_firmware_shared(compute::TIMESTAMP_BYTES)?;
            upload(&mut memory, state, &layout.initial_state())?;
            upload(&mut memory, context, &queue::gpu_context())?;
            upload(
                &mut memory,
                list,
                &protocol(queue::notifier_list(list.region()?))?,
            )?;
            upload(
                &mut memory,
                notifier,
                &protocol(queue::notifier(threshold.region()?, generation))?,
            )?;
            upload(&mut memory, shared_stamps, &event::initial_shared_stamps())?;
            let encoded_info = protocol(
                queue::QueueInfo {
                    layout,
                    kind: mailbox::QueueKind::Compute,
                    priority,
                    state: state.region()?,
                    ring: ring.region()?,
                    notifier_list: list.region()?,
                    gpu_scratch: scratch.region()?,
                    gpu_context: context.region()?,
                    uuid: 1,
                }
                .encode(),
            )?;
            upload(&mut memory, info, &encoded_info)?;
            self.stage = Stage::Queue;
            let attachment = [output.region()?];
            let encoded = protocol(
                compute::Job {
                    command: command.region()?,
                    microsequence: microsequence.region()?,
                    vm_slot: protocol(ContextId::new(1))?,
                    notifier: notifier.region()?,
                    queue: info.region()?,
                    stats: graph.compute_stats().region()?,
                    preempt: preempt.region()?,
                    cdm: cdm.region()?,
                    cdm_end: protocol(GpuVa::new(payload.cdm_end))?,
                    usc_exec_base: protocol(GpuVa::new(payload.usc_base))?,
                    shared_stamp: subregion(shared_stamps, slot.stamp_offset() as u64, 4)?,
                    firmware_stamp: subregion(firmware_stamps, slot.stamp_offset() as u64, 4)?,
                    expected_stamp: expected,
                    event_slot: slot,
                    event_sequence: 1,
                    generation,
                    counter: 1,
                    timestamps: timestamps.region()?,
                    attachments: &attachment,
                }
                .encode(),
            )?;
            upload(&mut memory, command, &encoded.command)?;
            upload(&mut memory, microsequence, &encoded.microsequence)?;
            upload(&mut memory, ring, &command.gpu_address().to_le_bytes())?;
            self.may_be_visible = true;
            memory.publish_execution(report)?;
            self.stage = Stage::Encoded;
            println!(
                "agx compute: VM1 prepared; info={:#x} command={:#x} microsequence={:#x} output={:#x} expected-stamp={:#x}",
                info.gpu_address(),
                command.gpu_address(),
                microsequence.gpu_address(),
                output.gpu_address(),
                expected.raw()
            );
            // No fallible preparation remains. Keep the power vote and every
            // pin through full reset, including successful first-job completion.
            graph.begin_submission(&mut memory)?;
        }
        let kick = mailbox::kick_firmware();
        kit.send(kick.endpoint(), kick.word());
        {
            let mut memory = space.borrow_mut();
            self.may_be_visible = true;
            // Aurora counts only commands whose queue publication is now committed.
            upload(&mut memory, threshold, &1u64.to_le_bytes())?;
            memory.write32(state, 0x40, 1)?;
            memory.publish_buffer(state, 0x40, 4)?;
            graph.queue_compute(
                &mut memory,
                ComputeKick {
                    info,
                    layout,
                    priority,
                    write_pointer: 1,
                    event: slot,
                    is_new: true,
                },
            )?;
        }
        self.stage = Stage::Published;
        io::dma_release();
        let doorbell = protocol(mailbox::queue_doorbell(
            priority.index(),
            mailbox::QueueKind::Compute,
        ))?;
        kit.send(doorbell.endpoint(), doorbell.word());
        let kick = mailbox::kick_firmware();
        kit.send(kick.endpoint(), kick.word());
        let until = sys::after_ms(5000);
        let mut polls = 0;
        loop {
            // Release all RefCell guards before RTKit allocation callbacks.
            kit.work();
            while let Some((ep, word)) = kit.receive() {
                if !mailbox::is_channel_event(ep, word) {
                    println!("agx compute: unexpected mailbox {ep:#x}:{word:#x}");
                    return Err(Error::NotSupported);
                }
            }
            {
                let mut memory = space.borrow_mut();
                for _ in 0..32 {
                    let Some(message) = graph.poll_event(&mut memory)? else {
                        break;
                    };
                    println!("agx compute: event={message:?}");
                    let fault = fault_after_job(b)?;
                    let guard_fault = fault.is_some_and(|f| {
                        f.context == 1
                            && !f.read
                            && f.reason == apple_agx::fault::Reason::Unmapped
                            && (payload.output + 16384..payload.output + 32768).contains(&f.address)
                    });
                    let memory_error = matches!(message,
                        event::Event::ChannelError { error:event::ChannelError::Memory,pipe:mailbox::QueueKind::Compute,slot:failed,.. } if failed==slot);
                    if deny
                        && (guard_fault
                            || matches!(message, event::Event::Fault { .. })
                            || memory_error)
                    {
                        let mut unchanged = [0; 160];
                        memory.read_bytes(output, 0, &mut unchanged)?;
                        self.stamp = memory.read32(shared_stamps, slot.stamp_offset() as u64)?;
                        if unchanged != [payload.initial; 160] {
                            return Err(Error::InvalidArgs);
                        }
                        self.event_seen = true;
                        self.stage = Stage::Denied;
                        println!(
                            "agx compute: PASS paired unmapped guard denied with explicit GPU error; original160B unchanged, stamp={:#x}; no recovery/reclaim, epoch retained",
                            self.stamp
                        );
                        return Ok(());
                    }
                    if fault.is_some() {
                        return Err(Error::InvalidArgs);
                    }
                    match message {
                        event::Event::Flag { firing, .. } if firing.contains(slot) => {
                            self.event_seen = true
                        }
                        event::Event::Flag { .. } => {}
                        _ => return Err(Error::InvalidArgs),
                    }
                }
                self.stamp = memory.read32(shared_stamps, slot.stamp_offset() as u64)?;
                let reached = self.stamp == expected.raw();
                if self.event_seen && reached {
                    if deny {
                        let mut unchanged = [0; 160];
                        memory.read_bytes(output, 0, &mut unchanged)?;
                        if unchanged != [payload.initial; 160] {
                            return Err(Error::InvalidArgs);
                        }
                        self.stage = Stage::Denied;
                        println!(
                            "agx compute: PASS paired soft-fault store discarded; event0 stamp={:#x}, original160B unchanged, target guard PTE0; no cross-VM/recovery/reclaim proof, epoch retained",
                            self.stamp
                        );
                        return Ok(());
                    }
                    break;
                }
            }
            polls += 1;
            if polls >= 6000 || sys::clock() >= until {
                let memory = space.borrow();
                println!(
                    "agx compute: timeout event={} stamp={:#x} queue-done={} queue-read={} queue-write={}",
                    self.event_seen,
                    self.stamp,
                    memory.read32(state, 0)?,
                    memory.read32(state, 0x30)?,
                    memory.read32(state, 0x40)?
                );
                return Err(Error::TimedOut);
            }
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
        }
        self.stage = Stage::Completed;
        let mut actual = [0; 160];
        let memory = space.borrow();
        memory.read_bytes(output, 0, &mut actual)?;
        if actual[..16] != [payload.initial; 16]
            || actual[144..] != [payload.initial; 16]
            || actual[16..144]
                .chunks_exact(4)
                .any(|word| u32::from_le_bytes(word.try_into().unwrap()) != payload.pattern)
        {
            println!(
                "agx compute: output/guard mismatch first={:x?} tail={:x?}",
                &actual[..32],
                &actual[128..]
            );
            return Err(Error::InvalidArgs);
        }
        self.stage = Stage::Verified;
        println!(
            "agx compute: PASS event0 stamp={:#x} expected={:#x}; all32 GPU output words={:#x}, both16-byte guards intact; epoch retained until reset",
            self.stamp,
            expected.raw(),
            payload.pattern
        );
        Ok(())
    }
}
pub fn probe(b: &Bootstrap, report: &Preflight, firmware: &mut Firmware) -> Check {
    let mut check = Check {
        stage: Stage::Payload,
        error: None,
        event_seen: false,
        stamp: 0,
        may_be_visible: false,
    };
    check.error = firmware
        .identity()
        .and_then(|identity| {
            firmware
                .with_ready(|space, graph, kit| check.run(b, report, identity, space, graph, kit))
        })
        .err();
    println!(
        "agx compute: stage={:?} error={:?} may-be-visible={}; retaining epoch",
        check.stage, check.error, check.may_be_visible
    );
    check
}
