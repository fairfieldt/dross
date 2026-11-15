// SPDX-License-Identifier: GPL-2.0-only
//! The session state machine against a simulated ISP firmware: the three GPIO handshakes, the channel
//! table, command acknowledgement, memory requests, buffer exchange at 30 frames a second, suspend.
use apple_isp::{
    ACK, BUFFER_RENDER, Buffer, CHANNEL_DESCRIPTION_BYTES, Controls, IMX558, MAGIC_READY, MAGIC_REQUEST, MESSAGE_BYTES, POOL_META,
    decode_buffers, encode_buffers,
    engine::{Block, CONTROL, Engine, Hw, Memory, Owner, POWER_SETS, RUN, STATUS},
    get32, get64,
};
use std::collections::{HashMap, VecDeque};

const HEAP_TOP: u64 = 0x100_0000;
const ARGUMENTS: u64 = 0xef40;
const NAMES: [(&str, u32); 7] = [("TERMINAL", 2), ("IO", 0), ("DEBUG", 0), ("BUF_H2T", 0), ("BUF_T2H", 2), ("SHAREDMALLOC", 2), ("IO_T2H", 2)];
const SLOTS: u64 = 16;
const FRAME_NS: u64 = 33_333_333;

#[derive(Default)]
struct Sim {
    registers: HashMap<(Block, u64), u32>,
    now: u64,
    log: Vec<String>,
    next_iova: u64,
    open: bool,
    opens: u32,
    memory: Vec<(Memory, Vec<u8>)>,
    frames: Vec<(Memory, Vec<u8>)>,
    frame_maps: u32,
    frame_unmaps: u32,
    frame_bytes: usize,
    // The firmware.
    ipc: u64,
    extra: (u64, u64),
    running: bool,
    cursors: [u64; 7],
    waiting: [bool; 7],
    reports: [VecDeque<[u64; 3]>; 7],
    misc: u64,
    lists: u64,
    held_frames: VecDeque<Buffer>,
    held_meta: VecDeque<Buffer>,
    streaming: bool,
    next_frame: u64,
    produced: u64,
    commands: Vec<u16>,
    // What to break.
    sensor: u32,
    ignore: Option<u16>,
    stuck_power: Option<u64>,
    never_wfi: bool,
}

fn put32(at: *mut u8, offset: usize, value: u32) {
    unsafe { (at.add(offset) as *mut u32).write_unaligned(value) }
}
fn put64(at: *mut u8, offset: usize, value: u64) {
    unsafe { (at.add(offset) as *mut u64).write_unaligned(value) }
}

impl Sim {
    /// On hardware an access to the ISP's registers with its inner power domains off never returns.
    fn powered(&self, block: Block) {
        let on = (0..POWER_SETS as u64).all(|i| self.registers.get(&(Block::Power, i * 8)).is_some_and(|w| w >> 4 & 0xf == 0xf));
        assert!(block == Block::Power || on, "touched {block:?} with the ISP's power domains off");
    }
    fn new() -> Self {
        Self { next_iova: HEAP_TOP, sensor: 0x558, ..Self::default() }
    }
    fn at(&self, iova: u64, bytes: usize) -> *mut u8 {
        self.memory.iter().chain(&self.frames).map(|(m, _)| m)
            .find(|m| iova >= m.iova && iova - m.iova + bytes as u64 <= m.len as u64)
            .map(|m| (m.at + (iova - m.iova)) as *mut u8)
            .unwrap_or_else(|| panic!("the firmware touched unmapped {iova:#x}+{bytes:#x}"))
    }
    fn bytes(&self, iova: u64, bytes: usize) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.at(iova, bytes), bytes) }
    }
    fn gpio(&mut self, index: u64, value: u32) {
        self.registers.insert((Block::Gpio, index * 4), value);
    }
    fn ring(&self, channel: usize) -> u64 {
        self.ipc + 0x1000 + channel as u64 * 0x1000
    }
    fn slot(&self, channel: usize) -> *mut u64 {
        self.at(self.ring(channel) + self.cursors[channel] * MESSAGE_BYTES as u64, MESSAGE_BYTES) as *mut u64
    }
    fn advance(&mut self, channel: usize) {
        self.cursors[channel] = (self.cursors[channel] + 1) % SLOTS;
    }

    /// Second handshake: read the boot arguments, publish the channel table.
    fn arguments(&mut self) {
        let at = self.registers[&(Block::Gpio, 0)] as u64;
        let arguments = self.bytes(at, 0x180).to_vec();
        self.ipc = get64(&arguments, 8);
        assert_eq!(at, self.ipc + ARGUMENTS + 0x40);
        assert_eq!((get64(&arguments, 0x10), get64(&arguments, 0x18)), (HEAP_TOP, 0x1000_0000 - HEAP_TOP));
        self.extra = (get64(&arguments, 0x20), get64(&arguments, 0x28));
        assert_eq!((get32(&arguments, 0x30), get32(&arguments, 0x50), self.extra.1), (14, 0x1c000, 0x220_0000));
        self.bytes(self.extra.0, self.extra.1 as usize)[..8].copy_from_slice(b"FWHEAP!!");
        for (index, (name, kind)) in NAMES.iter().enumerate() {
            let entry = self.at(self.ipc + (index * CHANNEL_DESCRIPTION_BYTES) as u64, CHANNEL_DESCRIPTION_BYTES);
            unsafe { std::ptr::copy_nonoverlapping(name.as_ptr(), entry, name.len()) };
            put32(entry, 0x40, *kind);
            put32(entry, 0x44, index as u32);
            put32(entry, 0x48, SLOTS as u32);
            put64(entry, 0x50, self.ring(index));
            for slot in 0..SLOTS {
                put64(self.at(self.ring(index) + slot * MESSAGE_BYTES as u64, 8), 0, if *kind == 2 { ACK } else { 0xdead_0000 });
            }
        }
        let table = self.ipc;
        self.gpio(0, table as u32);
        self.gpio(1, (table >> 32) as u32);
        self.gpio(7, MAGIC_READY);
    }

    fn report(&mut self, channel: usize, message: [u64; 3]) {
        self.reports[channel].push_back(message);
    }

    fn command(&mut self, iova: u64, bytes: usize, reply: usize) -> bool {
        let area = self.at(iova, bytes.max(reply));
        let opcode = (get64(self.bytes(iova, 8), 0) >> 32) as u16;
        if self.ignore == Some(opcode) { return false; }
        self.commands.push(opcode);
        match opcode {
            0x0003 => { put32(area, 8, 24_000_000); put32(area, 0xc, 1); }
            0x010d => {
                put32(area, 0x20, self.sensor);
                put32(area, 0x60, 2);
                unsafe { std::ptr::copy_nonoverlapping(b"SIM0001".as_ptr(), area.add(0x9e), 7) };
            }
            0x0106 => {
                let preset = get32(self.bytes(iova, 16), 0xc) as u16;
                for (offset, value) in [(0x10, 1920u16), (0x12, 1920 - preset * 840), (0x14, 1920), (0x16, 1920 - preset * 840)] {
                    unsafe { (area.add(offset) as *mut u16).write_unaligned(value) };
                }
            }
            0x0000 => {
                // Started: ask for the memory buffer lists come back in.
                self.report(5, [0, 0xc000, u32::from_be_bytes(*b"MISC") as u64]);
            }
            0x0111 => {
                let file = get64(self.bytes(iova, 0x18), 0xc);
                assert_eq!(&self.bytes(file, 4)[..], &0x1921_0106u32.to_be_bytes());
            }
            0x0100 => { self.streaming = true; self.next_frame = self.now + 150_000_000; }
            0x0101 => self.streaming = false,
            0x0104 => {
                // Everything still held comes back unrendered.
                let held: Vec<Buffer> = self.held_frames.drain(..).chain(self.held_meta.drain(..)).collect();
                if !held.is_empty() { self.list(&held, 0); }
            }
            0x0021 => {
                assert_eq!(self.registers[&(Block::Gpio, 0)], MAGIC_REQUEST);
                self.gpio(0, MAGIC_READY);
            }
            _ => (),
        }
        true
    }

    fn list(&mut self, buffers: &[Buffer], flag: u64) {
        assert_ne!(self.misc, 0, "no memory for buffer lists");
        let at = self.misc + self.lists % 16 * 0x800;
        self.lists += 1;
        let bytes = encode_buffers(buffers, self.bytes(at, 0x800)).unwrap();
        self.report(4, [at, bytes, flag]);
    }

    /// The firmware's turn: finished reports, new reports, commands, submitted buffers, frames.
    fn step(&mut self) {
        if !self.running { return; }
        for channel in 0..7 {
            if NAMES[channel].1 != 2 { continue; }
            if self.waiting[channel] {
                let answer = unsafe { [self.slot(channel).read(), self.slot(channel).add(1).read(), self.slot(channel).add(2).read()] };
                if answer[0] & 0xf != ACK { continue; }
                if channel == 5 { self.misc = answer[0] & !0xf; }
                self.waiting[channel] = false;
                self.advance(channel);
            }
            if let Some(message) = self.reports[channel].pop_front() {
                unsafe {
                    self.slot(channel).add(1).write(message[1]);
                    self.slot(channel).add(2).write(message[2]);
                    self.slot(channel).write(message[0]);
                }
                self.waiting[channel] = true;
            }
        }
        for channel in [1, 3] {
            loop {
                let request = unsafe { [self.slot(channel).read(), self.slot(channel).add(1).read(), self.slot(channel).add(2).read()] };
                if request[0] & ACK != 0 { break; }
                if channel == 1 {
                    if !self.command(request[0], request[1] as usize, request[2] as usize) { break; }
                } else {
                    let list = decode_buffers(self.bytes(request[0], request[1] as usize)).expect("a readable submission");
                    for buffer in list {
                        if buffer.pool == POOL_META { self.held_meta.push_back(buffer) } else { self.held_frames.push_back(buffer) }
                    }
                }
                unsafe { self.slot(channel).write(request[0] | ACK) };
                self.advance(channel);
            }
        }
        while self.streaming && self.now >= self.next_frame && self.misc != 0 {
            self.next_frame += FRAME_NS;
            let (Some(frame), Some(meta)) = (self.held_frames.pop_front(), self.held_meta.pop_front()) else { break };
            self.produced += 1;
            // Luma: the frame's number. Chroma: neutral.
            let bytes = self.frame_bytes;
            let pixels = self.bytes(frame.iovas[0], bytes);
            pixels[..bytes * 2 / 3].fill(self.produced as u8);
            pixels[bytes * 2 / 3..].fill(128);
            assert_eq!(frame.iovas[1], frame.iovas[0] + (bytes * 2 / 3) as u64);
            self.list(&[meta, frame], BUFFER_RENDER);
        }
    }
}

impl Hw for Sim {
    fn read(&mut self, block: Block, offset: u64) -> u32 {
        self.powered(block);
        match (block, offset) {
            (Block::Control, STATUS) => if self.running || self.never_wfi { 0 } else { 2 },
            _ => self.registers.get(&(block, offset)).copied().unwrap_or(0),
        }
    }
    fn write(&mut self, block: Block, offset: u64, value: u32) {
        self.powered(block);
        match (block, offset) {
            (Block::Power, at) => {
                let actual = if self.stuck_power == Some(at) { 0 } else { value & 0xf };
                self.registers.insert((block, at), value & !0xf0 | actual << 4);
                return;
            }
            (Block::Control, CONTROL) => {
                let was = self.running;
                self.running = value & RUN != 0;
                if self.running && !was {
                    assert!((0..POWER_SETS as u64).all(|i| self.registers.get(&(Block::Power, i * 8)).is_some_and(|w| w >> 4 & 0xf == 0xf)),
                        "started without power");
                    (self.cursors, self.waiting, self.misc, self.streaming, self.produced) = ([0; 7], [false; 7], 0, false, 0);
                    self.reports.iter_mut().for_each(VecDeque::clear);
                    (self.held_frames, self.held_meta) = (VecDeque::new(), VecDeque::new());
                    self.registers.insert((block, offset), value);
                    self.gpio(0, 7);
                    self.gpio(1, ARGUMENTS as u32);
                    self.gpio(3, 0x220_0000);
                    self.gpio(7, MAGIC_READY);
                    return;
                }
            }
            (Block::Gpio, 28) if self.running && value == MAGIC_REQUEST => {
                self.registers.insert((block, offset), value);
                self.arguments();
                return;
            }
            (Block::Gpio, 12) if self.running && value == MAGIC_READY => {
                self.registers.insert((block, offset), 0);
                return;
            }
            _ => (),
        }
        self.registers.insert((block, offset), value);
        if block == Block::Mbox2 && offset == 0 { self.step(); }
    }
    fn clock(&mut self) -> u64 {
        self.now += 1_000;
        self.now
    }
    fn sleep(&mut self, ms: u64) {
        self.now += ms * 1_000_000;
        self.step();
    }
    fn log(&mut self, line: &str) {
        self.log.push(line.into());
    }
    fn open(&mut self) -> Result<(), String> {
        assert!(!self.open, "the DMA group was taken twice");
        self.open = true;
        self.opens += 1;
        Ok(())
    }
    fn close(&mut self) -> bool {
        assert!(self.open && !self.running && self.frames.is_empty());
        assert!((0..POWER_SETS as u64).all(|i| self.registers[&(Block::Power, i * 8)] >> 4 & 0xf == 0), "group given back powered");
        self.open = false;
        self.memory.clear();
        self.next_iova = HEAP_TOP;
        true
    }
    fn allocate(&mut self, bytes: usize) -> Result<Memory, String> {
        assert!(self.open, "allocated without the DMA group");
        let len = bytes.next_multiple_of(16384);
        let mut backing = vec![0u8; len];
        let memory = Memory { iova: self.next_iova, at: backing.as_mut_ptr() as u64, len };
        self.next_iova += len as u64 + 16384;
        self.memory.push((memory, backing));
        Ok(memory)
    }
    fn map_frames(&mut self, bytes: usize, count: usize) -> Result<Vec<Memory>, String> {
        assert!(self.frames.is_empty());
        self.frame_maps += 1;
        self.frame_bytes = bytes;
        for index in 0..count {
            let len = bytes.next_multiple_of(16384);
            let mut backing = vec![0u8; len];
            self.frames.push((Memory { iova: 0x800_0000 + index as u64 * 0x40_0000, at: backing.as_mut_ptr() as u64, len }, backing));
        }
        Ok(self.frames.iter().map(|(m, _)| *m).collect())
    }
    fn unmap_frames(&mut self) -> bool {
        if !self.frames.is_empty() { self.frame_unmaps += 1; }
        self.frames.clear();
        true
    }
}

fn calibration() -> Option<Vec<u8>> {
    let mut file = vec![0u8; 0xad40];
    file[..4].copy_from_slice(&0x1921_0106u32.to_be_bytes());
    Some(file)
}

fn off(engine: &mut Engine<Sim>) {
    assert!(!engine.running() && !engine.hw.running);
    assert!((0..POWER_SETS as u64).all(|i| engine.hw.registers.get(&(Block::Power, i * 8)).is_none_or(|w| w & 0xff == 0)), "a power domain is on");
    assert!(!engine.hw.open && engine.hw.memory.is_empty(), "the DMA group is still taken");
    assert!(engine.hw.frames.is_empty() && engine.frames.is_empty());
    assert_eq!(engine.hw.frame_maps, engine.hw.frame_unmaps);
    assert!(engine.streaming.is_none());
}

/// Pumps until `count` frames have been taken; returns their luma values.
fn take(engine: &mut Engine<Sim>, count: usize) -> Vec<u8> {
    let mut seen = Vec::new();
    for _ in 0..5_000 {
        engine.pump().unwrap();
        if let Some(index) = engine.take() {
            let frame = engine.frames[index];
            assert_eq!(frame.owner, Owner::Client);
            seen.push(unsafe { *(frame.memory.at as *const u8) });
            engine.release(index);
            if seen.len() == count { return seen; }
        }
        engine.hw.sleep(1);
    }
    panic!("only {} of {count} frames", seen.len());
}

#[test]
fn two_sessions_stream_and_leave_the_camera_off() {
    let mut engine = Engine::new(Sim::new(), HEAP_TOP, 14, calibration());
    engine.session_start(&IMX558[0]).unwrap();
    assert!(engine.running() && engine.streaming == Some(IMX558[0]));
    let started = engine.hw.now;
    let seen = take(&mut engine, 12);
    // Every frame is newer than the last, and at one a millisecond none is skipped.
    assert_eq!(seen, (1..=12).collect::<Vec<u8>>());
    let elapsed = engine.hw.now - started;
    assert!((11 * FRAME_NS..14 * FRAME_NS + 150_000_000).contains(&elapsed), "{elapsed}");
    engine.session_stop().unwrap();
    off(&mut engine);
    // Boot, identification and the configuration, in Linux's order, then stop, return and suspend.
    let commands = engine.hw.commands.clone();
    assert_eq!(commands[..9], [0x0004, 0x0011, 0x3205, 0x001c, 0x0000, 0x0003, 0x010d, 0x0106, 0x0106]);
    assert_eq!(commands[9..12], [0x0024, 0x0111, 0x013b]);
    assert_eq!(commands[commands.len() - 4..], [0x0100, 0x0101, 0x0104, 0x0021]);
    assert_eq!(commands.iter().filter(|&&c| c == 0x0117).count(), 2);
    assert!(engine.hw.log.iter().any(|l| l.contains("sensor 0x558, module SIM0001")));
    assert!(engine.hw.log.iter().any(|l| l.contains("session 1: streaming 1920x1080") && l.ends_with(", calibrated")));

    engine.session_start(&IMX558[1]).unwrap();
    let allocations = engine.hw.memory.len();
    assert_eq!(take(&mut engine, 5), [1, 2, 3, 4, 5]);
    engine.session_stop().unwrap();
    off(&mut engine);
    // Each session took the DMA group again, with fresh firmware memory and frames.
    assert!(allocations > 0);
    assert_eq!((engine.hw.frame_maps, engine.sessions, engine.hw.opens), (2, 2, 2));
    assert!(!engine.hw.log.iter().any(|l| l.contains("session 2") && l.contains("module")));
}

#[test]
fn controls_apply_at_start_and_change_a_running_session() {
    let mut engine = Engine::new(Sim::new(), HEAP_TOP, 14, None);
    engine.session_start(&IMX558[0]).unwrap();
    let opcodes = |engine: &Engine<Sim>| engine.hw.commands.clone();
    // Defaults: low light (15 frames a second floor) and 60 Hz; auto-exposure is already on. Never semantic AWB.
    let started = opcodes(&engine);
    assert!(started.contains(&0x020a) && started.contains(&0x8212) && !started.contains(&0x0b18));
    assert!(!started.contains(&0x0200) && !started.contains(&0x0201));
    let before = started.len();
    engine.set_controls(Controls { auto_exposure: false, low_light: false, ..Controls::default() }).unwrap();
    // Only what changed: the frame-rate floor and auto-exposure off.
    assert_eq!(opcodes(&engine)[before..], [0x020a, 0x0201]);
    assert!(engine.set_controls(Controls { flicker_hz: 55, ..Controls::default() }).is_err());
    engine.session_stop().unwrap();
    off(&mut engine);
    // Kept for the next session, and sent without one.
    let stopped = opcodes(&engine).len();
    engine.set_controls(Controls { flicker_hz: 50, ..engine.controls }).unwrap();
    assert_eq!(opcodes(&engine).len(), stopped);
    engine.session_start(&IMX558[0]).unwrap();
    assert!(opcodes(&engine)[stopped..].contains(&0x0201));
    engine.session_stop().unwrap();
}

#[test]
fn frames_nobody_takes_are_dropped_not_queued() {
    let mut engine = Engine::new(Sim::new(), HEAP_TOP, 14, None);
    engine.session_start(&IMX558[0]).unwrap();
    for _ in 0..1_500 {
        engine.pump().unwrap();
        engine.hw.sleep(1);
        assert!(engine.frames.iter().filter(|f| f.owner == Owner::Ready).count() <= 1);
    }
    // About 1.35 s of frames were produced: the firmware never ran out of buffers.
    assert!((38..=42).contains(&engine.hw.produced), "{}", engine.hw.produced);
    let index = engine.take().unwrap();
    assert_eq!(engine.frames[index].sequence, engine.sequence);
    // A held frame stays out of the firmware's hands.
    for _ in 0..200 {
        engine.pump().unwrap();
        engine.hw.sleep(1);
    }
    assert_eq!(engine.frames[index].owner, Owner::Client);
    assert_eq!(unsafe { *(engine.frames[index].memory.at as *const u8) }, engine.frames[index].sequence as u8);
    assert!(engine.hw.log.iter().any(|l| l.ends_with(", uncalibrated")));
    engine.session_stop().unwrap();
    off(&mut engine);
}

#[test]
fn a_command_the_firmware_ignores_fails_the_start_and_the_camera_goes_off() {
    let mut sim = Sim::new();
    sim.ignore = Some(0x0100);
    let mut engine = Engine::new(sim, HEAP_TOP, 14, None);
    let error = engine.session_start(&IMX558[0]).unwrap_err();
    assert!(error.starts_with("command 0x0100: no reply"), "{error}");
    // The slot the firmware left unanswered is reused for the suspend, which it does answer.
    engine.session_stop().unwrap();
    assert_eq!(engine.hw.commands.last(), Some(&0x0021));
    off(&mut engine);
    // And the next session works.
    engine.hw.ignore = None;
    engine.session_start(&IMX558[0]).unwrap();
    assert_eq!(take(&mut engine, 2), [1, 2]);
    engine.session_stop().unwrap();
    off(&mut engine);
}

#[test]
fn an_unknown_sensor_a_stuck_power_domain_and_a_busy_coprocessor_are_refused() {
    let mut sim = Sim::new();
    sim.sensor = 0x364;
    let mut engine = Engine::new(sim, HEAP_TOP, 14, None);
    assert_eq!(engine.session_start(&IMX558[0]).unwrap_err(), "sensor 0x364 is not the IMX558 this driver configures");
    engine.session_stop().unwrap();
    off(&mut engine);

    let mut sim = Sim::new();
    sim.stuck_power = Some(3 * 8);
    let mut engine = Engine::new(sim, HEAP_TOP, 14, None);
    assert!(engine.session_start(&IMX558[0]).unwrap_err().starts_with("ISP power domain 3 stayed at"));
    engine.session_stop().unwrap();
    assert!(!engine.hw.running && engine.hw.commands.is_empty());

    let mut sim = Sim::new();
    sim.never_wfi = true;
    let mut engine = Engine::new(sim, HEAP_TOP, 14, None);
    assert!(engine.session_start(&IMX558[0]).unwrap_err().starts_with("coprocessor not in WFI"));
    engine.session_stop().unwrap();
    off(&mut engine);
}

#[test]
fn an_ipc_buffer_away_from_the_heap_top_is_refused_before_the_firmware_starts() {
    let mut sim = Sim::new();
    sim.next_iova = HEAP_TOP + 0x4000;
    let mut engine = Engine::new(sim, HEAP_TOP, 14, None);
    assert!(engine.session_start(&IMX558[0]).unwrap_err().starts_with("IPC buffer at 0x1004000"));
    assert!(!engine.hw.running);
    engine.session_stop().unwrap();
    off(&mut engine);
}
