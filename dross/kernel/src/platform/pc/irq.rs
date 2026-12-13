//! The PC's two 8259 interrupt controllers: sixteen wired lines, delivered to their owners as notifications.
//!
//! A line that fires is masked and acknowledged at the controller at once, and stays masked until its owner has
//! quieted the device and says so (`IRQ_ACK`). PCI devices share lines here (the BIOS routes four pins to a few of
//! them, and nothing can route them apart), so a line has several owners: each is told, and the line opens again
//! when all of them have answered. An owner whose device it wasn't has nothing to do but answer.
//!
//! A level-triggered line fires again the moment it opens for as long as some device on it keeps asking: one whose
//! driver has gone, or never came, or that nothing here drives at all. Its owners would then do nothing but answer.
//! So a line about to open is first looked at (the controller's request register shows a masked line's level too),
//! and one found still asking `ASKING_LIMIT` times running is held shut for `HOLD_NS` after each further interrupt:
//! the devices that share it are served a little late and the rest of the machine runs, until the line is once
//! found quiet. Nothing here is timed, so a slow machine and an emulated one decide the same way.
//!
//! An owner that never answers keeps its line shut for every other owner, whose devices are then served only by their
//! drivers' own timers. A line shut `SHUT_LONG_NS` or more with an answer still owed is named on the vitals line, with
//! the owners that owe it (`vitals`): the process that last answered for each, or the one that bound it and when, if
//! nothing ever has (pcid binds a PCI function's line for its driver). The vitals line also has, for each line an
//! answer opened since the last, the longest it was shut from an interrupt to the answer that opened it, and whose
//! answer that was: the slowest owner on a shared line.
//!
//! Lines 0 (the timer, `pit.rs`) and 2 (the second controller) are the kernel's.
use crate::cpu::{inb, outb, rdtsc};
use crate::ipc::Notification;
use crate::process::Process;
use alloc::sync::{Arc, Weak};
use core::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering};
use dross_abi::Error;
use spin::Mutex;

const MASTER: u16 = 0x20;
const SLAVE: u16 = 0xa0;
/// Which lines are level-triggered, as the BIOS set them for PCI (the edge/level control registers).
const ELCR: u16 = 0x4d0;
const LINES: usize = 16;
const TIMER: u8 = 0;
const CASCADE: u8 = 2;
/// Lines that are edges whatever anyone asks: the timer, keyboard, cascade, clock and coprocessor.
const EDGE_ONLY: u16 = 1 << 0 | 1 << 1 | 1 << 2 | 1 << 8 | 1 << 13;
/// Owners one line can have. The machine this is for (`dross/vaio/HARDWARE.md`) has every PCI function on one line
/// with the ACPI event interrupt: eleven of them.
const SHARERS: usize = 16;
/// A line found still asking this many times running, each time after all its owners answered, is held. A busy
/// device can ask again before its line opens, but not this often without a gap unless its driver is so far behind
/// that fewer, fuller interrupts serve it better anyway.
const ASKING_LIMIT: u32 = 1024;
/// How long a held line stays shut after each interrupt.
const HOLD_NS: u64 = 1_000_000;
/// A line shut this long with an answer owed is on the vitals line. Its drivers answer in microseconds; a held line is
/// shut a millisecond at a time and owes nothing meanwhile.
const SHUT_LONG_NS: u64 = 1_000_000_000;

struct Binding {
    id: u32,
    notification: Arc<Notification>,
    bits: u64,
    /// Told of an interrupt it hasn't answered.
    pending: bool,
    /// The process that bound the line and when (time stamp counter), and the last to answer for it and when (0:
    /// never), to name an owner that keeps its line shut.
    bound_by: Weak<Process>,
    bound: u64,
    answered_by: Weak<Process>,
    answered: u64,
}

struct Line {
    owners: [Option<Binding>; SHARERS],
    /// When the line last fired (time stamp counter).
    fired: u64,
    /// Times in a row the line was still asking when its owners had all answered.
    asking: u32,
    /// The line stays shut until this time, whatever its owners answer; 0 when it isn't held.
    held: u64,
    /// The log was told of the hold the line is under, and will be told when it ends.
    told: bool,
    /// Since the last vitals line: the longest the line was shut from an interrupt to the answer that opened it
    /// (time stamp counter ticks; 0 for none), and whose answer that was.
    longest: u64,
    longest_by: Weak<Process>,
}

struct State {
    lines: [Line; LINES],
    /// The controllers' mask registers: a set bit keeps a line out.
    mask: u16,
    /// The level-triggered lines, as the edge/level registers have them. Only these can be held: an edge-triggered
    /// line fires once for each edge its device makes, however soon after it opens.
    level: u16,
}

static STATE: Mutex<State> = Mutex::new(State {
    lines: [const {
        Line { owners: [const { None }; SHARERS], fired: 0, asking: 0, held: 0, told: false, longest: 0, longest_by: Weak::new() }
    }; LINES],
    mask: 0xffff,
    level: 0,
});
/// The lines with a hold running, for the timer's interrupt to look at without the lock when there are none.
static HELD: AtomicU16 = AtomicU16::new(0);
/// Holds begun, to tell the log of them less and less often.
static HOLDS: AtomicU64 = AtomicU64::new(0);
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static UNOWNED: AtomicU64 = AtomicU64::new(0);
static SPURIOUS: AtomicU64 = AtomicU64::new(0);

impl State {
    /// Writes the mask register of the controller `line` is on.
    fn write_mask(&self, line: u8) {
        // SAFETY: the controllers' mask registers.
        unsafe {
            if line < 8 {
                outb(MASTER + 1, self.mask as u8);
            } else {
                outb(SLAVE + 1, (self.mask >> 8) as u8);
            }
        }
    }
    fn close(&mut self, line: u8) {
        self.mask |= 1 << line;
        self.write_mask(line);
    }
    /// Lets `line` in if it is shut, has owners, none of them owes an answer, and it isn't being held. A line found
    /// still asking for the `ASKING_LIMIT`th time running, or any time after that, waits out its hold first.
    fn open_if_quiet(&mut self, line: u8) {
        let level = self.level >> line & 1 != 0;
        let state = &mut self.lines[line as usize];
        if self.mask >> line & 1 == 0
            || state.held != 0
            || state.owners.iter().flatten().next().is_none()
            || state.owners.iter().flatten().any(|binding| binding.pending)
        {
            return;
        }
        // An edge-triggered line's request is the edge its device made since, which is news; only a level says
        // that nothing quieted the device.
        if level && requested(line) {
            state.asking = state.asking.saturating_add(1);
            if state.asking == ASKING_LIMIT {
                let holds = HOLDS.fetch_add(1, Ordering::Relaxed) + 1;
                state.told = holds.is_power_of_two();
                if state.told {
                    crate::println!(
                        "irq: line {line} still asked after its owners answered, {ASKING_LIMIT} times running (a device nothing quiets); held to one interrupt in {} us ({holds} such so far)",
                        HOLD_NS / 1000
                    );
                }
            }
            if state.asking >= ASKING_LIMIT {
                let until = state.fired + crate::time::ns_to_ticks(HOLD_NS);
                if until > rdtsc() {
                    state.held = until;
                    HELD.fetch_or(1 << line, Ordering::Relaxed);
                    crate::pit::hold_by(until);
                    return;
                }
            }
        } else {
            if state.asking >= ASKING_LIMIT && state.told {
                crate::println!("irq: line {line} went quiet; no longer held");
            }
            state.asking = 0;
        }
        self.mask &= !(1 << line);
        self.write_mask(line);
    }
    /// Opens the held lines whose time has come, and has the timer fire for the next.
    fn release_held(&mut self, now: u64) {
        let mut next = u64::MAX;
        for line in 0..LINES as u8 {
            let held = self.lines[line as usize].held;
            if held == 0 {
                continue;
            }
            if held > now {
                next = next.min(held);
                continue;
            }
            self.lines[line as usize].held = 0;
            HELD.fetch_and(!(1 << line), Ordering::Relaxed);
            self.open_if_quiet(line);
        }
        crate::pit::hold_until(next);
    }
}

/// Moves the controllers' vectors off the CPU's exceptions and masks every line but the second controller's.
fn program_controllers() {
    // SAFETY: the controllers' command and data ports: edge-triggered cascade setup (the level lines are the
    // ELCR's, left as the BIOS set it), vectors `IRQ_BASE` and up, the second controller on line 2, 8086 mode.
    unsafe {
        for (port, base, wiring) in [(MASTER, crate::interrupts::IRQ_BASE, 1 << CASCADE), (SLAVE, crate::interrupts::IRQ_BASE + 8, CASCADE)] {
            outb(port, 0x11);
            outb(port + 1, base);
            outb(port + 1, wiring);
            outb(port + 1, 0x01);
        }
    }
}

pub fn init() {
    program_controllers();
    let mut state = STATE.lock();
    state.mask = 0xffff & !(1 << CASCADE);
    state.write_mask(0);
    state.write_mask(8);
    state.level = level_lines();
    crate::println!("irq: two 8259s at vectors {:#x}..{:#x}; level-triggered lines {:#06x}", crate::interrupts::IRQ_BASE, crate::interrupts::IRQ_BASE + 15, state.level);
}

/// The lines that are level-triggered: at boot, those the BIOS routed PCI pins to.
pub fn level_lines() -> u16 {
    // SAFETY: reading the two edge/level registers.
    unsafe { inb(ELCR) as u16 | (inb(ELCR + 1) as u16) << 8 }
}

/// ACPI's event interrupt (the SCI) is a shared, level-triggered one on the 8259s, whatever its line was (ACPI 5.2.9,
/// SCI_INT): its line is made level-triggered at boot, as Linux does where the BIOS left it an edge
/// (`acpi_pic_sci_set_trigger`). The C1MSX's BIOS has line 9 level already; QEMU's leaves it an edge until acpid binds
/// it. Done before init starts, so the lines init passes on (`irq-level-lines`) have it: PCI functions acpid routes to
/// the SCI's line (`%link`) find it a PCI line, as pcid requires.
pub fn acpi_sci(line: u8) {
    if line as usize >= LINES || EDGE_ONLY & 1 << line != 0 || line == CASCADE {
        return;
    }
    let mut state = STATE.lock();
    let was = level_lines();
    if was >> line & 1 != 0 || state.lines[line as usize].owners.iter().flatten().next().is_some() {
        return;
    }
    let next = was | 1 << line;
    // SAFETY: the two edge/level registers; the line is masked, having no owner.
    unsafe {
        outb(ELCR, next as u8);
        outb(ELCR + 1, (next >> 8) as u8);
    }
    state.level = next;
    crate::println!("irq: line {line}, ACPI's event interrupt, made level-triggered as ACPI has it; level-triggered lines now {next:#06x}");
}

/// Lets the timer's line in, once `pit::init` has left it quiet.
pub fn enable_timer() {
    let mut state = STATE.lock();
    state.mask &= !(1 << TIMER);
    state.write_mask(TIMER);
}

/// The controller's in-service register: which of its lines the CPU has taken and not yet finished.
fn in_service(port: u16) -> u8 {
    // SAFETY: OCW3 selects the register the next read of the command port gives.
    unsafe {
        outb(port, 0x0b);
        inb(port)
    }
}

/// Whether `line` is asking now, by its controller's request register. For a level-triggered line that is the
/// line's level, masked or not; the register is selected each time, since firmware that runs behind the kernel's
/// back reads these registers too.
fn requested(line: u8) -> bool {
    let (port, bit) = if line < 8 { (MASTER, line) } else { (SLAVE, line - 8) };
    // SAFETY: OCW3 selects the register the next read of the command port gives; reading changes nothing.
    unsafe {
        outb(port, 0x0a);
        inb(port) >> bit & 1 != 0
    }
}

fn end_of_interrupt(line: u8) {
    // SAFETY: a specific end-of-interrupt for the line the CPU just took, and for the cascade when it came from the
    // second controller.
    unsafe {
        if line >= 8 {
            outb(SLAVE, 0x60 | (line - 8));
            outb(MASTER, 0x60 | CASCADE);
        } else {
            outb(MASTER, 0x60 | line);
        }
    }
}

pub struct Interrupt {
    pub msi_address: u64,
    pub msi_data: u32,
    line: u8,
    id: u32,
}
/// Whether `IRQ_BIND` and `IRQ_ACK` have wired lines to work on.
pub const WIRED: bool = true;
/// The resource kind `IRQ_BIND` takes: the sixteen lines, numbered as the PC numbers them.
pub const WIRED_KIND: crate::resource::Kind = crate::resource::Kind::Gsi;
pub const LINE_COUNT: u64 = LINES as u64;

impl Interrupt {
    /// No message-signalled interrupts without an APIC to send them to.
    pub fn msi(_: u32, _: Arc<Notification>, _: u64, _: Option<u16>) -> Result<Self, Error> {
        Err(Error::NotFound)
    }
    /// Signals `bits` of `notification` when `line` fires. Others may own the same line.
    ///
    /// `flags` (`dross_abi::irq`): with `GIVEN`, `LEVEL` says how the line signals, and the edge/level register is
    /// made to agree while the line has no other owner; without it the line is as the BIOS left it. The controller
    /// has no polarity to choose (a PCI pin reaches it through the router the right way up), so `ACTIVE_LOW` is
    /// accepted and means nothing.
    pub fn bind(line: u32, cpu: u32, notification: Arc<Notification>, bits: u64, flags: u64) -> Result<Self, Error> {
        use dross_abi::irq::{ACTIVE_LOW, GIVEN, LEVEL};
        if line as usize >= LINES
            || line == TIMER as u32
            || line == CASCADE as u32
            || bits == 0
            || cpu != 0
            || flags & !(GIVEN | LEVEL | ACTIVE_LOW) != 0
        {
            return Err(Error::InvalidArgs);
        }
        let line = line as u8;
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let bound_by = Arc::downgrade(&crate::sched::current_process());
        let mut state = STATE.lock();
        if flags & GIVEN != 0 {
            let level = flags & LEVEL != 0;
            let now = level_lines();
            if (now >> line & 1 != 0) != level {
                // The clock, the keyboard and the coprocessor are edges by their wiring; a line others already
                // own keeps the trigger they bound it with.
                if level && EDGE_ONLY & 1 << line != 0 || state.lines[line as usize].owners.iter().flatten().next().is_some() {
                    return Err(Error::InvalidArgs);
                }
                let next = if level { now | 1 << line } else { now & !(1 << line) };
                // SAFETY: the two edge/level registers; the line is masked, having no owner.
                unsafe {
                    outb(ELCR, next as u8);
                    outb(ELCR + 1, (next >> 8) as u8);
                }
                state.level = next;
            }
        }
        let slot = state.lines[line as usize].owners.iter_mut().find(|slot| slot.is_none()).ok_or(Error::Busy)?;
        *slot = Some(Binding { id, notification, bits, pending: false, bound_by, bound: rdtsc(), answered_by: Weak::new(), answered: 0 });
        state.open_if_quiet(line);
        Ok(Self { msi_address: 0, msi_data: 0, line, id })
    }
    /// The owner has quieted its device, or found the interrupt wasn't its device's.
    pub fn ack(&self) {
        let answering = crate::sched::current_process();
        let mut state = STATE.lock();
        if let Some(binding) = state.lines[self.line as usize].owners.iter_mut().flatten().find(|binding| binding.id == self.id) {
            binding.pending = false;
            binding.answered = rdtsc();
            if !core::ptr::eq(binding.answered_by.as_ptr(), Arc::as_ptr(&answering)) {
                binding.answered_by = Arc::downgrade(&answering);
            }
        }
        let was_shut = state.mask >> self.line & 1 != 0;
        state.open_if_quiet(self.line);
        let opened = was_shut && state.mask >> self.line & 1 == 0;
        let at = &mut state.lines[self.line as usize];
        let shut = rdtsc().saturating_sub(at.fired);
        if opened && shut > at.longest {
            at.longest = shut;
            at.longest_by = Arc::downgrade(&answering);
        }
        // A long shut goes in the trace too (dross_abi::trace::LINE), so a run sees when, not only the longest.
        let shut_us = crate::time::ticks_to_ns(shut) / 1000;
        if opened && shut_us >= dross_abi::trace::LINE_MARK_US as u64 {
            crate::trace_ring::mark(answering.pid(), dross_abi::trace::LINE, self.line as u32, shut_us.min(u32::MAX as u64) as u32, 0);
        }
    }
}
impl Drop for Interrupt {
    fn drop(&mut self) {
        let mut state = STATE.lock();
        for slot in state.lines[self.line as usize].owners.iter_mut() {
            if slot.as_ref().is_some_and(|binding| binding.id == self.id) {
                *slot = None;
            }
        }
        // With no owner left nobody would quiet the device: the line stays shut. Otherwise the others' answers
        // decide, without the one this owner will never give.
        if state.lines[self.line as usize].owners.iter().flatten().next().is_none() {
            state.close(self.line);
        } else {
            state.open_if_quiet(self.line);
        }
    }
}

/// An interrupt on `line`, from the CPU's entry code.
pub fn dispatch(line: u8) {
    // Lines 7 and 15 are also what a controller reports when a request went away before the CPU took it: nothing
    // is in service then, and only the first controller, which saw its cascade line, has anything to end.
    if line == 7 && in_service(MASTER) & 0x80 == 0 || line == 15 && in_service(SLAVE) & 0x80 == 0 {
        if line == 15 {
            end_of_interrupt(CASCADE);
        }
        SPURIOUS.fetch_add(1, Ordering::Relaxed);
        return;
    }
    if line == TIMER {
        end_of_interrupt(TIMER);
        if HELD.load(Ordering::Relaxed) != 0 {
            STATE.lock().release_held(rdtsc());
        }
        let due = crate::pit::fired();
        crate::board::wakes::timer(due);
        if due {
            crate::sched::timer_interrupt();
        }
        return;
    }
    if line == CASCADE {
        // Never requested on its own: the second controller's lines arrive as 8 to 15.
        end_of_interrupt(CASCADE);
        return;
    }
    crate::board::wakes::line(line);
    let mut owners: [Option<(Arc<Notification>, u64)>; SHARERS] = [const { None }; SHARERS];
    {
        let mut state = STATE.lock();
        state.close(line);
        end_of_interrupt(line);
        state.lines[line as usize].fired = rdtsc();
        for (slot, owner) in state.lines[line as usize].owners.iter_mut().zip(owners.iter_mut()) {
            if let Some(binding) = slot {
                binding.pending = true;
                *owner = Some((binding.notification.clone(), binding.bits));
            }
        }
    }
    if owners.iter().all(Option::is_none) {
        // Its owner closed, or a device nothing drives. It stays shut until something binds it.
        let n = UNOWNED.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            crate::println!("irq: line {line} fired with no owner; masked ({n} so far)");
        }
    }
    for (notification, bits) in owners.into_iter().flatten() {
        notification.signal(bits);
    }
}

/// What the vitals line (`watch`) adds at `now` (time stamp counter): each line shut `SHUT_LONG_NS` or more since it
/// last fired with an answer still owed, and who owes it: `; line 9 shut 58.2 s, unanswered by acpid (bound at 0.65
/// s, never answered), usbd-14 (answered 58.2 s ago)`; then, for each line an answer opened since the last report,
/// the longest it was shut before that answer and whose it was: `; line 9 longest shut 1.25 ms (usbd-14's answer)`.
pub fn vitals(out: &mut alloc::string::String, now: u64) {
    use core::fmt::Write;
    let seconds = |ticks: u64| {
        let ms = crate::time::ticks_to_ns(ticks) / 1_000_000;
        (ms / 1000, ms % 1000 / 10)
    };
    let name = |process: &Weak<Process>| process.upgrade().map_or(alloc::string::String::from("(gone)"), |p| p.name.clone());
    let mut state = STATE.lock();
    for line in 0..LINES {
        let at = &mut state.lines[line];
        if at.longest != 0 {
            let hundredths = crate::time::ticks_to_ns(at.longest) / 10_000;
            let _ = write!(out, "; line {line} longest shut {}.{:02} ms ({}'s answer)", hundredths / 100, hundredths % 100, name(&at.longest_by));
            at.longest = 0;
        }
    }
    for (line, at) in state.lines.iter().enumerate() {
        let shut = now.saturating_sub(at.fired);
        if state.mask >> line & 1 == 0
            || crate::time::ticks_to_ns(shut) < SHUT_LONG_NS
            || !at.owners.iter().flatten().any(|binding| binding.pending)
        {
            continue;
        }
        let (s, cs) = seconds(shut);
        let _ = write!(out, "; line {line} shut {s}.{cs:02} s, unanswered by");
        for (i, binding) in at.owners.iter().flatten().filter(|binding| binding.pending).enumerate() {
            let _ = write!(out, "{}", if i == 0 { " " } else { ", " });
            if binding.answered == 0 {
                let (s, cs) = seconds(binding.bound.saturating_sub(crate::time::ticks_at_ns(0)));
                let _ = write!(out, "{} (bound at {s}.{cs:02} s, never answered)", name(&binding.bound_by));
            } else {
                let (s, cs) = seconds(now.saturating_sub(binding.answered));
                let _ = write!(out, "{} (answered {s}.{cs:02} s ago)", name(&binding.answered_by));
            }
        }
    }
}

/// The controllers' request, in-service and mask registers, for a report of an interrupt nothing explains.
pub struct Controllers;
impl core::fmt::Display for Controllers {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        // SAFETY: OCW3 selects the register the next read of the command port gives; reading changes nothing.
        let read = |port: u16, select: u8| unsafe {
            outb(port, select);
            inb(port)
        };
        // SAFETY: the mask registers.
        let (m1, m2) = unsafe { (inb(MASTER + 1), inb(SLAVE + 1)) };
        write!(
            f,
            "8259s: requests {:02x} {:02x}, in service {:02x} {:02x}, masks {m1:02x} {m2:02x}",
            read(MASTER, 0x0a),
            read(SLAVE, 0x0a),
            read(MASTER, 0x0b),
            read(SLAVE, 0x0b)
        )
    }
}

/// There is no other CPU to interrupt.
pub fn send_ipi(_: u32, _: u64) {
    unreachable!("an interrupt for another CPU on a one-CPU kernel")
}

/// Firmware resets the 8259 vector bases and may reset the trigger modes. Keep
/// every binding, held deadline and unanswered owner; never run boot init here.
pub fn resume() -> bool {
    program_controllers();
    let state = STATE.lock();
    unsafe {
        outb(ELCR, state.level as u8);
        outb(ELCR + 1, (state.level >> 8) as u8);
        state.write_mask(0);
        state.write_mask(8);
        level_lines() == state.level && inb(MASTER + 1) == state.mask as u8
            && inb(SLAVE + 1) == (state.mask >> 8) as u8
    }
}
