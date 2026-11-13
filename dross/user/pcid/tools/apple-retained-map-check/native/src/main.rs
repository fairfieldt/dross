// SPDX-License-Identifier: GPL-2.0-or-later
//! Same Engine plus actual mapping caller, owned Memory and PMGR IPC.
//! Cold/config/DMA responses are explicitly modeled; no hardware DMA proof.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use dross_rt::{Handle, bootstrap::Bootstrap, deadline::Deadline, owned, println, sys};
use pcid::apple::{self, ReadHost, link::*};
#[path = "../../../../src/apple/link/dma_call.rs"]
mod dma_call;
#[path = "../../../../src/apple/link/map_io.rs"]
mod map_io;
use dma_call::{Caller, Calls, Syscalls};
use pcid::apple::link::retained_map::{self, MappingHardware};
dross_rt::main!(main);
static RUN: AtomicBool = AtomicBool::new(true);
static MAP_STAGE: AtomicBool = AtomicBool::new(false);
static POWER_READS: AtomicU32 = AtomicU32::new(0);
static POWER_WRITES: AtomicU32 = AtomicU32::new(0);
struct PowerRegisters;
impl apple_pmgr::engine::Registers for PowerRegisters {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn read(&mut self, node: usize) -> Result<u32, apple_pmgr::engine::Fault> {
        assert!(node < apple_pmgr::NODES.len());
        if MAP_STAGE.load(Ordering::Acquire) {
            assert_eq!(node, apple_pmgr::Domain::PcieGp.node());
            POWER_READS.fetch_add(1, Ordering::Relaxed);
        }
        Ok(0x3ff)
    }
    fn write(&mut self, _: usize, _: u32) -> Result<(), apple_pmgr::engine::Fault> {
        POWER_WRITES.fetch_add(1, Ordering::Relaxed);
        panic!("mapping fixture requested PMGR write")
    }
    fn wait(&mut self) {
        core::hint::spin_loop();
    }
}
#[repr(align(4096))]
struct Pages([[u32; 1024]; 6]);
struct RamHardware {
    pages: Box<Pages>,
    power: apple_pmgr::client::Client,
    asserted: bool,
    dma: Caller<Syscalls<ModelKernel>>,
    stores: usize,
}
impl RamHardware {
    fn new(power: apple_pmgr::client::Client) -> Self {
        let mut p = Box::new(Pages([[0; 1024]; 6]));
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
        Self {
            pages: p,
            power,
            asserted: false,
            dma: modeled_caller(0),
            stores: 0,
        }
    }
    fn addresses(&self) -> [u64; 6] {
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
static CREATES: AtomicU32 = AtomicU32::new(0);
static MAPS: AtomicU32 = AtomicU32::new(0);
struct ModelKernel {
    authority: Handle,
    domain: Option<Handle>,
    fail: u8,
}
impl dma_call::Raw for ModelKernel {
    fn raw(&mut self, number: u64, args: [u64; 6]) -> Result<u64, dross_abi::Error> {
        use dross_abi::{Error, sys as n};
        match number {
            n::OBJECT_INFO
                if args[0] == self.authority.0 as u64
                    || self.domain.is_some_and(|h| h.0 as u64 == args[0]) =>
            {
                let words = if args[0] == self.authority.0 as u64 {
                    [8, 0x13, 1, 7, 0, retained_map::GROUP]
                } else {
                    if self.fail == 2 {
                        return Err(Error::TimedOut);
                    }
                    [0, if self.fail == 3 { 255 } else { 0xb }, 0, 0, 0, 0]
                };
                // SAFETY: actual production Syscalls::info supplied this live
                // six-word buffer; these are explicitly model metadata only.
                unsafe { core::ptr::copy_nonoverlapping(words.as_ptr(), args[1] as *mut u64, 6) };
                Ok(0)
            }
            n::DMA_DOMAIN_CREATE => {
                assert_eq!(
                    args,
                    [self.authority.0 as u64, retained_map::GROUP, 0, 0, 0, 0]
                );
                CREATES.fetch_add(1, Ordering::Relaxed);
                if self.fail == 1 {
                    return Err(Error::TimedOut);
                }
                let h = sys::notify_create().unwrap();
                self.domain = Some(h);
                Ok(h.0 as u64)
            }
            n::DMA_MAP => {
                let h = self.domain.unwrap();
                assert_eq!(args[0], h.0 as u64);
                assert_eq!(
                    &args[2..],
                    &[
                        0,
                        16384,
                        0x4000,
                        dross_abi::dma::READ | dross_abi::dma::WRITE
                    ]
                );
                let mut info = [0u64; 6];
                sys::raw(
                    n::OBJECT_INFO,
                    [args[1], info.as_mut_ptr() as u64, 0, 0, 0, 0],
                )?;
                assert_eq!(info, [1, 255, 16384, 5, 0, 0]);
                MAPS.fetch_add(1, Ordering::Relaxed);
                if self.fail == 4 {
                    Err(Error::TimedOut)
                } else {
                    Ok(0)
                }
            }
            n::OBJECT_INFO => sys::raw(number, args),
            _ => panic!("fixture received an unqualified syscall {number}"),
        }
    }
}
fn modeled_caller(fail: u8) -> Caller<Syscalls<ModelKernel>> {
    let (a, b) = sys::channel_create().unwrap();
    sys::close(b).unwrap();
    let owned = unsafe { owned::OwnedHandle::from_raw(a) };
    Caller::new(
        owned,
        Syscalls {
            kernel: ModelKernel {
                authority: a,
                domain: None,
                fail,
            },
        },
    )
    .unwrap()
}
impl MappingHardware for RamHardware {
    fn mapping_power(&mut self, d: u64) -> Result<DartPower, Fault> {
        let value = self
            .power
            .read_state(apple_pmgr::Domain::PcieGp, d)
            .map_err(|_| Fault::Transport)?;
        Ok(DartPower {
            raw: value.raw,
            measured_ns: value.measured_ns,
            uncertain: value.uncertain,
        })
    }
    fn mapping_group(
        &mut self,
        d: u64,
        c: &mut ClockGuard,
    ) -> Result<(BarSnapshot, u32, u32), Fault> {
        unsafe { map_io::group(&self.addresses(), d, c) }
    }
    fn prepare_owned_memory(&mut self) -> Result<(), Fault> {
        self.dma.prepare().map_err(|_| Fault::Transport)
    }
    fn create_retained_domain(&mut self) -> Result<(), Fault> {
        self.dma.create().map_err(|_| Fault::Transport)
    }
    fn map_owned_memory(&mut self) -> Result<(), Fault> {
        self.dma.map().map_err(|_| Fault::Transport)
    }
}
fn main(boot: Handle) -> i32 {
    let seed = Bootstrap::read(boot).unwrap();
    sys::close(boot).unwrap();
    assert!(seed.handles.is_empty());
    // Execute the actual production packing/return adapter against the actual
    // kernel with a wrong-type capability. No PCIe DMA scope is available.
    let (a, b) = sys::channel_create().unwrap();
    sys::close(b).unwrap();
    let authority = unsafe { owned::OwnedHandle::from_raw(a) };
    let mut actual: Syscalls = Syscalls::default();
    assert_eq!(
        actual.create(&authority).unwrap_err(),
        dross_abi::Error::WrongType
    );
    let memory = actual.allocate().unwrap();
    assert_eq!(
        actual.map(&authority, &memory),
        Err(dross_abi::Error::WrongType)
    );
    drop(memory);
    drop(authority);
    for fail in 1..=4 {
        let mut caller = modeled_caller(fail);
        caller.prepare().unwrap();
        let result = caller.create().and_then(|_| caller.map());
        assert!(result.is_err());
        let counts = (
            CREATES.load(Ordering::Relaxed),
            MAPS.load(Ordering::Relaxed),
        );
        assert!(caller.prepare().is_err());
        assert!(caller.create().is_err());
        assert!(caller.map().is_err());
        assert_eq!(
            counts,
            (
                CREATES.load(Ordering::Relaxed),
                MAPS.load(Ordering::Relaxed)
            )
        );
    }
    println!(
        "MAP CPU: actual A64 CREATE/MAP wrong-type kernel rejections and four modeled retained failures PASS"
    );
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
    MAP_STAGE.store(true, Ordering::Release);
    let proof = engine
        .map_retained_probe(deadline)
        .expect("fixed map caller with original2s history");
    assert_eq!(proof.group, retained_map::GROUP);
    assert_eq!(proof.iova, 16384);
    assert_eq!(proof.bytes, 16384);
    assert_eq!(engine.custody().stores, stores);
    assert_eq!(engine.custody().dma.state(), dma_call::State::Mapped);
    assert_eq!(engine.phase(), Phase::DmaMapped);
    assert_eq!(
        engine.map_retained_probe(deadline).unwrap_err().fault,
        Fault::Reused
    );
    RUN.store(false, Ordering::Release);
    provider.join().unwrap();
    assert_eq!(POWER_READS.load(Ordering::Relaxed), 4);
    assert_eq!(POWER_WRITES.load(Ordering::Relaxed), 0);
    assert_eq!(CREATES.load(Ordering::Relaxed), 5);
    assert_eq!(MAPS.load(Ordering::Relaxed), 2);
    println!(
        "MAP CPU: same Engine, exact six-window native RAM guards,4 real PMGR ReadState IPC, actual owned contiguous16KiB Memory; modeled DMA args, unchanged MMIO stores PASS; cold_ns={} map_ns={} total_ns={} original_budget_ns={}",
        chip_finished - started,
        proof.finished_ns - chip_finished,
        proof.finished_ns - started,
        MAX_RUN_NS
    );
    println!(
        "MAP CPU: no physical PCIe/DART grant, real successful DMA map, firmware, IRQ, BME, stop/death/reclaim proof"
    );
    0
}
