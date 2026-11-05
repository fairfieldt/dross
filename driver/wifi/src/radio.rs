// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Native callback boundary for the unmodified Linux RTL8822C radio routines.
use crate::{Error, Io, Result};
use core::{
    ffi::c_void,
    sync::atomic::{AtomicBool, Ordering},
};
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub cut: u8,
    pub rfe: u8,
    pub crystal: u8,
    pub paths: u8,
    pub channel: u8,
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
}
unsafe extern "C" {
    fn deck_radio_initialize(ops: *const Operations, config: *const Config, warnings: *mut u32) -> i32;
}
struct Bridge<'a, I> {
    io: &'a mut I,
    physical: &'a [u8; 512],
    deadline: u64,
    error: Option<Error>,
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
        if ![1, 2, 4].contains(&width) || register + width > 0x10000 || register % width != 0 {
            self.error = Some(Error::InvalidAddress(register));
            return false;
        }
        true
    }
}
unsafe extern "C" fn read<I: Io>(ctx: *mut c_void, register: u32, width: u32) -> u32 {
    let bridge = unsafe { &mut *ctx.cast::<Bridge<'_, I>>() };
    if !bridge.register(register, width) {
        return u32::MAX;
    }
    let result = match width {
        1 => bridge.io.read8(register as u16) as u32,
        2 => bridge.io.read16(register as u16) as u32,
        _ => bridge.io.read32(register as u16),
    };
    if register == 0x00f0 && width == 4 && result == u32::MAX {
        bridge.error = Some(Error::DeviceGone);
    }
    result
}
unsafe extern "C" fn write<I: Io>(ctx: *mut c_void, register: u32, value: u32, width: u32) {
    let bridge = unsafe { &mut *ctx.cast::<Bridge<'_, I>>() };
    if !bridge.register(register, width) {
        return;
    }
    match width {
        1 => bridge.io.write8(register as u16, value as u8),
        2 => bridge.io.write16(register as u16, value as u16),
        _ => bridge.io.write32(register as u16, value),
    }
}
unsafe extern "C" fn delay<I: Io>(ctx: *mut c_void, us: u32) {
    let bridge = unsafe { &mut *ctx.cast::<Bridge<'_, I>>() };
    if bridge.expired() {
        return;
    }
    let remaining = bridge.deadline - bridge.io.now_us();
    bridge.io.delay_us((us as u64).min(remaining).min(u32::MAX as u64) as u32);
    bridge.expired();
}
unsafe extern "C" fn expired<I: Io>(ctx: *mut c_void) -> i32 {
    let bridge = unsafe { &mut *ctx.cast::<Bridge<'_, I>>() };
    bridge.expired() as i32
}
unsafe extern "C" fn efuse<I: Io>(ctx: *mut c_void, address: u32) -> u32 {
    let bridge = unsafe { &mut *ctx.cast::<Bridge<'_, I>>() };
    if bridge.expired() {
        return 0xff;
    }
    bridge.physical.get(address as usize).copied().unwrap_or(0xff) as u32
}
unsafe extern "C" fn stage<I: Io>(ctx: *mut c_void, value: u32) {
    let bridge = unsafe { &mut *ctx.cast::<Bridge<'_, I>>() };
    if !bridge.expired() {
        bridge.io.stage(value);
    }
}
static RUNNING: AtomicBool = AtomicBool::new(false);
struct Running;
impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::Release);
    }
}

/// Initialize a passive 20 MHz receiver. PCI DMA rings must already be valid;
/// the upstream generic MAC routine enables RX DMA. All transmit queues remain
/// paused and empty. The MAC protocol core stays enabled, and receive filters
/// admit only beacons/probe replies.
/// The return value counts nonfatal upstream calibration diagnostics.
pub fn initialize<I: Io>(io: &mut I, physical: &[u8; 512], config: Config, deadline: u64) -> Result<u32> {
    if !matches!(config.channel, 1..=11 | 36 | 40 | 44 | 48 | 149 | 153 | 157 | 161 | 165)
        || !(1..=2).contains(&config.paths)
        || config.rfe > 6
    {
        return Err(Error::InvalidConfiguration);
    }
    if RUNNING.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        return Err(Error::Busy);
    }
    let _running = Running;
    let mut bridge = Bridge { io, physical, deadline, error: None };
    let operations = Operations {
        context: (&mut bridge as *mut Bridge<'_, _>).cast(),
        read: read::<I>,
        write: write::<I>,
        delay: delay::<I>,
        expired: expired::<I>,
        efuse: efuse::<I>,
        stage: stage::<I>,
    };
    let mut warnings = 0;
    let status = unsafe { deck_radio_initialize(&operations, &config, &mut warnings) };
    if let Some(error) = bridge.error {
        return Err(error);
    }
    if status != 0 {
        return Err(Error::HardwareInit(status));
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_io::Mock;
    #[test]
    fn unchanged_radio_code_obeys_native_deadline_and_stops_all_further_writes() {
        let mut io = Mock::default();
        let result =
            initialize(&mut io, &[0xff; 512], Config { cut: 3, rfe: 0, crystal: 32, paths: 2, channel: 48 }, 100);
        assert_eq!(result, Err(Error::Deadline));
        assert!(io.now_us() <= 100);
        // Generic MAC cannot complete LLT in this mock. The bridge must not
        // reach BB/RF power enable after its deadline has elapsed.
        assert!(!io.writes.iter().any(|&(r, _, _)| r == 0x1f));
        let mut io = Mock { llt_ready: true, ..Default::default() };
        let result =
            initialize(&mut io, &[0xff; 512], Config { cut: 3, rfe: 0, crystal: 32, paths: 2, channel: 48 }, 50_000);
        assert_eq!(result, Err(Error::Deadline));
        assert!(io.now_us() <= 50_000);
        assert!(
            io.writes.iter().any(|&(r, v, _)| r == 0x1f && v & 7 == 7),
            "must exercise BB/RF initialization after the real generic MAC path"
        );
    }
}
