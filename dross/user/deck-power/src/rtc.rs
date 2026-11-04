//! MC146818 relative recovery alarm. No clock or date registers are written.
//! The owner serializes the entire index/data interface and supplies the OS's
//! tracked NMI mask; reading port 0x70 is not a portable way to discover it.

pub trait RtcIo {
    fn nmi_masked(&mut self) -> bool;
    fn select(&mut self, index_with_nmi: u8);
    fn read_data(&mut self) -> u8;
    fn write_data(&mut self, value: u8);
    fn now_us(&mut self) -> u64;
    fn relax(&mut self);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Timeout,
    InvalidTime,
    ClockStopped,
    InterruptsEnabled,
    Readback,
    RollbackFailed,
    AlarmStillArmed,
    Range,
}
type Result<T> = core::result::Result<T, Error>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Time {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}
impl Time {
    pub fn seconds(self) -> u32 {
        self.hour as u32 * 3600 + self.minute as u32 * 60 + self.second as u32
    }
    fn from_seconds(seconds: u32) -> Self {
        let s = seconds % 86400;
        Self {
            hour: (s / 3600) as u8,
            minute: (s / 60 % 60) as u8,
            second: (s % 60) as u8,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Saved {
    control: u8,
    second: u8,
    minute: u8,
    hour: u8,
    day: Option<u8>,
    month: Option<u8>,
}
#[must_use = "cancel the recovery alarm after wake or an aborted sleep"]
#[derive(Debug)]
pub struct ArmedAlarm {
    pub target: Time,
    /// Conservative earliest firing time. Refuse entry once this deadline has
    /// passed; RTC seconds have up to one second of subsecond uncertainty.
    pub earliest_fire_us: u64,
    saved: Saved,
}
#[derive(Clone, Copy, Debug)]
pub struct AlarmCheck {
    pub before: Time,
    pub target: Time,
    pub original_control: u8,
}
#[derive(Clone, Copy, Debug)]
pub struct AlarmFireCheck {
    pub before: Time,
    pub target: Time,
    pub elapsed_us: u64,
    pub flags: u8,
    pub original_control: u8,
    pub day_before: Option<u8>,
    pub day_armed: Option<u8>,
}
pub struct Rtc<I> {
    io: I,
    timeout_us: u64,
    day_alarm: Option<u8>,
    month_alarm: Option<u8>,
    pending_restore: Option<Saved>,
}
impl<I: RtcIo> Rtc<I> {
    /// Alarm register indices are the FADT's DAY_ALRM/MON_ALRM (zero = absent).
    pub fn new(io: I, timeout_us: u64, day_alarm: u8, month_alarm: u8) -> Self {
        assert!(day_alarm < 128 && month_alarm < 128);
        assert!((day_alarm == 0 || day_alarm >= 0x0d) && (month_alarm == 0 || month_alarm >= 0x0d));
        assert!(day_alarm == 0 || month_alarm == 0 || day_alarm != month_alarm);
        Self {
            io,
            timeout_us,
            day_alarm: (day_alarm != 0).then_some(day_alarm),
            month_alarm: (month_alarm != 0).then_some(month_alarm),
            pending_restore: None,
        }
    }
    pub fn into_inner(self) -> I {
        self.io
    }
    fn check(&mut self, start: u64) -> Result<()> {
        if self.io.now_us().wrapping_sub(start) >= self.timeout_us {
            Err(Error::Timeout)
        } else {
            Ok(())
        }
    }
    fn read(&mut self, index: u8, start: u64) -> Result<u8> {
        self.check(start)?;
        let nmi = if self.io.nmi_masked() { 0x80 } else { 0 };
        self.io.select(index | nmi);
        Ok(self.io.read_data())
    }
    fn write(&mut self, index: u8, value: u8, start: u64) -> Result<()> {
        self.check(start)?;
        let nmi = if self.io.nmi_masked() { 0x80 } else { 0 };
        self.io.select(index | nmi);
        self.io.write_data(value);
        Ok(())
    }
    fn snapshot(&mut self, start: u64) -> Result<(Time, Saved)> {
        loop {
            // Seconds before UIP catches an update hidden by a long NMI; check
            // both again after the readout, as Linux mc146818_avoid_UIP does.
            let second = self.read(0, start)?;
            if self.read(0x0a, start)? & 0x80 != 0 {
                self.io.relax();
                continue;
            }
            if second != self.read(0, start)? {
                self.io.relax();
                continue;
            }
            let control = self.read(0x0b, start)?;
            if control & 0x80 != 0 {
                return Err(Error::ClockStopped);
            }
            if self.read(0x0d, start)? & 0x80 == 0 {
                return Err(Error::InvalidTime);
            }
            let minute = self.read(2, start)?;
            let hour = self.read(4, start)?;
            let saved = Saved {
                control,
                second: self.read(1, start)?,
                minute: self.read(3, start)?,
                hour: self.read(5, start)?,
                day: match self.day_alarm {
                    Some(i) => Some(self.read(i, start)?),
                    None => None,
                },
                month: match self.month_alarm {
                    Some(i) => Some(self.read(i, start)?),
                    None => None,
                },
            };
            if self.read(0x0a, start)? & 0x80 != 0
                || second != self.read(0, start)?
                || control != self.read(0x0b, start)?
            {
                self.io.relax();
                continue;
            }
            return Ok((decode_time(control, hour, minute, second)?, saved));
        }
    }
    pub fn time(&mut self) -> Result<Time> {
        let start = self.io.now_us();
        self.snapshot(start).map(|(time, _)| time)
    }
    fn verify_alarm(&mut self, saved: Saved, start: u64) -> Result<()> {
        if self.read(1, start)? != saved.second
            || self.read(3, start)? != saved.minute
            || self.read(5, start)? != saved.hour
            || self.read(0x0b, start)? != saved.control
        {
            return Err(Error::Readback);
        }
        if let (Some(index), Some(expected)) = (self.day_alarm, saved.day) {
            let mask = if index == 0x0d { 0xff } else { 0x3f };
            if self.read(index, start)? & mask != expected & mask {
                return Err(Error::Readback);
            }
        }
        if let (Some(index), Some(expected)) = (self.month_alarm, saved.month) {
            if self.read(index, start)? & 0x1f != expected & 0x1f {
                return Err(Error::Readback);
            }
        }
        Ok(())
    }
    fn program(&mut self, saved: Saved, start: u64) -> Result<()> {
        self.write(0x0b, saved.control & !0x20, start)?;
        let _ = self.read(0x0c, start)?;
        self.write(5, saved.hour, start)?;
        self.write(3, saved.minute, start)?;
        self.write(1, saved.second, start)?;
        if let (Some(index), Some(value)) = (self.day_alarm, saved.day) {
            self.write(index, value, start)?;
        }
        if let (Some(index), Some(value)) = (self.month_alarm, saved.month) {
            self.write(index, value, start)?;
        }
        let _ = self.read(0x0c, start)?;
        self.write(0x0b, saved.control, start)?;
        self.verify_alarm(saved, start)
    }
    /// Arms only an otherwise idle RTC, for a short recovery interval. Upper
    /// alarm date fields are set to don't-care so midnight/month rollover is
    /// valid. All original alarm/configuration fields are retained for cancel.
    pub fn arm_relative(&mut self, seconds: u32) -> Result<ArmedAlarm> {
        if self.pending_restore.is_some() {
            return Err(Error::AlarmStillArmed);
        }
        if !(2..=3600).contains(&seconds) {
            return Err(Error::Range);
        }
        let start = self.io.now_us();
        let (now, saved) = self.snapshot(start)?;
        if saved.control & 0x70 != 0 {
            return Err(Error::InterruptsEnabled);
        }
        let target = Time::from_seconds(now.seconds() + seconds);
        let earliest_fire_us = start
            .checked_add((seconds as u64 - 1) * 1_000_000)
            .ok_or(Error::Range)?;
        let (second, minute, hour) = encode_time(saved.control, target);
        let desired = Saved {
            control: saved.control | 0x20,
            second,
            minute,
            hour,
            // AMD FCH RTCDateAlarm low6 is a BCD date comparator: zero
            // excludes it. RegD bit6 is a separate scratch bit, bit7 is VRT.
            // Preserve both instead of writing an invalid date plus scratch1.
            // PPR55772-A1 Rev3.08 printed369; results/deck-20261104/rtc-date-fix-1/.
            day: saved.day.map(|value| value & !0x3f),
            month: saved.month.map(|_| 0xff),
        };
        // Retain the original even when the initial programming or rollback
        // fails before an ArmedAlarm token can be returned.
        self.pending_restore = Some(saved);
        let result = (|| {
            self.program(desired, start)?;
            if self.read(0x0a, start)? & 0x80 != 0
                || now.second != decode_number(self.read(0, start)?, saved.control & 4 != 0)?
            {
                return Err(Error::Readback);
            }
            Ok(())
        })();
        if let Err(error) = result {
            let rollback = self.io.now_us();
            return if self.program(saved, rollback).is_ok() {
                self.pending_restore = None;
                Err(error)
            } else {
                Err(Error::RollbackFailed)
            };
        }
        Ok(ArmedAlarm {
            target,
            earliest_fire_us,
            saved,
        })
    }
    pub fn cancel(&mut self, alarm: ArmedAlarm) -> Result<()> {
        self.cancel_checked(&alarm)
    }
    /// Keep the caller's token and our snapshot on failure so Abort can retry.
    pub fn cancel_checked(&mut self, alarm: &ArmedAlarm) -> Result<()> {
        if self.pending_restore != Some(alarm.saved) {
            return Err(Error::Readback);
        }
        let start = self.io.now_us();
        self.program(alarm.saved, start)?;
        self.pending_restore = None;
        Ok(())
    }
    /// Retry the retained original, including a failed arm which returned no
    /// token. A failed full restore still independently attempts to clear AIE.
    pub fn recover(&mut self) -> Result<()> {
        if let Some(saved) = self.pending_restore {
            self.recover_disarmed(saved)?;
            self.pending_restore = None;
        }
        Ok(())
    }
    fn recover_disarmed(&mut self, saved: Saved) -> Result<()> {
        let start = self.io.now_us();
        if self.program(saved, start).is_ok() {
            return Ok(());
        }
        // A failed alarm-field restore must not leave our alarm enabled. Give
        // the independent disable/readback a fresh bounded attempt, retaining
        // every other current control bit. Never report a successful restore
        // merely because AIE could be cleared.
        let start = self.io.now_us();
        let disabled = (|| {
            let control = self.read(0x0b, start)?;
            self.write(0x0b, control & !0x20, start)?;
            if self.read(0x0b, start)? & 0x20 != 0 {
                return Err(Error::AlarmStillArmed);
            }
            let _ = self.read(0x0c, start)?;
            Ok(())
        })();
        if disabled.is_err() {
            Err(Error::AlarmStillArmed)
        } else {
            Err(Error::RollbackFailed)
        }
    }
    /// Bounded one-shot validation: read the clock, arm and verify a relative
    /// alarm, then cancel and verify the original alarm/configuration before
    /// returning. The caller must have exclusive index/data ownership. On a
    /// failed rollback we retry restoration, then independently clear AIE;
    /// AlarmStillArmed means hardware did not confirm even that recovery.
    pub fn check_relative(&mut self, seconds: u32) -> Result<AlarmCheck> {
        if !(2..=3600).contains(&seconds) {
            return Err(Error::Range);
        }
        let start = self.io.now_us();
        let (before, saved) = self.snapshot(start)?;
        if saved.control & 0x70 != 0 {
            return Err(Error::InterruptsEnabled);
        }
        let alarm = match self.arm_relative(seconds) {
            Ok(alarm) => alarm,
            Err(error) => {
                if error == Error::RollbackFailed {
                    self.recover()?;
                }
                return Err(error);
            }
        };
        let target = alarm.target;
        if let Err(error) = self.cancel(alarm) {
            self.recover()?;
            return Err(error);
        }
        let start = self.io.now_us();
        if let Err(error) = self.verify_alarm(saved, start) {
            self.recover_disarmed(saved)?;
            return Err(error);
        }
        Ok(AlarmCheck {
            before,
            target,
            original_control: saved.control,
        })
    }
    /// Awake diagnostic, with sole ownership of index/data and registerC.
    /// Observe a fresh AF+IRQF at the checked deadline, then restore the exact
    /// original alarm/control fields before success. Never enters an S-state.
    pub fn check_fire_relative(&mut self, seconds: u32) -> Result<AlarmFireCheck> {
        if !(2..=60).contains(&seconds) { return Err(Error::Range); }
        let start = self.io.now_us();
        let (before, saved) = self.snapshot(start)?;
        let alarm = match self.arm_relative(seconds) {
            Ok(alarm) => alarm,
            Err(error) => {
                if error == Error::RollbackFailed { self.recover()?; }
                return Err(error);
            }
        };
        let observed = (|| {
            let end = start.checked_add((u64::from(seconds) + 2) * 1_000_000)
                .ok_or(Error::Range)?;
            loop {
                let now = self.io.now_us();
                if now >= end { return Err(Error::Timeout); }
                let flags = self.read(0x0c, now)?;
                if flags & 0x20 != 0 {
                    if flags & 0x80 == 0 || now < alarm.earliest_fire_us {
                        return Err(Error::Readback);
                    }
                    return Ok((flags, now.wrapping_sub(start)));
                }
                self.io.relax();
            }
        })();
        if let Err(error) = self.cancel_checked(&alarm) {
            self.recover()?;
            return Err(error);
        }
        let (flags, elapsed_us) = observed?;
        Ok(AlarmFireCheck { before, target: alarm.target, elapsed_us, flags,
            original_control: saved.control, day_before: saved.day,
            day_armed: saved.day.map(|value| value & !0x3f) })
    }
}
fn decode_number(value: u8, binary: bool) -> Result<u8> {
    if binary {
        return Ok(value);
    }
    if value & 15 > 9 || value >> 4 > 9 {
        return Err(Error::InvalidTime);
    }
    Ok((value >> 4) * 10 + (value & 15))
}
fn encode_number(value: u8, binary: bool) -> u8 {
    if binary {
        value
    } else {
        value / 10 * 16 + value % 10
    }
}
pub fn decode_time(control: u8, hour: u8, minute: u8, second: u8) -> Result<Time> {
    let binary = control & 4 != 0;
    let mut h = decode_number(if control & 2 == 0 { hour & 0x7f } else { hour }, binary)?;
    if control & 2 == 0 {
        if !(1..=12).contains(&h) {
            return Err(Error::InvalidTime);
        }
        h = h % 12 + if hour & 0x80 != 0 { 12 } else { 0 };
    }
    let m = decode_number(minute, binary)?;
    let s = decode_number(second, binary)?;
    if h > 23 || m > 59 || s > 59 {
        return Err(Error::InvalidTime);
    }
    Ok(Time {
        hour: h,
        minute: m,
        second: s,
    })
}
fn encode_time(control: u8, time: Time) -> (u8, u8, u8) {
    let binary = control & 4 != 0;
    let hour = if control & 2 != 0 {
        encode_number(time.hour, binary)
    } else {
        encode_number(
            if time.hour % 12 == 0 {
                12
            } else {
                time.hour % 12
            },
            binary,
        ) | if time.hour >= 12 { 0x80 } else { 0 }
    };
    (
        encode_number(time.second, binary),
        encode_number(time.minute, binary),
        hour,
    )
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;
    struct Io {
        regs: [u8; 128],
        index: u8,
        masked: bool,
        selects: Vec<u8>,
        writes: Vec<(u8, u8)>,
        now: u64,
        uip_reads: usize,
        readback_fault: bool,
        persistent_readback_fault: bool,
        fault_seen: bool,
        ignore_disable_after_fault: bool,
        seconds_reads: usize,
        rollover_at: Option<usize>,
    }
    impl Io {
        fn new(control: u8, h: u8, m: u8, s: u8) -> Self {
            let mut regs = [0; 128];
            regs[0] = s;
            regs[2] = m;
            regs[4] = h;
            regs[0x0b] = control;
            regs[0x0d] = 0x84;
            regs[1] = 0x11;
            regs[3] = 0x22;
            regs[5] = 0x03;
            Self {
                regs,
                index: 0,
                masked: true,
                selects: Vec::new(),
                writes: Vec::new(),
                now: 0,
                uip_reads: 0,
                readback_fault: false,
                persistent_readback_fault: false,
                fault_seen: false,
                ignore_disable_after_fault: false,
                seconds_reads: 0,
                rollover_at: None,
            }
        }
    }
    impl RtcIo for Io {
        fn nmi_masked(&mut self) -> bool {
            self.masked
        }
        fn select(&mut self, i: u8) {
            self.selects.push(i);
            self.index = i & 0x7f;
        }
        fn read_data(&mut self) -> u8 {
            if self.index == 0 {
                self.seconds_reads += 1;
                if self.rollover_at == Some(self.seconds_reads) {
                    self.regs[0] += 1;
                }
            }
            if self.index == 0x0a && self.uip_reads != 0 {
                self.uip_reads -= 1;
                return 0x80;
            }
            if self.index == 1
                && self.readback_fault
                && self.writes.iter().any(|&(i, v)| i == 0x0b && v & 0x20 != 0)
            {
                self.readback_fault = self.persistent_readback_fault;
                self.fault_seen = true;
                return 0xff;
            }
            self.regs[self.index as usize]
        }
        fn write_data(&mut self, v: u8) {
            self.writes.push((self.index, v));
            if self.index == 0x0b
                && v & 0x20 == 0
                && self.ignore_disable_after_fault
                && self.fault_seen
            {
                return;
            }
            self.regs[self.index as usize] = v;
        }
        fn now_us(&mut self) -> u64 {
            self.now
        }
        fn relax(&mut self) {
            self.now += 1;
        }
    }
    #[test]
    fn bcd_and_binary_12_and_24_hour_decoding() {
        for (control, hour, expected) in [
            (0, 0x12, 0),
            (0, 0x92, 12),
            (0, 0x81, 13),
            (2, 0x23, 23),
            (4, 12, 0),
            (4, 0x8c, 12),
            (6, 23, 23),
        ] {
            assert_eq!(
                decode_time(control, hour, 0x00, 0x00),
                Ok(Time {
                    hour: expected,
                    minute: 0,
                    second: 0
                })
            );
        }
        assert_eq!(decode_time(2, 0x2a, 0, 0), Err(Error::InvalidTime));
        assert_eq!(decode_time(0, 0, 0, 0), Err(Error::InvalidTime));
        assert_eq!(decode_time(6, 24, 0, 0), Err(Error::InvalidTime));
    }
    #[test]
    fn midnight_alarm_preserves_nmi_and_restores_original_configuration() {
        let mut rtc = Rtc::new(Io::new(2, 0x23, 0x59, 0x55), 100, 0x0d, 0);
        let alarm = rtc.arm_relative(20).unwrap();
        assert_eq!(
            alarm.target,
            Time {
                hour: 0,
                minute: 0,
                second: 15
            }
        );
        assert_eq!(alarm.earliest_fire_us, 19_000_000);
        assert_eq!(
            (
                rtc.io.regs[5],
                rtc.io.regs[3],
                rtc.io.regs[1],
                rtc.io.regs[0x0d]
            ),
            (0, 0, 0x15, 0x80)
        );
        rtc.cancel(alarm).unwrap();
        let io = rtc.into_inner();
        assert!(io.selects.iter().all(|i| i & 0x80 != 0));
        assert_eq!(
            (
                io.regs[1],
                io.regs[3],
                io.regs[5],
                io.regs[0x0b],
                io.regs[0x0d]
            ),
            (0x11, 0x22, 0x03, 2, 0x84)
        );
        assert!(
            io.writes
                .iter()
                .all(|&(i, _)| matches!(i, 1 | 3 | 5 | 0xb | 0xd))
        );
    }
    #[test]
    fn binary_noon_encoding_and_unmasked_nmi() {
        let mut io = Io::new(4, 11, 59, 55);
        io.masked = false;
        let mut rtc = Rtc::new(io, 100, 0, 0);
        let alarm = rtc.arm_relative(20).unwrap();
        assert_eq!(
            alarm.target,
            Time {
                hour: 12,
                minute: 0,
                second: 15
            }
        );
        assert_eq!(rtc.io.regs[5], 0x8c);
        assert!(rtc.io.selects.iter().all(|i| i & 0x80 == 0));
        rtc.cancel(alarm).unwrap();
    }
    #[test]
    fn uip_timeout_and_active_alarm_do_not_write() {
        let mut io = Io::new(2, 0, 0, 0);
        io.uip_reads = usize::MAX;
        let mut rtc = Rtc::new(io, 3, 0, 0);
        assert_eq!(rtc.arm_relative(20).unwrap_err(), Error::Timeout);
        assert!(rtc.io.writes.is_empty());
        let mut rtc = Rtc::new(Io::new(0x22, 0, 0, 0), 100, 0, 0);
        assert_eq!(rtc.arm_relative(20).unwrap_err(), Error::InterruptsEnabled);
        assert!(rtc.io.writes.is_empty());
    }
    #[test]
    fn failed_readback_rolls_back_old_alarm() {
        let mut io = Io::new(2, 0x10, 0, 0);
        io.readback_fault = true;
        let mut rtc = Rtc::new(io, 100, 0xd, 0);
        assert_eq!(rtc.arm_relative(20).unwrap_err(), Error::Readback);
        assert_eq!(
            (
                rtc.io.regs[1],
                rtc.io.regs[3],
                rtc.io.regs[5],
                rtc.io.regs[0xb],
                rtc.io.regs[0xd]
            ),
            (0x11, 0x22, 3, 2, 0x84)
        );
    }
    #[test]
    fn transient_uip_and_mid_snapshot_tick_retry() {
        let mut io = Io::new(6, 10, 0, 0);
        io.uip_reads = 2;
        io.rollover_at = Some(5);
        let mut rtc = Rtc::new(io, 100, 0, 0);
        let alarm = rtc.arm_relative(20).unwrap();
        assert_eq!(
            alarm.target,
            Time {
                hour: 10,
                minute: 0,
                second: 21
            }
        );
        assert!(rtc.io.now >= 3);
        rtc.cancel(alarm).unwrap();
    }
    #[test]
    fn rollback_failure_is_reported_and_clock_is_never_written() {
        let mut io = Io::new(2, 0x10, 0, 0);
        io.readback_fault = true;
        io.ignore_disable_after_fault = true;
        let mut rtc = Rtc::new(io, 100, 0xd, 0);
        assert_eq!(rtc.arm_relative(20).unwrap_err(), Error::RollbackFailed);
        assert!(
            rtc.io
                .writes
                .iter()
                .all(|&(i, _)| matches!(i, 1 | 3 | 5 | 0xb | 0xd))
        );
        assert_ne!(rtc.io.regs[0xb] & 0x20, 0);
    }
    #[test]
    fn one_shot_check_restores_alarm_before_returning() {
        let mut rtc = Rtc::new(Io::new(2, 0x23, 0x59, 0x55), 100, 0xd, 0);
        let original = rtc.io.regs;
        let check = rtc.check_relative(30).unwrap();
        assert_eq!(check.before.seconds(), 86395);
        assert_eq!(check.target.seconds(), 25);
        assert_eq!(check.original_control, 2);
        assert_eq!(rtc.io.regs, original);
        assert!(
            rtc.io
                .writes
                .iter()
                .any(|&(i, v)| i == 0xb && v & 0x20 != 0)
        );
        assert!(
            rtc.io
                .writes
                .iter()
                .all(|&(i, _)| matches!(i, 1 | 3 | 5 | 0xb | 0xd))
        );
    }
    #[test]
    fn one_shot_check_rejects_active_interrupts_without_writes() {
        for control in [0x12, 0x22, 0x42] {
            let mut rtc = Rtc::new(Io::new(control, 0, 0, 0), 100, 0xd, 0);
            assert_eq!(
                rtc.check_relative(30).unwrap_err(),
                Error::InterruptsEnabled
            );
            assert!(rtc.io.writes.is_empty());
        }
    }
    #[test]
    fn one_shot_check_cannot_hide_hardware_refusing_alarm_disable() {
        let mut io = Io::new(2, 0x10, 0, 0);
        io.readback_fault = true;
        io.ignore_disable_after_fault = true;
        let mut rtc = Rtc::new(io, 100, 0xd, 0);
        assert_eq!(rtc.check_relative(30).unwrap_err(), Error::AlarmStillArmed);
        assert!(
            rtc.io
                .writes
                .iter()
                .filter(|&&(i, v)| i == 0xb && v & 0x20 == 0)
                .count()
                >= 4
        );
    }
    #[test]
    fn one_shot_check_disables_alarm_when_field_readback_stays_bad() {
        let mut io = Io::new(2, 0x10, 0, 0);
        io.readback_fault = true;
        io.persistent_readback_fault = true;
        let mut rtc = Rtc::new(io, 100, 0xd, 0);
        assert_eq!(rtc.check_relative(30).unwrap_err(), Error::RollbackFailed);
        assert_eq!(rtc.io.regs[0xb] & 0x20, 0);
    }
    #[test]
    fn failed_cancel_and_failed_arm_retain_original_for_retry() {
        let mut rtc = Rtc::new(Io::new(2, 0x10, 0, 0), 100, 0xd, 0);
        let original = rtc.io.regs;
        let alarm = rtc.arm_relative(20).unwrap();
        rtc.io.readback_fault = true;
        rtc.io.persistent_readback_fault = true;
        assert_eq!(rtc.cancel_checked(&alarm), Err(Error::Readback));
        assert!(rtc.pending_restore.is_some());
        assert!(rtc.arm_relative(20).is_err());
        rtc.io.readback_fault = false;
        rtc.cancel_checked(&alarm).unwrap();
        assert_eq!(rtc.io.regs, original);
        rtc.io.writes.clear();
        rtc.io.readback_fault = true;
        rtc.io.persistent_readback_fault = true;
        assert_eq!(rtc.arm_relative(20).unwrap_err(), Error::RollbackFailed);
        assert!(rtc.pending_restore.is_some());
        rtc.io.readback_fault = false;
        rtc.recover().unwrap();
        assert_eq!(rtc.io.regs, original);
        assert!(rtc.pending_restore.is_none());
    }

    /// FCH PPR55772 printed368-369: AF requires seconds/minutes/hours and,
    /// when low6 DateAlarm is nonzero, its BCD date comparator to match.
    /// This deliberately does not implement generic invalid-date wildcards.
    struct FchRtc {
        io: Io,
        suppress_alarm: bool,
        early_flags: u8,
    }
    impl FchRtc {
        fn new() -> Self {
            let mut io=Io::new(2,0x23,0x59,0x58);
            io.masked=false;
            io.regs[7]=0x04;
            io.regs[0x0d]=0xc4; // VRT1, scratch1, old date comparator4.
            Self {io,suppress_alarm:false,early_flags:0}
        }
    }
    impl RtcIo for FchRtc {
        fn nmi_masked(&mut self)->bool {self.io.nmi_masked()}
        fn select(&mut self,index:u8){self.io.select(index);}
        fn read_data(&mut self)->u8 {
            let value=self.io.read_data();
            if self.io.index==0x0c {self.io.regs[0x0c]=0;}
            value
        }
        fn write_data(&mut self,value:u8){
            let vrt=self.io.regs[0x0d]&0x80;
            self.io.write_data(value);
            if self.io.index==0x0d {self.io.regs[0x0d]=(value&0x7f)|vrt;}
        }
        fn now_us(&mut self)->u64 {self.io.now}
        fn relax(&mut self){
            self.io.now+=1_000_000;
            let before=decode_time(2,self.io.regs[4],self.io.regs[2],self.io.regs[0]).unwrap();
            let next=Time::from_seconds(before.seconds()+1);
            let (second,minute,hour)=encode_time(2,next);
            self.io.regs[0]=second;self.io.regs[2]=minute;self.io.regs[4]=hour;
            if next.seconds()==0 {self.io.regs[7]=0x05;}
            if self.early_flags!=0 {self.io.regs[0xc]|=self.early_flags;}
            let day=self.io.regs[0xd]&0x3f;
            if !self.suppress_alarm && (day==0 || day==self.io.regs[7])
                && hour==self.io.regs[5] && minute==self.io.regs[3] && second==self.io.regs[1]
            {
                self.io.regs[0xc]|=0x20;
                if self.io.regs[0xb]&0x20!=0 {self.io.regs[0xc]|=0x80;}
            }
        }
    }
    #[test]
    fn fch_documented_comparator_rejects_old_ff_encoding() {
        let mut rtc=Rtc::new(FchRtc::new(),50_000,0xd,0);
        let alarm=rtc.arm_relative(3).unwrap();
        rtc.io.io.regs[0xd]=0xff; // Reproduce the previous arm encoding.
        for _ in 0..3 {rtc.io.relax();}
        assert_eq!(rtc.io.io.regs[0xc]&0xa0,0);
        rtc.cancel(alarm).unwrap();
        assert_eq!(rtc.io.io.regs[0xd],0xc4);
    }
    #[test]
    fn awake_fch_alarm_fires_across_midnight_and_restores_scratch_and_configuration() {
        let mut rtc=Rtc::new(FchRtc::new(),50_000,0xd,0);
        let check=rtc.check_fire_relative(3).unwrap();
        assert_eq!(check.before.seconds(),86398);
        assert_eq!(check.target.seconds(),1);
        assert_eq!(check.elapsed_us,3_000_000);
        assert_eq!(check.flags&0xa0,0xa0);
        assert_eq!((check.day_before,check.day_armed),(Some(0xc4),Some(0xc0)));
        assert_eq!((rtc.io.io.regs[1],rtc.io.io.regs[3],rtc.io.io.regs[5],rtc.io.io.regs[0xb],rtc.io.io.regs[0xd]),(0x11,0x22,3,2,0xc4));
        assert!(rtc.pending_restore.is_none());
        assert!(rtc.io.io.selects.iter().all(|i|i&0x80==0));
        assert!(rtc.io.io.writes.iter().all(|&(i,_)|matches!(i,1|3|5|0xb|0xd)));
    }
    #[test]
    fn awake_alarm_timeout_and_early_or_unenabled_flags_restore_before_error() {
        for flags in [0,0x20,0xa0] {
            let mut io=FchRtc::new();io.suppress_alarm=true;io.early_flags=flags;
            let mut rtc=Rtc::new(io,50_000,0xd,0);
            assert_eq!(rtc.check_fire_relative(3).unwrap_err(),if flags==0{Error::Timeout}else{Error::Readback});
            assert_eq!(rtc.io.io.regs[0xb],2);
            assert_eq!(rtc.io.io.regs[0xd],0xc4);
            assert_eq!((rtc.io.io.regs[1],rtc.io.io.regs[3],rtc.io.io.regs[5]),(0x11,0x22,3));
            assert!(rtc.pending_restore.is_none());
        }
    }
    #[test]
    fn awake_alarm_rejects_existing_interrupt_owner_without_writes() {
        let mut io=FchRtc::new();io.io.regs[0xb]=0x22;
        let mut rtc=Rtc::new(io,50_000,0xd,0);
        assert_eq!(rtc.check_fire_relative(3).unwrap_err(),Error::InterruptsEnabled);
        assert!(rtc.io.io.writes.is_empty());
    }
}
