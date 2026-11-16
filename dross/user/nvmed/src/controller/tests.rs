//! Against a simulated controller, which follows the queues and PRPs through real memory and fails on request: what QEMU
//! can't be made to do (CFS during a command, a function that goes away, a controller that won't come down).
use super::*;
use crate::service::{EINVAL, EIO, EROFS, View};
use dross_rt::{Handle, protocol::block::{self as protocol, Server, Window}};
use core::cell::RefCell;
use std::alloc::{Layout, alloc_zeroed};
use std::vec;
use std::vec::Vec;

const BLOCK: usize = 512;
const BLOCKS: u64 = 8192;
const WINDOW: usize = 1 << 20;

#[derive(Default, Clone, Copy, PartialEq)]
enum Failure {
    #[default]
    None,
    /// Never answer commands after this many I/O commands.
    Hang(u32),
    /// Set CFS instead of answering after this many.
    Fatal(u32),
    /// All registers read as ones after this many.
    Remove(u32),
    /// Answer the next command with this status field.
    Status(u32, u16),
    /// Answer the next command with the wrong identifier.
    WrongId(u32),
}

struct State {
    cc: u32,
    csts: u32,
    asq: u64,
    acq: u64,
    queues: [(u64, u64, u32, u32, u32, u32); 2],
    disk: Vec<u8>,
    now: u64,
    failure: Failure,
    io_commands: u32,
    admin_opcodes: Vec<u32>,
    master: bool,
    gone: bool,
    /// RDY doesn't rise when enabled, or doesn't fall when disabled.
    stuck_up: bool,
    stuck_down: bool,
    mdts: u8,
    cap: u64,
    metadata: u32,
    cache: bool,
    flushes: u32,
    shutdowns: u32,
    write_protected: bool,
    /// ANS2: linear submission with NVMMU TCBs, and its setup registers.
    apple: Option<Apple>,
}

#[derive(Default)]
struct Apple {
    booted: bool,
    linear: bool,
    pending: u32,
    tcb_count: u32,
    tcbs: [u64; 2],
    /// Slots whose TCB the driver must invalidate before reuse.
    live: [u64; 2],
    invalidations: u32,
}

struct Fake(RefCell<State>);

fn capability() -> u64 {
    0xffff | 1 << 24 | 1 << 37
}

fn fake() -> Fake {
    Fake(RefCell::new(State {
        cc: 0,
        csts: 0,
        asq: 0,
        acq: 0,
        queues: [(0, 0, 0, 0, 0, 1); 2],
        disk: vec![0; BLOCKS as usize * BLOCK],
        now: 0,
        failure: Failure::None,
        io_commands: 0,
        admin_opcodes: Vec::new(),
        master: true,
        gone: false,
        stuck_up: false,
        stuck_down: false,
        mdts: 4,
        cap: capability(),
        metadata: 0,
        cache: true,
        flushes: 0,
        shutdowns: 0,
        write_protected: false,
        apple: None,
    }))
}

fn apple_fake() -> Fake {
    let fake = fake();
    {
        let mut state = fake.0.borrow_mut();
        state.apple = Some(Apple { booted: true, ..Apple::default() });
        state.cap = 63 | 1 << 24 | 1 << 37;
    }
    fake
}

impl State {
    fn entries(&self) -> u32 {
        if self.apple.is_some() { 64 } else { 16 }
    }

    /// ANS2: the command in `slot` must match its TCB, and the slot must have been invalidated since its last use.
    fn linear(&mut self, queue: usize, slot: u32) {
        let entries = self.queues[queue].2;
        let sq = self.queues[queue].0;
        let apple = self.apple.as_mut().unwrap();
        assert!(apple.linear && apple.pending == 63 << 16 | 63 && apple.tcb_count == 63);
        assert!(slot < 64 && apple.live[queue] & 1 << slot == 0, "slot {slot} reused before invalidation");
        apple.live[queue] |= 1 << slot;
        // SAFETY: the driver's submission queue and TCB array.
        let words: Vec<u32> = (0..16).map(|i| unsafe { ((sq + slot as u64 * 64 + i * 4) as *const u32).read_volatile() }).collect();
        let tcb = unsafe { core::slice::from_raw_parts((apple.tcbs[queue] + slot as u64 * 128) as *const u8, 128) };
        let prp1 = words[6] as u64 | (words[7] as u64) << 32;
        assert_eq!(words[0] >> 16 & 0xff, slot);
        assert_eq!(tcb[0] as u32, words[0] & 0xff);
        assert_eq!(tcb[2] as u32, slot);
        assert_eq!(u32::from_le_bytes(tcb[4..8].try_into().unwrap()), words[12]);
        assert_eq!(u64::from_le_bytes(tcb[24..32].try_into().unwrap()), prp1);
        assert_eq!(u32::from_le_bytes(tcb[32..36].try_into().unwrap()), words[8]);
        let direction = if prp1 == 0 { 0 } else if words[0] & 1 != 0 { 2 } else { 1 };
        assert_eq!(tcb[1], direction);
        self.queues[queue].3 = slot;
        self.queues[queue].4 = (slot + 1) % entries;
        self.run(queue);
    }
}

fn page(bus: u64) -> *mut u8 {
    bus as *mut u8
}

impl State {
    /// Copies between the disk and the PRPs of a command.
    fn data(&mut self, prp1: u64, prp2: u64, offset: usize, bytes: usize, write: bool) {
        assert_eq!(prp1 % PAGE as u64, 0);
        let pages = bytes.div_ceil(PAGE);
        for index in 0..pages {
            let address = match (index, pages) {
                (0, _) => prp1,
                (1, 2) => {
                    assert_eq!(prp2 % PAGE as u64, 0);
                    prp2
                }
                _ => {
                    assert_ne!(prp2, 0);
                    assert_eq!(prp2 % 8, 0);
                    // SAFETY: the driver points this at its PRP list, and a list may not cross a page here.
                    assert!((prp2 as usize % PAGE) + (pages - 1) * 8 <= PAGE, "PRP list crosses a page");
                    unsafe { ((prp2 + (index as u64 - 1) * 8) as *const u64).read_volatile() }
                }
            };
            let at = offset + index * PAGE;
            let length = (bytes - index * PAGE).min(PAGE);
            // SAFETY: memory the driver handed to this command.
            unsafe {
                if write {
                    core::ptr::copy_nonoverlapping(page(address), self.disk.as_mut_ptr().add(at), length);
                } else {
                    core::ptr::copy_nonoverlapping(self.disk.as_ptr().add(at), page(address), length);
                }
            }
        }
    }

    fn identify(&self, data: u64, cns: u32, namespace: u32) {
        // SAFETY: the driver's data page.
        let out = unsafe { core::slice::from_raw_parts_mut(page(data), PAGE) };
        out.fill(0);
        match cns {
            1 => {
                out[0] = 0x86;
                out[1] = 0x80;
                out[4..8].copy_from_slice(b"SN01");
                out[24..28].copy_from_slice(b"FAKE");
                out[77] = self.mdts;
                out[512] = 0x66;
                out[513] = 0x44;
                out[525] = self.cache as u8;
            }
            2 => out[0..4].copy_from_slice(&1u32.to_le_bytes()),
            0 => {
                assert_eq!(namespace, 1);
                out[0..8].copy_from_slice(&BLOCKS.to_le_bytes());
                out[99] = self.write_protected as u8;
                let format = (9u32 << 16) | self.metadata;
                out[128..132].copy_from_slice(&format.to_le_bytes());
            }
            _ => panic!("identify {cns}"),
        }
    }

    fn run(&mut self, queue: usize) {
        let (sq, cq, entries, _, _, _) = self.queues[queue];
        let mut head = self.queues[queue].3;
        let tail = self.queues[queue].4;
        while head != tail {
            let mut words = [0u32; 16];
            for (index, word) in words.iter_mut().enumerate() {
                // SAFETY: the driver's submission queue.
                *word = unsafe { ((sq + head as u64 * 64 + index as u64 * 4) as *const u32).read_volatile() };
            }
            head = (head + 1) % entries;
            self.queues[queue].3 = head;
            let id = words[0] >> 16;
            let opcode = words[0] & 0xff;
            let prp1 = words[6] as u64 | (words[7] as u64) << 32;
            let prp2 = words[8] as u64 | (words[9] as u64) << 32;
            let mut field = 0u16;
            let mut answer_id = id;
            if queue == 1 {
                self.io_commands += 1;
                match self.failure {
                    Failure::Hang(after) if self.io_commands > after => return,
                    Failure::Fatal(after) if self.io_commands > after => {
                        self.csts |= CSTS_FATAL;
                        return;
                    }
                    Failure::Remove(after) if self.io_commands > after => {
                        self.gone = true;
                        return;
                    }
                    Failure::Status(after, status) if self.io_commands > after => {
                        self.failure = Failure::None;
                        field = status;
                    }
                    Failure::WrongId(after) if self.io_commands > after => answer_id ^= 1,
                    _ => {}
                }
                if field == 0 {
                    assert_eq!(words[1], 1);
                    let lba = words[10] as u64 | (words[11] as u64) << 32;
                    let blocks = (words[12] & 0xffff) as usize + 1;
                    let bytes = blocks * BLOCK;
                    assert!(self.mdts == 0 || bytes <= PAGE << self.mdts, "over MDTS");
                    match opcode {
                        IO_READ => self.data(prp1, prp2, lba as usize * BLOCK, bytes, false),
                        IO_WRITE => self.data(prp1, prp2, lba as usize * BLOCK, bytes, true),
                        IO_FLUSH => self.flushes += 1,
                        _ => panic!("I/O opcode {opcode}"),
                    }
                }
            } else {
                self.admin_opcodes.push(opcode);
                if self.apple.is_some() && opcode == ADMIN_IDENTIFY && words[10] & 0xff == 2 {
                    // ANS2: Invalid Namespace or Format.
                    field = 0x0b;
                }
                if field == 0 { match opcode {
                    ADMIN_IDENTIFY => self.identify(prp1, words[10] & 0xff, words[1]),
                    ADMIN_SET_FEATURES => assert_eq!(words[10], FEATURE_QUEUES),
                    ADMIN_CREATE_CQ => {
                        assert_eq!(words[10] & 0xffff, 1);
                        self.queues[1].1 = prp1;
                        self.queues[1].2 = (words[10] >> 16) + 1;
                    }
                    ADMIN_CREATE_SQ => {
                        assert_eq!(words[10] & 0xffff, 1);
                        self.queues[1].0 = prp1;
                    }
                    ADMIN_DELETE_SQ | ADMIN_DELETE_CQ => assert_eq!(words[10], 1),
                    _ => panic!("admin opcode {opcode}"),
                } }
            }
            let queues = self.queues[queue];
            let (position, phase) = (queues.5 >> 1, queues.5 & 1);
            let entry = cq + position as u64 * 16;
            // SAFETY: the driver's completion queue.
            unsafe {
                ((entry + 8) as *mut u32).write_volatile((queue as u32) << 16 | head);
                ((entry + 12) as *mut u32).write_volatile((field as u32) << 17 | phase << 16 | answer_id);
            }
            let next = (position + 1) % entries;
            let phase = if next == 0 { phase ^ 1 } else { phase };
            self.queues[queue].5 = next << 1 | phase;
        }
    }
}

impl Hw for Fake {
    fn read32(&self, offset: usize) -> u32 {
        let state = self.0.borrow();
        if state.gone {
            return u32::MAX;
        }
        match offset {
            0 => state.cap as u32,
            4 => (state.cap >> 32) as u32,
            8 => 0x10200,
            CC => state.cc,
            CSTS => state.csts,
            0x1300 if state.apple.as_ref().is_some_and(|a| a.booted) => 0xde71_ce55,
            0x1300 => 0,
            0x24908 => state.apple.as_ref().map_or(0, |a| a.linear as u32),
            0x29120 => 0,
            _ => panic!("read {offset:#x}"),
        }
    }
    fn write32(&self, offset: usize, value: u32) {
        let mut state = self.0.borrow_mut();
        if state.gone {
            return;
        }
        match offset {
            CC => {
                let was = state.cc;
                state.cc = value;
                if value & 1 != 0 && was & 1 == 0 {
                    assert_eq!(value & CC_QUEUE_SIZES, CC_QUEUE_SIZES);
                    if !state.stuck_up {
                        state.csts |= CSTS_READY;
                    }
                    let (asq, acq) = (state.asq, state.acq);
                    let entries = state.entries();
                    state.queues[0] = (asq, acq, entries, 0, 0, 1);
                }
                if value & 1 == 0 && was & 1 != 0 && !state.stuck_down {
                    state.csts = 0;
                    state.queues[1] = (0, 0, 0, 0, 0, 1);
                }
                if value & CC_SHUTDOWN_MASK == CC_SHUTDOWN_NORMAL {
                    state.shutdowns += 1;
                    state.csts = state.csts & !CSTS_SHUTDOWN_MASK | CSTS_SHUTDOWN_DONE;
                }
            }
            AQA => assert_eq!(value & 0xfff, state.entries() - 1),
            0x24908 => state.apple.as_mut().unwrap().linear = value & 1 != 0,
            0x1210 => state.apple.as_mut().unwrap().pending = value,
            0x28100 => state.apple.as_mut().unwrap().tcb_count = value,
            0x28108 => state.apple.as_mut().unwrap().tcbs[0] = state_low(state.apple.as_ref().unwrap().tcbs[0], value),
            0x2810c => state.apple.as_mut().unwrap().tcbs[0] = state_high(state.apple.as_ref().unwrap().tcbs[0], value),
            0x28110 => state.apple.as_mut().unwrap().tcbs[1] = state_low(state.apple.as_ref().unwrap().tcbs[1], value),
            0x28114 => state.apple.as_mut().unwrap().tcbs[1] = state_high(state.apple.as_ref().unwrap().tcbs[1], value),
            0x2490c => state.linear(0, value),
            0x24910 => state.linear(1, value),
            0x28118 => {
                let apple = state.apple.as_mut().unwrap();
                assert!(apple.live.iter().any(|live| live & 1 << value != 0));
                for live in &mut apple.live {
                    *live &= !(1 << value);
                }
                apple.invalidations += 1;
            }
            ASQ => state.asq = state.asq & !0xffff_ffff | value as u64,
            0x2c => state.asq = state.asq & 0xffff_ffff | (value as u64) << 32,
            ACQ => state.acq = state.acq & !0xffff_ffff | value as u64,
            0x34 => state.acq = state.acq & 0xffff_ffff | (value as u64) << 32,
            0x1000 | 0x1008 if state.apple.is_some() => panic!("ANS2 rings only the linear doorbells"),
            0x1000 => {
                state.queues[0].4 = value;
                state.run(0);
            }
            0x1008 => {
                state.queues[1].4 = value;
                state.run(1);
            }
            0x1004 | 0x100c => {}
            _ => panic!("write {offset:#x}"),
        }
    }
    fn bar_bytes(&self) -> usize {
        if self.0.borrow().apple.is_some() { 0x40000 } else { 0x4000 }
    }
    fn now_ms(&self) -> u64 {
        self.0.borrow().now
    }
    fn pause(&mut self, _waited_ms: u64, until_ms: u64) {
        let mut state = self.0.borrow_mut();
        assert!(state.now < until_ms);
        state.now += 100;
    }
    fn interrupts(&self) -> bool {
        false
    }
    fn stop_bus_master(&mut self) -> bool {
        let mut state = self.0.borrow_mut();
        state.master = false;
        !state.gone
    }
}

fn state_low(old: u64, value: u32) -> u64 {
    old & !0xffff_ffff | value as u64
}

fn state_high(old: u64, value: u32) -> u64 {
    old & 0xffff_ffff | (value as u64) << 32
}

fn memory(bytes: usize) -> Memory {
    // SAFETY: a nonzero size, leaked for the test's life as DMA memory would be pinned.
    let cpu = unsafe { alloc_zeroed(Layout::from_size_align(bytes, PAGE).unwrap()) };
    Memory { cpu, bus: cpu as u64, bytes }
}

fn controller(fake: Fake) -> Controller<Fake> {
    // SAFETY: fresh memory, kept for the test's life.
    unsafe { Controller::new(fake, memory(CONTROL_BYTES), memory(WINDOW)) }
}

fn running() -> Controller<Fake> {
    let mut controller = controller(fake());
    controller.start().unwrap();
    controller
}

fn window<H: Hw>(controller: &Controller<H>, bytes: usize) -> &'static mut [u8] {
    // SAFETY: the window is leaked, and tests use one view at a time.
    unsafe { core::slice::from_raw_parts_mut(controller.window().cpu, bytes) }
}

fn fill(controller: &Controller<Fake>, bytes: usize, seed: u8) -> Vec<u8> {
    let data: Vec<u8> = (0..bytes).map(|at| (at ^ (at >> 8) ^ (at >> 16)) as u8 ^ seed).collect();
    window(controller, bytes).copy_from_slice(&data);
    data
}

#[test]
fn identifies_the_namespace() {
    let controller = running();
    let identity = controller.identity;
    assert_eq!(identity.vendor, 0x8086);
    assert_eq!(&identity.model[..4], b"FAKE");
    assert_eq!((identity.namespace, identity.block_bytes, identity.blocks), (1, 512, BLOCKS));
    // MDTS 4 is 64 KiB.
    assert_eq!(identity.most_blocks, 128);
    assert!(identity.volatile_cache);
}

#[test]
fn every_transfer_shape_reaches_the_right_blocks() {
    let mut controller = running();
    // One block, a page, two pages (PRP2 is the page), three (a list), MDTS exactly, and past it, splitting.
    for (blocks, lba) in [(1u32, 0u64), (8, 8), (16, 100), (24, 200), (128, 300), (129, 500), (2048, 1000)] {
        let bytes = blocks as usize * BLOCK;
        let data = fill(&controller, bytes, blocks as u8);
        controller.write(lba, blocks).unwrap();
        assert_eq!(&controller.hw.0.borrow().disk[lba as usize * BLOCK..][..bytes], &data[..], "{blocks} written");
        window(&controller, bytes).fill(0);
        controller.read(lba, blocks).unwrap();
        assert_eq!(&window(&controller, bytes)[..], &data[..], "{blocks} read");
    }
}

#[test]
fn queues_wrap_with_their_phase() {
    let mut controller = running();
    let data = fill(&controller, 512, 3);
    for at in 0..100 {
        controller.write(at, 1).unwrap();
    }
    assert_eq!(&controller.hw.0.borrow().disk[99 * 512..100 * 512], &data[..]);
    assert_eq!(controller.hw.0.borrow().io_commands, 100);
}

#[test]
fn a_clean_stop_deletes_queues_shuts_down_and_proves_it() {
    let mut controller = running();
    let stopped = controller.stop();
    assert_eq!(stopped, Stopped { clean: true, quiescent: true });
    let state = controller.hw.0.borrow();
    assert_eq!(state.admin_opcodes[state.admin_opcodes.len() - 2..], [ADMIN_DELETE_SQ, ADMIN_DELETE_CQ]);
    assert_eq!(state.shutdowns, 1);
    assert_eq!(state.csts & CSTS_READY, 0);
    assert_eq!(state.cc & CC_ENABLE, 0);
    assert!(!state.master);
}

#[test]
fn a_failed_command_leaves_the_controller_up() {
    let mut controller = running();
    controller.hw.0.borrow_mut().failure = Failure::Status(0, 0x281);
    assert_eq!(controller.read(0, 1), Err(Error::Status(0x281)));
    assert_eq!(controller.read(0, 1), Ok(()));
    assert!(controller.stop().clean);
}

#[test]
fn a_timeout_stops_the_controller_and_stays_failed() {
    let mut controller = running();
    controller.hw.0.borrow_mut().failure = Failure::Hang(0);
    let before = controller.hw.now_ms();
    assert_eq!(controller.write(0, 8), Err(Error::Timeout));
    let spent = controller.hw.now_ms() - before;
    assert!((IO_MS..IO_MS + 1000).contains(&spent), "{spent}");
    assert_eq!(controller.hw.0.borrow().csts & CSTS_READY, 0);
    assert!(!controller.hw.0.borrow().master);
    assert_eq!(controller.read(0, 1), Err(Error::Stopped));
    assert_eq!(controller.flush(), Err(Error::Stopped));
    let commands = controller.hw.0.borrow().io_commands;
    assert_eq!(controller.stop(), Stopped { clean: false, quiescent: true });
    assert_eq!(controller.hw.0.borrow().io_commands, commands);
    assert_eq!(controller.hw.0.borrow().shutdowns, 0);
}

#[test]
fn a_fatal_controller_during_a_command_is_seen_at_once() {
    let mut controller = running();
    controller.hw.0.borrow_mut().failure = Failure::Fatal(1);
    assert_eq!(controller.read(0, 1), Ok(()));
    let before = controller.hw.now_ms();
    assert!(matches!(controller.read(0, 1), Err(Error::Fatal(_))));
    assert!(controller.hw.now_ms() - before < 1000, "waited for the deadline");
    assert_eq!(controller.stop(), Stopped { clean: false, quiescent: true });
}

#[test]
fn a_fatal_idle_controller_is_noticed() {
    let mut controller = running();
    assert_eq!(controller.check(), Ok(()));
    controller.hw.0.borrow_mut().csts |= CSTS_FATAL;
    assert!(matches!(controller.check(), Err(Error::Fatal(_))));
    assert_eq!(controller.read(0, 1), Err(Error::Stopped));
    assert!(controller.stop().quiescent);
}

#[test]
fn a_function_that_goes_away_proves_nothing() {
    let mut controller = running();
    controller.hw.0.borrow_mut().failure = Failure::Remove(0);
    assert_eq!(controller.read(0, 1), Err(Error::Gone));
    assert_eq!(controller.stop(), Stopped { clean: false, quiescent: false });
    assert!(!controller.hw.0.borrow().master);
}

#[test]
fn a_controller_that_will_not_come_down_proves_nothing() {
    let mut controller = running();
    controller.hw.0.borrow_mut().stuck_down = true;
    let before = controller.hw.now_ms();
    let stopped = controller.stop();
    assert_eq!(stopped, Stopped { clean: true, quiescent: false });
    assert!(controller.hw.now_ms() - before <= 2 * controller.ready_ms);
    assert!(!controller.hw.0.borrow().master);
}

#[test]
fn a_controller_that_never_becomes_ready_fails_in_bounded_time() {
    let fake = fake();
    fake.0.borrow_mut().stuck_up = true;
    let mut controller = controller(fake);
    assert_eq!(controller.start(), Err(Error::Timeout));
    assert!(controller.hw.now_ms() <= 2 * 500 + 200);
    assert!(controller.quiesce().quiescent);
}

#[test]
fn a_completion_for_another_command_is_a_fault() {
    let mut controller = running();
    controller.hw.0.borrow_mut().failure = Failure::WrongId(0);
    assert_eq!(controller.read(0, 1), Err(Error::Protocol));
    assert_eq!(controller.read(0, 1), Err(Error::Stopped));
    assert!(controller.stop().quiescent);
}

#[test]
fn what_it_cannot_drive_is_refused() {
    for (change, why) in [
        ((|state| state.cap &= !(1 << 37)) as fn(&mut State), "NVM command set"),
        (|state| state.cap |= 1 << 48, "4 KiB pages"),
        (|state| state.metadata = 8, "metadata in the LBA format"),
    ] {
        let fake = fake();
        change(&mut fake.0.borrow_mut());
        let mut controller = controller(fake);
        assert_eq!(controller.start(), Err(Error::Unsupported(why)));
        assert!(controller.quiesce().quiescent);
    }
    let fake = self::fake();
    fake.0.borrow_mut().gone = true;
    let mut controller = controller(fake);
    assert_eq!(controller.start(), Err(Error::Gone));
    assert!(!controller.quiesce().quiescent);
}

fn request(operation: u8, lba: u64, count: u32) -> Vec<u8> {
    let mut bytes = vec![operation];
    bytes.extend_from_slice(&lba.to_le_bytes());
    bytes.extend_from_slice(&count.to_le_bytes());
    bytes
}

/// A block server over the controller's own window, as nvmed's is, for run `run`.
fn server(controller: &Controller<Fake>, run: u64) -> Server {
    Server::of_run(Window { memory: Handle(0), bytes: window(controller, WINDOW) }, run)
}

/// One request through the server: its status, and INFO's block size and count.
fn ask(server: &mut Server, controller: &mut Controller<Fake>, view: &mut View, request: &[u8]) -> (i64, Option<(u32, u64)>) {
    let answer = server.answer(&mut view.on(controller), request);
    let bytes = answer.bytes();
    let status = i64::from_le_bytes(bytes[..8].try_into().unwrap());
    let info = (bytes.len() == 20)
        .then(|| (u32::from_le_bytes(bytes[8..12].try_into().unwrap()), u64::from_le_bytes(bytes[12..20].try_into().unwrap())));
    (status, info)
}

#[test]
fn the_block_protocol_checks_before_the_device_sees_anything() {
    let mut controller = running();
    let mut server = server(&controller, 1);
    let mut view = View { writable: true, range: None, last_error: None, slow: None };
    assert_eq!(ask(&mut server, &mut controller, &mut view, &request(1, 0, 1)).0, protocol::ESTALE, "before INFO");
    assert_eq!(ask(&mut server, &mut controller, &mut view, &[0]), (0, Some((512, BLOCKS))));
    for bad in [
        request(1, 0, 0),
        request(1, BLOCKS - 1, 2),
        request(1, u64::MAX, 2),
        request(1, 0, 2049),
        request(2, 0, u32::MAX),
        vec![7],
        vec![1, 2, 3],
        vec![],
    ] {
        assert_eq!(ask(&mut server, &mut controller, &mut view, &bad).0, EINVAL, "{bad:?}");
    }
    assert_eq!(controller.hw.0.borrow().io_commands, 0);
    assert_eq!(ask(&mut server, &mut controller, &mut view, &request(1, BLOCKS - 1, 1)).0, 0);
    assert_eq!(ask(&mut server, &mut controller, &mut view, &request(2, 0, 2048)).0, 0);
    assert_eq!(ask(&mut server, &mut controller, &mut view, &[3]).0, 0);
    assert_eq!(controller.hw.0.borrow().flushes, 1);
    controller.hw.0.borrow_mut().failure = Failure::Status(0, 0x281);
    assert_eq!(ask(&mut server, &mut controller, &mut view, &request(1, 0, 1)).0, EIO);
    assert_eq!(view.last_error, Some(Error::Status(0x281)));
    assert_eq!(ask(&mut server, &mut controller, &mut view, &request(1, 0, 1)).0, 0);
}

#[test]
fn generation_is_the_runs_and_reset_sends_the_window_again() {
    let mut controller = running();
    let mut view = View { writable: false, range: None, last_error: None, slow: None };
    let generation = |server: &mut Server, controller: &mut Controller<Fake>, view: &mut View| {
        let answer = server.answer(&mut view.on(controller), &[protocol::GENERATION]);
        assert_eq!(answer.bytes()[..8], [0; 8]);
        u64::from_le_bytes(answer.bytes()[8..16].try_into().unwrap())
    };
    let mut first = server(&controller, 1);
    let mut second = server(&controller, 2);
    // GENERATION's number means the window the client holds: none before its INFO.
    let before = first.answer(&mut view.on(&mut controller), &[protocol::GENERATION]);
    assert_eq!(i64::from_le_bytes(before.bytes()[..8].try_into().unwrap()), protocol::ESTALE);
    assert!(first.answer(&mut view.on(&mut controller), &[0]).window());
    assert!(second.answer(&mut view.on(&mut controller), &[0]).window());
    assert_eq!(generation(&mut first, &mut controller, &mut view), 1 << 32 | 1);
    assert_eq!(generation(&mut second, &mut controller, &mut view), 2 << 32 | 1, "a restarted nvmed is a new provider");
    assert!(!first.answer(&mut view.on(&mut controller), &[0]).window());
    let answer = first.answer(&mut view.on(&mut controller), &protocol::reset_request(9));
    assert!(protocol::is_reset_reply(answer.bytes(), 9));
    assert_eq!(ask(&mut first, &mut controller, &mut view, &request(1, 0, 1)).0, protocol::ESTALE);
    assert!(first.answer(&mut view.on(&mut controller), &[0]).window(), "the client's new run gets the window");
    assert_eq!(controller.hw.0.borrow().io_commands, 0);
}

#[test]
fn read_only_means_no_write_reaches_the_controller() {
    let mut controller = running();
    let mut server = server(&controller, 1);
    let mut view = View { writable: false, range: None, last_error: None, slow: None };
    ask(&mut server, &mut controller, &mut view, &[0]);
    assert_eq!(ask(&mut server, &mut controller, &mut view, &request(1, 0, 8)).0, 0);
    let commands = controller.hw.0.borrow().io_commands;
    assert_eq!(ask(&mut server, &mut controller, &mut view, &request(2, 0, 8)).0, EROFS);
    assert_eq!(ask(&mut server, &mut controller, &mut view, &[3]).0, 0);
    assert_eq!(controller.hw.0.borrow().io_commands, commands);
    assert_eq!(controller.hw.0.borrow().flushes, 0);
    let fake = fake();
    fake.0.borrow_mut().write_protected = true;
    let mut protected = self::controller(fake);
    protected.start().unwrap();
    let mut server = self::server(&protected, 1);
    let mut view = View { writable: true, range: None, last_error: None, slow: None };
    ask(&mut server, &mut protected, &mut view, &[0]);
    assert_eq!(ask(&mut server, &mut protected, &mut view, &request(2, 0, 8)).0, EROFS);
}

#[test]
fn a_client_with_its_own_window_has_its_blocks_copied() {
    let mut controller = running();
    let own: &'static mut [u8] = vec![0u8; WINDOW].leak();
    let ours = own.as_mut_ptr();
    let mut server = Server::of_run(Window { memory: Handle(0), bytes: own }, 1);
    let mut view = View { writable: true, range: None, last_error: None, slow: None };
    // The client takes its window, as fsd does first.
    let _ = server.answer(&mut view.on(&mut controller), &[dross_rt::protocol::block::INFO]);
    // SAFETY: the leaked window, which the server touches only during `answer`.
    let own = unsafe { core::slice::from_raw_parts_mut(ours, WINDOW) };
    own[..2 * BLOCK].fill(0xa5);
    assert_eq!(ask(&mut server, &mut controller, &mut view, &request(2, 10, 2)).0, 0);
    assert!(controller.hw.0.borrow().disk[10 * BLOCK..12 * BLOCK].iter().all(|&b| b == 0xa5));
    own.fill(0);
    window(&controller, WINDOW).fill(0x11);
    assert_eq!(ask(&mut server, &mut controller, &mut view, &request(1, 10, 1)).0, 0);
    assert!(own[..BLOCK].iter().all(|&b| b == 0xa5) && own[BLOCK] == 0, "only the blocks asked for");
}

#[test]
fn no_cache_means_flush_sends_nothing() {
    let fake = fake();
    fake.0.borrow_mut().cache = false;
    let mut controller = controller(fake);
    controller.start().unwrap();
    assert_eq!(controller.flush(), Ok(()));
    assert_eq!(controller.hw.0.borrow().io_commands, 0);
}

fn apple_running() -> Controller<Fake> {
    // SAFETY: fresh memory, kept for the test's life.
    let mut controller = unsafe { Controller::new_apple(apple_fake(), memory(APPLE_CONTROL_BYTES), memory(WINDOW)) };
    controller.start().unwrap();
    controller
}

#[test]
fn ans2_uses_linear_slots_and_tcbs_for_every_command() {
    let mut controller = apple_running();
    assert_eq!(controller.identity.blocks, BLOCKS);
    assert!(!controller.hw.0.borrow().admin_opcodes.contains(&ADMIN_SET_FEATURES));
    // More commands than slots: each slot is reused only after its TCB was invalidated.
    for round in 0..80u64 {
        let bytes = window(&controller, 3 * PAGE);
        bytes.fill(round as u8);
        controller.write(round * 24, 24).unwrap();
        bytes.fill(0);
        controller.read(round * 24, 24).unwrap();
        assert!(bytes.iter().all(|&b| b == round as u8));
    }
    let state = controller.hw.0.borrow();
    let apple = state.apple.as_ref().unwrap();
    assert_eq!(apple.live, [0, 0]);
    assert!(apple.invalidations >= 160 + 4);
    drop(state);
    assert_eq!(controller.tcb_failures, 0);
    assert!(controller.stop().clean);
}

#[test]
fn ans2_without_booted_firmware_is_refused() {
    let fake = apple_fake();
    fake.0.borrow_mut().apple.as_mut().unwrap().booted = false;
    // SAFETY: fresh memory, kept for the test's life.
    let mut controller = unsafe { Controller::new_apple(fake, memory(APPLE_CONTROL_BYTES), memory(WINDOW)) };
    assert_eq!(controller.start(), Err(Error::Unsupported("ANS2 firmware not booted")));
}

#[test]
fn a_bound_partition_is_the_whole_device() {
    use crate::partition::Range;
    let mut controller = running();
    let mut server = server(&controller, 1);
    let mut view = View { writable: true, range: Some(Range { first: 1000, blocks: 2000 }), last_error: None, slow: None };
    assert_eq!(ask(&mut server, &mut controller, &mut view, &[0]), (0, Some((BLOCK as u32, 2000))));
    let bytes = window(&controller, 2 * BLOCK);
    bytes.fill(0x5a);
    assert_eq!(ask(&mut server, &mut controller, &mut view, &request(2, 0, 2)).0, 0);
    // It landed at the partition's first block, and nowhere before it.
    {
        let state = controller.hw.0.borrow();
        assert!(state.disk[1000 * BLOCK..1002 * BLOCK].iter().all(|&b| b == 0x5a));
        assert!(state.disk[..1000 * BLOCK].iter().all(|&b| b == 0));
    }
    let commands = controller.hw.0.borrow().io_commands;
    for (lba, count) in [(1999, 2), (2000, 1), (u64::MAX, 1)] {
        assert_eq!(ask(&mut server, &mut controller, &mut view, &request(2, lba, count)).0, EINVAL);
        assert_eq!(ask(&mut server, &mut controller, &mut view, &request(1, lba, count)).0, EINVAL);
    }
    assert_eq!(controller.hw.0.borrow().io_commands, commands);
    // A partition that doesn't fit the namespace serves nothing.
    view.range = Some(Range { first: BLOCKS - 10, blocks: 20 });
    assert_eq!(ask(&mut server, &mut controller, &mut view, &request(1, 0, 1)).0, EINVAL);
    assert_eq!(controller.hw.0.borrow().io_commands, commands);
}

#[test]
fn binding_reads_the_table_through_the_controller() {
    use crate::partition::{self, tests::{table, DATA, MACOS}, bind, BindError, Range};
    let mut controller = running();
    let (header, entries) = table(2, (1000, 4999));
    {
        let mut state = controller.hw.0.borrow_mut();
        state.disk[BLOCK..2 * BLOCK].copy_from_slice(&header[..BLOCK]);
        state.disk[2 * BLOCK..2 * BLOCK + entries.len()].copy_from_slice(&entries);
    }
    assert_eq!(bind(&mut controller, &partition::guid(DATA).unwrap()), Ok(Range { first: 1000, blocks: 4000 }));
    assert_eq!(bind(&mut controller, &partition::guid(MACOS).unwrap()), Err(BindError::Table(partition::Error::WrongType)));
    controller.hw.0.borrow_mut().disk[BLOCK] ^= 1;
    assert_eq!(bind(&mut controller, &partition::guid(DATA).unwrap()), Err(BindError::Table(partition::Error::NoTable)));
}

#[test]
fn a_running_ans2_controller_is_handed_over_and_goes_on() {
    let mut controller = apple_running();
    // Some commands first, so the queues are mid-way and the phase may have turned.
    for round in 0..40u64 {
        fill(&controller, 2 * PAGE, round as u8);
        controller.write(round * 16, 16).unwrap();
    }
    let words = controller.hand_over().expect("a running controller hands over");
    let Controller { hw, control, window: win, .. } = controller;
    let admin_before = hw.0.borrow().admin_opcodes.len();
    // SAFETY: the same memory, still kept for the test's life.
    let mut next = unsafe { Controller::resume(hw, control, win, true, &words) }.expect("the next run takes it");
    // Nothing was written to the controller to take it over, and it reads what the earlier run wrote.
    assert_eq!(next.hw.0.borrow().admin_opcodes.len(), admin_before);
    for round in 0..40u64 {
        next.read(round * 16, 16).unwrap();
        assert!(window(&next, 2 * PAGE).iter().enumerate().all(|(at, &b)| b == (at ^ (at >> 8) ^ (at >> 16)) as u8 ^ round as u8));
    }
    assert!(next.stop().clean);
}

#[test]
fn a_controller_that_is_not_running_hands_nothing_over() {
    let controller = controller(fake());
    assert!(controller.hand_over().is_none());
    let running = apple_running();
    let mut words = running.hand_over().unwrap();
    // Another build's layout, or a different kind of controller, is refused.
    words[0] += 1;
    let Controller { hw, control, window: win, .. } = running;
    // SAFETY: as above.
    assert!(unsafe { Controller::resume(hw, control, win, true, &words) }.is_none());
}

/// Two clients of one provider, as apple-ans serves /system and DROSSBOOT: each request answered by the shared block
/// server in turn, the way a provider interleaves them, with a client using its window between its own requests.
#[test]
fn two_clients_of_one_controller_never_see_each_others_bytes() {
    use crate::service::{View, shares_controller_window};
    use dross_rt::protocol::block::{Server, Window};
    let mut controller = apple_running();
    let block = BLOCK;
    let leak = |bytes: usize| -> &'static mut [u8] { std::boxed::Box::leak(vec![0u8; bytes].into_boxed_slice()) };
    // Different bytes at three blocks, written straight through the controller.
    let pattern = |seed: u8| -> Vec<u8> { (0..block).map(|at| (at as u8).wrapping_mul(7) ^ seed).collect() };
    for (lba, seed) in [(10u64, 0xa1u8), (20, 0xb2)] {
        window(&controller, block).copy_from_slice(&pattern(seed));
        controller.write(lba, 1).unwrap();
    }
    let request = |op: u8, lba: u64| -> Vec<u8> {
        let mut r = vec![op];
        r.extend_from_slice(&lba.to_le_bytes());
        r.extend_from_slice(&1u32.to_le_bytes());
        r
    };
    // The first client's window: the controller's own only if the policy allows it for two clients.
    let first: &'static mut [u8] = if shares_controller_window(2) {
        // SAFETY: the controller's window, leaked for the test's life, as a provider shares it.
        unsafe { core::slice::from_raw_parts_mut(controller.window().cpu, WINDOW) }
    } else {
        leak(WINDOW)
    };
    let first_at = first.as_mut_ptr();
    let mut one = Server::of_run(Window { memory: dross_rt::Handle(0), bytes: first }, 1);
    let mut two = Server::of_run(Window { memory: dross_rt::Handle(0), bytes: leak(WINDOW) }, 1);
    let (mut view_one, mut view_two) = (View { writable: true, range: None, last_error: None, slow: None },
                                         View { writable: true, range: None, last_error: None, slow: None });
    // Each client takes its window, as fsd does first.
    let _ = one.answer(&mut view_one.on(&mut controller), &[dross_rt::protocol::block::INFO]);
    let _ = two.answer(&mut view_two.on(&mut controller), &[dross_rt::protocol::block::INFO]);
    let first_window = |len: usize| -> &'static [u8] { unsafe { core::slice::from_raw_parts(first_at, len) } };
    // Client 1's read is answered; before it copies the data out, client 2's read is answered.
    let _ = one.answer(&mut view_one.on(&mut controller), &request(1, 10));
    let _ = two.answer(&mut view_two.on(&mut controller), &request(1, 20));
    assert_eq!(first_window(block), &pattern(0xa1)[..], "client 1's read was overwritten by client 2's");
    // Client 1 fills its window for a write; client 2's read is answered before client 1 sends the write.
    let mine = pattern(0xc3);
    // SAFETY: as above.
    unsafe { core::slice::from_raw_parts_mut(first_at, block) }.copy_from_slice(&mine);
    let _ = two.answer(&mut view_two.on(&mut controller), &request(1, 20));
    let _ = one.answer(&mut view_one.on(&mut controller), &request(2, 30));
    controller.read(30, 1).unwrap();
    assert_eq!(window(&controller, block), &mine[..], "client 1 wrote client 2's bytes");
}
