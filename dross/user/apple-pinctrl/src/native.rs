// SPDX-License-Identifier: GPL-2.0-only
//! Fixed GPIO166 only; no MMIO until each access has a fresh shared-power proof.
use crate::{
    BASE, PIN, PIN_OFFSET, PROFILE, PowerProof, VIEW_BYTES,
    engine::{Backend, Engine, Kind},
    service::Session,
};
use dross_abi::{io, rights, vm};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
pub struct Native {
    view: u64,
    _memory: Handle,
    power: apple_pmgr::client::Client,
}
impl Backend for Native {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn power(&mut self, deadline: u64) -> Result<PowerProof, Kind> {
        let p = self
            .power
            .read_state(apple_pmgr::Domain::Gpio, deadline)
            .map_err(|_| Kind::Power)?;
        Ok(PowerProof {
            raw: p.raw,
            measured_ns: p.measured_ns,
            uncertain: p.uncertain,
        })
    }
    fn read_pin(&mut self) -> Result<u32, Kind> {
        io::device_fence();
        let raw = io::read32(self.view + PIN_OFFSET);
        io::device_fence();
        Ok(raw)
    }
    fn write_pin(&mut self, value: u32) -> Result<(), Kind> {
        io::device_fence();
        io::write32(self.view + PIN_OFFSET, value);
        io::device_fence();
        Ok(())
    }
}
pub struct Owner {
    _hardware: Bootstrap,
    engine: Engine<Native>,
    session: Session,
}
impl Owner {
    pub fn from_bootstrap(boot: &Bootstrap) -> Result<Self, Error> {
        let hardware = Bootstrap::read(boot.handle("hardware").ok_or(Error::AccessDenied)?)?;
        if hardware.value_u64("chip") != Some(0x8112)
            || hardware.value("board") != Some("apple,j413")
            || hardware.value("profile") != Some(PROFILE)
            || hardware.value_u64("base") != Some(BASE)
            || hardware.value_u64("size") != Some(VIEW_BYTES)
            || hardware.value_u64("pin") != Some(PIN as u64)
            || hardware.value_u64("active-low") != Some(1)
            || hardware.value_u64("npins") != Some(213)
            || !matches!(hardware.value_u64("pwren-binding"), Some(0 | 1))
            || hardware.value("pwren-authority") != Some("none")
            || hardware.handles.len() != 1
            || hardware.handles[0].0 != "mmio"
        {
            return Err(Error::InvalidArgs);
        }
        let resource = hardware.handle("mmio").ok_or(Error::AccessDenied)?;
        let mut info = [0; 6];
        sys::raw(
            dross_abi::sys::OBJECT_INFO,
            [resource.0 as u64, info.as_mut_ptr() as u64, 0, 0, 0, 0],
        )?;
        if info[0] != 8
            || info[2] != VIEW_BYTES
            || info[3] != 2
            || info[5] != BASE
            || info[1] & (rights::READ | rights::WRITE) as u64
                != (rights::READ | rights::WRITE) as u64
        {
            return Err(Error::AccessDenied);
        }
        let memory = sys::mem_physical(resource, BASE, VIEW_BYTES)?;
        let view = sys::vm_map(memory, 0, VIEW_BYTES, 0, vm::READ | vm::WRITE)?;
        let power =
            apple_pmgr::client::Client::new(boot.handle("power").ok_or(Error::AccessDenied)?)?;
        let session = Session::new(boot.handle("reset").ok_or(Error::AccessDenied)?)?;
        Ok(Self {
            _hardware: hardware,
            engine: Engine::new(Native {
                view,
                _memory: memory,
                power,
            }),
            session,
        })
    }
    pub fn serve(mut self) -> ! {
        let mut reported = None;
        loop {
            self.session.poll(&mut self.engine);
            let fault = self.session.last_fault();
            if fault != reported {
                if let Some(fault) = fault {
                    dross_rt::println!(
                        "pinctrl: GPIO166 operation refused {fault:?}; custody retained"
                    );
                }
                reported = fault;
            }
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(1));
        }
    }
}
