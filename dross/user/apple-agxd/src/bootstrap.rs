// SPDX-License-Identifier: GPL-2.0-or-later
//! Native G14/13.5 bootstrap graph, using calibrated copies and checked wire encoders.
//! Construction never sends a mailbox message or advances a firmware ring.
//!
//! Source: Aurora fc0a069587a6588426d9d9a87b6ad45389ef629d,
//! drivers/gpu/drm/asahi/{initdata.rs,fw/initdata.rs,channel.rs}; calibrated
//! layouts are checked against m1n1 cf37927d6bf47c502136e7d2c9e61f946b0b8745.
//! See apple-agx/BOOTSTRAP.md and results/apple-m2/20261110-preflight/agx-uat-bootstrap/.
use crate::uat::{Buffer, TIMESTAMP_BASE, UNKNOWN_PAGE, Uat, Usage};
use alloc::{vec, vec::Vec};
use apple_agx::{bootstrap as wire, uat::GpuVa};
use apple_agx::{event, mailbox::QueueKind, queue};
use dross_abi::Error;
use dross_rt::{bootstrap::Bootstrap, println};

fn protocol<T>(value: Result<T, apple_agx::Error>) -> Result<T, Error> {
    value.map_err(|_| Error::InvalidArgs)
}

/// Injection boundary for offline graph/queue tests. Native Uat still supplies
/// every address from its scoped allocator; no physical addresses arrive on wire.
pub(crate) trait GraphMemory {
    fn begin(&self) -> Result<(), Error>;
    fn finish(&mut self) -> Result<(), Error>;
    fn poison(&mut self);
    fn command_ready(&self) -> bool;
    fn allocate(&mut self, bytes: usize, usage: Usage) -> Result<Buffer, Error>;
    fn blob(
        &mut self,
        b: &Bootstrap,
        name: &str,
        bytes: usize,
        usage: Usage,
    ) -> Result<Buffer, Error>;
    fn io(&mut self) -> Result<[GpuVa; 12], Error>;
    fn manager(&mut self) -> Result<(Buffer, wire::Region), Error>;
    fn ttbat(&self) -> u64;
    fn write(&mut self, buffer: Buffer, offset: u64, bytes: &[u8]) -> Result<(), Error>;
    fn read(&self, buffer: Buffer, offset: u64, out: &mut [u8]) -> Result<(), Error>;
    fn read32(&self, buffer: Buffer, offset: u64) -> Result<u32, Error>;
    fn write32(&mut self, buffer: Buffer, offset: u64, value: u32) -> Result<(), Error>;
    fn publish(&mut self, buffer: Buffer, offset: u64, bytes: u64) -> Result<(), Error>;
}
impl GraphMemory for Uat {
    fn begin(&self) -> Result<(), Error> {
        self.begin_graph()
    }
    fn finish(&mut self) -> Result<(), Error> {
        self.finish_graph()
    }
    fn poison(&mut self) {
        Uat::poison(self);
    }
    fn command_ready(&self) -> bool {
        self.published() && !self.poisoned()
    }
    fn allocate(&mut self, bytes: usize, usage: Usage) -> Result<Buffer, Error> {
        Uat::allocate(self, bytes, usage)
    }
    fn blob(
        &mut self,
        b: &Bootstrap,
        name: &str,
        bytes: usize,
        usage: Usage,
    ) -> Result<Buffer, Error> {
        self.copy_blob(b, name, bytes, usage)
    }
    fn io(&mut self) -> Result<[GpuVa; 12], Error> {
        self.firmware_io()
    }
    fn manager(&mut self) -> Result<(Buffer, wire::Region), Error> {
        self.buffer_manager()
    }
    fn ttbat(&self) -> u64 {
        self.ttbat_physical()
    }
    fn write(&mut self, buffer: Buffer, offset: u64, bytes: &[u8]) -> Result<(), Error> {
        Uat::write(self, buffer, offset, bytes)
    }
    fn read(&self, buffer: Buffer, offset: u64, out: &mut [u8]) -> Result<(), Error> {
        self.read_bytes(buffer, offset, out)
    }
    fn read32(&self, buffer: Buffer, offset: u64) -> Result<u32, Error> {
        Uat::read32(self, buffer, offset)
    }
    fn write32(&mut self, buffer: Buffer, offset: u64, value: u32) -> Result<(), Error> {
        Uat::write32(self, buffer, offset, value)
    }
    fn publish(&mut self, buffer: Buffer, offset: u64, bytes: u64) -> Result<(), Error> {
        self.publish_buffer(buffer, offset, bytes)
    }
}

#[derive(Clone, Copy, Debug)]
struct Channel {
    state: Buffer,
    ring: Buffer,
    id: wire::ChannelId,
}
impl Channel {
    fn allocate<A: GraphMemory>(memory: &mut A, index: u8) -> Result<Self, Error> {
        let id = protocol(wire::ChannelId::new(index))?;
        let state = memory.allocate(id.layout().state_bytes(), Usage::Shared)?;
        let ring = memory.allocate(
            id.layout().ring_bytes(),
            if index <= 12 {
                Usage::Private
            } else {
                Usage::Shared
            },
        )?;
        Ok(Self { state, ring, id })
    }
    fn descriptor(self) -> Result<wire::ChannelRing, Error> {
        protocol(wire::ChannelRing::new(
            self.id,
            self.state.region()?,
            self.ring.region()?,
        ))
    }
}

/// Buffer custody lives in Uat. Graph keeps all required runtime addresses and
/// exposes only the first closed DeviceControl operations, without doorbells.
pub struct Graph {
    initdata: Buffer,
    runtime: Buffer,
    status: Buffer,
    globals: Buffer,
    calibration_a: Buffer,
    calibration_b: Buffer,
    stats_vertex: Buffer,
    stats_fragment: Buffer,
    stats_compute: Buffer,
    channels: [Channel; 18],
    tx_wptr: [u32; 13],
    event_rptr: u32,
    fwctl_wptr: u32,
    submission_vote: bool,
}
pub struct QueueKick {
    pub kind: QueueKind,
    pub info: wire::Region,
    pub layout: queue::RingLayout,
    pub priority: queue::Priority,
    pub write_pointer: u32,
    pub event: event::Slot,
    pub is_new: bool,
}
pub struct ComputeKick {
    pub info: Buffer,
    pub layout: queue::RingLayout,
    pub priority: queue::Priority,
    pub write_pointer: u32,
    pub event: event::Slot,
    pub is_new: bool,
}
impl Graph {
    /// For the next run (RESTART.md): each buffer by its GPU address, and where the rings stand.
    pub(crate) fn export(&self, out: &mut dross_rt::service::Writer) {
        for buffer in self.buffers() {
            out.u64(buffer.gpu_address());
        }
        for channel in &self.channels {
            out.u64(channel.state.gpu_address())
                .u64(channel.ring.gpu_address());
        }
        for pointer in self.tx_wptr {
            out.u64(pointer.into());
        }
        out.u64(self.event_rptr.into())
            .u64(self.fwctl_wptr.into())
            .u64(self.submission_vote.into());
    }
    /// The previous run's graph, its buffers found in the adopted UAT. Nothing is written to the firmware.
    pub(crate) fn adopt(memory: &Uat, from: &mut dross_rt::service::Reader) -> Result<Self, Error> {
        let mut field = || from.u64().ok_or(Error::InvalidArgs);
        let buffer = |address: u64| memory.recorded(address);
        let mut buffers = [None; 9];
        for slot in &mut buffers {
            *slot = Some(buffer(field()?)?);
        }
        let [
            initdata,
            runtime,
            status,
            globals,
            calibration_a,
            calibration_b,
            stats_vertex,
            stats_fragment,
            stats_compute,
        ] = buffers.map(Option::unwrap);
        let mut channels = Vec::new();
        channels
            .try_reserve_exact(18)
            .map_err(|_| Error::NoMemory)?;
        for index in 0..18 {
            let (state, ring) = (buffer(field()?)?, buffer(field()?)?);
            channels.push(Channel {
                state,
                ring,
                id: protocol(wire::ChannelId::new(index))?,
            });
        }
        let channels: [Channel; 18] = channels.try_into().map_err(|_| Error::InvalidArgs)?;
        let pointer = |value: u64| u32::try_from(value).map_err(|_| Error::InvalidArgs);
        let mut tx_wptr = [0; 13];
        for slot in &mut tx_wptr {
            *slot = pointer(field()?)?;
        }
        let (event_rptr, fwctl_wptr) = (pointer(field()?)?, pointer(field()?)?);
        let submission_vote = match field()? {
            0 => false,
            1 => true,
            _ => return Err(Error::InvalidArgs),
        };
        Ok(Self {
            initdata,
            runtime,
            status,
            globals,
            calibration_a,
            calibration_b,
            stats_vertex,
            stats_fragment,
            stats_compute,
            channels,
            tx_wptr,
            event_rptr,
            fwctl_wptr,
            submission_vote,
        })
    }
    fn buffers(&self) -> [Buffer; 9] {
        [
            self.initdata,
            self.runtime,
            self.status,
            self.globals,
            self.calibration_a,
            self.calibration_b,
            self.stats_vertex,
            self.stats_fragment,
            self.stats_compute,
        ]
    }
    pub fn build(memory: &mut Uat, b: &Bootstrap) -> Result<Self, Error> {
        Self::build_with(memory, b)
    }
    pub(crate) fn build_with<A: GraphMemory>(memory: &mut A, b: &Bootstrap) -> Result<Self, Error> {
        memory.begin()?;
        let result = (|| {
            let io_addresses = memory.io()?;
            let calibration_a = memory.blob(b, "hw-cal-a", wire::HW_CAL_A_BYTES, Usage::Private)?;
            let calibration_b = memory.blob(b, "hw-cal-b", wire::HW_CAL_B_BYTES, Usage::Private)?;
            let globals = memory.blob(b, "globals", wire::GLOBALS_BYTES, Usage::Shared)?;
            let mut hw_b = vec![0; wire::HW_CAL_B_BYTES];
            memory.read(calibration_b, 0, &mut hw_b)?;
            protocol(
                wire::HwDataBPatch {
                    unknown_page: protocol(GpuVa::new(UNKNOWN_PAGE))?,
                    timestamp_base: protocol(GpuVa::new(TIMESTAMP_BASE))?,
                    ttbat_physical: memory.ttbat(),
                    io_addresses,
                }
                .apply(&mut hw_b),
            )?;
            memory.write(calibration_b, 0, &hw_b)?;

            let mut channels = Vec::new();
            channels
                .try_reserve_exact(18)
                .map_err(|_| Error::NoMemory)?;
            for index in 0..18 {
                channels.push(Channel::allocate(memory, index)?);
            }
            let channels: [Channel; 18] = channels.try_into().map_err(|_| Error::InvalidArgs)?;
            let mut descriptors = Vec::new();
            descriptors
                .try_reserve_exact(wire::CHANNEL_COUNT)
                .map_err(|_| Error::NoMemory)?;
            for channel in &channels[..17] {
                descriptors.push(channel.descriptor()?);
            }
            let descriptors = protocol(wire::ChannelSet::new(
                descriptors.try_into().map_err(|_| Error::InvalidArgs)?,
            ))?;

            // Expose the complete source opaque extents to render encoders;
            // the known fragment prefix is initialized separately below.
            let stats_vertex = memory.allocate(0x3004, Usage::Private)?;
            let stats_fragment = memory.allocate(0x1124, Usage::Private)?;
            let mut fragment = vec![0; wire::FRAGMENT_STATS_BYTES];
            protocol(wire::initialize_fragment_stats(&mut fragment))?;
            memory.write(stats_fragment, 0, &fragment)?;
            let stats_compute =
                memory.allocate(wire::COMPUTE_STATS_ALLOCATION_BYTES, Usage::Private)?;
            let fault_info = memory.allocate(0x80, Usage::Private)?;
            let timestamp_scratch = memory.allocate(0xc0, Usage::Private)?;
            let firmware_log_payload =
                memory.allocate(wire::FW_LOG_PAYLOAD_BYTES, Usage::Shared)?;
            let scratch_1b8 = memory.allocate(0x1000, Usage::Private)?;
            let scratch_1c0 = memory.allocate(0x300, Usage::Private)?;
            let scratch_1c8 = memory.allocate(0x1000, Usage::Private)?;
            let (buffer_manager, gpu_alias) = memory.manager()?;
            let runtime = memory.allocate(wire::RUNTIME_POINTERS_BYTES, Usage::Private)?;
            let mut runtime_bytes = vec![0; wire::RUNTIME_POINTERS_BYTES];
            protocol(
                wire::RuntimePointers {
                    channels: descriptors,
                    stats_vertex: stats_vertex.region()?,
                    stats_fragment: stats_fragment.region()?,
                    stats_compute: stats_compute.region()?,
                    hw_cal_a: calibration_a.region()?,
                    fault_info: fault_info.region()?,
                    timestamp_scratch: timestamp_scratch.region()?,
                    hw_cal_b: calibration_b.region()?,
                    firmware_log_payload: firmware_log_payload.region()?,
                    scratch_1b8: scratch_1b8.region()?,
                    scratch_1c0: scratch_1c0.region()?,
                    scratch_1c8: scratch_1c8.region()?,
                    buffer_manager_gpu: gpu_alias,
                    buffer_manager_firmware: buffer_manager.region()?,
                }
                .encode_into(&mut runtime_bytes),
            )?;
            memory.write(runtime, 0, &runtime_bytes)?;
            let status = memory.allocate(wire::FW_STATUS_BYTES, Usage::Shared)?;
            memory.write(
                status,
                0,
                &protocol(wire::firmware_status(channels[17].descriptor()?))?,
            )?;
            let preempt = memory.allocate(wire::PREEMPT_BYTES, Usage::SharedReadOnly)?;
            let initdata = memory.allocate(wire::INIT_DATA_BYTES, Usage::Private)?;
            let initial = protocol(
                wire::InitData {
                    preempt: preempt.region()?,
                    runtime_pointers: runtime.region()?,
                    globals: globals.region()?,
                    firmware_status: status.region()?,
                }
                .encode(),
            )?;
            memory.write(initdata, 0, &initial)?;
            memory.finish()?;
            Ok(Self {
                initdata,
                runtime,
                status,
                globals,
                calibration_a,
                calibration_b,
                stats_vertex,
                stats_fragment,
                stats_compute,
                channels,
                tx_wptr: [0; 13],
                event_rptr: 0,
                fwctl_wptr: 0,
                submission_vote: false,
            })
        })();
        if result.is_err() {
            memory.poison();
        }
        result
    }
    pub fn initdata_gpu_address(&self) -> u64 {
        self.initdata.gpu_address()
    }
    pub fn runtime_gpu_address(&self) -> u64 {
        self.runtime.gpu_address()
    }
    pub fn firmware_status(&self) -> Buffer {
        self.status
    }
    pub fn globals(&self) -> Buffer {
        self.globals
    }
    pub fn calibration_a(&self) -> Buffer {
        self.calibration_a
    }
    pub fn calibration_b(&self) -> Buffer {
        self.calibration_b
    }
    pub fn compute_stats(&self) -> Buffer {
        self.stats_compute
    }
    pub fn vertex_stats(&self) -> Buffer {
        self.stats_vertex
    }
    pub fn fragment_stats(&self) -> Buffer {
        self.stats_fragment
    }
    /// Trusted owner starts one serialized hardware operation, including cache
    /// retirement. No application can request this independently of its work.
    pub(crate) fn begin_device_operation(&mut self, memory: &mut Uat) -> Result<(), Error> {
        self.begin_submission_with(memory)
    }
    /// Call only after actual completion and all required retirement operations.
    /// Unknown/faulted operations retain their vote through recovery or reset.
    pub(crate) fn owner_finish_device_operation(&mut self, memory: &mut Uat) -> Result<(), Error> {
        self.finish_operation_with(memory)
    }
    pub(crate) fn finish_operation_with<A: GraphMemory>(
        &mut self,
        memory: &mut A,
    ) -> Result<(), Error> {
        if !memory.command_ready() || !self.submission_vote {
            return Err(Error::Busy);
        }
        let result = (|| {
            let offset = queue::GLOBALS_PENDING_SUBMISSIONS as u64;
            if memory.read32(self.globals, offset)? != 1 {
                return Err(Error::InvalidArgs);
            }
            memory.write32(self.globals, offset, 0)?;
            memory.publish(self.globals, offset, 4)
        })();
        if result.is_err() {
            memory.poison();
        } else {
            self.submission_vote = false;
        }
        result
    }
    pub fn begin_submission(&mut self, memory: &mut Uat) -> Result<(), Error> {
        if !memory.execution_published() {
            return Err(Error::Busy);
        }
        self.begin_submission_with(memory)
    }
    pub(crate) fn begin_submission_with<A: GraphMemory>(
        &mut self,
        memory: &mut A,
    ) -> Result<(), Error> {
        if !memory.command_ready() || self.submission_vote {
            return Err(Error::Busy);
        }
        let result = (|| {
            let offset = queue::GLOBALS_PENDING_SUBMISSIONS as u64;
            if memory.read32(self.globals, offset)? != 0 {
                return Err(Error::Busy);
            }
            memory.write32(self.globals, offset, 1)?;
            memory.publish(self.globals, offset, 4)?;
            Ok(())
        })();
        if result.is_err() {
            memory.poison();
        } else {
            self.submission_vote = true;
        }
        result
    }
    pub fn log_layout(&self) {
        println!(
            "agx graph: initdata={:#x} runtime={:#x} status={:#x} globals={:#x} cal-a={:#x} cal-b={:#x}; rings remain empty",
            self.initdata_gpu_address(),
            self.runtime_gpu_address(),
            self.status.gpu_address(),
            self.globals.gpu_address(),
            self.calibration_a.gpu_address(),
            self.calibration_b.gpu_address()
        );
    }
    fn queue<A: GraphMemory>(
        &mut self,
        memory: &mut A,
        index: usize,
        packet: [u8; 0x40],
    ) -> Result<u32, Error> {
        if !memory.command_ready() {
            return Err(Error::Busy);
        }
        if index > wire::ChannelId::DEVICE_CONTROL.index() {
            return Err(Error::InvalidArgs);
        }
        let channel = self.channels[index];
        let write_pointer = self.tx_wptr[index];
        let layout = channel.id.layout();
        let rptr = memory.read32(channel.state, 0)?;
        let shared_wptr = memory.read32(channel.state, layout.write_pointer() as u64)?;
        if rptr >= layout.entries() || shared_wptr != write_pointer {
            memory.poison();
            return Err(Error::InvalidArgs);
        }
        let next = (write_pointer + 1) % layout.entries();
        if next == rptr {
            return Err(Error::ShouldWait);
        }
        let offset = protocol(layout.entry_offset(0, write_pointer))? as u64;
        let result = (|| {
            memory.write(channel.ring, offset, &packet)?;
            memory.publish(channel.ring, offset, packet.len() as u64)?;
            memory.write32(channel.state, layout.write_pointer() as u64, next)?;
            memory.publish(channel.state, layout.write_pointer() as u64, 4)
        })();
        if let Err(error) = result {
            memory.poison();
            return Err(error);
        }
        self.tx_wptr[index] = next;
        Ok(next)
    }
    pub fn queue_initialize(&mut self, memory: &mut Uat) -> Result<u32, Error> {
        self.initialize_with(memory)
    }
    pub(crate) fn initialize_with<A: GraphMemory>(&mut self, memory: &mut A) -> Result<u32, Error> {
        self.queue(
            memory,
            wire::ChannelId::DEVICE_CONTROL.index(),
            wire::device_control_initialize(),
        )
    }
    pub fn queue_idle_timestamp_update(&mut self, memory: &mut Uat) -> Result<u32, Error> {
        self.queue(
            memory,
            wire::ChannelId::DEVICE_CONTROL.index(),
            wire::device_control_update_idle_timestamp(),
        )
    }
    pub fn queue_compute(&mut self, memory: &mut Uat, kick: ComputeKick) -> Result<u32, Error> {
        if !self.submission_vote || !memory.execution_published() {
            return Err(Error::Busy);
        }
        self.queue_compute_with(memory, kick)
    }
    pub(crate) fn queue_compute_with<A: GraphMemory>(
        &mut self,
        memory: &mut A,
        kick: ComputeKick,
    ) -> Result<u32, Error> {
        self.queue_pipeline_with(
            memory,
            QueueKick {
                kind: QueueKind::Compute,
                info: kick.info.region()?,
                layout: kick.layout,
                priority: kick.priority,
                write_pointer: kick.write_pointer,
                event: kick.event,
                is_new: kick.is_new,
            },
        )
    }
    pub(crate) fn queue_pipeline(
        &mut self,
        memory: &mut Uat,
        kick: QueueKick,
    ) -> Result<u32, Error> {
        if !self.submission_vote {
            return Err(Error::Busy);
        }
        self.queue_pipeline_with(memory, kick)
    }
    pub(crate) fn queue_pipeline_with<A: GraphMemory>(
        &mut self,
        memory: &mut A,
        kick: QueueKick,
    ) -> Result<u32, Error> {
        let packet = protocol(
            queue::RunQueue {
                kind: kick.kind,
                queue: kick.info,
                layout: kick.layout,
                write_pointer: kick.write_pointer,
                event: kick.event,
                is_new: kick.is_new,
            }
            .encode(),
        )?;
        let id = protocol(wire::ChannelId::queue(kick.priority.index(), kick.kind))?;
        self.queue(memory, id.index(), packet)
    }
    pub(crate) fn queue_grow_ack(
        &mut self,
        memory: &mut Uat,
        ack: apple_agx::render::GrowAck,
    ) -> Result<u32, Error> {
        if !self.submission_vote {
            return Err(Error::Busy);
        }
        let bytes = ack.encode().map_err(|_| Error::InvalidArgs)?;
        self.queue(memory, wire::ChannelId::DEVICE_CONTROL.index(), bytes)
    }
    pub(crate) fn queue_context_invalidation(
        &mut self,
        memory: &mut Uat,
        context: wire::Region,
        current: [u8; 4],
    ) -> Result<u32, Error> {
        if !self.submission_vote {
            return Err(Error::Busy);
        }
        let packet = protocol(queue::invalidate_context(context, current))?;
        self.queue(memory, wire::ChannelId::DEVICE_CONTROL.index(), packet)
    }
    /// Aurora gpu.rs handle_channel_error: the firmware drops the failed work on `pipe` up to `value` and runs
    /// the channel again. Await its consumption before reusing anything the failed work named.
    pub(crate) fn queue_channel_recovery(
        &mut self,
        memory: &mut Uat,
        pipe: apple_agx::mailbox::QueueKind,
        info: wire::Region,
        value: u32,
    ) -> Result<u32, Error> {
        if !self.submission_vote {
            return Err(Error::Busy);
        }
        let packet = protocol(queue::recover_channel(pipe, info, value))?;
        self.queue(memory, wire::ChannelId::DEVICE_CONTROL.index(), packet)
    }
    pub(crate) fn queue_firmware_control(
        &mut self,
        memory: &mut Uat,
        packet: [u8; 0x14],
    ) -> Result<u32, Error> {
        if !self.submission_vote {
            return Err(Error::Busy);
        }
        self.queue_firmware_control_with(memory, packet)
    }
    pub(crate) fn queue_firmware_control_with<A: GraphMemory>(
        &mut self,
        memory: &mut A,
        packet: [u8; 0x14],
    ) -> Result<u32, Error> {
        if !memory.command_ready() {
            return Err(Error::Busy);
        }
        let channel = self.channels[wire::ChannelId::FW_CONTROL.index()];
        let layout = channel.id.layout();
        let rptr = memory.read32(channel.state, 0)?;
        let wptr = memory.read32(channel.state, layout.write_pointer() as u64)?;
        if rptr >= layout.entries() || wptr != self.fwctl_wptr {
            memory.poison();
            return Err(Error::InvalidArgs);
        }
        let next = (wptr + 1) % layout.entries();
        if next == rptr {
            return Err(Error::ShouldWait);
        }
        let offset = protocol(layout.entry_offset(0, wptr))? as u64;
        let result = (|| {
            memory.write(channel.ring, offset, &packet)?;
            memory.publish(channel.ring, offset, 0x14)?;
            memory.write32(channel.state, layout.write_pointer() as u64, next)?;
            memory.publish(channel.state, layout.write_pointer() as u64, 4)
        })();
        if let Err(error) = result {
            memory.poison();
            return Err(error);
        }
        self.fwctl_wptr = next;
        Ok(next)
    }
    pub(crate) fn firmware_control_consumer(&self, memory: &Uat) -> Result<u32, Error> {
        self.firmware_control_consumer_with(memory)
    }
    pub(crate) fn firmware_control_consumer_with<A: GraphMemory>(
        &self,
        memory: &A,
    ) -> Result<u32, Error> {
        let channel = self.channels[wire::ChannelId::FW_CONTROL.index()];
        let rptr = memory.read32(channel.state, 0)?;
        if !memory.command_ready() || rptr >= channel.id.layout().entries() {
            return Err(Error::InvalidArgs);
        }
        Ok(rptr)
    }
    pub fn poll_event(&mut self, memory: &mut Uat) -> Result<Option<event::Event>, Error> {
        self.poll_event_with(memory)
    }
    pub(crate) fn poll_event_with<A: GraphMemory>(
        &mut self,
        memory: &mut A,
    ) -> Result<Option<event::Event>, Error> {
        if !memory.command_ready() {
            return Err(Error::Busy);
        }
        let result = (|| {
            let channel = self.channels[wire::ChannelId::EVENT.index()];
            let layout = channel.id.layout();
            let rptr = memory.read32(channel.state, 0)?;
            let wptr = memory.read32(channel.state, layout.write_pointer() as u64)?;
            if rptr != self.event_rptr || rptr >= layout.entries() || wptr >= layout.entries() {
                return Err(Error::InvalidArgs);
            }
            if rptr == wptr {
                return Ok(None);
            }
            let mut bytes = [0u8; event::MESSAGE_BYTES];
            memory.read(
                channel.ring,
                protocol(layout.entry_offset(0, rptr))? as u64,
                &mut bytes,
            )?;
            let event = protocol(event::Event::decode(&bytes))?;
            let next = (rptr + 1) % layout.entries();
            memory.write32(channel.state, 0, next)?;
            memory.publish(channel.state, 0, 4)?;
            self.event_rptr = next;
            Ok(Some(event))
        })();
        if result.is_err() {
            memory.poison();
        }
        result
    }
    pub fn device_control_consumed(&self, memory: &Uat, token: u32) -> Result<bool, Error> {
        let channel = self.channels[wire::ChannelId::DEVICE_CONTROL.index()];
        let rptr = memory.read32(channel.state, 0)?;
        if token >= channel.id.layout().entries() || rptr >= channel.id.layout().entries() {
            return Err(Error::InvalidArgs);
        }
        Ok(rptr == token)
    }
}
