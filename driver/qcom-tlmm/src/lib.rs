// SPDX-License-Identifier: GPL-2.0-only
//! SDM845 TLMM, `qcom,sdm845-pinctrl-v2` layout (the OnePlus R11 kernel's `pinctrl-sdm845-v2.c`, SHA256
//! `c3fcc8d84c04a00c67e8c4ed6284275f0750824df1c0e9d680c5aa608fa6b324`, and `pinctrl-msm.c` register fields).
//! A pin page is `base + tile + 0x1000 * pin`. Only pins with a row in `TABLE` can be addressed; the secure
//! world's pins and the touch owner's pins can never be rows. Register access stays with the caller: a pin's owner
//! maps its page (the kernel grants each listed pin's page whole) and runs `arm`, `service` and `disarm` on it.
#![no_std]
#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;

/// Start of the TLMM register block (`pinctrl_regs` in the stock tree).
pub const BASE: u64 = 0x0340_0000;
pub const PAGE: u64 = 0x1000;
/// Page registers (`PINGROUP` macro: `ctl_reg`, `io_reg`, `intr_cfg_reg`, `intr_status_reg`).
pub const CTL: u64 = 0x0;
pub const IO: u64 = 0x4;
pub const INTR_CFG: u64 = 0x8;
pub const INTR_STATUS: u64 = 0xc;
/// GIC interrupt of the TLMM summary line (SPI 208).
pub const SUMMARY_INTID: u32 = 240;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tile {
    East,
    North,
    South,
}
impl Tile {
    pub const fn offset(self) -> u64 {
        match self {
            Tile::East => 0x0010_0000,
            Tile::North => 0x0050_0000,
            Tile::South => 0x0090_0000,
        }
    }
}

/// A pin this crate may address, and the configuration it needs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Row {
    pub pin: u8,
    pub tile: Tile,
    /// Which function this pin serves; informational.
    pub role: &'static str,
    /// An interrupt may be bound to it.
    pub irq: bool,
}

/// Rows from the buttons plan: the alert slider (126 top, 52 middle, 24 bottom, active low) and the hall sensor.
/// Sources: stock `tri_state_key` and `gpio_keys/hallsensor_key`; R11 `PINGROUP(24, SOUTH`, `(52, NORTH`,
/// `(124, EAST`, `(126, EAST`.
pub const TABLE: [Row; 4] = [
    Row { pin: 24, tile: Tile::South, role: "slider bottom (ring)", irq: true },
    Row { pin: 52, tile: Tile::North, role: "slider middle (vibrate)", irq: true },
    Row { pin: 124, tile: Tile::East, role: "hall sensor", irq: true },
    Row { pin: 126, tile: Tile::East, role: "slider top (silent)", irq: true },
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// GPIO 0-3 and 81-84 belong to the secure world; touching them resets the phone.
    Secure,
    /// The touchscreen's pins, granted to its driver (`qcom-touchd`) by the kernel.
    Touch,
    /// Not in the table.
    NotListed,
    /// The pin is configured in a way this service will not take over (output, direct connect, foreign interrupt).
    InUse,
}

pub const fn is_secure(pin: u8) -> bool {
    pin <= 3 || (pin >= 81 && pin <= 84)
}
pub const fn is_touch(pin: u8) -> bool {
    matches!(pin, 49 | 50 | 88 | 99 | 125)
}

pub fn row(pin: u8) -> Result<&'static Row, Refusal> {
    if is_secure(pin) {
        return Err(Refusal::Secure);
    }
    if is_touch(pin) {
        return Err(Refusal::Touch);
    }
    TABLE.iter().find(|r| r.pin == pin).ok_or(Refusal::NotListed)
}

/// Physical address of a register of a listed pin.
pub fn address(pin: u8, register: u64) -> Result<u64, Refusal> {
    let r = row(pin)?;
    if !matches!(register, CTL | IO | INTR_CFG | INTR_STATUS) {
        return Err(Refusal::NotListed);
    }
    Ok(BASE + r.tile.offset() + PAGE * pin as u64 + register)
}

/// `CTL` fields: pull bits 1:0, function 5:2, drive strength 8:6 (code), output enable bit 9.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ctl {
    pub pull: u8,
    pub function: u8,
    pub drive: u8,
    pub output_enable: bool,
}
impl Ctl {
    pub const fn decode(word: u32) -> Ctl {
        Ctl { pull: (word & 3) as u8, function: ((word >> 2) & 0xf) as u8, drive: ((word >> 6) & 7) as u8, output_enable: word & (1 << 9) != 0 }
    }
    /// Plain GPIO input with no pull and 2 mA drive code: CTL bits 9:0 all zero (the slider's stock state).
    pub const fn is_plain_input(word: u32) -> bool {
        word & 0x3ff == 0
    }
}

/// `INTR_CFG` fields: enable 0, polarity 1, detection 3:2, raw status 4, target 7:5, direct connect 8.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntrCfg {
    pub enable: bool,
    pub polarity: bool,
    pub detection: u8,
    pub raw_status: bool,
    pub target: u8,
    pub direct_connect: bool,
}
impl IntrCfg {
    pub const fn decode(word: u32) -> IntrCfg {
        IntrCfg {
            enable: word & 1 != 0,
            polarity: word & 2 != 0,
            detection: ((word >> 2) & 3) as u8,
            raw_status: word & (1 << 4) != 0,
            target: ((word >> 5) & 7) as u8,
            direct_connect: word & (1 << 8) != 0,
        }
    }
}
/// Routing target of the application processor (`intr_target_kpss_val`).
pub const TARGET_APPS: u32 = 3;
/// `msm_gpio_irq_set_type` for both edges: target apps, raw status on, detection 3, polarity set. The result keeps
/// the interrupt disabled; enabling is a separate step.
pub const fn both_edge_config(current: u32) -> u32 {
    let mut v = current & !(7 << 5);
    v |= TARGET_APPS << 5;
    v |= 1 << 4;
    v &= !(3 << 2);
    v &= !(1 << 1);
    v |= 3 << 2;
    v |= 1 << 1;
    v
}
pub const fn enabled(word: u32) -> u32 {
    word | 1
}
pub const fn disabled(word: u32) -> u32 {
    word & !1
}

/// Refuse outputs, direct connect and enabled interrupts. The pin's owner checks its mux and bias.
pub fn may_take_over(ctl: u32, cfg: u32) -> Result<(), Refusal> {
    let c = Ctl::decode(ctl);
    let i = IntrCfg::decode(cfg);
    if c.output_enable || i.direct_connect || i.enable {
        return Err(Refusal::InUse);
    }
    Ok(())
}
/// Level of a pin from its `IO` word (bit 0 is the input level).
pub const fn level(io: u32) -> bool {
    io & 1 != 0
}

/// One pin's page registers (`CTL`, `IO`, `INTR_CFG`, `INTR_STATUS`), as the holder of its page grant maps them.
pub trait PinPage {
    fn read(&mut self, register: u64) -> u32;
    fn write(&mut self, register: u64, value: u32);
}

/// Why a pin could not be configured, armed or disarmed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PinError {
    /// An output, direct connect, or an interrupt someone else configured: not ours to take.
    InUse,
    /// The requested configuration did not read back.
    Readback,
}

/// How `arm` found the pin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Armed {
    /// Its interrupt was off.
    Fresh,
    /// It was armed exactly as `arm` leaves it, which only an earlier run of the page's holder can have done (a
    /// restarted owner): that interrupt was turned off and its latch cleared first.
    Again,
}

/// Whether `cfg` is the configuration `arm` leaves: both edges, routed to the application processor, enabled, no
/// direct connect.
pub const fn is_armed_config(cfg: u32) -> bool {
    cfg & (1 << 8) == 0 && cfg == enabled(both_edge_config(cfg))
}

/// The stock alert slider uses three 2 mA GPIO inputs with bias disabled in active and suspend.
/// Only change the two bias bits on its three dedicated pages. Refuse a different mux, drive or
/// direction, direct connect, and a live interrupt unless this owner already configured the pin.
pub fn prepare_slider_inputs(pins: &mut [impl PinPage; 3]) -> Result<[u32; 3], PinError> {
    let mut original = [0; 3];
    for (index, pin) in pins.iter_mut().enumerate() {
        let ctl = pin.read(CTL);
        let cfg = pin.read(INTR_CFG);
        if !Ctl::is_plain_input(ctl & !3) || IntrCfg::decode(cfg).direct_connect
            || (cfg & 1 != 0 && (ctl & 3 != 0 || !is_armed_config(cfg)))
        {
            return Err(PinError::InUse);
        }
        original[index] = ctl;
    }
    for index in 0..pins.len() {
        let ctl = original[index];
        if ctl & 3 == 0 { continue; }
        pins[index].write(CTL, ctl & !3);
        if pins[index].read(CTL) != ctl & !3 {
            for (prior, &saved) in pins[..=index].iter_mut().zip(&original) {
                if saved & 3 != 0 {
                    let current = prior.read(CTL);
                    if current & !3 == saved & !3 && current != saved {
                        prior.write(CTL, saved);
                    }
                }
            }
            return Err(PinError::Readback);
        }
    }
    Ok(original)
}

/// Interrupt off, then the latched status cleared (`msm_gpio_irq_mask` and an ack). Checks the enable bit reads clear.
pub fn disarm(page: &mut impl PinPage) -> Result<(), PinError> {
    let cfg = page.read(INTR_CFG);
    page.write(INTR_CFG, disabled(cfg));
    let status = page.read(INTR_STATUS);
    page.write(INTR_STATUS, status & !1);
    if page.read(INTR_CFG) & 1 != 0 {
        return Err(PinError::Readback);
    }
    Ok(())
}

/// Both-edge interrupt on: `msm_gpio_irq_set_type` with the interrupt still off, the status cleared, then enabled and
/// read back. A pin left armed by an earlier run of the owner is disarmed first; any other enabled interrupt, an
/// output or a direct-connect pin is refused with nothing written.
pub fn arm(page: &mut impl PinPage) -> Result<Armed, PinError> {
    let ctl = page.read(CTL);
    let mut cfg = page.read(INTR_CFG);
    let mut how = Armed::Fresh;
    if !Ctl::decode(ctl).output_enable && is_armed_config(cfg) {
        disarm(page)?;
        cfg = page.read(INTR_CFG);
        how = Armed::Again;
    }
    may_take_over(ctl, cfg).map_err(|_| PinError::InUse)?;
    let configured = both_edge_config(cfg);
    page.write(INTR_CFG, configured);
    let status = page.read(INTR_STATUS);
    page.write(INTR_STATUS, status & !1);
    let on = enabled(configured);
    page.write(INTR_CFG, on);
    if page.read(INTR_CFG) != on {
        page.write(INTR_CFG, disabled(cfg));
        return Err(PinError::Readback);
    }
    Ok(how)
}

/// One summary interrupt's work for this pin: true when its status was set, which is then cleared.
pub fn service(page: &mut impl PinPage) -> bool {
    let status = page.read(INTR_STATUS);
    if status & 1 == 0 {
        return false;
    }
    page.write(INTR_STATUS, status & !1);
    true
}
