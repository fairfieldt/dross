// SPDX-License-Identifier: GPL-2.0-only
//! SN012776 muted initialization, adapted from Asahi Linux 6ba0637d
//! sound/soc/codecs/tas2764.c `tas2764_codec_probe` and tas2764-quirks.h
//! (ENABLED_APPLE_QUIRKS 0x3f). Every write leaves PWR_CTRL in software
//! shutdown; nothing here selects a playback mode or touches a serial clock.
use crate::i2c::{Controller, Fault, Registers};

/// Register access through the 128-byte page window at register 0x00.
pub trait Access {
    fn read(&mut self, address: u8, offset: u8) -> Result<u8, Fault>;
    fn write(&mut self, address: u8, offset: u8, value: u8) -> Result<(), Fault>;
    fn delay_ms(&mut self, ms: u64);
}
impl<R: Registers> Access for (&mut Controller<R>, &mut dyn FnMut(u64)) {
    fn read(&mut self, address: u8, offset: u8) -> Result<u8, Fault> {
        self.0.read_byte(address, offset)
    }
    fn write(&mut self, address: u8, offset: u8, value: u8) -> Result<(), Fault> {
        self.0.write_byte(address, offset, value)
    }
    fn delay_ms(&mut self, ms: u64) {
        (self.1)(ms)
    }
}

pub const PAGE: u8 = 0x00;
pub const SW_RST: u8 = 0x01;
pub const PWR_CTRL: u8 = 0x02;
pub const PWR_CTRL_MODE: u8 = 0x07;
pub const PWR_CTRL_SHUTDOWN: u8 = 0x02;
pub const PWR_CTRL_BOP_SRC: u8 = 0x80;
/// VSENSE (bit3) and ISENSE (bit4) power-down; reset leaves both set. Linux's
/// "VSENSE/ISENSE Switch" (inverted DAPM controls) clears them.
pub const PWR_CTRL_SENSE_PD: u8 = 0x18;
pub const TDM_CFG5: u8 = 0x0e;
pub const TDM_CFG6: u8 = 0x0f;
pub const SENSE_ENABLE: u8 = 0x40;
pub const SLOT_MASK: u8 = 0x3f;
pub const BOP_CFG0: u8 = 0x1d;
/// INT_MASK0..4 in Linux write order. Linux unmasks group 0 because it has an
/// AP11 handler; this owner has none, so every amplifier interrupt stays masked
/// and faults are read from the latches (`faults`) instead.
pub const INT_MASKS: [(u8, u8); 5] = [(0x3b, 0xff), (0x3c, 0xff), (0x40, 0xff), (0x41, 0xff), (0x3d, 0xff)];
/// INT_LTCH0, INT_LTCH1, INT_LTCH1_0, INT_LTCH2, INT_LTCH3, INT_LTCH4
/// (TI SLOS998A §8.9.73-8.9.78), the six registers Linux reads on AP11.
pub const INT_LATCHES: [u8; 6] = [0x49, 0x4a, 0x4b, 0x4f, 0x50, 0x51];
/// Documented fault bits per latch: LTCH0 over-temperature, over-current, TDM
/// clock error, BOP infinite hold, BOP mute; LTCH1 OTP CRC and the open/short
/// load-diagnostic code; LTCH1_0 PLL clock error and VBAT1S UVLO; LTCH2 the
/// 105-135 °C steps, LDO under/over-voltage/over-load and PVDD UVLO; LTCH3 the
/// thermal detection thresholds and PVDD-VBAT1S below threshold.
pub const FAULT_BITS: [u8; 6] = [0xc7, 0x58, 0xa0, 0xff, 0xe0, 0x00];
/// Limiter and BOP activity (LTCH0 bits 5-3, LTCH3 bits 4-0), load-diagnostic
/// completion (LTCH1 bit 5) and the TDM clock-error type (LTCH4 bits 2-0):
/// reported, not faults by themselves.
pub const NOTICE_BITS: [u8; 6] = [0x38, 0x20, 0x00, 0x00, 0x1f, 0x07];
/// Everything else is Reserved in the TI datasheet: LTCH1 bits 7 and 2-0,
/// LTCH1_0 bits 6 and 4-0, LTCH4 bits 7-3. SN012776 sets LTCH1 bit 1 from
/// before the first period on every amplifier; it is logged, never a pass.
pub const fn reserved_bits() -> [u8; 6] {
    let mut r = [0u8; 6];
    let mut i = 0;
    while i < 6 {
        r[i] = !(FAULT_BITS[i] | NOTICE_BITS[i]);
        i += 1;
    }
    r
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Latches {
    pub raw: [u8; 6],
}
impl Latches {
    pub fn faults(self) -> [u8; 6] {
        let mut f = [0; 6];
        for i in 0..6 {
            f[i] = self.raw[i] & FAULT_BITS[i];
        }
        f
    }
    pub fn faulted(self) -> bool {
        self.faults().iter().any(|&b| b != 0)
    }
    pub fn reserved(self) -> [u8; 6] {
        let r = reserved_bits();
        let mut out = [0; 6];
        for i in 0..6 {
            out[i] = self.raw[i] & r[i];
        }
        out
    }
}
/// INT_CLK_CFG: IRQZ_CLR (bit 2, self-clearing) clears every latch.
pub const INT_CLK_CFG: u8 = 0x5c;
pub const IRQZ_CLR: u8 = 1 << 2;
pub const BOP_PRESETS: [u8; 24] = [
    0x01, 0x32, 0x02, 0x22, 0x83, 0x2d, 0x80, 0x02, 0x06, 0x32, 0x46, 0x30, 0x02, 0x06, 0x38, 0x40,
    0x30, 0x02, 0x06, 0x3e, 0x37, 0x30, 0xff, 0xe6,
];
/// Quirk bits 0..5 in tas2764_quirk_init_sequences order: noise gate off,
/// DMOD reset, VBAT/PVDD conversion mode, then Apple's three opaque sequences.
/// Entries are (page, register, value).
pub const QUIRKS: [(u8, u8, u8); 21] = [
    (0x00, 0x35, 0xb0),
    (0x00, 0x76, 0x00),
    (0x00, 0x6b, 0x41),
    (0x01, 0x33, 0x80),
    (0x01, 0x37, 0x3a),
    (0x06, 0x14, 0x00),
    (0x06, 0x15, 0x13),
    (0x06, 0x16, 0x52),
    (0x06, 0x17, 0x00),
    (0x06, 0x18, 0xe4),
    (0x06, 0x19, 0x0c),
    (0x06, 0x16, 0xaa),
    (0x06, 0x1b, 0x00),
    (0x06, 0x1c, 0x12),
    (0x06, 0x1d, 0xa0),
    (0x06, 0x1e, 0xd8),
    (0x06, 0x1f, 0x00),
    (0xfd, 0x0d, 0x0d),
    (0xfd, 0x6c, 0x02),
    (0xfd, 0x6d, 0x0f),
    (0xfd, 0x0d, 0x00),
];

/// J413 sense slots from t8112-j413.dts `ti,imon-slot-no`/`ti,vmon-slot-no`.
pub const fn sense_slots(address: u8) -> Option<(u8, u8)> {
    match address {
        0x38 => Some((0, 2)),
        0x39 => Some((8, 10)),
        0x3b => Some((4, 6)),
        0x3c => Some((12, 14)),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Transport(Fault),
    UnknownAddress,
    /// A register read back other than written: (page, register, wrote, read).
    Readback(u8, u8, u8, u8),
    /// PWR_CTRL mode bits left software shutdown.
    NotShutdown(u8),
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub power_control: u8,
    pub tdm_cfg5: u8,
    pub tdm_cfg6: u8,
    /// INT_MASK0..4 as read back. Reserved bits read 0 (hallow: MASK1 0xff -> 0xfe),
    /// so these are recorded rather than compared.
    pub int_masks: [u8; 5],
    pub writes: u32,
    pub reads: u32,
}

struct Paged<'a, A: Access> {
    io: &'a mut A,
    address: u8,
    page: u8,
    report: Report,
}
impl<A: Access> Paged<'_, A> {
    fn select(&mut self, page: u8) -> Result<(), Error> {
        if self.page != page {
            self.raw_write(PAGE, page)?;
            self.page = page;
        }
        Ok(())
    }
    fn raw_write(&mut self, offset: u8, value: u8) -> Result<(), Error> {
        self.report.writes += 1;
        self.io.write(self.address, offset, value).map_err(Error::Transport)
    }
    fn read(&mut self, page: u8, offset: u8) -> Result<u8, Error> {
        self.select(page)?;
        self.report.reads += 1;
        self.io.read(self.address, offset).map_err(Error::Transport)
    }
    fn write(&mut self, page: u8, offset: u8, value: u8) -> Result<(), Error> {
        self.select(page)?;
        if offset == PAGE {
            self.page = value;
        }
        self.raw_write(offset, value)
    }
    fn update(&mut self, offset: u8, mask: u8, value: u8) -> Result<u8, Error> {
        let old = self.read(0, offset)?;
        let new = (old & !mask) | (value & mask);
        if new != old {
            self.write(0, offset, new)?;
        }
        Ok(new)
    }
    fn expect(&mut self, page: u8, offset: u8, value: u8) -> Result<(), Error> {
        let read = self.read(page, offset)?;
        if read != value {
            return Err(Error::Readback(page, offset, value, read));
        }
        Ok(())
    }
    fn shutdown(&mut self) -> Result<u8, Error> {
        let p = self.read(0, PWR_CTRL)?;
        if p & PWR_CTRL_MODE != PWR_CTRL_SHUTDOWN {
            return Err(Error::NotShutdown(p));
        }
        Ok(p)
    }
}

/// Software reset, interrupt masks, I/V sense slots, brown-out source and
/// presets, then the six enabled Apple quirks, each checked in software shutdown.
/// Page 0 is selected on success. Opaque page-6/0xfd values are not read back.
pub fn muted_init<A: Access>(io: &mut A, address: u8) -> Result<Report, Error> {
    let (i_slot, v_slot) = sense_slots(address).ok_or(Error::UnknownAddress)?;
    let mut c = Paged {
        io,
        address,
        page: 0,
        report: Report::default(),
    };
    // The identification reads left page 0 selected; reset also returns there.
    c.write(0, SW_RST, 1)?;
    c.page = 0;
    c.io.delay_ms(2);
    c.shutdown()?;
    for (offset, value) in INT_MASKS {
        c.write(0, offset, value)?;
    }
    let cfg5 = c.update(TDM_CFG5, SENSE_ENABLE | SLOT_MASK, SENSE_ENABLE | v_slot)?;
    let cfg6 = c.update(TDM_CFG6, SENSE_ENABLE | SLOT_MASK, SENSE_ENABLE | i_slot)?;
    c.update(PWR_CTRL, PWR_CTRL_BOP_SRC, PWR_CTRL_BOP_SRC)?;
    for (i, value) in BOP_PRESETS.into_iter().enumerate() {
        c.write(0, BOP_CFG0 + i as u8, value)?;
    }
    for (page, offset, value) in QUIRKS {
        c.write(page, offset, value)?;
    }
    let mut int_masks = [0; 5];
    for (i, (offset, _)) in INT_MASKS.into_iter().enumerate() {
        int_masks[i] = c.read(0, offset)?;
    }
    c.expect(0, BOP_CFG0, BOP_PRESETS[0])?;
    c.expect(0, BOP_CFG0 + 23, BOP_PRESETS[23])?;
    c.expect(0, 0x35, 0xb0)?;
    c.expect(0, 0x6b, 0x41)?;
    c.expect(1, 0x33, 0x80)?;
    c.expect(1, 0x37, 0x3a)?;
    c.expect(0, TDM_CFG5, cfg5)?;
    c.expect(0, TDM_CFG6, cfg6)?;
    c.select(0)?;
    let power = c.shutdown()?;
    if power & PWR_CTRL_BOP_SRC == 0 {
        return Err(Error::Readback(0, PWR_CTRL, PWR_CTRL_BOP_SRC, power));
    }
    c.report.power_control = power;
    c.report.tdm_cfg5 = cfg5;
    c.report.tdm_cfg6 = cfg6;
    c.report.int_masks = int_masks;
    Ok(c.report)
}

/// J413 speaker BE TDM slot and BE slot count (macaudio masks 0x5 left, 0xa right).
pub const fn playback_slot(address: u8) -> Option<(u8, u8)> {
    match address {
        0x38 => Some((0, 3)),
        0x39 => Some((2, 3)),
        0x3b => Some((1, 4)),
        0x3c => Some((3, 4)),
        _ => None,
    }
}
/// Board `dai-tdm-slot-tx-idle-mask`: the woofers drive zeros in the other
/// side's sense byte-slots, so the two SDOUT lines can be combined.
pub const fn idle_mask(address: u8) -> Option<u32> {
    match address {
        0x38 => Some(0xf0f0),
        0x3b => Some(0x0f0f),
        _ => None,
    }
}
pub const TDM_CFG0: u8 = 0x08;
pub const TDM_CFG1: u8 = 0x09;
pub const TDM_CFG2: u8 = 0x0a;
pub const TDM_CFG3: u8 = 0x0c;
pub const TDM_CFG4: u8 = 0x0d;
pub const DVC: u8 = 0x1a;
pub const CHNL_0: u8 = 0x03;
pub const SDOUT_HIZ_1: u8 = 0x3d;
pub const SDOUT_HIZ_9: u8 = 0x45;
pub const PWR_CTRL_MUTE: u8 = 0x01;

/// macaudio's I2S | IB_IF format at 48 kHz, 32-bit words in 32-bit slots:
/// CFG0 48 kHz ramp, frame start 0; CFG1 RX start slot 1, RX falling edge;
/// CFG4 TX rising edge; CFG2 RXW/RXS 32 bits; CFG3 left = right = slot.
/// Returns CFG0..CFG4 as read back. Expects page 0 selected (after muted_init).
pub fn tdm_config<A: Access>(io: &mut A, address: u8) -> Result<[u8; 5], Error> {
    let (slot, _) = playback_slot(address).ok_or(Error::UnknownAddress)?;
    let mut c = Paged { io, address, page: 0, report: Report::default() };
    c.update(TDM_CFG0, 0x2f, 0x08)?;
    c.update(TDM_CFG1, 0x3f, (1 << 1) | 1)?;
    c.update(TDM_CFG4, 0x01, 0)?;
    c.update(TDM_CFG2, 0x0f, 0x0c | 0x02)?;
    c.write(0, TDM_CFG3, (slot << 4) | slot)?;
    if let Some(mask) = idle_mask(address) {
        for i in 0..4 {
            c.write(1, SDOUT_HIZ_1 + i, (mask >> (8 * i)) as u8)?;
        }
        let hiz9 = c.read(1, SDOUT_HIZ_9)?;
        c.write(1, SDOUT_HIZ_9, hiz9 | 0x80)?;
        c.expect(1, SDOUT_HIZ_1, mask as u8)?;
    }
    let mut cfg = [0; 5];
    for (i, offset) in [TDM_CFG0, TDM_CFG1, TDM_CFG2, TDM_CFG3, TDM_CFG4].into_iter().enumerate() {
        cfg[i] = c.read(0, offset)?;
    }
    if cfg[3] != (slot << 4) | slot || cfg[2] & 0x0f != 0x0e {
        return Err(Error::Readback(0, TDM_CFG3, (slot << 4) | slot, cfg[3]));
    }
    Ok(cfg)
}
/// Software shutdown -> mute (mode 1) with V/I sense powered: the DAC is muted.
pub fn mute<A: Access>(io: &mut A, address: u8) -> Result<u8, Error> {
    let mut c = Paged { io, address, page: 0, report: Report::default() };
    let p = c.update(PWR_CTRL, PWR_CTRL_MODE | PWR_CTRL_SENSE_PD, PWR_CTRL_MUTE)?;
    let read = c.read(0, PWR_CTRL)?;
    if read != p || read & (PWR_CTRL_MODE | PWR_CTRL_SENSE_PD) != PWR_CTRL_MUTE {
        return Err(Error::Readback(0, PWR_CTRL, p, read));
    }
    Ok(read)
}
/// J413 machine settings from Linux macaudio (`macaudio_j413_cfg`,
/// `macaudio_set_speaker`): amplifier level 15 (18.5 dBV, the model's
/// 1850 mB), mono left ASI source, DC-block corner 2 Hz on woofers and
/// 800 Hz on tweeters, over-current retry. TI SLOS998A §8.9.7/8/10/14.
pub const AMP_LEVEL: u8 = 15;
pub const AMP_GAIN_MB: i32 = 1100 + 50 * AMP_LEVEL as i32;
pub const DC_BLK0: u8 = 0x04;
pub const MISC_CFG1: u8 = 0x06;
pub const fn tweeter(address: u8) -> bool {
    matches!(address, 0x39 | 0x3c)
}
/// Returns CHNL_0, DC_BLK0, MISC_CFG1, TDM_CFG2 as read back.
pub fn speaker_settings<A: Access>(io: &mut A, address: u8) -> Result<[u8; 4], Error> {
    playback_slot(address).ok_or(Error::UnknownAddress)?;
    let hpf = if tweeter(address) { 6 } else { 1 };
    let mut c = Paged { io, address, page: 0, report: Report::default() };
    let chnl = c.update(CHNL_0, 0x3e, AMP_LEVEL << 1)?;
    let dc = c.update(DC_BLK0, 0x07, hpf)?;
    let misc = c.update(MISC_CFG1, 1 << 5, 1 << 5)?;
    let cfg2 = c.update(TDM_CFG2, 0x30, 0x10)?;
    let read = [c.read(0, CHNL_0)?, c.read(0, DC_BLK0)?, c.read(0, MISC_CFG1)?, c.read(0, TDM_CFG2)?];
    for (i, (offset, want)) in [(CHNL_0, chnl), (DC_BLK0, dc), (MISC_CFG1, misc), (TDM_CFG2, cfg2)].into_iter().enumerate() {
        if read[i] != want {
            return Err(Error::Readback(0, offset, want, read[i]));
        }
    }
    Ok(read)
}
/// Set the digital volume, 0.5 dB per step below 0 dB (0x00..0xc8), and read it back.
pub fn set_volume<A: Access>(io: &mut A, address: u8, dvc: u8) -> Result<(), Error> {
    let mut c = Paged { io, address, page: 0, report: Report::default() };
    c.write(0, DVC, dvc)?;
    c.expect(0, DVC, dvc)
}
/// DVC 0xc9: digital volume at mute (0 dB is 0x00, 0.5 dB steps).
pub const DVC_MUTE: u8 = 0xc9;
/// Active mode with the digital volume at mute, so I/V sense runs while no
/// sample can reach the speaker. Only the protected lease owner calls this.
pub fn activate_digitally_muted<A: Access>(io: &mut A, address: u8) -> Result<u8, Error> {
    activate(io, address, DVC_MUTE)
}
/// Active mode at a set digital volume (read back before the mode changes),
/// V/I sense kept powered. Only the protected lease owner calls this, under a
/// renewed kernel lease and a model decision.
pub fn activate<A: Access>(io: &mut A, address: u8, dvc: u8) -> Result<u8, Error> {
    let mut c = Paged { io, address, page: 0, report: Report::default() };
    c.write(0, DVC, dvc)?;
    c.expect(0, DVC, dvc)?;
    let p = c.update(PWR_CTRL, PWR_CTRL_MODE, 0)?;
    let read = c.read(0, PWR_CTRL)?;
    if read != p || read & PWR_CTRL_MODE != 0 {
        return Err(Error::Readback(0, PWR_CTRL, p, read));
    }
    Ok(read)
}
/// The six latches as read now. Reading does not clear them.
pub fn latches<A: Access>(io: &mut A, address: u8) -> Result<Latches, Error> {
    let mut c = Paged { io, address, page: 0, report: Report::default() };
    let mut raw = [0; 6];
    for (i, offset) in INT_LATCHES.into_iter().enumerate() {
        raw[i] = c.read(0, offset)?;
    }
    Ok(Latches { raw })
}
/// Clear every latch (IRQZ_CLR), keeping the other INT_CLK_CFG fields.
pub fn clear_latches<A: Access>(io: &mut A, address: u8) -> Result<(), Error> {
    let mut c = Paged { io, address, page: 0, report: Report::default() };
    let cfg = c.read(0, INT_CLK_CFG)?;
    c.write(0, INT_CLK_CFG, cfg | IRQZ_CLR)
}
/// DVC (digital volume) and CHNL_0 (amplifier gain) as read now.
pub fn gains<A: Access>(io: &mut A, address: u8) -> Result<(u8, u8), Error> {
    let mut c = Paged { io, address, page: 0, report: Report::default() };
    Ok((c.read(0, DVC)?, c.read(0, CHNL_0)?))
}

#[cfg(test)]
#[path = "codec_tests.rs"]
mod tests;
