// SPDX-License-Identifier: GPL-2.0-only
//! Sole native adapter. All mappings and PMGR custody remain alive after the
//! bounded inventory, including on failure; there is no device-stop proof.
extern crate alloc;
use crate::{Bus, i2c, pins, probe};
use alloc::format;
use dross_abi::{io, rights, vm};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};

pub struct DeviceRegisters {
    base: u64,
    _memory: Handle,
}
impl i2c::Registers for DeviceRegisters {
    fn read32(&mut self, offset: u16) -> Result<u32, ()> {
        if !matches!(
            offset,
            i2c::TX
                | i2c::RX
                | i2c::FIFO_COUNTS
                | i2c::XFSTA
                | i2c::SLAVE_ADDRESS_CONTROL
                | i2c::STATUS
                | i2c::IMASK
                | i2c::CONTROL
                | i2c::REVISION
        ) {
            return Err(());
        }
        io::device_fence();
        let value = io::read32(self.base + offset as u64);
        io::device_fence();
        Ok(value)
    }
    fn write32(&mut self, offset: u16, value: u32) -> Result<(), ()> {
        if !matches!(offset, i2c::TX | i2c::STATUS | i2c::IMASK | i2c::CONTROL) {
            return Err(());
        }
        io::write32(self.base + offset as u64, value);
        io::device_fence();
        Ok(())
    }
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn wait(&mut self) {
        sleep(1)
    }
}
fn sleep(ms: u64) {
    dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(ms));
}
fn info(handle: Handle) -> Result<[u64; 6], Error> {
    let mut info = [0; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [handle.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    Ok(info)
}
fn deny_writable_map(handle: Handle) -> Result<(), Error> {
    match sys::vm_map(handle, 0, 4096, 0, vm::READ | vm::WRITE) {
        Err(Error::AccessDenied) => Ok(()),
        Err(error) => Err(error),
        Ok(_) => {
            // Unexpected alias remains in the parked process. Do not touch it
            // or reinterpret a permission failure as a hardware precondition.
            dross_rt::println!("audio: unexpected writable pinctrl alias; inventory blocked");
            Err(Error::AccessDenied)
        }
    }
}
pub struct Owner {
    _hardware: Bootstrap,
    _pinctrl_memory: Handle,
    _pinctrl_derived: Handle,
    pinctrl_view: u64,
    power: apple_pmgr::client::Client,
    controllers: [i2c::Controller<DeviceRegisters>; 2],
}
impl Owner {
    pub fn from_bootstrap(boot: &Bootstrap) -> Result<Self, Error> {
        let hardware = Bootstrap::read(boot.handle("hardware").ok_or(Error::AccessDenied)?)?;
        if hardware.value_u64("chip") != Some(33042)
            || hardware.value("board") != Some("apple,j413")
            || hardware.value("profile") != Some(crate::PROFILE)
            || hardware.value_u64("ref-clock-hz") != Some(crate::REF_CLOCK_HZ as u64)
            || hardware.value_u64("bus-clock-hz") != Some(crate::BUS_CLOCK_HZ as u64)
            || hardware.value("codec-address-provenance") != Some("pinned-j413-dts")
            || !hardware.handles.iter().map(|(name, _)| name.as_str()).eq([
                "i2c1",
                "i2c3",
                "pinctrl-ap",
            ])
        {
            return Err(Error::InvalidArgs);
        }
        let power =
            apple_pmgr::client::Client::new(boot.handle("power").ok_or(Error::AccessDenied)?)?;
        let pinctrl_memory = hardware.handle("pinctrl-ap").ok_or(Error::AccessDenied)?;
        let pin_info = info(pinctrl_memory)?;
        if hardware.value_u64("pinctrl-ap-base") != Some(pins::BASE)
            || hardware.value_u64("pinctrl-ap-size") != Some(4096)
            || pin_info[1] & (rights::READ | rights::MAP) as u64
                != (rights::READ | rights::MAP) as u64
            || pin_info[1] & rights::WRITE as u64 != 0
            || sys::mem_size(pinctrl_memory)? != 4096
        {
            return Err(Error::AccessDenied);
        }
        deny_writable_map(pinctrl_memory)?;
        let pinctrl_view = sys::vm_map(pinctrl_memory, 0, 4096, 0, vm::READ)?;
        let (pinctrl_derived, offset, extent) = sys::vm_memory(pinctrl_view)?;
        if offset != 0 || extent != 4096 || info(pinctrl_derived)?[1] & rights::WRITE as u64 != 0 {
            return Err(Error::AccessDenied);
        }
        deny_writable_map(pinctrl_derived)?;
        dross_rt::println!(
            "audio: pinctrl direct/derived writable-map controls AccessDenied; no physical read yet"
        );
        let map = |bus: Bus| -> Result<i2c::Controller<DeviceRegisters>, Error> {
            let name = if bus == Bus::I2c1 { "i2c1" } else { "i2c3" };
            if hardware.value_u64(&format!("{name}-base")) != Some(bus.base())
                || hardware.value_u64(&format!("{name}-size")) != Some(4096)
            {
                return Err(Error::InvalidArgs);
            }
            let resource = hardware.handle(name).ok_or(Error::AccessDenied)?;
            let memory = sys::mem_physical(resource, bus.base(), 4096)?;
            let base = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE)?;
            Ok(i2c::Controller::new(
                bus,
                DeviceRegisters {
                    base,
                    _memory: memory,
                },
            ))
        };
        let controllers = [map(Bus::I2c1)?, map(Bus::I2c3)?];
        Ok(Self {
            _hardware: hardware,
            _pinctrl_memory: pinctrl_memory,
            _pinctrl_derived: pinctrl_derived,
            pinctrl_view,
            power,
            controllers,
        })
    }
    fn pin_snapshot(&mut self) -> Result<pins::Snapshot, ()> {
        let state = self
            .power
            .read_state(apple_pmgr::Domain::Gpio, sys::after_ms(500));
        match state {
            Ok(state) if pins::stable_gpio_state(state.raw, state.uncertain) => {}
            other => {
                dross_rt::println!("audio: AP GPIO power unavailable {other:?}; no bank read");
                return Err(());
            }
        }
        io::device_fence();
        let raw = pins::OBSERVED_PINS.map(|pin| io::read32(self.pinctrl_view + 4 * pin as u64));
        io::device_fence();
        Ok(pins::Snapshot { raw })
    }
    /// Run once, with no service endpoint and no application authority. A
    /// failed or uncertain operation is reported and never retried or reset.
    pub fn inventory(&mut self) {
        let Ok(pins) = self.pin_snapshot() else {
            dross_rt::println!("audio: inventory unavailable; retaining resources, no MMIO access");
            return;
        };
        dross_rt::println!("audio: J413 pin snapshot {pins:?}; no pin or codec writes");
        for index in 0..2 {
            let bus = self.controllers[index].bus();
            let domain = if bus == Bus::I2c1 {
                apple_pmgr::Domain::I2c1
            } else {
                apple_pmgr::Domain::I2c3
            };
            // Establish power before touching a controller register. This is
            // the sole shared owner's bounded force-on operation, not MMIO.
            match self.power.ensure_on(domain, sys::after_ms(500)) {
                Ok(state) if pins::stable_gpio_state(state.raw, state.uncertain) => {
                    dross_rt::println!("audio: {bus:?} shared power {state:?}");
                }
                other => {
                    dross_rt::println!(
                        "audio: {bus:?} power unavailable {other:?}; retaining custody"
                    );
                    continue;
                }
            }
            match self.controllers[index].inspect() {
                Ok(snapshot) => dross_rt::println!("audio: {bus:?} preflight {snapshot:?}"),
                Err(error) => {
                    dross_rt::println!(
                        "audio: {bus:?} inspect failed {error:?}; retaining custody"
                    );
                    continue;
                }
            }
            let ready = match pins.validate(bus) {
                Ok(ready) => ready,
                Err(error) => {
                    dross_rt::println!(
                        "audio: {bus:?} pin prerequisite {error:?}; no controller initialization or codec transaction"
                    );
                    continue;
                }
            };
            // Reobserve the actual inputs immediately before initialization;
            // a stale configuration snapshot does not authorize a transfer.
            if self.pin_snapshot() != Ok(pins) {
                dross_rt::println!("audio: {bus:?} pin snapshot changed; retaining custody");
                continue;
            }
            if let Err(error) = self.controllers[index].initialize(ready) {
                dross_rt::println!(
                    "audio: {bus:?} initialization failed {error:?}; retaining custody"
                );
                continue;
            }
            for address in bus.addresses() {
                let result = probe::codec(&mut self.controllers[index], address);
                dross_rt::println!(
                    "audio: {bus:?} board-reference codec {address:#04x} inventory {result:?}"
                );
                if self.controllers[index].poisoned() {
                    break;
                }
            }
        }
        dross_rt::println!(
            "audio: inventory ended; outputs unavailable, resources retained; no stop or protection proof"
        );
    }
    pub fn retain(self) -> ! {
        let _retained = self;
        loop {
            sleep(1000)
        }
    }
}
