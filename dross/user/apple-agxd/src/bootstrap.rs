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
    channels: [Channel; 18],
    device_wptr: u32,
}
impl Graph {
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

            // These checked wire lengths are smaller than Aurora's deliberately
            // opaque statistics structs. Each private backing is a full zeroed
            // 16KiB page, covering Aurora's 0x3004/0x1124-byte records as well.
            let stats_vertex = memory.allocate(wire::VERTEX_STATS_BYTES, Usage::Private)?;
            let stats_fragment = memory.allocate(wire::FRAGMENT_STATS_BYTES, Usage::Private)?;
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
                channels,
                device_wptr: 0,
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
    fn queue<A: GraphMemory>(&mut self, memory: &mut A, packet: [u8; 0x40]) -> Result<u32, Error> {
        if !memory.command_ready() {
            return Err(Error::Busy);
        }
        let channel = self.channels[wire::ChannelId::DEVICE_CONTROL.index()];
        let layout = channel.id.layout();
        let rptr = memory.read32(channel.state, 0)?;
        let shared_wptr = memory.read32(channel.state, layout.write_pointer() as u64)?;
        if rptr >= layout.entries() || shared_wptr != self.device_wptr {
            memory.poison();
            return Err(Error::InvalidArgs);
        }
        let next = (self.device_wptr + 1) % layout.entries();
        if next == rptr {
            return Err(Error::ShouldWait);
        }
        let offset = protocol(layout.entry_offset(0, self.device_wptr))? as u64;
        memory.write(channel.ring, offset, &packet)?;
        memory.publish(channel.ring, offset, packet.len() as u64)?;
        memory.write32(channel.state, layout.write_pointer() as u64, next)?;
        memory.publish(channel.state, layout.write_pointer() as u64, 4)?;
        self.device_wptr = next;
        Ok(next)
    }
    pub fn queue_initialize(&mut self, memory: &mut Uat) -> Result<u32, Error> {
        self.initialize_with(memory)
    }
    pub(crate) fn initialize_with<A: GraphMemory>(&mut self, memory: &mut A) -> Result<u32, Error> {
        self.queue(memory, wire::device_control_initialize())
    }
    pub fn queue_idle_timestamp_update(&mut self, memory: &mut Uat) -> Result<u32, Error> {
        self.queue(memory, wire::device_control_update_idle_timestamp())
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
