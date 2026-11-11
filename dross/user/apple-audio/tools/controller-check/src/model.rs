//! Ordinary RAM model shared by the C projection and ARM64 CPU fixture.
use alloc::vec::Vec;
use apple_audio::{
    Bus,
    controller::{self, Action, Admission, Clock, Field, Hardware, Kind, Power, StoreIo},
    i2c, pins,
};
pub struct Model {
    pub now: u64,
    pub ledger: Vec<(Bus, Action)>,
    pub states: [i2c::Snapshot; 2],
    pub fail_store: Option<usize>,
    pub expire_fence: Option<usize>,
    pub high_shutdown: bool,
    pub bad_post: bool,
}
impl Model {
    pub fn new() -> Self {
        Self {
            now: 100,
            ledger: Vec::new(),
            states: [i2c::Snapshot {
                revision: 6,
                control: 0x904,
                status: 0x10106,
                transfer_status: 0,
                interrupt_mask: 0,
                fifo_counts: 0,
                slave_address_control: 0,
            }; 2],
            fail_store: None,
            expire_fence: None,
            high_shutdown: false,
            bad_post: false,
        }
    }
}
impl Hardware for Model {
    fn now(&mut self) -> u64 {
        self.now
    }
    fn observe(&mut self, _: Bus, deadline: u64, clock: &mut Clock) -> Result<Admission, Kind> {
        self.now += 1;
        clock.observe(self.now, deadline)?;
        let power = Power {
            raw: 255,
            uncertain: false,
            measured_ns: self.now,
        };
        Ok(Admission {
            gpio: power,
            i2c: power,
            pins: pins::Snapshot {
                raw: [
                    0x220,
                    0x220,
                    0x220,
                    0x220,
                    0x76a02 | u32::from(self.high_shutdown),
                ],
            },
        })
    }
    fn read(&mut self, bus: Bus, field: Field) -> Result<u32, Kind> {
        self.now += 1;
        let s = self.states[if bus == Bus::I2c1 { 0 } else { 1 }];
        Ok(match field {
            Field::Revision => s.revision,
            Field::Control => s.control,
            Field::Status => s.status,
            Field::TransferStatus => s.transfer_status,
            Field::InterruptMask => s.interrupt_mask,
            Field::FifoCounts => s.fifo_counts,
            Field::SlaveControl => s.slave_address_control,
        })
    }
    fn write(
        &mut self,
        bus: Bus,
        action: Action,
        deadline: u64,
        clock: &mut Clock,
    ) -> Result<(), Kind> {
        struct Access<'a> {
            model: &'a mut Model,
            bus: Bus,
            deadline: u64,
        }
        impl StoreIo for Access<'_> {
            fn now(&mut self) -> u64 {
                self.model.now
            }
            fn prepare_store(&mut self) -> Result<(), Kind> {
                self.model.now += 1;
                if self.model.expire_fence == Some(self.model.ledger.len()) {
                    self.model.now = self.deadline;
                }
                Ok(())
            }
            fn store(&mut self, action: Action) -> Result<(), Kind> {
                let m = &mut self.model;
                m.now += 1;
                m.ledger.push((self.bus, action));
                let index = if self.bus == Bus::I2c1 { 0 } else { 1 };
                match action {
                    Action::MaskInterrupts => m.states[index].interrupt_mask = 0,
                    Action::ResetFifos => {
                        m.states[index].control = action.value() & !0x600;
                        if m.bad_post {
                            m.states[index].status ^= 1;
                        }
                    }
                }
                if m.fail_store == Some(m.ledger.len() - 1) {
                    Err(Kind::Io)
                } else {
                    Ok(())
                }
            }
        }
        controller::execute_store(
            &mut Access {
                model: self,
                bus,
                deadline,
            },
            action,
            deadline,
            clock,
        )
    }
}
