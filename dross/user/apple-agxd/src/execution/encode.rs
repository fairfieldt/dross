// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use crate::uat::{OwnerRole, VmId};
use apple_agx::{
    compute, mailbox,
    uat::{ContextId, GpuVa},
};

fn one_time(binding: submission::Timestamp, resolved: Option<ResolvedTime>) -> Result<(), Error> {
    match (binding.object, resolved) {
        (None, None) => Ok(()),
        (Some(id), Some(time)) if time.object.handle == id.raw() => {
            let mapping = time.object.firmware_mapping;
            let start = mapping.address().canonical();
            if start < 0xffffffae10000000
                || start
                    .checked_add(mapping.size())
                    .is_none_or(|end| end > 0xffffffae14000000)
                || u64::from(binding.offset)
                    .checked_add(8)
                    .is_none_or(|end| end > mapping.size())
            {
                return Err(Error::OutOfRange);
            }
            Ok(())
        }
        _ => Err(Error::AccessDenied),
    }
}
fn pair(bindings: submission::Timestamps, times: [Option<ResolvedTime>; 2]) -> Result<(), Error> {
    one_time(bindings.start, times[0])?;
    one_time(bindings.end, times[1])
}
pub(super) fn validate_times(plan: &Plan, times: &[ResolvedCommandTimes]) -> Result<(), Error> {
    if plan.commands().len() != times.len() {
        return Err(Error::InvalidArgs);
    }
    for (command, times) in plan.commands().iter().zip(times) {
        match (command.operation(), *times) {
            (Operation::Compute { timestamps, .. }, ResolvedCommandTimes::Compute(times)) => {
                pair(*timestamps, times)?
            }
            (
                Operation::Render { timestamps, .. },
                ResolvedCommandTimes::Render { vertex, fragment },
            ) => {
                pair(timestamps[0], vertex)?;
                pair(timestamps[1], fragment)?;
            }
            _ => return Err(Error::WrongType),
        }
    }
    Ok(())
}
fn owner(
    memory: &mut Uat,
    all: &mut Vec<OwnerBuffer>,
    vm: VmId,
    bytes: u64,
    role: OwnerRole,
) -> Result<OwnerBuffer, Error> {
    all.try_reserve(1).map_err(|_| Error::NoMemory)?;
    let buffer = match role {
        OwnerRole::GpuShared | OwnerRole::GpuFirmwareCached => {
            memory.allocate_owner(vm, bytes, LOWER_ALIGN, role)?
        }
        _ => memory.allocate_firmware_owner(bytes, UPPER_ALIGN, role)?,
    };
    all.push(buffer);
    // Fresh backing is logically zeroed; publish that complete image as well
    // as later populated fields before firmware/GPU can reference it.
    memory.publish_owner(buffer, 0, buffer.len())?;
    Ok(buffer)
}
/// Per-command metadata. A completed job's buffers stay mapped in their queue's
/// spare pool (see `Metadata::recycle`); a request of the same role and size takes
/// one back, zeroed, instead of mapping fresh backing.
fn meta(
    memory: &mut Uat,
    spare: &mut Vec<Spare>,
    all: &mut Metadata,
    vm: VmId,
    bytes: u64,
    role: OwnerRole,
) -> Result<OwnerBuffer, Error> {
    all.buffers.try_reserve(1).map_err(|_| Error::NoMemory)?;
    all.keys.try_reserve(1).map_err(|_| Error::NoMemory)?;
    let buffer = match spare
        .iter()
        .position(|s| s.role == role && s.bytes == bytes)
    {
        Some(index) => {
            let buffer = spare.swap_remove(index).buffer;
            if let Err(error) = memory.zero_owner(buffer, 0, buffer.len()) {
                // Still mapped and idle: leave it for queue retirement to unmap.
                spare.push(Spare {
                    role,
                    bytes,
                    buffer,
                });
                return Err(error);
            }
            buffer
        }
        None => match role {
            OwnerRole::GpuShared | OwnerRole::GpuFirmwareCached => {
                memory.allocate_owner(vm, bytes, LOWER_ALIGN, role)?
            }
            _ => memory.allocate_firmware_owner(bytes, UPPER_ALIGN, role)?,
        },
    };
    all.buffers.push(buffer);
    all.keys.push((role, bytes));
    memory.publish_owner(buffer, 0, buffer.len())?;
    Ok(buffer)
}
fn upload(memory: &mut Uat, buffer: OwnerBuffer, bytes: &[u8]) -> Result<(), Error> {
    memory.write_owner(buffer, 0, bytes)?;
    memory.publish_owner(buffer, 0, bytes.len() as u64)
}
fn leases(memory: &mut Uat, buffers: &[OwnerBuffer]) -> Result<OwnerUseLease, Error> {
    let mut ids = Vec::new();
    ids.try_reserve_exact(buffers.len())
        .map_err(|_| Error::NoMemory)?;
    ids.extend(buffers.iter().map(|buffer| buffer.mapping()));
    memory.begin_owner_use(&ids)
}
fn free_slot<const N: usize>(slots: &mut [bool; N]) -> Result<usize, Error> {
    let index = slots
        .iter()
        .position(|slot| !slot)
        .ok_or(Error::NoResources)?;
    slots[index] = true;
    Ok(index)
}
fn pipe(
    memory: &mut Uat,
    buffers: &mut Vec<OwnerBuffer>,
    vm: VmId,
    kind: QueueKind,
    slot: event::Slot,
    priority: queue::Priority,
    context: OwnerBuffer,
    list: OwnerBuffer,
    generation: u32,
) -> Result<Pipe, Error> {
    use OwnerRole::*;
    let layout = protocol(queue::RingLayout::new(RING_ENTRIES))?;
    let state = owner(
        memory,
        buffers,
        vm,
        queue::RING_STATE_BYTES as u64,
        FirmwareShared,
    )?;
    let ring = owner(memory, buffers, vm, layout.ring_bytes(), FirmwareShared)?;
    let scratch = owner(
        memory,
        buffers,
        vm,
        queue::QUEUE_SCRATCH_BYTES as u64,
        FirmwarePrivate,
    )?;
    let info = owner(
        memory,
        buffers,
        vm,
        queue::QUEUE_INFO_BYTES as u64,
        FirmwarePrivate,
    )?;
    upload(memory, state, &layout.initial_state())?;
    let bytes = protocol(
        queue::QueueInfo {
            layout,
            kind,
            priority,
            state: state.region()?,
            ring: ring.region()?,
            notifier_list: list.region()?,
            gpu_scratch: scratch.region()?,
            gpu_context: context.region()?,
            uuid: generation,
        }
        .encode(),
    )?;
    upload(memory, info, &bytes)?;
    Ok(Pipe {
        kind,
        slot,
        state,
        ring,
        info,
        scratch,
        wptr: 0,
        stamp: slot.initial_stamp(),
        sequence: 0,
        pending: 0,
        new: true,
    })
}
fn make_queue(
    engine: &mut Engine<'_>,
    q: &QueueRef,
    slots: [event::Slot; 3],
    buffer_slot: render::BufferSlot,
) -> Result<QueueMemory, Error> {
    use OwnerRole::*;
    let q = q.borrow();
    let vm = q.vm;
    let mut memory = engine.space.borrow_mut();
    let mut buffers = Vec::new();
    let context = owner(
        &mut memory,
        &mut buffers,
        vm,
        queue::CONTEXT_BYTES as u64,
        FirmwareShared,
    )?;
    let list = owner(
        &mut memory,
        &mut buffers,
        vm,
        queue::NOTIFIER_LIST_BYTES as u64,
        FirmwareShared,
    )?;
    let threshold = owner(&mut memory, &mut buffers, vm, 8, FirmwareShared)?;
    let notifier = owner(
        &mut memory,
        &mut buffers,
        vm,
        queue::NOTIFIER_BYTES as u64,
        FirmwarePrivate,
    )?;
    let shared = owner(
        &mut memory,
        &mut buffers,
        vm,
        event::STAMP_ARRAY_BYTES as u64,
        FirmwareShared,
    )?;
    let stamps = owner(
        &mut memory,
        &mut buffers,
        vm,
        event::STAMP_ARRAY_BYTES as u64,
        FirmwarePrivate,
    )?;
    upload(&mut memory, context, &queue::gpu_context())?;
    upload(
        &mut memory,
        list,
        &protocol(queue::notifier_list(list.region()?))?,
    )?;
    upload(
        &mut memory,
        notifier,
        &protocol(queue::notifier(threshold.region()?, q.generation))?,
    )?;
    upload(&mut memory, shared, &event::initial_shared_stamps())?;
    let p0 = pipe(
        &mut memory,
        &mut buffers,
        vm,
        PIPE_KINDS[0],
        slots[0],
        q.priority,
        context,
        list,
        q.generation,
    )?;
    let p1 = pipe(
        &mut memory,
        &mut buffers,
        vm,
        PIPE_KINDS[1],
        slots[1],
        q.priority,
        context,
        list,
        q.generation,
    )?;
    let p2 = pipe(
        &mut memory,
        &mut buffers,
        vm,
        PIPE_KINDS[2],
        slots[2],
        q.priority,
        context,
        list,
        q.generation,
    )?;
    let capacity =
        render::TvbCapacity::new(render::TYPICAL_MAX_BLOCKS, render::TYPICAL_MAX_BLOCKS / 3)
            .map_err(|_| Error::InvalidArgs)?;
    let info = owner(
        &mut memory,
        &mut buffers,
        vm,
        render::TVB_INFO_BYTES as u64,
        FirmwarePrivate,
    )?;
    let pages = owner(
        &mut memory,
        &mut buffers,
        vm,
        capacity.page_list_bytes(),
        GpuFirmwareCached,
    )?;
    let block_list = owner(
        &mut memory,
        &mut buffers,
        vm,
        capacity.block_list_bytes(),
        GpuFirmwareCached,
    )?;
    let control = owner(
        &mut memory,
        &mut buffers,
        vm,
        render::TVB_CONTROL_BYTES as u64,
        FirmwareShared,
    )?;
    let counter = owner(&mut memory, &mut buffers, vm, 0x40, FirmwareShared)?;
    let stats = owner(&mut memory, &mut buffers, vm, 0x40, FirmwareShared)?;
    let kernel = owner(
        &mut memory,
        &mut buffers,
        vm,
        render::KERNEL_BUFFER_BYTES as u64,
        FirmwareShared,
    )?;
    let mut blocks = Vec::new();
    blocks.try_reserve_exact(8).map_err(|_| Error::NoMemory)?;
    for _ in 0..8 {
        blocks.push(owner(
            &mut memory,
            &mut buffers,
            vm,
            render::TVB_BLOCK_BYTES,
            GpuShared,
        )?);
    }
    let regions: Vec<_> = blocks
        .iter()
        .map(|buffer| buffer.region())
        .collect::<Result<_, _>>()?;
    let mut page_bytes = alloc::vec![0; capacity.page_list_bytes() as usize];
    let mut list_bytes = alloc::vec![0; capacity.block_list_bytes() as usize];
    capacity
        .encode_fresh_lists(&regions, &mut page_bytes, &mut list_bytes)
        .map_err(|_| Error::InvalidArgs)?;
    upload(&mut memory, pages, &page_bytes)?;
    upload(&mut memory, block_list, &list_bytes)?;
    upload(&mut memory, control, &render::block_control(8))?;
    upload(&mut memory, stats, &render::buffer_stats())?;
    let bytes = render::TvbInfo {
        capacity,
        initial_blocks: 8,
        page_list: pages.region()?,
        block_list: block_list.region()?,
        block_control: control.region()?,
        counter: counter.region()?,
    }
    .encode()
    .map_err(|_| Error::InvalidArgs)?;
    upload(&mut memory, info, &bytes)?;
    let lease = leases(&mut memory, &buffers)?;
    Ok(QueueMemory {
        pipes: [p0, p1, p2],
        context,
        notifier_list: list,
        notifier,
        threshold,
        shared_stamps: shared,
        firmware_stamps: stamps,
        tvb: Tvb {
            slot: buffer_slot,
            capacity,
            info,
            pages,
            list: block_list,
            control,
            counter,
            stats,
            kernel,
            blocks,
            initialized: false,
        },
        buffers,
        spare: Vec::new(),
        leases: alloc::vec![lease],
        threshold_value: 0,
        counter: 0,
    })
}
pub(super) fn materialize(engine: &mut Engine<'_>, q: &QueueRef) -> Result<Progress, Failure> {
    if let Some(error) = engine.failed {
        return Err(Failure::Unknown(error));
    }
    if engine.active.is_some() || !engine.jobs.is_empty() {
        return Ok(Progress::Pending);
    }
    {
        let q = q.borrow();
        if q.closing || q.retired {
            return Err(Failure::Rejected(Error::Busy));
        }
        if q.memory.is_some() {
            return Ok(Progress::Complete);
        }
    }
    // Slot reservation is host-only and rolls back before any device mutation.
    let mut reserved = Vec::new();
    for _ in 0..3 {
        match free_slot(&mut engine.event_slots) {
            Ok(id) => reserved.push(id),
            Err(error) => {
                for id in reserved {
                    engine.event_slots[id] = false;
                }
                return Err(Failure::Rejected(error));
            }
        }
    }
    let tvb = match free_slot(&mut engine.buffer_slots) {
        Ok(id) => id,
        Err(error) => {
            for id in reserved {
                engine.event_slots[id] = false;
            }
            return Err(Failure::Rejected(error));
        }
    };
    let slots = [
        protocol(event::Slot::new(reserved[0] as u32)).map_err(Failure::Rejected)?,
        protocol(event::Slot::new(reserved[1] as u32)).map_err(Failure::Rejected)?,
        protocol(event::Slot::new(reserved[2] as u32)).map_err(Failure::Rejected)?,
    ];
    let tvb =
        render::BufferSlot::new(tvb as u32).map_err(|_| Failure::Rejected(Error::InvalidArgs))?;
    let scope = Some(q.borrow().vm.slot());
    if let Err(failure) = engine.begin(OperationKey::Materialize(Rc::as_ptr(q) as usize), scope) {
        if matches!(failure, Failure::Rejected(_)) {
            for id in reserved {
                engine.event_slots[id] = false;
            }
            engine.buffer_slots[tvb.number() as usize] = false;
        }
        return Err(failure);
    }
    match make_queue(engine, q, slots, tvb) {
        Ok(memory) => q.borrow_mut().memory = Some(memory),
        Err(error) => return Err(engine.unknown(error)),
    }
    engine.finish()?;
    Ok(Progress::Complete)
}

pub(super) fn grow(
    engine: &mut Engine<'_>,
    q: &mut Queue,
    want: u32,
    active_scene: bool,
) -> Result<bool, Error> {
    let vm = q.vm;
    let data = q.memory.as_mut().ok_or(Error::Busy)?;
    let tvb = &mut data.tvb;
    let old = tvb.blocks.len() as u32;
    if want <= old {
        return Ok(false);
    }
    if want > tvb.capacity.max_blocks() {
        return Err(Error::NoMemory);
    }
    let count = (want - old) as usize;
    tvb.blocks.try_reserve(count).map_err(|_| Error::NoMemory)?;
    data.buffers
        .try_reserve(count)
        .map_err(|_| Error::NoMemory)?;
    data.leases.try_reserve(1).map_err(|_| Error::NoMemory)?;
    let mut fresh = Vec::new();
    fresh
        .try_reserve_exact(count)
        .map_err(|_| Error::NoMemory)?;
    let mut memory = engine.space.borrow_mut();
    for _ in 0..count {
        fresh.push(owner(
            &mut memory,
            &mut data.buffers,
            vm,
            render::TVB_BLOCK_BYTES,
            OwnerRole::GpuShared,
        )?);
    }
    let regions: Vec<_> = fresh
        .iter()
        .map(|buffer| buffer.region())
        .collect::<Result<_, _>>()?;
    let mut pages = alloc::vec![0;count*16];
    let mut list = alloc::vec![0;count*8];
    tvb.capacity
        .encode_append(old, &regions, &mut pages, &mut list)
        .map_err(|_| Error::InvalidArgs)?;
    // These mappings become part of persistent context custody BEFORE the
    // firmware can see either the new list entries or shared control count.
    data.leases.push(leases(&mut memory, &fresh)?);
    tvb.blocks.extend(fresh);
    memory.write_owner(tvb.pages, u64::from(old) * 16, &pages)?;
    memory.publish_owner(tvb.pages, u64::from(old) * 16, pages.len() as u64)?;
    memory.write_owner(tvb.list, u64::from(old) * 8, &list)?;
    memory.publish_owner(tvb.list, u64::from(old) * 8, list.len() as u64)?;
    memory.write_owner32(tvb.control, 0, want)?;
    memory.write_owner32(tvb.control, 4, want)?;
    memory.publish_owner(tvb.control, 0, 8)?;
    if !active_scene {
        for (offset, value) in [(0x28, want * 4), (0x30, want), (0x48, want * 4 - 1)] {
            memory.write_owner32(tvb.info, offset, value)?;
            memory.publish_owner(tvb.info, offset, 4)?;
        }
    }
    Ok(true)
}

fn attachments(source: submission::Attachments) -> Result<Vec<Region>, Error> {
    let mut output = Vec::new();
    output
        .try_reserve_exact(source.as_slice().len())
        .map_err(|_| Error::NoMemory)?;
    for item in source.as_slice() {
        output.push(region(item.address(), item.bytes())?);
    }
    Ok(output)
}
fn add_image(
    data: &mut QueueMemory,
    image: &mut CommandImage,
    pipe: usize,
    pointers: Vec<u64>,
) -> Result<(event::StampValue, u64), Error> {
    let layout = protocol(queue::RingLayout::new(RING_ENTRIES))?;
    let p = &mut data.pipes[pipe];
    let start = p.wptr;
    let mut end = start;
    for _ in &pointers {
        end = protocol(layout.next(end))?;
    }
    let last = if end == 0 { RING_ENTRIES - 1 } else { end - 1 };
    // Source Job::event_info() sees the current event sequence; next_seq()
    // increments it only after encoding the hardware command. The completion
    // stamp is nevertheless the next value. InitBuffer/barriers add no step.
    let sequence = p.sequence;
    p.stamp = p.stamp.next();
    p.sequence = p.sequence.checked_add(1).ok_or(Error::OutOfRange)?;
    image.targets.push(StageTarget {
        pipe,
        target: p.stamp,
        wptr: end,
        seen: false,
        mark: 0,
        last_index: last,
    });
    image.rings.push(RingEntries {
        pipe,
        start,
        pointers,
    });
    p.wptr = end;
    p.pending = p
        .pending
        .checked_add(image.rings.last().unwrap().pointers.len() as u32)
        .ok_or(Error::OutOfRange)?;
    Ok((p.stamp, sequence))
}
fn stage<'a>(
    data: &QueueMemory,
    target: &StageTarget,
    command: OwnerBuffer,
    micro: OwnerBuffer,
    stats: Region,
    sequence: u64,
    counter: u64,
    attachments: &'a [Region],
) -> Result<render::Stage<'a>, Error> {
    let p = &data.pipes[target.pipe];
    Ok(render::Stage {
        command: command.region()?,
        microsequence: micro.region()?,
        queue: p.info.region()?,
        stats,
        shared_stamp: sub(data.shared_stamps, p.slot.stamp_offset() as u64, 4)?,
        firmware_stamp: sub(data.firmware_stamps, p.slot.stamp_offset() as u64, 4)?,
        event: p.slot,
        target: target.target,
        event_sequence: sequence,
        counter,
        attachments,
    })
}
fn one_command(
    engine: &mut Engine<'_>,
    q: &mut Queue,
    command: &submission::Command,
    times: ResolvedCommandTimes,
    metadata: &mut Metadata,
) -> Result<CommandImage, Error> {
    use OwnerRole::*;
    let vm = q.vm;
    let generation = q.generation;
    let usc = q.usc_base;
    let data = q.memory.as_mut().ok_or(Error::Busy)?;
    let counter = data.counter;
    let count = command_steps(command.operation());
    data.counter = data.counter.checked_add(count).ok_or(Error::OutOfRange)?;
    let mut image = CommandImage {
        rings: Vec::new(),
        targets: Vec::new(),
    };
    image
        .rings
        .try_reserve_exact(2)
        .map_err(|_| Error::NoMemory)?;
    image
        .targets
        .try_reserve_exact(2)
        .map_err(|_| Error::NoMemory)?;
    let mut memory = engine.space.borrow_mut();
    match (*command.operation(), times) {
        (
            Operation::Compute {
                parameters,
                attachments: list,
                ..
            },
            ResolvedCommandTimes::Compute(times),
        ) => {
            // Source queue/compute.rs allocates a fresh zeroed preemption
            // image per command; completed GPU state is never reused as a
            // later command's initial image.
            let preempt = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                compute::PREEMPT_BYTES as u64,
                GpuShared,
            )?;
            let cmd = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                compute::COMMAND_BYTES as u64,
                FirmwareGpuReadOnly,
            )?;
            let micro = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                compute::MICROSEQUENCE_BYTES as u64,
                FirmwarePrivate,
            )?;
            let timestamp = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                compute::TIMESTAMP_BYTES as u64,
                FirmwareShared,
            )?;
            let (target, seq) = add_image(data, &mut image, 2, alloc::vec![cmd.gpu_address()])?;
            let pipe = &data.pipes[2];
            let attached = attachments(list)?;
            let encoded = compute::FullJob {
                job: compute::Job {
                    command: cmd.region()?,
                    microsequence: micro.region()?,
                    vm_slot: protocol(ContextId::new(vm.slot()))?,
                    notifier: data.notifier.region()?,
                    queue: pipe.info.region()?,
                    stats: engine.graph.compute_stats().region()?,
                    preempt: preempt.region()?,
                    cdm: region(
                        parameters.cdm_base,
                        (parameters.cdm_end - parameters.cdm_base).max(4),
                    )?,
                    cdm_end: protocol(GpuVa::new(parameters.cdm_end))?,
                    usc_exec_base: protocol(GpuVa::new(usc))?,
                    shared_stamp: sub(data.shared_stamps, pipe.slot.stamp_offset() as u64, 4)?,
                    firmware_stamp: sub(data.firmware_stamps, pipe.slot.stamp_offset() as u64, 4)?,
                    expected_stamp: target,
                    event_slot: pipe.slot,
                    event_sequence: seq,
                    generation,
                    counter,
                    timestamps: timestamp.region()?,
                    attachments: &attached,
                },
                parameters,
                user_timestamps: times.map(|time| time.map(|time| time.object)),
                flush_stamps: true,
            }
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
            upload(&mut memory, cmd, &encoded.command)?;
            upload(&mut memory, micro, &encoded.microsequence)?;
        }
        (
            Operation::Render {
                parameters,
                vertex,
                fragment,
                ..
            },
            ResolvedCommandTimes::Render {
                vertex: vt,
                fragment: ft,
            },
        ) => {
            let plan = render::TilePlan::new(&parameters).map_err(|_| Error::InvalidArgs)?;
            let v = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                render::VERTEX_COMMAND_BYTES as u64,
                FirmwareGpuReadOnly,
            )?;
            let f = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                render::FRAGMENT_COMMAND_BYTES as u64,
                FirmwareGpuReadOnly,
            )?;
            let vmicro = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                render::VERTEX_MICROSEQUENCE_BYTES as u64,
                FirmwarePrivate,
            )?;
            let fmicro = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                render::FRAGMENT_MICROSEQUENCE_BYTES as u64,
                FirmwarePrivate,
            )?;
            let barrier = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                render::RENDER_BARRIER_BYTES as u64,
                FirmwarePrivate,
            )?;
            let timestamp = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                32,
                FirmwareShared,
            )?;
            let scene = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                render::SCENE_RECORD_BYTES as u64,
                FirmwareShared,
            )?;
            let user = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                render::SCENE_USER_BYTES as u64,
                GpuShared,
            )?;
            let tilemap = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                plan.tilemap_bytes,
                GpuShared,
            )?;
            let heap = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                plan.heapmeta_bytes as u64,
                GpuShared,
            )?;
            let tpc = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                plan.tpc_allocation_bytes,
                GpuFirmwareCached,
            )?;
            let preempt = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                render::RENDER_PREEMPT_BYTES as u64,
                GpuShared,
            )?;
            let aux = meta(
                &mut memory,
                &mut data.spare,
                metadata,
                vm,
                render::AUX_FB_BYTES as u64,
                GpuShared,
            )?;
            upload(
                &mut memory,
                scene,
                &render::scene(user.region()?, data.tvb.stats.region()?)
                    .map_err(|_| Error::InvalidArgs)?,
            )?;
            let init = if !data.tvb.initialized {
                Some(meta(
                    &mut memory,
                    &mut data.spare,
                    metadata,
                    vm,
                    render::INIT_BUFFER_BYTES as u64,
                    FirmwarePrivate,
                )?)
            } else {
                None
            };
            let mut vertex_ring = Vec::new();
            vertex_ring
                .try_reserve_exact(2)
                .map_err(|_| Error::NoMemory)?;
            if let Some(init) = init {
                vertex_ring.push(init.gpu_address());
            }
            vertex_ring.push(v.gpu_address());
            let (vtarget, vseq) = add_image(data, &mut image, 0, vertex_ring)?;
            let (_, fseq) = add_image(
                data,
                &mut image,
                1,
                alloc::vec![barrier.gpu_address(), f.gpu_address()],
            )?;
            let va = attachments(vertex)?;
            let fa = attachments(fragment)?;
            #[allow(unused_mut)]
            let mut encoded = render::Job {
                parameters,
                vm: protocol(ContextId::new(vm.slot()))?,
                notifier: data.notifier.region()?,
                usc_base: protocol(GpuVa::new(usc))?,
                vdm: region(parameters.vdm_ctrl_stream_base, 4)?,
                scene: render::SceneResources {
                    info: data.tvb.info.region()?,
                    scene: scene.region()?,
                    kernel_buffer: data.tvb.kernel.region()?,
                    tilemap: tilemap.region()?,
                    heapmeta: heap.region()?,
                    tpc: tpc.region()?,
                    preempt: preempt.region()?,
                    aux_fb: aux.region()?,
                    slot: data.tvb.slot,
                    blocks: data.tvb.blocks.len() as u32,
                },
                vertex: stage(
                    data,
                    &image.targets[0],
                    v,
                    vmicro,
                    engine.graph.vertex_stats().region()?,
                    vseq,
                    counter + 1,
                    &va,
                )?,
                fragment: stage(
                    data,
                    &image.targets[1],
                    f,
                    fmicro,
                    engine.graph.fragment_stats().region()?,
                    fseq,
                    counter,
                    &fa,
                )?,
                generation,
                timestamps: timestamp.region()?,
                vertex_timestamps: vt.map(|time| time.map(|time| time.object)),
                fragment_timestamps: ft.map(|time| time.map(|time| time.object)),
                flush_stamps: true,
            }
            .encode()
            .map_err(|_| Error::InvalidArgs)?;
            #[cfg(feature = "inject-fault")]
            super::inject::render(&parameters, &mut encoded.vertex);
            for (buffer, bytes) in [
                (v, encoded.vertex.as_slice()),
                (f, encoded.fragment.as_slice()),
                (vmicro, encoded.vertex_microsequence.as_slice()),
                (fmicro, encoded.fragment_microsequence.as_slice()),
                (barrier, encoded.fragment_barrier.as_slice()),
            ] {
                upload(&mut memory, buffer, bytes)?;
            }
            if let Some(init) = init {
                upload(
                    &mut memory,
                    init,
                    &render::InitBuffer {
                        vm: protocol(ContextId::new(vm.slot()))?,
                        slot: data.tvb.slot,
                        blocks: data.tvb.blocks.len() as u32,
                        info: data.tvb.info.region()?,
                        stamp: vtarget,
                    }
                    .encode()
                    .map_err(|_| Error::InvalidArgs)?,
                )?;
                data.tvb.initialized = true;
            }
        }
        _ => return Err(Error::WrongType),
    }
    Ok(image)
}
pub(super) fn start_image(engine: &mut Engine<'_>, job: &mut Job) -> Result<(), Error> {
    let mut q = job.queue.borrow_mut();
    let priority = q.priority;
    let data = q.memory.as_mut().ok_or(Error::Busy)?;
    let run = job.running.as_mut().ok_or(Error::Busy)?;
    let image = run.images.get_mut(run.next).ok_or(Error::OutOfRange)?;
    let layout = protocol(queue::RingLayout::new(RING_ENTRIES))?;
    let mut memory = engine.space.borrow_mut();
    if image.targets.iter().any(|target| target.pipe == 0) {
        let count = memory
            .read_owner32(data.tvb.counter, 0)?
            .checked_add(1)
            .ok_or(Error::OutOfRange)?;
        memory.write_owner32(data.tvb.counter, 0, count)?;
        memory.publish_owner(data.tvb.counter, 0, 4)?;
    }
    for entries in &image.rings {
        let p = &data.pipes[entries.pipe];
        let mut cursor = entries.start;
        for pointer in &entries.pointers {
            let offset = protocol(layout.entry_offset(cursor))?;
            memory.write_owner(p.ring, offset, &pointer.to_le_bytes())?;
            memory.publish_owner(p.ring, offset, 8)?;
            cursor = protocol(layout.next(cursor))?;
        }
    }
    // Every fallible image preparation above is complete, while cpu_wptr still
    // hides all of these entries. Count only the image exposed below, following
    // queue-mod.rs324–429; a future image may depend on this one's event.
    let threshold = notifier_target(data.threshold_value, image)?;
    memory.write_owner64(data.threshold, 0, threshold)?;
    memory.publish_owner(data.threshold, 0, 8)?;
    data.threshold_value = threshold;
    // The source runs fragment before vertex (its internal barrier waits on
    // vertex completion); a compute image uses only the third pipe.
    for pipe in [1, 0, 2] {
        for target in image
            .targets
            .iter_mut()
            .filter(|target| target.pipe == pipe)
        {
            target.seen = false;
            target.mark = engine.fired[data.pipes[target.pipe].slot.number() as usize];
            let p = &mut data.pipes[target.pipe];
            memory.write_owner32(p.state, 0x40, target.wptr)?;
            memory.publish_owner(p.state, 0x40, 4)?;
            engine.graph.queue_pipeline(
                &mut memory,
                crate::bootstrap::QueueKick {
                    kind: p.kind,
                    info: p.info.region()?,
                    layout,
                    priority,
                    write_pointer: target.wptr,
                    event: p.slot,
                    is_new: p.new,
                },
            )?;
            p.new = false;
        }
    }
    drop(memory);
    drop(q);
    for target in &image.targets {
        let kind = PIPE_KINDS[target.pipe];
        let bell = protocol(mailbox::queue_doorbell(priority.index(), kind))?;
        engine.kit.send(bell.endpoint(), bell.word());
    }
    let kick = mailbox::kick_firmware();
    engine.kit.send(kick.endpoint(), kick.word());
    Ok(())
}
/// Whether a job's images may be exposed together: several, all compute.
pub(super) fn batchable(images: &[CommandImage]) -> bool {
    images.len() > 1
        && images
            .iter()
            .all(|image| matches!(image.targets.as_slice(), [target] if target.pipe == 2))
}
/// Expose every image of a compute-only job with one write pointer, one
/// notifier threshold covering all of them and one doorbell.
pub(super) fn start_batch(engine: &mut Engine<'_>, job: &mut Job) -> Result<(), Error> {
    let mut q = job.queue.borrow_mut();
    let priority = q.priority;
    let data = q.memory.as_mut().ok_or(Error::Busy)?;
    let run = job.running.as_mut().ok_or(Error::Busy)?;
    let layout = protocol(queue::RingLayout::new(RING_ENTRIES))?;
    let mut memory = engine.space.borrow_mut();
    let mut threshold = data.threshold_value;
    for image in &run.images {
        if !matches!(image.targets.as_slice(), [target] if target.pipe == 2) {
            return Err(Error::InvalidArgs);
        }
        for entries in &image.rings {
            let p = &data.pipes[entries.pipe];
            let mut cursor = entries.start;
            for pointer in &entries.pointers {
                let offset = protocol(layout.entry_offset(cursor))?;
                memory.write_owner(p.ring, offset, &pointer.to_le_bytes())?;
                memory.publish_owner(p.ring, offset, 8)?;
                cursor = protocol(layout.next(cursor))?;
            }
        }
        threshold = notifier_target(threshold, image)?;
    }
    memory.write_owner64(data.threshold, 0, threshold)?;
    memory.publish_owner(data.threshold, 0, 8)?;
    data.threshold_value = threshold;
    run.next = run.images.len() - 1;
    run.batched = true;
    let last = &mut run.images[run.next].targets[0];
    last.seen = false;
    last.mark = engine.fired[data.pipes[2].slot.number() as usize];
    let p = &mut data.pipes[2];
    memory.write_owner32(p.state, 0x40, last.wptr)?;
    memory.publish_owner(p.state, 0x40, 4)?;
    engine.graph.queue_pipeline(
        &mut memory,
        crate::bootstrap::QueueKick {
            kind: p.kind,
            info: p.info.region()?,
            layout,
            priority,
            write_pointer: last.wptr,
            event: p.slot,
            is_new: p.new,
        },
    )?;
    p.new = false;
    drop(memory);
    drop(q);
    let bell = protocol(mailbox::queue_doorbell(priority.index(), PIPE_KINDS[2]))?;
    engine.kit.send(bell.endpoint(), bell.word());
    let kick = mailbox::kick_firmware();
    engine.kit.send(kick.endpoint(), kick.word());
    Ok(())
}
pub(super) fn publish(engine: &mut Engine<'_>, job: &mut Job) -> Result<Publish, Failure> {
    if let Some(error) = engine.failed {
        return Err(Failure::Unknown(error));
    }
    let slot = job.queue.borrow().vm.slot();
    if !engine.can_publish(slot) {
        return Ok(Publish::Busy);
    }
    // Another realm's teardown can hold the kernel's unmap. Once the job is admitted, its VM use and metadata would
    // be refused as an unknown failure of every realm (results/apple-m2/m2-gpu/agxd-isolation/slot-20261114-1402:
    // force-closing the browser failed Quake's next Submit); before, it waits as for any busy publish.
    if !engine.space.borrow().admits_use(job.queue.borrow().vm) {
        return Ok(Publish::Busy);
    }
    if job.phase != JobPhase::Prepared {
        return Err(Failure::Rejected(Error::Busy));
    }
    let compute = job
        .plan
        .commands()
        .iter()
        .all(|cmd| matches!(cmd.operation(), Operation::Compute { .. }));
    let queue = Rc::as_ptr(&job.queue) as usize;
    {
        let q = job.queue.borrow();
        let Some(data) = q.memory.as_ref() else {
            return Err(Failure::Rejected(Error::Busy));
        };
        if q.closing || q.retired {
            return Err(Failure::Rejected(Error::Busy));
        }
        // Each command takes at most two entries per pipe. Wait rather than
        // let jobs in flight wrap a ring onto entries the firmware has not read.
        let needed = 2 * job.plan.commands().len() as u32 + 2;
        if data
            .pipes
            .iter()
            .any(|p| p.pending + needed >= RING_ENTRIES - 16)
            || !admits(&engine.jobs, queue, compute)
        {
            return Ok(Publish::Busy);
        }
    }
    let ticket = engine.next;
    engine.next = engine
        .next
        .checked_add(1)
        .ok_or(Failure::Rejected(Error::OutOfRange))?;
    let mut run = Running {
        images: Vec::new(),
        next: 0,
        batched: false,
        metadata: Metadata::default(),
        vm_use: None,
        owner_use: None,
        retirement: Retirement::new(),
        faulted: false,
        started: dross_rt::sys::clock(),
        proven: 0,
    };
    run.images
        .try_reserve_exact(job.plan.commands().len())
        .map_err(|_| Failure::Rejected(Error::NoMemory))?;
    job.ticket = ticket;
    job.phase = JobPhase::Running;
    job.running = Some(run);
    if let Err(error) = engine.begin_job(ticket, queue, compute, slot) {
        if matches!(error, Failure::Rejected(_)) {
            job.phase = JobPhase::Prepared;
            job.ticket = 0;
            job.running = None;
        } else {
            job.phase = JobPhase::Unknown;
        }
        return Err(error);
    }
    let result = (|| {
        let mut q = job.queue.borrow_mut();
        job.running.as_mut().unwrap().vm_use = Some(engine.space.borrow_mut().begin_use(q.vm)?);
        let mut wanted = 8;
        for cmd in job.plan.commands() {
            if let Operation::Render { parameters, .. } = cmd.operation() {
                wanted = wanted.max(
                    render::TilePlan::new(parameters)
                        .map_err(|_| Error::InvalidArgs)?
                        .min_tvb_blocks,
                );
            }
        }
        if grow(engine, &mut q, wanted, false)? {
            q.memory.as_mut().unwrap().tvb.initialized = false;
        }
        for (cmd, times) in job.plan.commands().iter().zip(job.times.iter().copied()) {
            let run = job.running.as_mut().unwrap();
            let image = one_command(engine, &mut q, cmd, times, &mut run.metadata)?;
            run.images.push(image);
        }
        let run = job.running.as_mut().unwrap();
        let mut ids: Vec<MappingId> = Vec::new();
        ids.try_reserve_exact(run.metadata.buffers.len() + job.times.len() * 4)
            .map_err(|_| Error::NoMemory)?;
        ids.extend(run.metadata.buffers.iter().map(|buffer| buffer.mapping()));
        for times in &job.times {
            let arrays = match times {
                ResolvedCommandTimes::Compute(times) => [*times, [None; 2]],
                ResolvedCommandTimes::Render { vertex, fragment } => [*vertex, *fragment],
            };
            for time in arrays.into_iter().flatten().flatten() {
                if !ids.contains(&time.mapping) {
                    ids.push(time.mapping);
                }
            }
        }
        if !ids.is_empty() {
            run.owner_use = Some(engine.space.borrow_mut().begin_owner_use(&ids)?);
        }
        // No notifier threshold changes here: later images are not exposed
        // until the preceding event/stamp completes. start_image counts only
        // the image it is about to expose after all preparation succeeds.
        Ok(())
    })();
    if let Err(error) = result {
        job.phase = JobPhase::Unknown;
        return Err(engine.unknown(error));
    }
    if !job.running.as_ref().unwrap().images.is_empty() {
        let images = &job.running.as_ref().unwrap().images;
        // Compute commands on the one compute pipe run in ring order, so a
        // compute-only job is exposed whole. Render commands share the queue's
        // TVB and keep one image at a time.
        let start = if batchable(images) {
            start_batch
        } else {
            start_image
        };
        if let Err(error) = start(engine, job) {
            job.phase = JobPhase::Unknown;
            return Err(engine.unknown(error));
        }
    }
    Ok(Publish::Published)
}
