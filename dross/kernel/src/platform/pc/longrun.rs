//! Transmeta LongRun, the Crusoe's own control of its clock and core voltage: its registers and what the kernel does
//! with them, over any `Registers` (the CPU's own in `cpufreq.rs`, a model in `kernel/tools/longrun-check`).
//!
//! The Code Morphing Software chooses the CPU's speed from its load, within a window the kernel sets: a low and a
//! high bound in percent of the CPU's range of speeds, and a leaning to economy or to performance. The interface, as
//! Linux uses it (drivers/cpufreq/longrun.c, arch/x86/include/asm/msr-index.h) and Transmeta's `longrun` utility
//! reads it (Debian's longrun 0.9), followed for behaviour only:
//!
//! - `CTRL` (0x80868010): the window, the low bound in bits 6:0 of its low half and the high bound in bits 6:0 of its
//!   high half. The other bits are kept as they are.
//! - `FLAGS` (0x80868011): bit 0 of the low half leans to performance (set) or economy (clear). Linux's `performance`
//!   and `powersave` policies are this bit; the other bits are kept.
//! - The table interface, where CPUID 0x80860001 has it (EDX bit 3): writing a level's index to the low half of
//!   `READOUT` (0x80868018), with its high half as read (the last level's index), selects the level that
//!   `LEVEL_PERCENT` (0x80868019, low half: its place in the range) and `LEVEL_VOLT_MHZ` (0x8086801a: MHz in the low
//!   half, millivolts in the high) describe. Level 0 is the fastest. Reading changes nothing the CPU runs at.
//! - CPUID 0x80860007: the clock (EAX, MHz), core voltage (EBX, mV) and place in the range (ECX, percent) now. On
//!   ours under Windows XP: 533 MHz, 1100 mV, 33% (vaio/HARDWARE.md).
//!
//! Linux also probes a CPU without the table for its slowest speed by moving the window; nothing here needs that
//! speed, so a CPU without the table reports what it runs at and its window only.

pub const CTRL: u32 = 0x8086_8010;
pub const FLAGS: u32 = 0x8086_8011;
pub const READOUT: u32 = 0x8086_8018;
pub const LEVEL_PERCENT: u32 = 0x8086_8019;
pub const LEVEL_VOLT_MHZ: u32 = 0x8086_801a;
/// CPUID leaves: the highest of Transmeta's, its features (EDX: bit 1 LongRun, bit 3 the table interface, ECX the
/// nominal MHz) and the state now.
pub const LEAF_MAX: u32 = 0x8086_0000;
pub const LEAF_FEATURES: u32 = 0x8086_0001;
pub const LEAF_STATUS: u32 = 0x8086_0007;
const BOUND: u64 = 0x7f;
const PERFORMANCE: u64 = 1;
/// Levels read from the table, at most: a TM5800 has about ten.
pub const MAX_LEVELS: usize = 32;

/// The CPU's LongRun registers and its status leaf.
pub trait Registers {
    /// None if the CPU refuses the read.
    fn read(&mut self, msr: u32) -> Option<u64>;
    /// False if the CPU refuses the write.
    fn write(&mut self, msr: u32, value: u64) -> bool;
    fn status(&mut self) -> Status;
}

/// What CPUID 0x80860007 reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub mhz: u32,
    pub millivolts: u32,
    pub percent: u32,
}

/// The part of the range LongRun may choose from, in percent (`low <= high <= 100`), and its leaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub low: u8,
    pub high: u8,
    pub performance: bool,
}

impl Window {
    /// The whole range: LongRun chooses every speed itself.
    pub const fn whole(performance: bool) -> Self {
        Window { low: 0, high: 100, performance }
    }
    /// One end of the range, held: 0 the slowest speed, 100 the fastest.
    pub const fn pinned(at: u8) -> Self {
        Window { low: at, high: at, performance: at != 0 }
    }
}

impl core::fmt::Display for Window {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{}-{}% {}", self.low, self.high, if self.performance { "performance" } else { "economy" })
    }
}

/// The window and leaning the CPU holds now. None if it refuses either register, or holds a bound past 100 or a
/// window the wrong way round (nothing here would have written that).
pub fn window(r: &mut impl Registers) -> Option<Window> {
    let (ctrl, flags) = (r.read(CTRL)?, r.read(FLAGS)?);
    let (low, high) = (ctrl & BOUND, ctrl >> 32 & BOUND);
    (low <= high && high <= 100).then_some(Window { low: low as u8, high: high as u8, performance: flags & PERFORMANCE != 0 })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The window isn't one (`low > high` or past 100).
    Invalid,
    /// The CPU refused a read or a write.
    Register(u32),
    /// The CPU took the writes and then held something else.
    Held(Option<Window>),
}

/// Sets the window: the leaning first, then both bounds in one write, each keeping the register's other bits; then
/// reads them back. Returns the window held.
pub fn set(r: &mut impl Registers, window: Window) -> Result<Window, Refused> {
    if window.low > window.high || window.high > 100 {
        return Err(Refused::Invalid);
    }
    let flags = r.read(FLAGS).ok_or(Refused::Register(FLAGS))?;
    let flags = flags & !PERFORMANCE | if window.performance { PERFORMANCE } else { 0 };
    if !r.write(FLAGS, flags) {
        return Err(Refused::Register(FLAGS));
    }
    let ctrl = r.read(CTRL).ok_or(Refused::Register(CTRL))?;
    let ctrl = ctrl & !(BOUND << 32 | BOUND) | (window.high as u64) << 32 | window.low as u64;
    if !r.write(CTRL, ctrl) {
        return Err(Refused::Register(CTRL));
    }
    match self::window(r) {
        Some(held) if held == window => Ok(held),
        held => Err(Refused::Held(held)),
    }
}

/// One of the CPU's speeds, from the table interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Level {
    pub mhz: u32,
    pub millivolts: u32,
    pub percent: u32,
}

/// The CPU's speeds, fastest first (level 0), as the table interface gives them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Table {
    pub levels: [Level; MAX_LEVELS],
    pub count: usize,
}

impl Table {
    pub fn levels(&self) -> &[Level] {
        &self.levels[..self.count]
    }
    pub fn fastest(&self) -> Level {
        self.levels[0]
    }
    pub fn slowest(&self) -> Level {
        self.levels[self.count - 1]
    }
}

/// Reads every level through the table interface (`features_edx`: CPUID 0x80860001's EDX), and puts the readout
/// selector back as it was. None without the interface, if the CPU refuses a register, or if it reports more than
/// `MAX_LEVELS` levels, a level of 0 MHz, or a level faster than the one before it.
pub fn table(r: &mut impl Registers, features_edx: u32) -> Option<Table> {
    if features_edx & 1 << 3 == 0 {
        return None;
    }
    let saved = r.read(READOUT)?;
    let last = saved >> 32;
    if last as usize >= MAX_LEVELS {
        return None;
    }
    let mut table = Table { levels: [Level::default(); MAX_LEVELS], count: 0 };
    let mut read = || {
        for index in 0..=last {
            if !r.write(READOUT, last << 32 | index) {
                return None;
            }
            let (percent, volt_mhz) = (r.read(LEVEL_PERCENT)?, r.read(LEVEL_VOLT_MHZ)?);
            let level = Level { mhz: volt_mhz as u32, millivolts: (volt_mhz >> 32) as u32, percent: percent as u32 };
            if level.mhz == 0 || (index > 0 && level.mhz > table.levels[index as usize - 1].mhz) {
                return None;
            }
            table.levels[index as usize] = level;
            table.count += 1;
        }
        Some(())
    };
    let complete = read();
    r.write(READOUT, saved);
    complete.map(|()| table)
}

/// Whether two measurements of the time stamp counter's rate agree within a part in 200: a counter that follows the
/// clock would differ by the ratio of the speeds (300 against 867 MHz on a TM5800).
pub fn steady(a: u64, b: u64) -> bool {
    let (low, high) = if a < b { (a, b) } else { (b, a) };
    high > 0 && (high - low).saturating_mul(200) <= high
}

/// The counter's rate (counts a second) measured at a held speed, and that speed.
pub type Measured = (u64, Status);

/// What the time stamp counter does as the speed changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counter {
    /// The same rate at the slowest speed and the fastest.
    Steady { slow: Measured, fast: Measured },
    /// Different rates: the counter follows the clock.
    FollowsClock { slow: Measured, fast: Measured },
    /// The window couldn't be held at one end (`at`, percent of the range), or the speed moved while measured.
    Unchecked { at: u8, status: Status },
}

/// Holds the speed at the slowest end of the range and then the fastest, and measures the counter at each
/// (`measure`: its rate over a fixed span of another clock). A held speed counts as reached when the status leaf
/// reports its place in the range (the table's, or the bound itself without one), read at most `reads` times. Leaves
/// the window held at the fastest end, or where it stopped.
pub fn check_counter(r: &mut impl Registers, table: Option<&Table>, mut measure: impl FnMut() -> u64, reads: u32) -> Counter {
    let mut measured = [(0, Status::default()); 2];
    for (slot, at) in measured.iter_mut().zip([0u8, 100]) {
        let target = table.map_or(at as u32, |t| if at == 0 { t.slowest().percent } else { t.fastest().percent });
        let settled = set(r, Window::pinned(at)).is_ok() && (0..reads).any(|_| r.status().percent == target);
        let before = r.status();
        if !settled {
            return Counter::Unchecked { at, status: before };
        }
        let rate = measure();
        if r.status() != before {
            return Counter::Unchecked { at, status: before };
        }
        *slot = (rate, before);
    }
    let [slow, fast] = measured;
    if steady(slow.0, fast.0) { Counter::Steady { slow, fast } } else { Counter::FollowsClock { slow, fast } }
}

/// The window the kernel boots with: the whole range, leaning as the firmware left it (`found`), unless the counter
/// follows the clock; then the fastest speed, held, so that the clock calibrated after this keeps time.
pub fn boot_window(found: Window, counter: &Counter) -> Window {
    match counter {
        Counter::FollowsClock { .. } => Window::pinned(100),
        _ => Window::whole(found.performance),
    }
}

/// Speeds a residency report keeps apart: the table's, and any other the status leaf reports.
pub const MAX_SEEN: usize = 8;

/// Where the time went between two reports: at each speed, running and halted, as the idle loop sees it when it
/// halts and when it wakes (`cpufreq.rs`). Each span is put at the speed read at its end; nothing here wakes the CPU.
/// Then the window's share: the time it held the speed's floor above the slowest (powerd's hold while the machine is
/// in use), and how many times it was set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Residency {
    mhz: [u32; MAX_SEEN],
    running: [u64; MAX_SEEN],
    halted: [u64; MAX_SEEN],
    seen: usize,
    /// Time at speeds past `MAX_SEEN` others.
    other: u64,
    /// Looks that found another speed than the look before.
    changes: u32,
    last_mhz: u32,
    /// Time with the window's low bound above 0, and the windows set.
    floored: u64,
    sets: u32,
}

impl Residency {
    pub const fn new() -> Self {
        Residency {
            mhz: [0; MAX_SEEN],
            running: [0; MAX_SEEN],
            halted: [0; MAX_SEEN],
            seen: 0,
            other: 0,
            changes: 0,
            last_mhz: 0,
            floored: 0,
            sets: 0,
        }
    }

    /// `ticks` spent at `mhz` (read at its end), halted or running.
    pub fn span(&mut self, mhz: u32, ticks: u64, halted: bool) {
        if self.last_mhz != 0 && mhz != self.last_mhz {
            self.changes += 1;
        }
        self.last_mhz = mhz;
        let at = match self.mhz[..self.seen].iter().position(|&m| m == mhz) {
            Some(at) => at,
            None if self.seen < MAX_SEEN => {
                self.mhz[self.seen] = mhz;
                self.seen += 1;
                self.seen - 1
            }
            None => {
                self.other += ticks;
                return;
            }
        };
        let slot = if halted { &mut self.halted[at] } else { &mut self.running[at] };
        *slot += ticks;
    }

    /// `ticks` under a window with a floor above the slowest speed, or not; and a window set at its end.
    pub fn window(&mut self, ticks: u64, floored: bool, set: bool) {
        if floored {
            self.floored += ticks;
        }
        self.sets += set as u32;
    }

    /// For the vitals line, over `total` ticks, then cleared for the next (keeping the last speed seen):
    /// `; at MHz: 867 2.1% (busy 1.9%), 367 95.0% (busy 4.0%); 12 changes; floor held 2.3%, 8 sets`. Shares are to a
    /// tenth of a percent of `total`.
    pub fn report(&mut self, out: &mut impl core::fmt::Write, total: u64) {
        let share = |ticks: u64| {
            let tenths = (ticks as u128 * 1000 / total.max(1) as u128) as u64;
            (tenths / 10, tenths % 10)
        };
        let mut order = [0usize; MAX_SEEN];
        for (i, slot) in order.iter_mut().enumerate() {
            *slot = i;
        }
        let order = &mut order[..self.seen];
        order.sort_unstable_by(|&a, &b| self.mhz[b].cmp(&self.mhz[a]));
        let _ = write!(out, "; at MHz:");
        for (n, &i) in order.iter().enumerate() {
            let (s, st) = share(self.running[i] + self.halted[i]);
            let (b, bt) = share(self.running[i]);
            let _ = write!(out, "{} {} {s}.{st}% (busy {b}.{bt}%)", if n == 0 { "" } else { "," }, self.mhz[i]);
        }
        if self.other != 0 {
            let (s, st) = share(self.other);
            let _ = write!(out, ", others {s}.{st}%");
        }
        let (f, ft) = share(self.floored);
        let _ = write!(out, "; {} changes; floor held {f}.{ft}%, {} sets", self.changes, self.sets);
        *self = Residency { last_mhz: self.last_mhz, ..Residency::new() };
    }
}
