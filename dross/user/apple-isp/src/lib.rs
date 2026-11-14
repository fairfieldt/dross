// SPDX-License-Identifier: GPL-2.0-only
//! The camera ISP's wire formats on T8112 with the 13.5 firmware: boot arguments, the channel table, 64-byte
//! channel messages, CISP commands, buffer lists and NV12 frame statistics. No hardware access here.
//! Layouts follow Asahi Linux's apple-isp driver (drivers/media/platform/apple/isp at asahi-wip, copyright
//! 2023 Eileen Yoon and The Asahi Linux Contributors, GPL-2.0-only).
#![cfg_attr(not(test), no_std)]
extern crate alloc;
use alloc::{string::String, vec, vec::Vec};
pub mod engine;

pub const MESSAGE_BYTES: usize = 64;
pub const ACK: u64 = 1;
pub const TERMINAL_ACK: u64 = 3;
pub const BOOTARGS_BYTES: usize = 0x180;
pub const CHANNEL_DESCRIPTION_BYTES: usize = 0x100;
pub const IPC_BYTES: usize = 0x1c000;
pub const SETFILE_BYTES: usize = 0x28000;
/// The firmware's two handshake values in its GPIO words.
pub const MAGIC_READY: u32 = 0x0804_2006;
pub const MAGIC_REQUEST: u32 = 0xf7fb_dff9;
pub const META_BYTES: u32 = 0x4840;
pub const POOL_BUFFERS: usize = 16;
pub const BUFFER_STAT_BYTES: u64 = 0x280;
pub const BUFFER_RENDER: u64 = 0x1000_0000;
pub const BUFFER_COMMAND: u64 = 0x3000_0000;
pub const BUFFER_ACK: u64 = 0x8000_0000;
pub const POOL_META: u32 = 0;
pub const POOL_RENDERED: u32 = 1;
pub const POOL_META_CAPTURE: u32 = 8;

/// T8112's fixed addresses the firmware is told about (Linux apple_isp_hw_t8112).
pub mod t8112 {
    pub const PMU_BASE: u64 = 0x2_3b70_4000;
    pub const DSID_CLEAR_BASE: u64 = 0x2_00f1_4000;
    pub const DSID_CLEAR_RANGE: u32 = 0x1000;
    pub const CLOCK_SCRATCH: u64 = 0x2_3b3d_0560;
    pub const BANDWIDTH_SCRATCH: u64 = 0x2_3b3d_05d0;
}

fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
fn put64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}
pub fn get16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}
pub fn get32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
pub fn get64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

/// What the firmware is given at its second boot stage. `shared_base` is the top of the firmware's own heap.
pub struct BootArgs {
    pub ipc_iova: u64,
    pub ipc_bytes: u32,
    pub shared_base: u64,
    pub extra_iova: u64,
    pub extra_bytes: u64,
    pub platform: u32,
    /// Where these arguments are placed.
    pub at: u64,
}
impl BootArgs {
    pub fn encode(&self) -> [u8; BOOTARGS_BYTES] {
        let mut b = [0; BOOTARGS_BYTES];
        put64(&mut b, 0x08, self.ipc_iova);
        put64(&mut b, 0x10, self.shared_base);
        put64(&mut b, 0x18, 0x1000_0000 - self.shared_base);
        put64(&mut b, 0x20, self.extra_iova);
        put64(&mut b, 0x28, self.extra_bytes);
        put32(&mut b, 0x30, self.platform);
        put32(&mut b, 0x50, self.ipc_bytes);
        put32(&mut b, 0x68, 0x40);
        put32(&mut b, 0xa4, 1);
        put32(&mut b, 0xbc, (self.at + BOOTARGS_BYTES as u64 - 0xc) as u32);
        put32(&mut b, 0x17c, 3);
        b
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelKind {
    /// Host to firmware: IO, DEBUG, BUF_H2T.
    Command,
    Reply,
    /// Firmware to host: TERMINAL, SHAREDMALLOC, BUF_T2H, IO_T2H.
    Report,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channel {
    pub name: String,
    pub kind: ChannelKind,
    pub doorbell: u32,
    pub slots: u32,
    pub iova: u64,
    pub cursor: u32,
}
impl Channel {
    /// One 0x100-byte entry of the firmware's channel table.
    pub fn parse(entry: &[u8]) -> Option<Self> {
        if entry.len() < CHANNEL_DESCRIPTION_BYTES { return None; }
        let length = entry[..64].iter().position(|&b| b == 0)?;
        let name = core::str::from_utf8(&entry[..length]).ok()?;
        let kind = match get32(entry, 0x40) {
            0 => ChannelKind::Command,
            1 => ChannelKind::Reply,
            2 => ChannelKind::Report,
            _ => return None,
        };
        let (source, slots) = (get32(entry, 0x44), get32(entry, 0x48));
        if name.is_empty() || source >= 32 || slots == 0 || slots > 4096 { return None; }
        Some(Self { name: name.into(), kind, doorbell: 1 << source, slots, iova: get64(entry, 0x50), cursor: 0 })
    }
    pub fn bytes(&self) -> usize {
        self.slots as usize * MESSAGE_BYTES
    }
    pub fn slot(&self) -> usize {
        self.cursor as usize * MESSAGE_BYTES
    }
    pub fn advance(&mut self) {
        self.cursor = if self.cursor + 1 >= self.slots { 0 } else { self.cursor + 1 };
    }
}
/// A report slot holds a request unless its low bits say the host already answered it.
pub fn report_pending(arg0: u64) -> bool {
    !matches!(arg0 & 0xf, ACK | TERMINAL_ACK)
}

/// A CISP command: the opcode in the high half of the first eight bytes, then packed little-endian fields.
pub struct Command(pub Vec<u8>);
impl Command {
    pub fn new(opcode: u16, bytes: usize) -> Self {
        let mut data = vec![0; bytes];
        put64(&mut data, 0, (opcode as u64) << 32);
        Self(data)
    }
    pub fn u8(mut self, at: usize, value: u8) -> Self { self.0[at] = value; self }
    pub fn u16(mut self, at: usize, value: u16) -> Self { self.0[at..at + 2].copy_from_slice(&value.to_le_bytes()); self }
    pub fn u32(mut self, at: usize, value: u32) -> Self { put32(&mut self.0, at, value); self }
    pub fn u64(mut self, at: usize, value: u64) -> Self { put64(&mut self.0, at, value); self }
    pub fn opcode(&self) -> u16 { (get64(&self.0, 0) >> 32) as u16 }
}

/// Commands, each with the reply length the firmware is asked for (zero: none).
/// The camera's exposure and colour settings: the camera service's controls (user/camera's `Controls`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Controls {
    pub auto_exposure: bool,
    pub scene_white_balance: bool,
    /// The frame rate may fall to half in the dark, for longer exposures.
    pub low_light: bool,
    pub flicker_hz: u32,
}
impl Default for Controls {
    fn default() -> Self {
        Self { auto_exposure: true, scene_white_balance: true, low_light: true, flicker_hz: 60 }
    }
}
impl Controls {
    pub fn valid(&self) -> bool {
        matches!(self.flicker_hz, 50 | 60)
    }
}
/// Auto-exposure's frame-rate limits, in 1/256 frames a second: 30, and 15 with low light (Linux's values).
pub const FRAME_RATE_MAX: u32 = 7680;
pub fn frame_rate_min(controls: &Controls) -> u32 {
    if controls.low_light { FRAME_RATE_MAX / 2 } else { FRAME_RATE_MAX }
}

pub mod command {
    use super::{Command, META_BYTES, POOL_BUFFERS, t8112};
    pub fn start() -> (Command, usize) { (Command::new(0x0000, 0xc), 0) }
    pub fn stop() -> (Command, usize) { (Command::new(0x0001, 0xc), 0) }
    pub fn config_get() -> (Command, usize) { (Command::new(0x0003, 0x1c), 0x1c) }
    pub fn print_enable(on: bool) -> (Command, usize) { (Command::new(0x0004, 0xc).u32(8, on as u32), 0xc) }
    pub fn set_pmu_base() -> (Command, usize) { (Command::new(0x0011, 0x10).u64(8, t8112::PMU_BASE), 0) }
    pub fn pmp_control_set() -> (Command, usize) {
        (Command::new(0x001c, 0x30).u64(0x08, t8112::CLOCK_SCRATCH).u8(0x19, 8)
            .u64(0x1c, t8112::BANDWIDTH_SCRATCH).u8(0x2d, 8), 0)
    }
    pub fn suspend() -> (Command, usize) { (Command::new(0x0021, 8), 0) }
    pub fn flicker_sensor_set(mode: u32) -> (Command, usize) { (Command::new(0x0024, 0xc).u32(8, mode), 0xc) }
    pub fn set_dsid_clear_base() -> (Command, usize) {
        (Command::new(0x3205, 0x14).u64(8, t8112::DSID_CLEAR_BASE).u32(0x10, t8112::DSID_CLEAR_RANGE), 0)
    }
    fn channel(opcode: u16, bytes: usize, channel: u32) -> Command { Command::new(opcode, bytes).u32(8, channel) }
    pub fn channel_start(c: u32) -> (Command, usize) { (channel(0x0100, 0xc, c), 0) }
    pub fn channel_stop(c: u32) -> (Command, usize) { (channel(0x0101, 0xc, c), 0) }
    pub fn buffer_return(c: u32) -> (Command, usize) { (channel(0x0104, 0xc, c), 0) }
    pub fn camera_config_get(c: u32, preset: u32) -> (Command, usize) { (channel(0x0106, 0xdc, c).u32(0xc, preset), 0xdc) }
    pub fn camera_config_select(c: u32, preset: u32) -> (Command, usize) { (channel(0x0107, 0x10, c).u32(0xc, preset), 0) }
    pub fn info_get(c: u32) -> (Command, usize) { (channel(0x010d, 0x118, c), 0x118) }
    pub fn buffer_recycle_mode_set(c: u32, mode: u32) -> (Command, usize) { (channel(0x010e, 0x10, c).u32(0xc, mode), 0) }
    pub fn buffer_recycle_start(c: u32) -> (Command, usize) { (channel(0x010f, 0xc, c), 0) }
    /// The 13.5 firmware takes a 64-bit address for the calibration file.
    pub fn set_file_load(c: u32, iova: u64, bytes: u32) -> (Command, usize) {
        (channel(0x0111, 0x18, c).u64(0xc, iova).u32(0x14, bytes), 0)
    }
    pub fn sif_pixel_format_set(c: u32) -> (Command, usize) { (channel(0x0115, 0x14, c).u8(0xc, 3).u8(0xd, 1), 0) }
    pub fn buffer_pool_config_set(c: u32, pool: u16) -> (Command, usize) {
        (channel(0x0117, 0x9c, c).u16(0xc, pool).u16(0xe, POOL_BUFFERS as u16).u32(0x10, META_BYTES).u32(0x14, META_BYTES)
            .u32(0x94, 1), 0x9c)
    }
    pub fn sbs_enable(c: u32, on: bool) -> (Command, usize) { (channel(0x013b, 0x10, c).u32(0xc, on as u32), 0) }
    pub fn ae_frame_rate_max_set(c: u32, rate: u32) -> (Command, usize) { (channel(0x0208, 0x10, c).u32(0xc, rate), 0) }
    /// Auto-exposure on and off (opcodes from Asahi's isp-cmd.h; Linux never sends them).
    pub fn ae_start(c: u32) -> (Command, usize) { (channel(0x0200, 0xc, c), 0) }
    pub fn ae_stop(c: u32) -> (Command, usize) { (channel(0x0201, 0xc, c), 0) }
    /// The lights' mains frequency in Hz, for auto-exposure to avoid their flicker.
    pub fn ae_flicker_frequency_set(c: u32, hz: u32) -> (Command, usize) { (channel(0x8212, 0x10, c).u32(0xc, hz), 0) }
    pub fn semantic_awb_enable(c: u32, on: bool) -> (Command, usize) { (channel(0x0b18, 0x10, c).u32(0xc, on as u32), 0) }
    pub fn ae_frame_rate_min_set(c: u32, rate: u32) -> (Command, usize) { (channel(0x020a, 0x10, c).u32(0xc, rate), 0) }
    pub fn ae_stability_set(c: u32, value: u32) -> (Command, usize) { (channel(0x021a, 0x10, c).u32(0xc, value), 0) }
    pub fn ae_stability_to_stable_set(c: u32, value: u32) -> (Command, usize) { (channel(0x0229, 0x10, c).u32(0xc, value), 0) }
    /// A rectangle of the sensor's output: offset, then size.
    pub fn crop_set(c: u32, x: u32, y: u32, width: u32, height: u32) -> (Command, usize) {
        (channel(0x0801, 0x1c, c).u32(0xc, x).u32(0x10, y).u32(0x14, width).u32(0x18, height), 0)
    }
    pub fn cnr_start(c: u32) -> (Command, usize) { (channel(0x0a2f, 0xc, c), 0) }
    pub fn mbnr_enable(c: u32) -> (Command, usize) { (channel(0x0a3a, 0x18, c).u32(0x10, 1).u32(0x14, 1), 0) }
    /// Two-plane YUV (NV12), Rec. 709.
    pub fn output_config_set(c: u32, width: u32, height: u32, stride: u32) -> (Command, usize) {
        (channel(0x0b01, 0x38, c).u32(0xc, width).u32(0x10, height).u32(0x14, 1).u32(0x18, 0)
            .u32(0x1c, stride).u32(0x20, stride).u32(0x2c, height).u32(0x34, width), 0)
    }
    pub fn preview_stream_set(c: u32, stream: u32) -> (Command, usize) { (channel(0x0b0d, 0x10, c).u32(0xc, stream), 0) }
    pub fn ae_metering_mode_set(c: u32, mode: u32) -> (Command, usize) { (channel(0x8206, 0x10, c).u32(0xc, mode), 0) }
    pub fn ae_scene_metering_config_set(c: u32) -> (Command, usize) {
        (channel(0x820e, 0x24, c).u32(0xc, 0xb8).u32(0x10, 0x0200_0200).u32(0x14, 0x0028_0800).u32(0x18, 0x00e1_0028)
            .u32(0x1c, 0x000a_0399).u32(0x20, 0x03cc_02cc), 0x24)
    }
    pub fn temporal_filter_start(c: u32, value: u32) -> (Command, usize) { (channel(0xc100, 0x14, c).u32(0xc, 1).u32(0x10, value), 0) }
    pub fn motion_history_start(c: u32) -> (Command, usize) { (channel(0xc102, 0xc, c), 0) }
    pub fn temporal_filter_enable(c: u32) -> (Command, usize) { (channel(0xc113, 0xc, c), 0) }
}

/// One buffer handed to the firmware or returned by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buffer {
    pub pool: u32,
    pub planes: u32,
    pub iovas: [u64; 4],
}
pub const BUFFER_ENTRY_BYTES: usize = 0x40;
/// A buffer list: type 1, a count, then 0x40-byte entries. Returns the length to send, at least the
/// firmware's fixed statistics size.
pub fn encode_buffers(buffers: &[Buffer], out: &mut [u8]) -> Option<u64> {
    let bytes = 16 + buffers.len() * BUFFER_ENTRY_BYTES;
    if out.len() < bytes.max(BUFFER_STAT_BYTES as usize) { return None; }
    out[..bytes.max(BUFFER_STAT_BYTES as usize)].fill(0);
    put64(out, 0, 1);
    put64(out, 8, buffers.len() as u64);
    for (index, buffer) in buffers.iter().enumerate() {
        let at = 16 + index * BUFFER_ENTRY_BYTES;
        for plane in 0..buffer.planes.min(4) as usize {
            put64(out, at + plane * 8, buffer.iovas[plane]);
            put32(out, at + 0x20 + plane * 4, 0x4000_0000);
        }
        put32(out, at + 0x30, buffer.planes);
        put32(out, at + 0x34, buffer.pool);
    }
    Some((bytes as u64).max(BUFFER_STAT_BYTES))
}
/// The buffers in a list the firmware returned; None when its count does not fit its length.
pub fn decode_buffers(list: &[u8]) -> Option<Vec<Buffer>> {
    if list.len() < 16 { return None; }
    let count = usize::try_from(get64(list, 8)).ok()?;
    if count > (list.len() - 16) / BUFFER_ENTRY_BYTES { return None; }
    Some((0..count).map(|index| {
        let at = 16 + index * BUFFER_ENTRY_BYTES;
        let mut iovas = [0; 4];
        for (plane, iova) in iovas.iter_mut().enumerate() { *iova = get64(list, at + plane * 8); }
        Buffer { pool: get32(list, at + 0x34), planes: get32(list, at + 0x30), iovas }
    }).collect())
}

/// One way to use the sensor: a firmware configuration, a crop of its output and the size delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preset {
    pub config: u32,
    pub crop: (u32, u32, u32, u32),
    pub width: u32,
    pub height: u32,
}
impl Preset {
    /// Rows are padded to 64 bytes.
    pub fn stride(&self) -> u32 { self.width.next_multiple_of(64) }
    pub fn luma_bytes(&self) -> usize { (self.stride() * self.height) as usize }
    pub fn frame_bytes(&self) -> usize { self.luma_bytes() + self.luma_bytes() / 2 }
}
/// J413's IMX558 in firmware configuration 0, the uncropped 1920x1920 sensor with dark corners: common
/// sizes are crops of it (Asahi's isp-imx558-cfg0.dtsi; the other configurations need MLVNR).
pub const IMX558: [Preset; 3] = [
    Preset { config: 0, crop: (0, 420, 1920, 1080), width: 1920, height: 1080 },
    Preset { config: 0, crop: (0, 420, 1920, 1080), width: 1280, height: 720 },
    Preset { config: 0, crop: (0, 240, 1920, 1440), width: 640, height: 480 },
];
pub const IMX558_VERSION: u32 = 0x558;

/// What a frame is described by in logs: never its content.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Statistics {
    pub luma_mean: u32,
    pub luma_min: u8,
    pub luma_max: u8,
    /// Mean absolute difference between horizontally adjacent luma samples, times 100.
    pub luma_step: u32,
    pub cb_mean: u32,
    pub cr_mean: u32,
    /// Distinct luma values among the sampled pixels.
    pub luma_levels: u32,
}
/// Statistics of an NV12 frame, sampling every `step`th row and column.
pub fn statistics(frame: &[u8], preset: &Preset, step: usize) -> Option<Statistics> {
    let (stride, width, height) = (preset.stride() as usize, preset.width as usize, preset.height as usize);
    if frame.len() < preset.frame_bytes() || step == 0 || width < 2 { return None; }
    let (mut sum, mut steps, mut count) = (0u64, 0u64, 0u64);
    let (mut low, mut high) = (255u8, 0u8);
    let mut seen = [false; 256];
    for row in (0..height).step_by(step) {
        let line = &frame[row * stride..row * stride + width];
        for column in (0..width - 1).step_by(step) {
            let value = line[column];
            sum += value as u64;
            steps += value.abs_diff(line[column + 1]) as u64;
            low = low.min(value);
            high = high.max(value);
            seen[value as usize] = true;
            count += 1;
        }
    }
    let chroma = &frame[preset.luma_bytes()..];
    let (mut cb, mut cr, mut pairs) = (0u64, 0u64, 0u64);
    for row in (0..height / 2).step_by(step) {
        let line = &chroma[row * stride..row * stride + width];
        for pair in (0..width / 2).step_by(step) {
            cb += line[pair * 2] as u64;
            cr += line[pair * 2 + 1] as u64;
            pairs += 1;
        }
    }
    Some(Statistics {
        luma_mean: (sum / count) as u32, luma_min: low, luma_max: high, luma_step: (steps * 100 / count) as u32,
        cb_mean: (cb / pairs.max(1)) as u32, cr_mean: (cr / pairs.max(1)) as u32,
        luma_levels: seen.iter().filter(|&&s| s).count() as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boot_arguments_match_the_packed_layout() {
        let args = BootArgs { ipc_iova: 0x100_0000, ipc_bytes: 0x1c000, shared_base: 0x100_0000, extra_iova: 0x102_0000,
            extra_bytes: 0x220_0000, platform: 14, at: 0x100_ef80 };
        let b = args.encode();
        assert_eq!(get64(&b, 8), 0x100_0000);
        assert_eq!(get64(&b, 0x18), 0xf00_0000);
        assert_eq!((get64(&b, 0x20), get64(&b, 0x28)), (0x102_0000, 0x220_0000));
        assert_eq!((get32(&b, 0x30), get32(&b, 0x50), get32(&b, 0x68), get32(&b, 0xa4)), (14, 0x1c000, 0x40, 1));
        assert_eq!(get32(&b, 0xbc), 0x100_ef80 + 0x174);
        assert_eq!(get32(&b, 0x17c), 3);
    }
    #[test]
    fn channel_table_entry() {
        let mut entry = [0u8; 0x100];
        entry[..8].copy_from_slice(b"TERMINAL");
        put32(&mut entry, 0x40, 2);
        put32(&mut entry, 0x44, 3);
        put32(&mut entry, 0x48, 768);
        put64(&mut entry, 0x50, 0x100_4000);
        let mut channel = Channel::parse(&entry).unwrap();
        assert_eq!((channel.name.as_str(), channel.kind, channel.doorbell, channel.bytes()), ("TERMINAL", ChannelKind::Report, 8, 768 * 64));
        channel.cursor = 767;
        channel.advance();
        assert_eq!(channel.cursor, 0);
        put32(&mut entry, 0x40, 7);
        assert!(Channel::parse(&entry).is_none());
        assert!(report_pending(0x100_0000) && !report_pending(1) && !report_pending(0x100_0003));
    }
    #[test]
    fn command_sizes_match_linux_structures() {
        let sizes = [(command::start(), 0xc), (command::config_get(), 0x1c), (command::set_pmu_base(), 0x10),
            (command::pmp_control_set(), 0x30), (command::set_dsid_clear_base(), 0x14), (command::info_get(0), 0x118),
            (command::camera_config_get(0, 0), 0xdc), (command::set_file_load(0, 0, 0), 0x18),
            (command::crop_set(0, 0, 0, 0, 0), 0x1c), (command::output_config_set(0, 0, 0, 0), 0x38),
            (command::buffer_pool_config_set(0, 0), 0x9c), (command::mbnr_enable(0), 0x18),
            (command::ae_scene_metering_config_set(0), 0x24), (command::temporal_filter_start(0, 1), 0x14),
            (command::sif_pixel_format_set(0), 0x14)];
        for ((command, _), bytes) in sizes { assert_eq!(command.0.len(), bytes, "opcode {:#x}", command.opcode()); }
        let (pmp, _) = command::pmp_control_set();
        assert_eq!((get64(&pmp.0, 8), pmp.0[0x18], pmp.0[0x19], get64(&pmp.0, 0x1c), pmp.0[0x2d]),
            (t8112::CLOCK_SCRATCH, 0, 8, t8112::BANDWIDTH_SCRATCH, 8));
        let (output, _) = command::output_config_set(0, 1920, 1080, 1920);
        assert_eq!(get64(&output.0, 0), 0x0b01 << 32);
        assert_eq!((get32(&output.0, 0xc), get32(&output.0, 0x10), get32(&output.0, 0x14), get32(&output.0, 0x1c),
            get32(&output.0, 0x2c), get32(&output.0, 0x34)), (1920, 1080, 1, 1920, 1080, 1920));
        let (pool, reply) = command::buffer_pool_config_set(0, POOL_META_CAPTURE as u16);
        assert_eq!((get16(&pool.0, 0xc), get16(&pool.0, 0xe), get32(&pool.0, 0x10), get32(&pool.0, 0x94), reply), (8, 16, 0x4840, 1, 0x9c));
    }
    #[test]
    fn buffer_lists_round_trip() {
        let buffers = [Buffer { pool: POOL_META, planes: 1, iovas: [0x200_0000, 0, 0, 0] },
            Buffer { pool: POOL_RENDERED, planes: 2, iovas: [0x300_0000, 0x31f_a400, 0, 0] }];
        let mut out = [0xffu8; 0x400];
        assert_eq!(encode_buffers(&buffers, &mut out), Some(0x280));
        assert_eq!((get64(&out, 0), get64(&out, 8), get32(&out, 16 + 0x20), get32(&out, 16 + 0x24)), (1, 2, 0x4000_0000, 0));
        assert_eq!(decode_buffers(&out[..0x280]).unwrap(), buffers);
        put64(&mut out, 8, 10);
        assert!(decode_buffers(&out[..0x280]).is_none());
        assert_eq!(encode_buffers(&[buffers[0]; 16], &mut [0; 0x410]), Some(0x410));
    }
    #[test]
    fn frame_statistics() {
        let preset = Preset { config: 0, crop: (0, 0, 100, 4), width: 100, height: 4 };
        assert_eq!((preset.stride(), preset.frame_bytes()), (128, 128 * 6));
        let mut frame = vec![0u8; preset.frame_bytes()];
        for row in 0..4 { for column in 0..100 { frame[row * 128 + column] = (column * 2) as u8; } }
        for row in 0..2 { for pair in 0..50 { frame[512 + row * 128 + pair * 2] = 100; frame[512 + row * 128 + pair * 2 + 1] = 150; } }
        let s = statistics(&frame, &preset, 1).unwrap();
        assert_eq!((s.luma_min, s.luma_max, s.luma_mean, s.luma_step, s.cb_mean, s.cr_mean, s.luma_levels), (0, 196, 98, 200, 100, 150, 99));
        assert!(statistics(&frame[..100], &preset, 1).is_none());
    }
}
