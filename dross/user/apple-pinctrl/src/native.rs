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
    _hardware: Option<Bootstrap>,
    resource: Handle,
    engine: Engine<Native>,
    session: Session,
    service: dross_rt::service::Service,
}
/// A restart's handoff (DRIVER-RESTART.md), typed (`service::Writer`): magic, whether this owner held the
/// reset asserted, the session's last request ID; and the MMIO resource, since the capsule is read once.
const HANDOFF: &[u8; 8] = b"PINCTRL1";
/// OBJECT_INFO's kind for a Resource.
const RESOURCE: u64 = 8;
fn adopt(handoff: &dross_rt::service::Handoff) -> Option<(bool, u64, Handle)> {
    let mut r = dross_rt::service::Reader::new(handoff);
    let typed = (|| {
        if r.bytes()? != HANDOFF { return None; }
        let (asserted, last_id) = (r.u64()?, r.u64()?);
        let resource = r.handle_of(RESOURCE, dross_abi::rights::READ | dross_abi::rights::WRITE)?;
        (asserted <= 1 && r.done()).then_some((asserted == 1, last_id, resource))
    })();
    typed.or_else(|| adopt_untyped(handoff))
}
/// A run built before typed handoffs wrote the fields raw.
fn adopt_untyped(handoff: &dross_rt::service::Handoff) -> Option<(bool, u64, Handle)> {
    let b = &handoff.bytes;
    if b.len() != 24 || &b[..8] != HANDOFF || b[8] > 1 || b[9..16] != [0; 7] || handoff.handles.len() != 1 {
        return None;
    }
    Some((b[8] == 1, u64::from_le_bytes(b[16..24].try_into().ok()?), handoff.handles[0]))
}
impl Owner {
    pub fn from_bootstrap(boot: &Bootstrap) -> Result<Self, Error> {
        let mut service = dross_rt::service::Service::from(boot);
        if let Some((asserted, last_id, resource)) = service.handoff().as_ref().and_then(adopt) {
            dross_rt::println!("pinctrl: run {} takes over GPIO166 (owner asserted {asserted})", service.start());
            let mut owner = Self::with_resource(boot, None, resource, service, true)?;
            owner.engine.adopt_assertion(asserted);
            owner.session.adopt_last_id(last_id);
            return Ok(owner);
        }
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
        let resumed = service.start() > 1;
        Self::with_resource(boot, Some(hardware), resource, service, resumed)
    }
    fn with_resource(
        boot: &Bootstrap,
        hardware: Option<Bootstrap>,
        resource: Handle,
        service: dross_rt::service::Service,
        resumed: bool,
    ) -> Result<Self, Error> {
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
        let power = boot.handle("power").ok_or(Error::AccessDenied)?;
        let power = if resumed {
            apple_pmgr::client::Client::resumed(power)?
        } else {
            apple_pmgr::client::Client::new(power)?
        };
        let session = Session::new(boot.handle("reset").ok_or(Error::AccessDenied)?)?;
        Ok(Self {
            _hardware: hardware,
            resource,
            service,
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
        // Sleep until the client writes or init asks to stop, not on a 1 ms poll (0.7% of a core idle);
        // the one-client protocol has a single request in flight, and a 1 s backstop covers anything missed.
        let wake = sys::notify_create().expect("pinctrl wake");
        for channel in self.session.channel().iter().chain(self.service.stop_channel().iter()) {
            sys::channel_bind(*channel, wake, 1).expect("pinctrl wake binding");
        }
        loop {
            if self.service.stop_requested() {
                // Nothing to quiesce: the pin keeps its level. Hand over who asserted it.
                let mut w = dross_rt::service::Writer::default();
                w.bytes(HANDOFF).u64(self.engine.owner_asserted() as u64).u64(self.session.last_id()).handle(self.resource);
                if let Err(e) = self.service.stopped(&w.bytes, &w.handles) {
                    dross_rt::println!("pinctrl: handoff refused {e:?}; exiting without one");
                }
                sys::exit(0);
            }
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
            let _ = sys::notify_wait(wake, sys::after_ms(1000));
        }
    }
}
