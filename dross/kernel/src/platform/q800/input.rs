//! QEMU Quadra 800 VIA1/ADB keyboard and mouse transport.
//!
//! The kernel owns VIA1 because the scheduler uses its Timer 1 and IRQ enable. Userspace is not given the VIA pages.
//! This transport drains QEMU's 50 Hz ADB autopoll replies from VIA1 on the existing 100 Hz timer tick, then publishes
//! fixed records into a page-aligned static ring. The ring is handed to the restartable `q800-input` service as a
//! read-only Memory (READ | MAP | DUPLICATE | TRANSFER, never WRITE) plus a Notification (WAIT | SIGNAL | DUPLICATE |
//! TRANSFER). Nothing here allocates, takes a channel lock, or blocks in the timer interrupt.
//!
//! Ring layout (native endian; the writer and reader are the same 68040):
//!   u32 at 0:  magic (RING_MAGIC)
//!   u32 at 4:  version (RING_VERSION)
//!   u32 at 8:  slot count (RING_SLOTS)
//!   u32 at 12: head, the number of records produced (monotonic, wrapping)
//!   u32 at 16: reserved
//!   records at 64: 16 bytes each (256 slots)
//!     u32 seq:  record index + 1 (0 means empty)
//!     u32 data: kind (8 bits) | byte a (8) | byte b (8) | flags (8)
//!     u32 spare, u32 spare
//! A record is kind 1 (keyboard) with a = the raw ADB keyboard byte (bit 7 is key-up), or kind 2 (mouse) with a =
//! the raw ADB mouse Y/left byte and b = the raw ADB mouse X/right byte.
//!
//! QEMU's VIA1 ADB model is synchronous: writing Port B's state bits runs the ADB state machine and sets SR. We use
//! the autopoll replies it queues; we never send commands, so the keyboard and mouse keep their reset addresses 2 and
//! 3. The timer's ACR Timer 1 bit and its IER/IFR T1 bit are preserved.

use crate::ipc::Notification;
use crate::memory::Memory;
use crate::object::{Entry, Object};
use alloc::sync::Arc;
use core::ptr::addr_of;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use dross_abi::rights;
use spin::Mutex;

/// Bootstrap handle names init receives for the input service. `@q800-input-ring=ring @q800-input-notify=notify`.
pub const RING_HANDLE: &str = "q800-input-ring";
pub const NOTIFY_HANDLE: &str = "q800-input-notify";
/// Bit the kernel sets on the notification when new records are published.
pub const RING_SIGNAL: u64 = 1;

pub const RING_MAGIC: u32 = 0x5149_4e50; // "QINP"
pub const RING_VERSION: u32 = 1;
pub const RING_SLOTS: usize = 256;
pub const RING_BYTES: usize = 8192;
const RECORDS_OFFSET: usize = 64;
const SLOT_BYTES: usize = 16;
const HEAD_OFFSET: usize = 12;
const SLOTS_OFFSET: usize = 8;
const VERSION_OFFSET: usize = 4;
const MAGIC_OFFSET: usize = 0;

const VIA1: usize = 0x5000_0000;
const B: usize = 0x0000;
const DIRB: usize = 0x0400;
const SR: usize = 0x1400;
const ACR: usize = 0x1600;
const IFR: usize = 0x1a00;

const SR_INT: u8 = 0x04;
const ADB_INT: u8 = 0x08;
const ST_MASK: u8 = 0x30;
const ST_EVEN: u8 = 0x10;
const ST_ODD: u8 = 0x20;
const ST_IDLE: u8 = 0x30;
const ACR_SHIFT_MASK: u8 = 0x1c;
const ACR_SHIFT_IN: u8 = 0x0c;

const KEY_KIND: u32 = 1;
const MOUSE_KIND: u32 = 2;
const ADB_READREG: u8 = 0x0c;

#[repr(C, align(4096))]
struct Ring {
    magic: AtomicU32,
    version: AtomicU32,
    slots: AtomicU32,
    head: AtomicU32,
    reserved: AtomicU32,
    header_pad: [u8; 44],
    records: [Slot; RING_SLOTS],
    tail: [u8; RING_BYTES - RECORDS_OFFSET - RING_SLOTS * SLOT_BYTES],
}

#[repr(C)]
struct Slot {
    seq: AtomicU32,
    data: AtomicU32,
    spare0: AtomicU32,
    spare1: AtomicU32,
}

impl Slot {
    const fn new() -> Self {
        Self {
            seq: AtomicU32::new(0),
            data: AtomicU32::new(0),
            spare0: AtomicU32::new(0),
            spare1: AtomicU32::new(0),
        }
    }
}

static RING: Ring = Ring {
    magic: AtomicU32::new(RING_MAGIC),
    version: AtomicU32::new(RING_VERSION),
    slots: AtomicU32::new(RING_SLOTS as u32),
    head: AtomicU32::new(0),
    reserved: AtomicU32::new(0),
    header_pad: [0; 44],
    records: [const { Slot::new() }; RING_SLOTS],
    tail: [0; RING_BYTES - RECORDS_OFFSET - RING_SLOTS * SLOT_BYTES],
};

const _: () = assert!(core::mem::size_of::<Ring>() == RING_BYTES);
const _: () = assert!(core::mem::offset_of!(Ring, head) == HEAD_OFFSET);
const _: () = assert!(core::mem::offset_of!(Ring, magic) == MAGIC_OFFSET);
const _: () = assert!(core::mem::offset_of!(Ring, version) == VERSION_OFFSET);
const _: () = assert!(core::mem::offset_of!(Ring, slots) == SLOTS_OFFSET);
const _: () = assert!(core::mem::offset_of!(Ring, records) == RECORDS_OFFSET);

static READY: AtomicBool = AtomicBool::new(false);
static NOTIFY_PTR: AtomicPtr<Notification> = AtomicPtr::new(core::ptr::null_mut());
static NOTIFY_KEEP: Mutex<Option<Arc<Notification>>> = Mutex::new(None);

/// The two bootstrap grants: the read-only ring Memory and the waiter's Notification.
pub struct Grants {
    pub ring: Entry,
    pub notify: Entry,
}

impl Grants {
    pub fn entries(self) -> [(&'static str, Entry); 2] {
        [(RING_HANDLE, self.ring), (NOTIFY_HANDLE, self.notify)]
    }
}

/// Configure VIA1 for ADB input and create the grants. Call once from the q800 boot path after `timer::init`;
/// add both entries to init's bootstrap as `@q800-input-ring` and `@q800-input-notify`.
pub fn init() -> Grants {
    READY.store(false, Ordering::Release);
    RING.head.store(0, Ordering::Relaxed);
    for slot in &RING.records {
        slot.seq.store(0, Ordering::Relaxed);
    }
    let notify = Arc::new(Notification::new().expect("q800 input notification"));
    NOTIFY_PTR.store(Arc::as_ptr(&notify) as *mut Notification, Ordering::Release);
    *NOTIFY_KEEP.lock() = Some(notify.clone());

    // Preserve every other port B/ACR setting: only ST_EVEN|ST_ODD become outputs, ADB_INT becomes an input, and the
    // shift register is put in input mode (external clock) without touching the Timer 1 continuous bit.
    let dirb = read(DIRB);
    write(DIRB, (dirb | ST_MASK) & !ADB_INT);
    let acr = read(ACR);
    write(ACR, (acr & !ACR_SHIFT_MASK) | ACR_SHIFT_IN);

    // Idle with no transaction. QEMU's reset value is already idle, but writing still records `last_b` and unblocks
    // any pre-boot autopoll reply.
    write_b_state(ST_IDLE);
    // If the machine's autopoll fired before the kernel initialized (it does after 20 ms under TCG), consume that
    // first reply so the next real poll starts clean. Nothing is published for it.
    if read(IFR) & SR_INT != 0 || read(B) & ADB_INT == 0 {
        let _ = drain_reply(false);
    }

    let ring_phys = addr_of!(RING) as u64;
    let ring = Memory::module(ring_phys, RING_BYTES as u64);
    let ring_entry = Entry::with_rights(
        Object::Memory(Arc::new(ring)),
        rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
    );
    let notify_entry = Entry::with_rights(
        Object::Notification(notify),
        rights::WAIT | rights::SIGNAL | rights::DUPLICATE | rights::TRANSFER,
    );
    READY.store(true, Ordering::Release);
    Grants { ring: ring_entry, notify: notify_entry }
}

fn reg(offset: usize) -> *mut u8 {
    (VIA1 + offset) as *mut u8
}

fn read(offset: usize) -> u8 {
    // SAFETY: fixed VIA1 register in the supervisor identity map.
    unsafe { reg(offset).read_volatile() }
}

fn write(offset: usize, value: u8) {
    // SAFETY: fixed VIA1 register in the supervisor identity map.
    unsafe { reg(offset).write_volatile(value) }
}

fn write_b_state(state: u8) {
    let b = read(B);
    write(B, (b & !ST_MASK) | (state & ST_MASK));
}

/// Drain one QEMU ADB autopoll reply. QEMU's model supplies the poll command in SR, then two data bytes as the
/// host toggles EVEN/ODD, then a terminator; the final ODD transition clears the bus status and unblocks autopoll.
fn drain_reply(publish: bool) -> bool {
    let cmd = read(SR);
    write_b_state(ST_EVEN);
    let y_or_key = read(SR);
    write_b_state(ST_ODD);
    let x = read(SR);
    write_b_state(ST_EVEN);
    let _terminator = read(SR);
    write_b_state(ST_ODD);
    let _end = read(SR);
    write_b_state(ST_IDLE);
    if !publish {
        return false;
    }
    let address = cmd >> 4;
    if cmd & 0x0f != ADB_READREG {
        return false;
    }
    match address {
        2 => {
            publish_record(KEY_KIND, u32::from(y_or_key), 0);
            true
        }
        3 => {
            publish_record(MOUSE_KIND, u32::from(y_or_key), u32::from(x));
            true
        }
        _ => false,
    }
}

fn publish_record(kind: u32, a: u32, b: u32) {
    let data = kind | ((a & 0xff) << 8) | ((b & 0xff) << 16);
    let seq = RING.head.load(Ordering::Relaxed);
    let slot = &RING.records[(seq as usize) & (RING_SLOTS - 1)];
    slot.data.store(data, Ordering::Relaxed);
    slot.seq.store(seq.wrapping_add(1), Ordering::Release);
    RING.head.store(seq.wrapping_add(1), Ordering::Release);
    let notify = NOTIFY_PTR.load(Ordering::Acquire);
    if !notify.is_null() {
        // SAFETY: NOTIFY_KEEP holds the Arc for the kernel's lifetime.
        unsafe { (&*notify).signal(RING_SIGNAL) };
    }
}

/// Poll the VIA1 ADB status once per 100 Hz timer tick. No allocation, no locks, no waiting.
pub fn poll() {
    if !READY.load(Ordering::Acquire) {
        return;
    }
    if read(IFR) & SR_INT != 0 {
        let _ = drain_reply(true);
    }
}
