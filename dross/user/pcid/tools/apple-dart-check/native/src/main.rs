// SPDX-License-Identifier: GPL-2.0-or-later
//! Same Engine and exact native DART helpers over owned RAM and actual private
//! PMGR IPC. Cold-device responses are synthetic; no hardware provenance.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned, println, sys,
};
use pcid::apple::{self, ReadHost, link::*};
#[path = "../../../../src/apple/link/dart_io.rs"]
mod dart_io;
dross_rt::main!(main);
static RUN: AtomicBool = AtomicBool::new(true);
static DART_STAGE: AtomicBool = AtomicBool::new(false);
static POWER_READS: AtomicU32 = AtomicU32::new(0);
static POWER_WRITES: AtomicU32 = AtomicU32::new(0);
struct PowerRegisters;
impl apple_pmgr::engine::Registers for PowerRegisters {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn read(&mut self, node: usize) -> Result<u32, apple_pmgr::engine::Fault> {
        assert!(node < apple_pmgr::NODES.len());
        if DART_STAGE.load(Ordering::Acquire) {
            assert_eq!(node, apple_pmgr::Domain::PcieGp.node());
            POWER_READS.fetch_add(1, Ordering::Relaxed);
        }
        Ok(0x3ff)
    }
    fn write(&mut self, _: usize, _: u32) -> Result<(), apple_pmgr::engine::Fault> {
        POWER_WRITES.fetch_add(1, Ordering::Relaxed);
        panic!("RO DART test requested PMGR write")
    }
    fn wait(&mut self) {
        core::hint::spin_loop();
    }
}
#[repr(align(4096))]
struct Pages([[u32; 1024]; 8]);
struct RamHardware {
    pages: Box<Pages>,
    power: apple_pmgr::client::Client,
    asserted: bool,
    read_words: usize,
    stores: usize,
}
impl RamHardware {
    fn new(power: apple_pmgr::client::Client) -> Self {
        let mut p = Box::new(Pages([[0; 1024]; 8]));
        p.0[0][0x800 / 4] = 1;
        p.0[0][0x804 / 4] = 1;
        for (index, id) in [(2, 0x100c106b), (3, 0x443314e4), (4, 0x5f7114e4)] {
            p.0[index][0] = id;
            p.0[index][2] = if index == 2 { 0x06040000 } else { 0x02800007 };
            p.0[index][3] = if index == 2 { 0x10000 } else { 0 };
        }
        p.0[0][0x82c / 4] = 1;
        p.0[0][0x830 / 4] = 2;
        p.0[2][9] = 0x00010001;
        p.0[3][4] = 4;
        p.0[3][6] = 4;
        p.0[4][4] = 4;
        p.0[4][6] = 4;
        p.0[5][0] = 0x10074387;
        // Explicitly synthetic maximum geometry, never actual T8112 evidence.
        p.0[6][0] = 14 << 24;
        p.0[6][1] = (2 << 16) | (4 << 20);
        p.0[6][2] = (42 << 24) | (32 << 16) | 0x200;
        p.0[6][3] = (8 << 16) | 256;
        Self {
            pages: p,
            power,
            asserted: false,
            read_words: 0,
            stores: 0,
        }
    }
    fn addresses(&self) -> [u64; 8] {
        core::array::from_fn(|i| self.pages.0[i].as_ptr() as u64)
    }
    fn location(r: Register) -> (usize, usize) {
        let (page, offset) = r.location();
        (
            match page {
                Page::Port => 0,
                Page::Phy => 1,
                Page::Root => 2,
            },
            offset as usize / 4,
        )
    }
    fn config_page(bdf: u16) -> Result<usize, Fault> {
        match bdf {
            apple::ROOT_BDF => Ok(2),
            apple::WIFI_BDF => Ok(3),
            apple::BT_BDF => Ok(4),
            _ => Err(Fault::Config),
        }
    }
}
impl Hardware for RamHardware {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn wait_until(&mut self, deadline: u64) -> Result<(), Fault> {
        dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(deadline));
        Ok(())
    }
    fn read(&mut self, r: Register) -> Result<u32, Fault> {
        let (p, i) = Self::location(r);
        Ok(self.pages.0[p][i])
    }
    fn route(&mut self, index: usize) -> Result<u32, Fault> {
        Ok(self.pages.0[0][0x828 / 4 + index])
    }
    fn write(
        &mut self,
        action: Action,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<(), Fault> {
        clock.observe(sys::clock(), deadline)?;
        let (p, i) = Self::location(action.register());
        let mut value = action.apply(self.pages.0[p][i]);
        if action == Action::RequestRef0 {
            value |= 4;
        }
        if action == Action::RequestRef1 {
            value |= 8;
        }
        self.pages.0[p][i] = value;
        self.stores += 1;
        if action == Action::StartLtssm {
            self.pages.0[0][0x208 / 4] = 1;
        }
        clock.observe(sys::clock(), deadline)?;
        Ok(())
    }
    fn gpio_state(&mut self, _: u64) -> Result<GpioState, Fault> {
        Ok(GpioState {
            bank_active_stable: true,
            asserted: self.asserted,
        })
    }
    fn radio_state(&mut self, _: u64) -> Result<RadioState, Fault> {
        Ok(RadioState {
            output: true,
            high: false,
        })
    }
    fn ensure_pcie_on(&mut self, deadline: u64) -> Result<(), Fault> {
        self.power
            .ensure_on(apple_pmgr::Domain::PcieGp, deadline)
            .map_err(|_| Fault::Transport)?;
        Ok(())
    }
    fn assert_reset(&mut self, d: u64) -> Result<GpioState, Fault> {
        self.asserted = true;
        self.gpio_state(d)
    }
    fn ensure_radio_on(&mut self, _: u64) -> Result<RadioState, Fault> {
        Ok(RadioState {
            output: true,
            high: true,
        })
    }
    fn deassert_reset(&mut self, d: u64) -> Result<GpioState, Fault> {
        self.asserted = false;
        self.gpio_state(d)
    }
}
impl ReadHost for RamHardware {
    fn port32(&mut self, offset: u16) -> Result<u32, apple::Error> {
        Ok(self.pages.0[0][offset as usize / 4])
    }
    fn config32(&mut self, bdf: u16, offset: u16) -> Result<u32, apple::Error> {
        let p = Self::config_page(bdf).map_err(|_| apple::Error::Scope)?;
        Ok(self.pages.0[p][offset as usize / 4])
    }
}
impl BarHardware for RamHardware {
    fn size_word(
        &mut self,
        word: BarWord,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<WordSize, Fault> {
        let started_ns = clock.observe(sys::clock(), deadline)?;
        let index = word.offset() as usize / 4;
        let original = self.pages.0[3][index];
        assert_eq!(original, word.original());
        self.pages.0[3][index] = u32::MAX;
        self.stores += 1;
        let mask = match word {
            BarWord::Bar0Low => 0xffff0004,
            BarWord::Bar2Low => 0xff000004,
            _ => u32::MAX,
        };
        self.pages.0[3][index] = original;
        self.stores += 1;
        let finished_ns = clock.observe(sys::clock(), deadline)?;
        Ok(WordSize {
            word,
            original,
            mask,
            restored: original,
            started_ns,
            finished_ns,
        })
    }
}
impl RegisterHardware for RamHardware {
    fn configure(
        &mut self,
        a: ConfigAction,
        deadline: u64,
        clock: &mut ClockGuard,
    ) -> Result<(), Fault> {
        clock.observe(sys::clock(), deadline)?;
        let (bdf, offset, width) = a.location();
        let page = Self::config_page(bdf)?;
        let at = self.pages.0[page].as_mut_ptr() as u64 + offset as u64;
        match width {
            AccessWidth::Word16 => unsafe { (at as *mut u16).write_volatile(a.written() as u16) },
            AccessWidth::Dword32 => dross_abi::io::write32(at, a.written()),
        };
        self.stores += 1;
        clock.observe(sys::clock(), deadline)?;
        Ok(())
    }
    fn chip_id(&mut self, deadline: u64, clock: &mut ClockGuard) -> Result<u32, Fault> {
        clock.observe(sys::clock(), deadline)?;
        let value = self.pages.0[5][0];
        clock.observe(sys::clock(), deadline)?;
        Ok(value)
    }
}
impl DartHardware for RamHardware {
    fn dart_power(&mut self, d: u64) -> Result<DartPower, Fault> {
        dart_io::power(&mut self.power, d)
    }
    fn dart_group(&mut self, d: u64, c: &mut ClockGuard) -> Result<(BarSnapshot, u32), Fault> {
        unsafe { dart_io::group(&self.addresses(), d, c) }
    }
    fn dart_read(&mut self, r: DartRegister, d: u64, c: &mut ClockGuard) -> Sample<u32> {
        self.read_words += 1;
        unsafe { dart_io::sample(&self.addresses(), r, d, c) }
    }
}
fn main(boot: Handle) -> i32 {
    let seed = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    assert_eq!(seed.handles.len(), 1);
    assert_eq!(seed.handles[0].0, "snapshot");
    let snapshot = unsafe { owned::OwnedHandle::<owned::Untyped>::from_raw(seed.handles[0].1) };
    let ready = owned::receive(
        snapshot.as_handle(),
        Deadline::from_now(Duration::from_secs(5)),
    )
    .unwrap();
    assert_eq!(ready.handle_count(), 0);
    assert_eq!(ready.bytes(), DART_READY);
    let (client, server) = sys::channel_create().unwrap();
    let power = apple_pmgr::client::Client::new(client).unwrap();
    let provider = dross_rt::thread::spawn_joinable(1, move || {
        let mut session =
            apple_pmgr::service::Session::new(server, apple_pmgr::wire::Authority::Wifi).unwrap();
        let mut engine = apple_pmgr::engine::Engine::new(PowerRegisters);
        while RUN.load(Ordering::Acquire) {
            session.poll(&mut engine);
            core::hint::spin_loop();
        }
    })
    .unwrap();
    let mut engine = Engine::new(RamHardware::new(power));
    let started = sys::clock();
    let deadline = started.checked_add(MAX_RUN_NS).unwrap();
    engine.bring_up(deadline).unwrap();
    engine.number_root_bus(deadline).unwrap();
    engine.size_wifi_bars(deadline).unwrap();
    engine.identify_chip(deadline).unwrap();
    let chip_finished = sys::clock();
    let stores = engine.custody().stores;
    DART_STAGE.store(true, Ordering::Release);
    let geometry = engine
        .observe_dart(deadline)
        .expect("maximum-geometry read-only DART within original2s");
    let capture = engine.dart_capture().unwrap();
    assert_eq!(capture.words.len(), MAX_DART_READS);
    assert_eq!(capture.guards, 1229);
    assert_eq!(capture.deadline, deadline);
    assert_eq!(engine.custody().stores, stores);
    assert_eq!(engine.custody().read_words, MAX_DART_READS);
    let frame = capture.encode().unwrap();
    assert_eq!(frame.len(), MAX_DART_FRAME);
    assert_eq!(
        DartCapture::decode(&frame).unwrap().qualified_data(),
        Ok(geometry)
    );
    RUN.store(false, Ordering::Release);
    provider.join().unwrap();
    assert_eq!(POWER_READS.load(Ordering::Relaxed), 1229);
    assert_eq!(POWER_WRITES.load(Ordering::Relaxed), 0);
    println!(
        "DART CPU: max614 actual fenced RAM words,1229 real PMGR ReadState IPC, unchanged stores; cold_ns={} dart_ns={} total_ns={} original_budget_ns={}",
        chip_finished - started,
        capture.finished_ns - chip_finished,
        capture.finished_ns - started,
        MAX_RUN_NS
    );
    sys::channel_write(snapshot.as_handle().as_raw(), &frame, &[]).unwrap();
    let ack = owned::receive(
        snapshot.as_handle(),
        Deadline::from_now(Duration::from_secs(5)),
    )
    .unwrap();
    assert_eq!(ack.handle_count(), 0);
    assert_eq!(ack.bytes(), dart_saved_ack(&frame).unwrap());
    println!(
        "DART CPU: actual hosted RAM file save/readback AWDO ACK PASS; no device/IRQ/DMA capability"
    );
    0
}
