//! The camera module in the VAIO's lid: its power and its picture settings go through the SPIC (Sony's
//! programmable I/O controller), which acpid owns and lets this driver use through its `camera` channel. The
//! sequence is XP's (SONYMCAP.sys calls SonyPI.sys's IOCTLs for SPIC commands with one and two arguments): Linux's
//! sonypi/sony-laptop camera code uses the same commands, except that it polls with a different one (`call1(0x93)`).
use crate::Fault;

/// The SPIC's camera commands, as acpid's `camera` channel passes them on.
pub trait Spic {
    /// A command with one argument (sonypi's `call2`), and its answer.
    fn call2(&mut self, command: u8, argument: u8) -> Result<u8, Fault>;
    /// A command with two (`call3`).
    fn call3(&mut self, command: u8, argument: u8, value: u8) -> Result<u8, Fault>;
    /// Sleeps `ms` between commands (answering the chip's interrupts); false when init has asked the driver to stop.
    fn pause(&mut self, ms: u32) -> bool;
}

/// The SPIC commands for the camera.
pub mod spic {
    /// 1: on, 0: off.
    pub const POWER: u8 = 0x91;
    /// Bit 0: on (XP polls it after POWER).
    pub const POWERED: u8 = 0x92;
    /// Reads a module register.
    pub const GET: u8 = 0x8f;
    /// Writes one.
    pub const SET: u8 = 0x90;
}

/// The module's registers (sonypi's SONYPI_CAMERA_* and XP's registry names agree on 0 to 6).
pub mod register {
    pub const BRIGHTNESS: u8 = 0;
    pub const CONTRAST: u8 = 1;
    pub const HUE: u8 = 2;
    pub const COLOR: u8 = 3;
    pub const SHARPNESS: u8 = 4;
    /// Bit 6 mutes the picture; the others choose exposure and white balance.
    pub const PICTURE: u8 = 5;
    pub const AGC: u8 = 6;
    /// Bit 1: ready. Bit 2: which way the lens faces (the module swivels).
    pub const STATUS: u8 = 7;
    pub const REVISION: u8 = 8;
    pub const ROM: u8 = 9;
    /// Written 0x5a once the module is ready (both XP and Linux).
    pub const CONTROL: u8 = 0x10;

    pub const MUTE: u8 = 1 << 6;
    pub const READY: u8 = 1 << 1;
    pub const FACING: u8 = 1 << 2;
}

/// The settings XP's driver restores once the module is ready (its INF's defaults, XP 0x1c682).
pub const SETTINGS: [(u8, u8); 6] = [
    (register::BRIGHTNESS, 32),
    (register::CONTRAST, 32),
    (register::HUE, 32),
    (register::COLOR, 32),
    (register::SHARPNESS, 32),
    (register::PICTURE, 48),
];

/// What the module said as it came on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Module {
    /// Milliseconds until the SPIC said the power was on (None: not in 5 s, which XP lets pass).
    pub powered_ms: Option<u32>,
    /// Milliseconds until the module said it was ready (None: not in 10 s; XP then leaves its settings alone).
    pub ready_ms: Option<u32>,
    pub status: u8,
    pub revision: u8,
    pub rom: u8,
    /// Settings writes the module refused (answered nonzero three times).
    pub refused: u32,
}

/// Writes a module register as XP does: up to three times, 25 ms apart, until it answers 0.
fn set(spic: &mut impl Spic, register: u8, value: u8) -> Result<bool, Fault> {
    for attempt in 0..3 {
        if spic.call3(spic::SET, register, value)? == 0 {
            return Ok(true);
        }
        if attempt < 2 && !spic.pause(25) {
            return Err(Fault::Stopped);
        }
    }
    Ok(false)
}

/// Turns the module on and readies it (XP 0x1d78a: the power through 0x1d3ca, then 0x1c0c6's wait and control
/// write, then 0x1c682's settings). Like XP it carries on when the SPIC doesn't say the power is on, and leaves the
/// settings alone when the module never says it is ready: what it found is in `Module`.
pub fn power_on(spic: &mut impl Spic) -> Result<Module, Fault> {
    let mut module = Module::default();
    spic.call2(spic::POWER, 1)?;
    // Up to 5 s for the SPIC to say the power is on, 100 ms apart.
    let mut elapsed = 0;
    while elapsed <= 5_000 {
        if spic.call2(spic::POWERED, 0)? & 1 != 0 {
            module.powered_ms = Some(elapsed);
            break;
        }
        if !spic.pause(100) {
            return Err(Fault::Stopped);
        }
        elapsed += 100;
    }
    if !ready(spic, &mut module)? {
        return Ok(module);
    }
    // The control register, written again while the module answers 1.
    for pause in [25, 25, 100, 100, 0] {
        if spic.call3(spic::SET, register::CONTROL, 0x5a)? != 1 || pause == 0 {
            break;
        }
        if !spic.pause(pause) {
            return Err(Fault::Stopped);
        }
    }
    let mut again = Module::default();
    if !ready(spic, &mut again)? {
        return Ok(module);
    }
    for (register, value) in SETTINGS {
        // The picture register's mute bit stays clear whatever was there.
        let value = if register == register::PICTURE { value & !register::MUTE } else { value & 0x3f };
        if !set(spic, register, value)? {
            module.refused += 1;
        }
    }
    // AGC keeps its top two bits (XP reads them first, again if the module answers 0xff).
    let mut agc = spic.call2(spic::GET, register::AGC)?;
    for _ in 0..2 {
        if agc != 0xff {
            break;
        }
        if !spic.pause(25) {
            return Err(Fault::Stopped);
        }
        agc = spic.call2(spic::GET, register::AGC)?;
    }
    if !set(spic, register::AGC, agc & 0xc0)? {
        module.refused += 1;
    }
    module.revision = spic.call2(spic::GET, register::REVISION)?;
    module.rom = spic.call2(spic::GET, register::ROM)?;
    Ok(module)
}

/// Up to 400 reads 25 ms apart until the status register says ready, whichever way the lens faces (XP 0x1c096 and
/// 0x1c074: status & 0xfa == 2), and 25 ms more once it does.
fn ready(spic: &mut impl Spic, module: &mut Module) -> Result<bool, Fault> {
    let mut elapsed = 0;
    for attempt in 0..400 {
        module.status = spic.call2(spic::GET, register::STATUS)?;
        if module.status & !(1 | register::FACING) == register::READY {
            module.ready_ms = Some(elapsed);
            return if spic.pause(25) { Ok(true) } else { Err(Fault::Stopped) };
        }
        if attempt < 399 && !spic.pause(25) {
            return Err(Fault::Stopped);
        }
        elapsed += 25;
    }
    Ok(false)
}

/// Turns the module off (XP 0x1d3fc).
pub fn power_off(spic: &mut impl Spic) -> Result<(), Fault> {
    spic.call2(spic::POWER, 0).map(|_| ())
}
