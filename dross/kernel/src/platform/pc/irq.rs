//! The PC's two 8259 interrupt controllers: sixteen wired lines, delivered to their owners as notifications.
//!
//! A line that fires is masked and acknowledged at the controller at once, and stays masked until its owner has
//! quieted the device and says so (`IRQ_ACK`). PCI devices share lines here (the BIOS routes four pins to a few of
//! them, and nothing can route them apart), so a line has several owners: each is told, and the line opens again
//! when all of them have answered. An owner whose device it wasn't has nothing to do but answer.
//!
//! Lines 0 (the timer, `pit.rs`) and 2 (the second controller) are the kernel's.
use crate::cpu::{inb, outb};
use crate::ipc::Notification;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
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

struct Binding {
    id: u32,
    notification: Arc<Notification>,
    bits: u64,
    /// Told of an interrupt it hasn't answered.
    pending: bool,
}

struct State {
    lines: [[Option<Binding>; SHARERS]; LINES],
    /// The controllers' mask registers: a set bit keeps a line out.
    mask: u16,
}

static STATE: Mutex<State> = Mutex::new(State { lines: [const { [const { None }; SHARERS] }; LINES], mask: 0xffff });
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static UNOWNED: AtomicU64 = AtomicU64::new(0);
static SPURIOUS: AtomicU64 = AtomicU64::new(0);

impl State {
    fn write_mask(&self) {
        // SAFETY: the controllers' mask registers.
        unsafe {
            outb(MASTER + 1, self.mask as u8);
            outb(SLAVE + 1, (self.mask >> 8) as u8);
        }
    }
    fn close(&mut self, line: u8) {
        self.mask |= 1 << line;
        self.write_mask();
    }
    /// Lets `line` in if it has owners and none of them owes an answer.
    fn open_if_quiet(&mut self, line: u8) {
        let owners = &self.lines[line as usize];
        if owners.iter().flatten().next().is_some() && !owners.iter().flatten().any(|binding| binding.pending) {
            self.mask &= !(1 << line);
            self.write_mask();
        }
    }
}

/// Moves the controllers' vectors off the CPU's exceptions and masks every line but the second controller's.
pub fn init() {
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
    let mut state = STATE.lock();
    state.mask = 0xffff & !(1 << CASCADE);
    state.write_mask();
    // SAFETY: reading the two edge/level registers.
    let level = unsafe { inb(ELCR) as u16 | (inb(ELCR + 1) as u16) << 8 };
    crate::println!("irq: two 8259s at vectors {:#x}..{:#x}; level-triggered lines {level:#06x}", crate::interrupts::IRQ_BASE, crate::interrupts::IRQ_BASE + 15);
}

/// Lets the timer's line in, once `pit::init` has left it quiet.
pub fn enable_timer() {
    let mut state = STATE.lock();
    state.mask &= !(1 << TIMER);
    state.write_mask();
}

/// The controller's in-service register: which of its lines the CPU has taken and not yet finished.
fn in_service(port: u16) -> u8 {
    // SAFETY: OCW3 selects the register the next read of the command port gives.
    unsafe {
        outb(port, 0x0b);
        inb(port)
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
        let mut state = STATE.lock();
        if flags & GIVEN != 0 {
            let level = flags & LEVEL != 0;
            // SAFETY: the two edge/level registers.
            let now = unsafe { inb(ELCR) as u16 | (inb(ELCR + 1) as u16) << 8 };
            if (now >> line & 1 != 0) != level {
                // The clock, the keyboard and the coprocessor are edges by their wiring; a line others already
                // own keeps the trigger they bound it with.
                if level && EDGE_ONLY & 1 << line != 0 || state.lines[line as usize].iter().flatten().next().is_some() {
                    return Err(Error::InvalidArgs);
                }
                let next = if level { now | 1 << line } else { now & !(1 << line) };
                // SAFETY: as above; the line is masked, having no owner.
                unsafe {
                    outb(ELCR, next as u8);
                    outb(ELCR + 1, (next >> 8) as u8);
                }
            }
        }
        let slot = state.lines[line as usize].iter_mut().find(|slot| slot.is_none()).ok_or(Error::Busy)?;
        *slot = Some(Binding { id, notification, bits, pending: false });
        state.open_if_quiet(line);
        Ok(Self { msi_address: 0, msi_data: 0, line, id })
    }
    /// The owner has quieted its device, or found the interrupt wasn't its device's.
    pub fn ack(&self) {
        let mut state = STATE.lock();
        if let Some(binding) = state.lines[self.line as usize].iter_mut().flatten().find(|binding| binding.id == self.id) {
            binding.pending = false;
        }
        state.open_if_quiet(self.line);
    }
}
impl Drop for Interrupt {
    fn drop(&mut self) {
        let mut state = STATE.lock();
        for slot in state.lines[self.line as usize].iter_mut() {
            if slot.as_ref().is_some_and(|binding| binding.id == self.id) {
                *slot = None;
            }
        }
        // With no owner left nobody would quiet the device: the line stays shut. Otherwise the others' answers
        // decide, without the one this owner will never give.
        if state.lines[self.line as usize].iter().flatten().next().is_none() {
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
        if crate::pit::fired() {
            crate::sched::timer_interrupt();
        }
        return;
    }
    if line == CASCADE {
        // Never requested on its own: the second controller's lines arrive as 8 to 15.
        end_of_interrupt(CASCADE);
        return;
    }
    let mut owners: [Option<(Arc<Notification>, u64)>; SHARERS] = [const { None }; SHARERS];
    {
        let mut state = STATE.lock();
        state.close(line);
        end_of_interrupt(line);
        for (slot, owner) in state.lines[line as usize].iter_mut().zip(owners.iter_mut()) {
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
