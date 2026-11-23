// SPDX-License-Identifier: GPL-2.0-only
//! qcom-gauged: fajita's TI pack gauge as an init service, read-only, for powerd's charge owner.
//!
//! Bootstrap: `resource/qcom-gauge-power` (power profile 9: MX/CX/XO, the five QUP buses, GPLL0, the QUP wrapper 1 AHB
//! clocks and the SE10 clock; no rail), `resource/qcom-gauge-se` with `se-base` and `se-size` (SE10's registers, mapped
//! only while the lease is held), `hardware/qcom-tlmm-gpio55` and `-gpio56` (the bus pads, read and write) and
//! `pack-gauge`, the channel powerd asks on.
//!
//! Each run: the power lease (taken over from a previous run if there was one), the engine checked idle, both pads put
//! in the stock qupv3_se10_i2c_active state (only CTL is written, and only if it differs), the engine set up for
//! standard mode (100 kHz, as stock DTBO 21), the gauge identified, one sample logged, then one request at a time.
//! An I2C failure is answered NoResources and ends the run: init starts the next, which inventories the engine again
//! from scratch rather than reusing a controller that saw a bus error. On init's stop request the engine is quiesced
//! (no interrupt sources) and the run exits; the lease and its clocks pass to the next run with the grant.
//!
//! A busy or DMA-mode engine on the first run is not ours (the bootloader's or unknown) and is refused, as the kernel's
//! pack reader refused it. On a later run (`Service::start() > 1`) only this service has ever had SE10's registers, so
//! a busy engine is the previous run's leftover (it died mid-transfer): that run aborts it (`i2c::reset_engine`) and
//! restores FIFO mode (`i2c::select_fifo_mode`), as qcom-touchd does on every run.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{
    Error, FOREVER, Handle,
    abi::{self, io, pmic, vm},
    bootstrap::Bootstrap,
    println,
    service::Service,
    sys,
};
use qcom_gauged::{PadRefused, Pads};
use qcom_geni::{bq27, i2c};
dross_rt::main!(main);

const POWER_WAIT_MS: u64 = 10_000;
const STOP_BIT: u64 = 1;
const REQUEST_BIT: u64 = 2;

/// Read only through Debug, in the log line a failed run ends with.
#[derive(Debug)]
#[allow(dead_code)]
enum Fault {
    Grant(&'static str),
    Sys(&'static str, Error),
    Engine(&'static str, i2c::Inventory),
    Pads(PadRefused),
    Bus(&'static str, qcom_geni::Error),
}

/// SE10's register window, mapped.
#[derive(Clone, Copy)]
struct Mmio {
    base: u64,
    size: u32,
}
impl qcom_geni::Registers for Mmio {
    fn read32(&self, offset: u32) -> qcom_geni::Result<u32> {
        if offset % 4 != 0 || offset >= self.size {
            return Err(qcom_geni::Error::Mapping);
        }
        io::device_fence();
        let value = io::read32(self.base + u64::from(offset));
        io::device_fence();
        Ok(value)
    }
    fn write32(&mut self, offset: u32, value: u32) -> qcom_geni::Result<()> {
        if offset % 4 != 0 || offset >= self.size {
            return Err(qcom_geni::Error::Mapping);
        }
        io::write32(self.base + u64::from(offset), value);
        io::device_fence();
        Ok(())
    }
    fn now_us(&self) -> u64 {
        sys::clock() / 1000
    }
    fn pause(&mut self) {
        sys::yield_now()
    }
}

/// The two pad pages, mapped read and write.
struct Board([u64; 2]);
impl Pads for Board {
    fn read(&mut self, pad: usize, offset: u32) -> u32 {
        io::device_fence();
        io::read32(self.0[pad] + u64::from(offset))
    }
    fn write_ctl(&mut self, pad: usize, value: u32) {
        io::write32(self.0[pad], value);
        io::device_fence();
    }
}

/// At least 66 us, the BQ27411's settle time after a CONTROL subcommand.
fn settle() {
    let until = sys::clock() + 70_000;
    while sys::clock() < until {
        core::hint::spin_loop();
    }
}

fn acquire(authority: Handle) -> Result<Handle, Fault> {
    let give_up = sys::after_ms(POWER_WAIT_MS);
    loop {
        match sys::platform_power_acquire(authority) {
            Err(Error::ShouldWait | Error::Busy) if sys::clock() < give_up => {
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10));
            }
            result => return result.map_err(|e| Fault::Sys("power", e)),
        }
    }
}

fn pads(boot: &Bootstrap) -> Result<Board, Fault> {
    const NAMES: [&str; 2] = ["hardware/qcom-tlmm-gpio55", "hardware/qcom-tlmm-gpio56"];
    let mut pages = [0; 2];
    for (page, name) in pages.iter_mut().zip(NAMES) {
        let handle = boot.handle(name).ok_or(Fault::Grant(name))?;
        *page = sys::vm_map(handle, 0, 4096, 0, vm::READ | vm::WRITE).map_err(|e| Fault::Sys(name, e))?;
    }
    Ok(Board(pages))
}

fn reply(handle: Handle, result: Result<u64, Error>) {
    let _ = sys::channel_write(handle, &pmic::reply(result), &[]);
    let _ = sys::close(handle);
}

fn run(boot: &Bootstrap, service: &Service) -> Result<(), Fault> {
    let authority = boot.handle("resource/qcom-gauge-power").ok_or(Fault::Grant("resource/qcom-gauge-power"))?;
    let se = boot.handle("resource/qcom-gauge-se").ok_or(Fault::Grant("resource/qcom-gauge-se"))?;
    let (se_base, se_size) = boot
        .value_u64("se-base")
        .zip(boot.value_u64("se-size"))
        .filter(|&(base, size)| base == 0xa88000 && size == 0x4000)
        .ok_or(Fault::Grant("se-base/se-size"))?;
    let channel = boot.handle("pack-gauge").ok_or(Fault::Grant("pack-gauge"))?;
    let mut board = pads(boot)?;
    let lease = acquire(authority)?;
    println!("qcom-gauged: power held");
    let window = sys::mem_physical(se, se_base, se_size).map_err(|e| Fault::Sys("map SE10", e))?;
    let at = sys::vm_map(window, 0, se_size, 0, vm::READ | vm::WRITE).map_err(|e| Fault::Sys("map SE10", e))?;
    let mut mmio = Mmio { base: at, size: se_size as u32 };
    let result = session(service, channel, &mut board, mmio);
    let quiet = i2c::quiesce(&mut mmio);
    let _ = (sys::close(lease), sys::close(window));
    if let Err(e) = quiet {
        println!("qcom-gauged: engine quiesce {e:?}");
    }
    result
}

fn session(service: &Service, channel: Handle, board: &mut Board, mut mmio: Mmio) -> Result<(), Fault> {
    use qcom_geni::Registers;
    // DFS bank 0 (the 19.2 MHz crystal the kernel checked before its votes) is the one the timing assumes.
    let select = mmio.read32(0x7c).map_err(|e| Fault::Bus("clock select", e))?;
    let found = i2c::inventory(&mmio).map_err(|e| Fault::Bus("inventory", e))?;
    if found.protocol != 3 || found.fifo_disabled || (select != 0 && service.start() == 1) {
        return Err(Fault::Engine("not an I2C FIFO engine on bank 0", found));
    }
    let busy = found.primary_active || found.secondary_active || found.dma_mode || found.gsi_events != 0;
    if busy {
        if service.start() == 1 {
            return Err(Fault::Engine("busy before any run of ours", found));
        }
        println!("qcom-gauged: run {} recovers the engine the last run left {found:?}", service.start());
        i2c::reset_engine(&mut mmio).map_err(|e| Fault::Bus("engine reset", e))?;
        i2c::select_fifo_mode(&mut mmio).map_err(|e| Fault::Bus("engine FIFO mode", e))?;
    }
    let before = qcom_gauged::activate_pads(board).map_err(Fault::Pads)?;
    println!("qcom-gauged: pads ctl/io/intr 55={:x?} 56={:x?}", before[0], before[1]);
    let mut controller =
        i2c::Controller::attach_standard_mode(mmio, 19_200_000).map_err(|e| Fault::Bus("attach", e))?;
    let gauge = bq27::identify(&mut controller, settle).map_err(|e| Fault::Bus("identify", e))?;
    println!("qcom-gauged: identified {gauge:?}");
    let first = gauge.sample(&mut controller).map_err(|e| Fault::Bus("first sample", e))?;
    println!(
        "qcom-gauged: pack {} mV {} deciC {} mA {}%",
        first.millivolts, first.decicelsius, first.milliamps, first.percent
    );

    let wake = sys::notify_create().map_err(|e| Fault::Sys("notification", e))?;
    sys::channel_bind(channel, wake, REQUEST_BIT).map_err(|e| Fault::Sys("bind pack-gauge", e))?;
    if let Some(stop) = service.stop_channel() {
        sys::channel_bind(stop, wake, STOP_BIT).map_err(|e| Fault::Sys("stop channel", e))?;
    }
    let mut bytes = [0u8; abi::MSG_BYTES];
    let mut handles = [Handle(0); abi::MSG_HANDLES];
    let mut served = 0u64;
    loop {
        if service.stop_requested() {
            println!("qcom-gauged: stopped after {served} requests");
            return Ok(());
        }
        match sys::channel_read(channel, &mut bytes, &mut handles, 0) {
            Ok((n, 1)) => {
                let answer = pmic::Request::decode(&bytes[..n])
                    .and_then(|request| qcom_gauged::admit(request, sys::clock()))
                    .map(|op| qcom_gauged::read(gauge, &mut controller, op, settle));
                match answer {
                    Err(e) => reply(handles[0], Err(e)),
                    Ok(Ok(value)) => {
                        served += 1;
                        reply(handles[0], Ok(value))
                    }
                    Ok(Err(e)) => {
                        reply(handles[0], Err(qcom_gauged::bus_error(e)));
                        return Err(Fault::Bus("read", e));
                    }
                }
            }
            Ok((_, count)) => {
                for handle in &handles[..count] {
                    let _ = sys::close(*handle);
                }
            }
            // powerd's end closed: nobody to answer; wait for the stop alone.
            Err(Error::PeerClosed) => {
                println!("qcom-gauged: pack-gauge closed after {served} requests; idle until stopped");
                let idle = sys::notify_create().map_err(|e| Fault::Sys("notification", e))?;
                if let Some(stop) = service.stop_channel() {
                    sys::channel_bind(stop, idle, STOP_BIT).map_err(|e| Fault::Sys("stop channel", e))?;
                }
                while !service.stop_requested() {
                    let _ = sys::notify_wait(idle, FOREVER);
                }
                return Ok(());
            }
            Err(Error::ShouldWait | Error::TimedOut) => {
                let _ = sys::notify_wait(wake, FOREVER);
            }
            Err(e) => return Err(Fault::Sys("read pack-gauge", e)),
        }
    }
}

fn main(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(boot) => boot,
        Err(e) => {
            println!("qcom-gauged: bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&boot);
    println!("qcom-gauged: run {}", service.start());
    match run(&boot, &service) {
        Ok(()) => 0,
        Err(fault) => {
            println!("qcom-gauged: ended: {fault:?}; init starts the next run");
            1
        }
    }
}
