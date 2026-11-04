// SPDX-License-Identifier: BSD-3-Clause
//! Bounded native boundary for the unchanged RTL8822C GAPK/IQK/DPK graph.
//! Failed calibration quarantines the session; callers must power WLAN off.
extern crate alloc;
use crate::{Error, Result};
use alloc::vec;
use core::{
    ffi::c_void,
    sync::atomic::{AtomicBool, Ordering},
};

pub trait Io: crate::Io {
    /// H2C packet transport assigns sequence and waits for consumption.
    fn packet(&mut self, packet: &[u8; 32], deadline: u64) -> Result<()>;
    fn mailbox(&mut self, command: u8, payload: &[u8], deadline: u64) -> Result<()>;
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub cut: u8,
    pub rfe: u8,
    pub paths: u8,
    pub channel: u8,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Diagnostics {
    pub warnings: u32,
    pub poll_failures: u32,
    pub bt_timeout: bool,
    pub gain_read: bool,
    pub dpk_paths: u8,
    pub band: u8,
    pub channel: u8,
    pub bandwidth: u8,
    pub packets: u32,
    pub mailboxes: u32,
    pub reads: u32,
    pub writes: u32,
    pub elapsed_us: u64,
}
#[derive(Clone, Copy, Debug)]
pub struct Failure {
    pub error: Error,
    pub diagnostics: Diagnostics,
}
#[repr(C)]
#[derive(Default)]
struct RawDiagnostics {
    warnings: u32,
    poll_failures: u32,
    bt_timeout: u32,
    gain_read: u32,
    dpk_paths: u32,
    band: u32,
    channel: u32,
    bandwidth: u32,
}
#[repr(C)]
struct Operations {
    context: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, u32, u32) -> u32,
    write: unsafe extern "C" fn(*mut c_void, u32, u32, u32),
    delay: unsafe extern "C" fn(*mut c_void, u32),
    expired: unsafe extern "C" fn(*mut c_void) -> i32,
    efuse: unsafe extern "C" fn(*mut c_void, u32) -> u32,
    stage: unsafe extern "C" fn(*mut c_void, u32),
    packet: unsafe extern "C" fn(*mut c_void, *const u8) -> i32,
    mailbox: unsafe extern "C" fn(*mut c_void, u8, *const u8, u32) -> i32,
    fault: unsafe extern "C" fn(*mut c_void),
}
unsafe extern "C" {
    fn deck_rfk_workspace_size() -> usize;
    fn deck_rfk_calibrate(
        ops: *const Operations,
        logical: *const u8,
        config: *const Config,
        workspace: *mut c_void,
        bytes: usize,
        out: *mut RawDiagnostics,
    ) -> i32;
}
struct Bridge<'a, I> {
    io: &'a mut I,
    deadline: u64,
    error: Option<Error>,
    reads: u32,
    writes: u32,
    packets: u32,
    mailboxes: u32,
}
impl<I: Io> Bridge<'_, I> {
    fn expired(&mut self) -> bool {
        if self.error.is_some() {
            return true;
        }
        if self.io.now_us() >= self.deadline {
            self.error = Some(Error::Deadline);
            return true;
        }
        false
    }
    fn register(&mut self, register: u32, width: u32) -> bool {
        if self.expired() {
            return false;
        }
        if ![1, 2, 4].contains(&width)
            || register.checked_add(width).is_none_or(|end| end > 0x10000)
            || register % width != 0
        {
            self.error = Some(Error::InvalidAddress(register));
            return false;
        }
        true
    }
}
unsafe extern "C" fn read<I: Io>(context: *mut c_void, register: u32, width: u32) -> u32 {
    let bridge = unsafe { &mut *context.cast::<Bridge<'_, I>>() };
    if !bridge.register(register, width) {
        return u32::MAX;
    }
    bridge.reads += 1;
    let result = match width {
        1 => bridge.io.read8(register as u16) as u32,
        2 => bridge.io.read16(register as u16) as u32,
        _ => bridge.io.read32(register as u16),
    };
    if register == 0xf0 && result == u32::MAX {
        bridge.error = Some(Error::DeviceGone);
    }
    result
}
unsafe extern "C" fn write<I: Io>(context: *mut c_void, register: u32, value: u32, width: u32) {
    let bridge = unsafe { &mut *context.cast::<Bridge<'_, I>>() };
    if !bridge.register(register, width) {
        return;
    }
    // Calibration can pause RF queues but cannot open any queue, including
    // writes to the containing TX protocol dword. Entry requires FF already.
    if register <= 0x522 && register + width > 0x522 && (value >> ((0x522 - register) * 8)) & 255 != 255 {
        bridge.error = Some(Error::InvalidConfiguration);
        return;
    }
    bridge.writes += 1;
    match width {
        1 => bridge.io.write8(register as u16, value as u8),
        2 => bridge.io.write16(register as u16, value as u16),
        _ => bridge.io.write32(register as u16, value),
    }
}
unsafe extern "C" fn delay<I: Io>(context: *mut c_void, us: u32) {
    let bridge = unsafe { &mut *context.cast::<Bridge<'_, I>>() };
    if bridge.expired() {
        return;
    }
    bridge.io.delay_us((us as u64).min(bridge.deadline - bridge.io.now_us()) as u32);
    bridge.expired();
}
unsafe extern "C" fn expired<I: Io>(context: *mut c_void) -> i32 {
    unsafe { (&mut *context.cast::<Bridge<'_, I>>()).expired() as i32 }
}
unsafe extern "C" fn efuse(_: *mut c_void, _: u32) -> u32 {
    0xff
}
unsafe extern "C" fn stage<I: Io>(context: *mut c_void, value: u32) {
    let bridge = unsafe { &mut *context.cast::<Bridge<'_, I>>() };
    if !bridge.expired() {
        bridge.io.stage(value);
    }
}
unsafe extern "C" fn packet<I: Io>(context: *mut c_void, bytes: *const u8) -> i32 {
    let bridge = unsafe { &mut *context.cast::<Bridge<'_, I>>() };
    if bridge.expired() {
        return -110;
    }
    let bytes = unsafe { &*bytes.cast::<[u8; 32]>() };
    let mut expected = [0; 32];
    expected[..6].copy_from_slice(&[1, 255, 14, 0, 9, 0]);
    expected[8] = 1;
    if *bytes != expected {
        bridge.error = Some(Error::InvalidFirmware);
        return -22;
    }
    bridge.packets += 1;
    if let Err(error) = bridge.io.packet(bytes, bridge.deadline) {
        bridge.error = Some(error);
        return -5;
    }
    0
}
unsafe extern "C" fn mailbox<I: Io>(context: *mut c_void, command: u8, bytes: *const u8, len: u32) -> i32 {
    let bridge = unsafe { &mut *context.cast::<Bridge<'_, I>>() };
    if bridge.expired() {
        return -110;
    }
    if command != 0x6d || len != 7 {
        bridge.error = Some(Error::InvalidFirmware);
        return -22;
    }
    let bytes = unsafe { core::slice::from_raw_parts(bytes, len as usize) };
    if bytes[0] > 1 || bytes[1..].iter().any(|&b| b != 0) {
        bridge.error = Some(Error::InvalidFirmware);
        return -22;
    }
    bridge.mailboxes += 1;
    if let Err(error) = bridge.io.mailbox(command, bytes, bridge.deadline) {
        bridge.error = Some(error);
        return -5;
    }
    0
}
unsafe extern "C" fn fault<I: Io>(context: *mut c_void) {
    let bridge = unsafe { &mut *context.cast::<Bridge<'_, I>>() };
    if bridge.error.is_none() {
        bridge.error = Some(Error::HardwareInit(-110));
    }
}
static RUNNING: AtomicBool = AtomicBool::new(false);
struct Running;
impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::Release);
    }
}

/// Caller owns the radio, calibrated table initialization and empty paused TX
/// queues. The exact captured logical efuse map supplies power-tracking mode.
/// Every failure aborts this device session: preserve TX pause and power off
/// with the caller's independent shutdown deadline, rather than reuse state.
pub fn calibrate<I: Io>(
    io: &mut I,
    logical: &[u8; 768],
    config: Config,
    deadline: u64,
) -> core::result::Result<Diagnostics, Failure> {
    let fail = |error| Failure { error, diagnostics: Diagnostics::default() };
    if config.cut != 3 || config.rfe != 5 || config.paths != 2 || config.channel != 48 || logical[0xca] != config.rfe {
        return Err(fail(Error::InvalidConfiguration));
    }
    if RUNNING.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        return Err(fail(Error::Busy));
    }
    let _running = Running;
    let start = io.now_us();
    // SAFETY: constant size query; the C workspace contains all RFK tables on
    // the heap, aligned to its largest pointer/u64 member and initialized zero.
    let bytes = unsafe { deck_rfk_workspace_size() };
    if bytes == 0 || bytes > 1 << 20 {
        return Err(fail(Error::InvalidConfiguration));
    }
    let mut workspace = vec![0u64; bytes.div_ceil(8)];
    let mut bridge = Bridge { io, deadline, error: None, reads: 0, writes: 0, packets: 0, mailboxes: 0 };
    let ops = Operations {
        context: (&mut bridge as *mut Bridge<'_, I>).cast(),
        read: read::<I>,
        write: write::<I>,
        delay: delay::<I>,
        expired: expired::<I>,
        efuse,
        stage: stage::<I>,
        packet: packet::<I>,
        mailbox: mailbox::<I>,
        fault: fault::<I>,
    };
    let mut raw = RawDiagnostics::default();
    // SAFETY: owned workspace/output and valid callbacks. The bridge bounds
    // every register/firmware operation and latches failures before more I/O.
    let status =
        unsafe { deck_rfk_calibrate(&ops, logical.as_ptr(), &config, workspace.as_mut_ptr().cast(), bytes, &mut raw) };
    let diagnostics = Diagnostics {
        warnings: raw.warnings,
        poll_failures: raw.poll_failures,
        bt_timeout: raw.bt_timeout != 0,
        gain_read: raw.gain_read == 1,
        dpk_paths: raw.dpk_paths as u8,
        band: raw.band as u8,
        channel: raw.channel as u8,
        bandwidth: raw.bandwidth as u8,
        packets: bridge.packets,
        mailboxes: bridge.mailboxes,
        reads: bridge.reads,
        writes: bridge.writes,
        elapsed_us: bridge.io.now_us().saturating_sub(start),
    };
    if let Some(error) = bridge.error {
        return Err(Failure { error, diagnostics });
    }
    if status != 0 {
        return Err(Failure { error: Error::HardwareInit(status), diagnostics });
    }
    Ok(diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Io as _;
    use crate::test_io::Mock;
    use std::vec::Vec;
    #[derive(Default)]
    struct Fixture {
        io: Mock,
        packets: Vec<[u8; 32]>,
        mailboxes: Vec<(u8, Vec<u8>)>,
    }
    impl crate::Io for Fixture {
        fn read8(&self, r: u16) -> u8 {
            self.io.read8(r)
        }
        fn read16(&self, r: u16) -> u16 {
            self.io.read16(r)
        }
        fn read32(&self, r: u16) -> u32 {
            self.io.read32(r)
        }
        fn write8(&mut self, r: u16, v: u8) {
            self.io.write8(r, v)
        }
        fn write16(&mut self, r: u16, v: u16) {
            self.io.write16(r, v)
        }
        fn write32(&mut self, r: u16, v: u32) {
            self.io.write32(r, v)
        }
        fn now_us(&self) -> u64 {
            self.io.now_us()
        }
        fn delay_us(&mut self, us: u32) {
            self.io.delay_us(us)
        }
    }
    impl Io for Fixture {
        fn packet(&mut self, p: &[u8; 32], _: u64) -> Result<()> {
            self.packets.push(*p);
            Ok(())
        }
        fn mailbox(&mut self, c: u8, p: &[u8], _: u64) -> Result<()> {
            self.mailboxes.push((c, p.to_vec()));
            Ok(())
        }
    }
    fn config() -> Config {
        Config { cut: 3, rfe: 5, paths: 2, channel: 48 }
    }
    fn logical() -> [u8; 768] {
        let mut map = [0xff; 768];
        map[0xca] = 5;
        map
    }
    fn prepared() -> Fixture {
        let mut io = Fixture::default();
        io.write8(0x522, 0xff);
        io.write32(0x3c60, 0x13130);
        io.write32(0x4c60, 0x13130);
        io.io.writes.clear();
        io
    }
    // One test serializes this C TU's private active pointer. No test models
    // calibration success: that requires serialized hardware acceptance.
    #[test]
    fn unchanged_graph_is_bounded_and_rejects_unsafe_inputs_before_rf_queues_open() {
        let mut io = prepared();
        assert_eq!(calibrate(&mut io, &logical(), config(), 0).unwrap_err().error, Error::Deadline);
        assert!(io.io.writes.is_empty());
        let mut io = Fixture::default();
        assert_eq!(calibrate(&mut io, &logical(), config(), 100).unwrap_err().error, Error::HardwareInit(-16));
        assert!(io.io.writes.is_empty() && io.packets.is_empty() && io.mailboxes.is_empty());
        let mut io = prepared();
        let failure = calibrate(&mut io, &logical(), config(), 100).unwrap_err();
        assert_eq!(failure.error, Error::Deadline);
        assert!(io.now_us() <= 100);
        assert!(io.packets.is_empty());
        assert!(
            io.io.writes.iter().all(|&(r, v, width)| !(r <= 0x522 && r as u32 + width as u32 > 0x522)
                || (v >> ((0x522 - r) * 8)) & 255 == 255)
        );
        let mut io = prepared();
        assert_eq!(
            calibrate(&mut io, &logical(), Config { rfe: 0, ..config() }, 100).unwrap_err().error,
            Error::InvalidConfiguration
        );
        assert!(io.io.writes.is_empty());

        let mut io = prepared();
        let mut bridge =
            Bridge { io: &mut io, deadline: 100, error: None, reads: 0, writes: 0, packets: 0, mailboxes: 0 };
        let context = (&mut bridge as *mut Bridge<'_, Fixture>).cast();
        let mut iqk = [0; 32];
        iqk[..6].copy_from_slice(&[1, 255, 14, 0, 9, 0]);
        iqk[8] = 1;
        assert_eq!(unsafe { packet::<Fixture>(context, iqk.as_ptr()) }, 0);
        let payload = [1, 0, 0, 0, 0, 0, 0];
        assert_eq!(unsafe { mailbox::<Fixture>(context, 0x6d, payload.as_ptr(), 7) }, 0);
        // Even the unchanged graph cannot use this bridge to unpause TX.
        unsafe { write::<Fixture>(context, 0x522, 0x6f, 1) };
        assert_eq!(bridge.error, Some(Error::InvalidConfiguration));
        assert_eq!(unsafe { packet::<Fixture>(context, iqk.as_ptr()) }, -110);
        assert_eq!(bridge.io.packets.len(), 1);
        assert_eq!(bridge.io.mailboxes.len(), 1);
        assert!(bridge.io.io.writes.is_empty());
    }
}
