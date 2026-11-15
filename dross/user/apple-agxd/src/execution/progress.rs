// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use crate::uat::UnmapProgress;
use apple_agx::{bootstrap as wire, event::Event, mailbox};

fn doorbell(engine: &Engine<'_>, message: mailbox::Message) {
    engine.kit.send(message.endpoint(), message.word());
}
fn pump(engine: &mut Engine<'_>) -> Result<[Option<Event>; 32], Error> {
    // RTKit allocation callbacks can borrow UAT. Never retain a UAT RefCell
    // guard, AP handoff lock, or queue operation mutex while servicing it.
    engine.kit.work();
    while let Some((ep, word)) = engine.kit.receive() {
        if !mailbox::is_channel_event(ep, word) {
            return Err(Error::NotSupported);
        }
    }
    let mut output = [None; 32];
    let mut memory = engine.space.borrow_mut();
    for slot in &mut output {
        let Some(event) = engine.graph.poll_event(&mut memory)? else {
            break;
        };
        *slot = Some(event);
    }
    Ok(output)
}
/// Pump once and route every event: flags count per slot, TVB growth waits
/// for its job, anything else fails. Growth needs a running job.
fn drain(engine: &mut Engine<'_>) -> Result<(), Error> {
    for event in pump(engine)?.into_iter().flatten() {
        // A fault, timeout or channel error ends the work on some event slots; the firmware recovers and only
        // those slots' realms go (Aurora gpu.rs handle_fault, handle_timeout, handle_channel_error).
        match event {
            Event::ChannelError {
                error,
                pipe,
                slot,
                value,
            } => {
                dross_rt::println!(
                    "agx execution: channel error {error:?} on {pipe:?} slot {} at {:#x}",
                    slot.number(),
                    value.raw()
                );
                fault_slot(engine, slot.number(), value.raw(), Some(pipe));
                continue;
            }
            Event::Fault { .. } | Event::Timeout { .. } => {
                halted(engine, &event)?;
                continue;
            }
            _ => {}
        }
        if let Some(error) = event_error(event) {
            return Err(error);
        }
        match event {
            Event::Flag { firing, .. } => {
                for (word, bits) in firing.words().into_iter().enumerate() {
                    for bit in 0..32 {
                        if bits & (1 << bit) != 0 {
                            let count = &mut engine.fired[word * 32 + bit];
                            *count = count.wrapping_add(1);
                        }
                    }
                }
            }
            Event::GrowTvb {
                context,
                buffer_slot,
                counter,
            } => {
                if engine.jobs.is_empty() || engine.grows.len() >= MAX_GROWS {
                    return Err(Error::NotSupported);
                }
                engine.grows.try_reserve(1).map_err(|_| Error::NoMemory)?;
                engine.grows.push_back((context, buffer_slot, counter));
            }
            _ => return Err(Error::NotSupported),
        }
    }
    Ok(())
}
fn fault_slot(engine: &mut Engine<'_>, slot: u32, value: u32, channel: Option<QueueKind>) {
    if engine.faults.iter().any(|f| f.slot == slot) || engine.faults.try_reserve(1).is_err() {
        return;
    }
    engine.faults.push(SlotFault {
        slot,
        value,
        channel,
        token: None,
        since: dross_rt::sys::clock(),
    });
}
/// The firmware stopped on a fault or timeout: every stamp it was waiting on is failed and cleared, and it is to
/// be resumed (Aurora gpu.rs mark_pending_events, recover). Its fault record names the queue it blamed.
fn halted(engine: &mut Engine<'_>, event: &Event) -> Result<(), Error> {
    let globals = engine.graph.globals();
    let mut memory = engine.space.borrow_mut();
    let mut info = [0u32; wire::FAULT_INFO_BYTES / 4];
    for (n, word) in info.iter_mut().enumerate() {
        *word = memory.read32(globals, (wire::GLOBALS_FAULT_INFO + n * 4) as u64)?;
    }
    let mut failed = Vec::new();
    for n in 0..wire::PENDING_STAMPS {
        let at = (wire::GLOBALS_PENDING_STAMPS + n * 8) as u64;
        let stamp = memory.read32(globals, at)?;
        if let Some(slot) = wire::pending_stamp_slot(stamp) {
            let value = memory.read32(globals, at + 4)?;
            failed.try_reserve(1).map_err(|_| Error::NoMemory)?;
            failed.push((slot, value));
            memory.write32(globals, at, 0)?;
            memory.write32(globals, at + 4, 0)?;
        }
    }
    memory.publish_buffer(
        globals,
        wire::GLOBALS_PENDING_STAMPS as u64,
        (wire::PENDING_STAMPS * 8) as u64,
    )?;
    drop(memory);
    dross_rt::println!(
        "agx execution: firmware halted on {event:?}; fault info {info:x?}; pending stamps (slot, value) {failed:x?}"
    );
    for (slot, value) in failed {
        fault_slot(engine, slot, value, None);
    }
    if engine.halt.is_none() {
        engine.halt = Some(dross_rt::sys::clock().saturating_add(HALT_NS));
    }
    Ok(())
}
/// Resume a halted firmware once it says it has halted (Aurora gpu.rs recover); drop faults no job claimed.
fn recover(engine: &mut Engine<'_>, now: u64) -> Result<(), Error> {
    if let Some(deadline) = engine.halt {
        let status = engine.graph.firmware_status();
        let mut memory = engine.space.borrow_mut();
        if memory.read32(status, wire::FW_STATUS_HALTED as u64)? != 0 {
            memory.write32(status, wire::FW_STATUS_HALTED as u64, 0)?;
            memory.write32(status, wire::FW_STATUS_RESUME as u64, 1)?;
            memory.publish_buffer(status, wire::FW_STATUS_HALTED as u64, 0x14)?;
            drop(memory);
            engine.halt = None;
            dross_rt::println!("agx execution: firmware resumed after its halt");
        } else if now >= deadline {
            dross_rt::println!(
                "agx execution: firmware did not halt after a fault; cannot recover"
            );
            return Err(Error::TimedOut);
        }
    }
    let before = engine.faults.len();
    engine
        .faults
        .retain(|f| f.token.is_some() || now.saturating_sub(f.since) < FAULT_CLAIM_NS);
    if engine.faults.len() != before {
        dross_rt::println!(
            "agx execution: {} faulted slots had no job",
            before - engine.faults.len()
        );
    }
    Ok(())
}
/// Whether this job's work was ended by a fault, and then whether its recovery is done: Some(false) to wait,
/// Some(true) once nothing of it runs and its ring entries are given back.
fn faulted(engine: &mut Engine<'_>, job: &mut Job) -> Result<Option<bool>, Error> {
    let found = {
        let q = job.queue.borrow();
        let data = q.memory.as_ref().ok_or(Error::Busy)?;
        engine
            .faults
            .iter()
            .position(|f| data.pipes.iter().any(|p| p.slot.number() == f.slot))
            .map(|index| {
                let pipe = data
                    .pipes
                    .iter()
                    .position(|p| p.slot.number() == engine.faults[index].slot)
                    .unwrap();
                (index, pipe, data.pipes[pipe].info, data.pipes[pipe].kind)
            })
    };
    let Some((index, pipe, info, kind)) = found else {
        return Ok(None);
    };
    if engine.halt.is_some() {
        return Ok(Some(false));
    }
    if engine.faults[index].channel.is_some() {
        match engine.faults[index].token {
            None => {
                let token = {
                    let mut memory = engine.space.borrow_mut();
                    engine.graph.queue_channel_recovery(
                        &mut memory,
                        kind,
                        info.region()?,
                        engine.faults[index].value,
                    )?
                };
                engine.faults[index].token = Some(token);
                doorbell(engine, mailbox::device_control());
                doorbell(engine, mailbox::kick_firmware());
                dross_rt::println!(
                    "agx execution: recovering {kind:?} channel of job {}",
                    job.ticket
                );
                return Ok(Some(false));
            }
            Some(token) => {
                if !engine
                    .graph
                    .device_control_consumed(&engine.space.borrow(), token)?
                {
                    return Ok(Some(false));
                }
            }
        }
    }
    // Nothing of the job runs any more: give back its exposed ring entries, as completion would.
    let run = job.running.as_ref().ok_or(Error::Busy)?;
    let (first, last) = if run.batched {
        (0, run.next)
    } else {
        (run.next, run.next)
    };
    if run.next < run.images.len() {
        for index in first..=last {
            job.running.as_mut().unwrap().next = index;
            detach_image(engine, job)?;
        }
    }
    let run = job.running.as_mut().unwrap();
    run.next = run.images.len();
    run.faulted = true;
    engine.faults.swap_remove(index);
    dross_rt::println!(
        "agx execution: job {} ended by a fault on pipe {pipe}",
        job.ticket
    );
    Ok(Some(true))
}
pub(super) fn owner_step(engine: &mut Engine<'_>, now: u64) -> Result<(), Failure> {
    if let Some(error) = engine.failed {
        return Err(Failure::Unknown(error));
    }
    if engine
        .active
        .as_ref()
        .is_some_and(|active| now >= active.deadline)
        || engine.jobs.iter().any(|job| now >= job.deadline)
    {
        return Err(engine.unknown(Error::TimedOut));
    }
    drain(engine).map_err(|error| engine.unknown(error))?;
    if now >= engine.measure.next_report {
        let m = &engine.measure;
        if m.jobs > 0 {
            dross_rt::println!(
                "agx measure: jobs {} unmapping {} buffers {} run_us {} max_run_us {} retire_us {}",
                m.jobs,
                m.unmapping,
                m.buffers,
                m.run_ns / m.jobs / 1000,
                m.max_run_ns / 1000,
                m.retire_ns / m.jobs / 1000
            );
        }
        engine.measure = Measure {
            next_report: now + 5_000_000_000,
            ..Measure::default()
        };
    }
    recover(engine, now).map_err(|error| engine.unknown(error))
}
fn control_events(engine: &mut Engine<'_>) -> Result<(), Error> {
    drain(engine)?;
    if engine.grows.is_empty() {
        Ok(())
    } else {
        Err(Error::NotSupported)
    }
}
fn grow_event(
    engine: &mut Engine<'_>,
    job: &Job,
    context: apple_agx::uat::ContextId,
    slot: u32,
    counter: u32,
) -> Result<(), Error> {
    if job.phase != JobPhase::Running {
        return Err(Error::Busy);
    }
    let mut q = job.queue.borrow_mut();
    let data = q.memory.as_ref().ok_or(Error::Busy)?;
    if context.number() != q.vm.slot()
        || slot != data.tvb.slot.number()
        || !job
            .plan
            .commands()
            .iter()
            .any(|cmd| matches!(cmd.operation(), Operation::Render { .. }))
    {
        return Err(Error::AccessDenied);
    }
    let want = u32::try_from(data.tvb.blocks.len())
        .map_err(|_| Error::OutOfRange)?
        .checked_add(10)
        .ok_or(Error::OutOfRange)?;
    encode::grow(engine, &mut q, want, true)?;
    // Source fw/initdata.rs FwStatus begins with a 16B ChannelRing, then
    // flags.halt_count AtomicU64. Read the real live value, never a default.
    let status = engine.graph.firmware_status();
    if status.len() < 0x18 || (status.cpu_address() + 0x10) % 8 != 0 {
        return Err(Error::InvalidArgs);
    }
    let halt_count = unsafe {
        core::sync::atomic::AtomicU64::from_ptr((status.cpu_address() + 0x10) as *mut u64)
    }
    .load(core::sync::atomic::Ordering::Acquire);
    dross_abi::io::dma_acquire();
    let ack = render::GrowAck {
        vm: context,
        slot: q.memory.as_ref().unwrap().tvb.slot,
        counter,
        halt_count,
    };
    {
        let mut memory = engine.space.borrow_mut();
        engine.graph.queue_grow_ack(&mut memory, ack)?;
    }
    drop(q);
    doorbell(engine, mailbox::device_control());
    doorbell(engine, mailbox::kick_firmware());
    Ok(())
}
fn job_events(engine: &mut Engine<'_>, job: &mut Job) -> Result<(), Error> {
    drain(engine)?;
    // Shader soft-fault auxiliary bits never complete a target by themselves:
    // a target is seen by a later event on its slot, then proven by its stamp.
    if let Some(run) = job.running.as_mut() {
        if let Some(image) = run.images.get_mut(run.next) {
            let q = job.queue.borrow();
            let data = q.memory.as_ref().ok_or(Error::Busy)?;
            for target in &mut image.targets {
                let slot = data.pipes[target.pipe].slot.number() as usize;
                if engine.fired[slot] != target.mark {
                    target.seen = true;
                }
            }
        }
    }
    let (vm, tvb) = {
        let q = job.queue.borrow();
        let data = q.memory.as_ref().ok_or(Error::Busy)?;
        (q.vm.slot(), data.tvb.slot.number())
    };
    while let Some(index) = engine
        .grows
        .iter()
        .position(|&(context, slot, _)| context.number() == vm && slot == tvb)
    {
        let (context, slot, counter) = engine.grows.remove(index).unwrap();
        grow_event(engine, job, context, slot, counter)?;
    }
    Ok(())
}
fn image_completed(engine: &mut Engine<'_>, job: &Job) -> Result<bool, Error> {
    let q = job.queue.borrow();
    let data = q.memory.as_ref().ok_or(Error::Busy)?;
    let run = job.running.as_ref().ok_or(Error::Busy)?;
    let Some(image) = run.images.get(run.next) else {
        return Ok(true);
    };
    let memory = engine.space.borrow();
    for target in &image.targets {
        let p = &data.pipes[target.pipe];
        let stamp = memory.read_owner32(data.shared_stamps, p.slot.stamp_offset() as u64)?;
        let read = memory.read_owner32(p.state, 0x30)?;
        let done = memory.read_owner32(p.state, 0)?;
        let write = memory.read_owner32(p.state, 0x40)?;
        // Source signal() retires by the actual shared stamp. Read-pointer
        // equality additionally confirms every containing ring entry was read.
        // gpu_doneptr is checked for bounds, not guessed as next-vs-last index.
        if !stage_complete(
            target.seen,
            stamp,
            target.target.raw(),
            p.stamp.raw(),
            read,
            done,
            write,
            target.wptr,
        )? {
            return Ok(false);
        }
    }
    Ok(true)
}
fn detach_image(engine: &mut Engine<'_>, job: &Job) -> Result<(), Error> {
    let mut q = job.queue.borrow_mut();
    let data = q.memory.as_mut().ok_or(Error::Busy)?;
    let run = job.running.as_ref().ok_or(Error::Busy)?;
    let image = run.images.get(run.next).ok_or(Error::OutOfRange)?;
    let layout = protocol(queue::RingLayout::new(RING_ENTRIES))?;
    let mut memory = engine.space.borrow_mut();
    for entries in &image.rings {
        let p = &data.pipes[entries.pipe];
        let mut cursor = entries.start;
        for _ in &entries.pointers {
            let offset = protocol(layout.entry_offset(cursor))?;
            memory.write_owner(p.ring, offset, &0u64.to_le_bytes())?;
            memory.publish_owner(p.ring, offset, 8)?;
            cursor = protocol(layout.next(cursor))?;
        }
    }
    for entries in &image.rings {
        let p = &mut data.pipes[entries.pipe];
        p.pending = p
            .pending
            .checked_sub(entries.pointers.len() as u32)
            .ok_or(Error::InvalidArgs)?;
    }
    for target in &image.targets {
        let p = &data.pipes[target.pipe];
        // Source workqueue.rs signal: cpu_freeptr is LAST completed entry,
        // not its successor. It is a driver diagnostic, not GPU completion.
        memory.write_owner32(p.state, 0x60, target.last_index)?;
        memory.publish_owner(p.state, 0x60, 4)?;
    }
    Ok(())
}

/// Exactly one FWCtl packet remains outstanding until the UAT ledger observes
/// its actual consumer target AND matching handoff state2. No enqueue replay.
fn unmap_step(
    engine: &mut Engine<'_>,
    state: &mut Retirement,
    id: UnmapId,
) -> Result<Progress, Error> {
    if let Some(request) = state.flush {
        let mut memory = engine.space.borrow_mut();
        let observed = engine.graph.firmware_control_consumer(&memory)?;
        memory.observe_firmware_flush_consumer(request, observed)?;
    }
    let progress = engine
        .space
        .borrow_mut()
        .advance_unmap(engine.preflight, id)?;
    match progress {
        UnmapProgress::Complete => {
            state.flush = None;
            Ok(Progress::Complete)
        }
        UnmapProgress::WaitingFirmware => Ok(Progress::Pending),
        UnmapProgress::NeedsFirmwareFlush(request) => {
            if state.flush == Some(request) {
                return Ok(Progress::Pending);
            }
            // advance_unmap returns a new request only after proving and
            // finishing the prior range. Never let a second packet overtake it.
            {
                let mut memory = engine.space.borrow_mut();
                let target = engine
                    .graph
                    .queue_firmware_control(&mut memory, request.packet)?;
                memory.firmware_flush_queued(request, target)?;
            }
            state.flush = Some(request);
            doorbell(engine, mailbox::firmware_control());
            doorbell(engine, mailbox::kick_firmware());
            Ok(Progress::Pending)
        }
    }
}
fn retire_buffers(
    engine: &mut Engine<'_>,
    state: &mut Retirement,
    buffers: &[OwnerBuffer],
) -> Result<Progress, Error> {
    if state.index == buffers.len() {
        return Ok(Progress::Complete);
    }
    state.passes = state.passes.saturating_add(1);
    let buffer = buffers[state.index];
    let id = match state.current {
        Some(id) => id,
        None => {
            let id = match engine
                .space
                .borrow_mut()
                .begin_owner_unmap(buffer.mapping())
            {
                Ok(id) => id,
                Err(Error::ShouldWait) => {
                    state.waits = state.waits.saturating_add(1);
                    return Ok(Progress::Pending);
                }
                Err(error) => return Err(error),
            };
            state.current = Some(id);
            id
        }
    };
    match unmap_step(engine, state, id) {
        Ok(Progress::Pending) => Ok(Progress::Pending),
        Ok(Progress::Complete) => {
            engine
                .space
                .borrow_mut()
                .release_backing(buffer.backing())?;
            state.index += 1;
            state.current = None;
            state.flush = None;
            Ok(if state.index == buffers.len() {
                Progress::Complete
            } else {
                Progress::Pending
            })
        }
        Err(Error::ShouldWait) => {
            state.waits = state.waits.saturating_add(1);
            Ok(Progress::Pending)
        }
        Err(error) => {
            let _ = engine.space.borrow_mut().quarantine_unmap(id, error);
            Err(error)
        }
    }
}
pub(super) fn poll(engine: &mut Engine<'_>, job: &mut Job) -> Result<JobProgress, Failure> {
    if !matches!(job.phase, JobPhase::Running | JobPhase::Retiring) {
        return Err(Failure::Rejected(Error::Busy));
    }
    if !engine
        .jobs
        .iter()
        .any(|running| running.ticket == job.ticket)
    {
        return Err(Failure::Rejected(Error::AccessDenied));
    }
    // Which step failed: an unknown error fails every realm, so its line must say where it came from.
    let mut step = "deadline";
    let result = (|| {
        engine
            .job_deadline(job.ticket)
            .map_err(|failure| match failure {
                Failure::Rejected(e) | Failure::Unknown(e) => e,
            })?;
        step = "events";
        job_events(engine, job)?;
        step = "fault";
        let ended = match faulted(engine, job)? {
            Some(false) => return Ok(None),
            Some(true) => true,
            None => job.running.as_ref().is_some_and(|run| run.faulted),
        };
        if job.phase == JobPhase::Running {
            step = "image-completed";
            if !ended && !image_completed(engine, job)? {
                return Ok(None);
            }
            step = "detach";
            if ended {
                // Its ring entries were given back when its fault was recovered.
            } else if job.running.as_ref().unwrap().batched {
                // The last image's exact stamp and read pointer cover every
                // earlier one on the same pipe: detach them all, in order.
                let last = job.running.as_ref().unwrap().next;
                for index in 0..=last {
                    job.running.as_mut().unwrap().next = index;
                    detach_image(engine, job)?;
                }
                job.running.as_mut().unwrap().next = last + 1;
            } else if job.running.as_ref().unwrap().next
                < job.running.as_ref().unwrap().images.len()
            {
                detach_image(engine, job)?;
                job.running.as_mut().unwrap().next += 1;
            }
            let run = job.running.as_mut().unwrap();
            if run.next < run.images.len() {
                step = "start-image";
                encode::start_image(engine, job)?;
                return Ok(None);
            }
            // Every command has an actual event/exact stamp and consumed ring
            // proof. Only now end GPU uses to permit metadata retirement. The
            // service Job, all unretired pins, operation and vote stay retained.
            step = "end-uses";
            {
                let mut memory = engine.space.borrow_mut();
                if let Some(lease) = run.owner_use.take() {
                    memory.owner_complete_metadata_use(lease)?;
                }
                if let Some(lease) = run.vm_use.take() {
                    memory.owner_complete_use(lease)?;
                }
            }
            job.phase = JobPhase::Retiring;
            run.proven = dross_rt::sys::clock();
            // Completion is proven and every use has ended: idle metadata
            // returns to the queue's pool without a firmware TLB flush.
            step = "recycle";
            let mut q = job.queue.borrow_mut();
            let data = q.memory.as_mut().ok_or(Error::Busy)?;
            job.running
                .as_mut()
                .unwrap()
                .metadata
                .recycle(&mut data.spare);
            let left = job.running.as_ref().unwrap().metadata.buffers.len() as u64;
            if left > 0 {
                engine.measure.unmapping += 1;
                engine.measure.buffers += left;
            }
        }
        step = "retire-buffers";
        let run = job.running.as_mut().unwrap();
        match retire_buffers(engine, &mut run.retirement, &run.metadata.buffers)? {
            Progress::Pending => Ok(None),
            Progress::Complete => Ok(Some(())),
        }
    })();
    match result {
        Ok(None) => Ok(JobProgress::Pending),
        Ok(Some(())) => {
            if let Some(run) = job.running.as_ref() {
                let now = dross_rt::sys::clock();
                let m = &mut engine.measure;
                m.jobs += 1;
                let ran = run.proven.saturating_sub(run.started);
                m.run_ns += ran;
                m.max_run_ns = m.max_run_ns.max(ran);
                m.retire_ns += now.saturating_sub(run.proven);
            }
            engine.finish_job(job.ticket)?;
            job.phase = JobPhase::Completed;
            Ok(JobProgress::Complete(CompletionProof {
                queue: job.queue.clone(),
                ticket: job.ticket,
                faulted: job.running.as_ref().is_some_and(|run| run.faulted),
            }))
        }
        Err(error) => {
            if engine.failed.is_none() {
                dross_rt::println!(
                    "agx execution: job {} on VM {} failed at {step}: {error:?}",
                    job.ticket,
                    job.queue.borrow().vm.slot()
                );
            }
            job.phase = JobPhase::Unknown;
            Err(engine.unknown(error))
        }
    }
}
pub(super) fn retire_queue(engine: &mut Engine<'_>, q: &QueueRef) -> Result<Progress, Failure> {
    let key = OperationKey::Queue(Rc::as_ptr(q) as usize);
    if let Some(error) = engine.failed {
        return Err(Failure::Unknown(error));
    }
    {
        let q = q.borrow();
        if q.retired {
            return Ok(Progress::Complete);
        }
        if q.jobs != 0 {
            return Ok(Progress::Pending);
        }
    }
    if let Some(active) = &engine.active {
        if active.key != key {
            return Ok(Progress::Pending);
        }
    }
    // Only jobs on this queue's VM need to finish first; other VMs' work goes on.
    let scope = Some(q.borrow().vm.slot());
    if engine.active.is_none() && conflicts(&engine.jobs, scope) {
        return Ok(Progress::Pending);
    }
    if engine.active.is_none() {
        {
            let mut q = q.borrow_mut();
            q.closing = true;
            if q.memory.is_none() {
                q.retired = true;
                return Ok(Progress::Complete);
            }
        }
        engine.begin(key, scope)?;
        q.borrow_mut().retirement = Some(QueueRetirement {
            invalidation: None,
            retirement: Retirement::new(),
            started: dross_rt::sys::clock(),
        });
    }
    let result = (|| {
        engine.deadline().map_err(|failure| match failure {
            Failure::Rejected(e) | Failure::Unknown(e) => e,
        })?;
        control_events(engine)?;
        let mut q = q.borrow_mut();
        let Queue {
            retirement, memory, ..
        } = &mut *q;
        let state = retirement.as_mut().ok_or(Error::Busy)?;
        let data = memory.as_mut().ok_or(Error::Busy)?;
        if let Some(token) = state.invalidation {
            if !engine
                .graph
                .device_control_consumed(&engine.space.borrow(), token)?
            {
                return Ok(Progress::Pending);
            }
        } else {
            let current = context::live_fields(&engine.space.borrow(), data.context)?;
            let token = {
                let mut memory = engine.space.borrow_mut();
                engine.graph.queue_context_invalidation(
                    &mut memory,
                    data.context.region()?,
                    current,
                )?
            };
            state.invalidation = Some(token);
            doorbell(engine, mailbox::device_control());
            doorbell(engine, mailbox::kick_firmware());
            return Ok(Progress::Pending);
        }
        // Queue-info and notifier references outlive the last stamp. Source
        // gpu.rs invalidate_context waits for the actual DControl consumer
        // before releasing these containing references and their leases.
        {
            let mut memory = engine.space.borrow_mut();
            while let Some(lease) = data.leases.pop() {
                memory.owner_complete_metadata_use(lease)?;
            }
        }
        // The pool joins the queue's buffers for the same ordered unmap.
        data.buffers
            .try_reserve(data.spare.len())
            .map_err(|_| Error::NoMemory)?;
        data.buffers.extend(data.spare.drain(..).map(|s| s.buffer));
        retire_buffers(engine, &mut state.retirement, &data.buffers)
    })();
    match result {
        Ok(Progress::Pending) => Ok(Progress::Pending),
        Ok(Progress::Complete) => {
            engine.finish()?;
            let mut q = q.borrow_mut();
            let data = q.memory.take().unwrap();
            if let Some(state) = &q.retirement {
                // One line per queue destroyed: how long its teardown held the operation, and how often its
                // unmaps waited for other realms' GPU work (QueueDestroy took 590 ms on hallow and failed
                // with the deferred-call limit: results/apple-m2/servo-network/hallow-c44a89dbc-slot).
                dross_rt::println!(
                    "agx execution: queue retired in {} us: {} buffers, {} passes, {} waiting",
                    dross_rt::sys::clock().saturating_sub(state.started) / 1000,
                    data.buffers.len(),
                    state.retirement.passes,
                    state.retirement.waits
                );
            }
            for p in data.pipes {
                engine.event_slots[p.slot.number() as usize] = false;
            }
            engine.buffer_slots[data.tvb.slot.number() as usize] = false;
            q.retired = true;
            q.retirement = None;
            Ok(Progress::Complete)
        }
        Err(error) => Err(engine.unknown(error)),
    }
}
pub(super) fn retire_unmap(engine: &mut Engine<'_>, id: UnmapId) -> Result<Progress, Failure> {
    let key = OperationKey::Unmap(id);
    if let Some(error) = engine.failed {
        return Err(Failure::Unknown(error));
    }
    if let Some(active) = &engine.active {
        if active.key != key {
            return Ok(Progress::Pending);
        }
    }
    // An unmap in a client VM waits only for that VM's jobs; one of the owner's own mappings waits for all.
    let scope = engine
        .space
        .borrow()
        .unmap_scope(id)
        .map_err(Failure::Rejected)?;
    if engine.active.is_none() && conflicts(&engine.jobs, scope) {
        return Ok(Progress::Pending);
    }
    if engine.active.is_none() {
        engine.begin(key, scope)?;
    }
    let result = (|| {
        engine.deadline().map_err(|failure| match failure {
            Failure::Rejected(e) | Failure::Unknown(e) => e,
        })?;
        control_events(engine)?;
        // Move only the host progress cursor; no lease or hardware ownership
        // changes on this temporary move, and every path restores the cursor.
        let mut state = core::mem::replace(
            &mut engine.active.as_mut().unwrap().external,
            Retirement::new(),
        );
        let result = unmap_step(engine, &mut state, id);
        engine.active.as_mut().unwrap().external = state;
        result
    })();
    match result {
        Ok(Progress::Complete) => {
            engine.finish()?;
            Ok(Progress::Complete)
        }
        Ok(Progress::Pending) | Err(Error::ShouldWait) => Ok(Progress::Pending),
        Err(error) => {
            let _ = engine.space.borrow_mut().quarantine_unmap(id, error);
            Err(engine.unknown(error))
        }
    }
}
