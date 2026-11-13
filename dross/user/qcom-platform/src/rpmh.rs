// SPDX-License-Identifier: GPL-2.0-only
//! Serial active-only RSC requests. Sleep/wake/control TCSes are never touched.
//! A timed-out transfer stays owned and poisons this instance until system reset.
use crate::{Block, Error, Registers, Result, update, wait};

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub driver: u32,
    pub tcs_offset: u32,
    pub active_first: u32,
    pub active_count: u32,
    pub total_count: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Command {
    pub address: u32,
    pub data: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Inventory {
    pub version: u32,
    pub configuration: u32,
    pub enabled: [u32; 2],
    pub interrupts: u32,
    pub status: [u32; 2],
}

#[derive(Clone, Copy)]
struct Offsets {
    wait: u32,
    control: u32,
    status: u32,
    enable: u32,
    command: u32,
    stride: u32,
}

pub struct Rsc {
    layout: Layout,
    offsets: Offsets,
    pub inventory: Inventory,
    poisoned: bool,
    pending: [Command; 16],
    pending_count: usize,
    completed: u64,
    ledger: Option<crate::ledger::Ledger>,
}

impl Rsc {
    /// Reads and validates layout only. A caller must hold exclusive ownership
    /// of this APSS driver, and exclude deep sleep for its entire lifetime.
    pub fn claim<R: Registers>(io: &R, layout: Layout) -> Result<Self> {
        if layout.driver != 2
            || layout.tcs_offset != 0xd00
            || layout.active_first != 0
            || layout.active_count != 2
            || layout.total_count != 8
        {
            return Err(Error::Unsupported);
        }
        let version = io.read(Block::Rsc, 0)?;
        let offsets = match ((version >> 16) & 255, (version >> 8) & 255) {
            // Only the physically identified SDM845 v1.1 layout is admitted.
            (1, 1) => Offsets {
                wait: 0x10,
                control: 0x14,
                status: 0x18,
                enable: 0x1c,
                command: 0x30,
                stride: 20,
            },
            _ => return Err(Error::Unsupported),
        };
        let configuration = io.read(Block::Rsc, 0x0c)?;
        let total = configuration >> (6 * layout.driver) & 63;
        let slots = configuration >> 27 & 31;
        if total < layout.total_count || slots != 16 {
            return Err(Error::Unsupported);
        }
        let enabled = [
            io.read(Block::Rsc, layout.tcs_offset + offsets.enable)?,
            io.read(Block::Rsc, layout.tcs_offset + 672 + offsets.enable)?,
        ];
        if enabled != [0, 0] {
            return Err(Error::Busy);
        }
        let status = [
            io.read(Block::Rsc, layout.tcs_offset + offsets.status)?,
            io.read(Block::Rsc, layout.tcs_offset + 672 + offsets.status)?,
        ];
        if status.contains(&0) {
            return Err(Error::Busy);
        }
        let interrupts = io.read(Block::Rsc, layout.tcs_offset + 4)?;
        Ok(Self {
            layout,
            offsets,
            inventory: Inventory {
                version,
                configuration,
                enabled,
                interrupts,
                status,
            },
            poisoned: false,
            pending: [Command::default(); 16],
            pending_count: 0,
            completed: 0,
            ledger: None,
        })
    }

    /// The singleton freezes its complete source-qualified shared floor policy before its first write.
    pub fn install_ledger(&mut self, ledger: crate::ledger::Ledger) -> Result<()> {
        if self.ledger.is_some() || self.completed != 0 || self.pending_count != 0 || self.poisoned
        {
            return Err(Error::Busy);
        }
        self.ledger = Some(ledger);
        Ok(())
    }
    pub fn ledger(&self) -> Option<&crate::ledger::Ledger> {
        self.ledger.as_ref()
    }
    pub fn poisoned(&self) -> bool {
        self.poisoned
    }
    pub fn completed(&self) -> u64 {
        self.completed
    }
    pub fn pending(&self) -> &[Command] {
        &self.pending[..self.pending_count]
    }

    pub fn send<R: Registers>(&mut self, io: &mut R, commands: &[Command]) -> Result<()> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        if commands.is_empty() || commands.len() > 16 {
            return Err(Error::BadCommand);
        }
        for (i, command) in commands.iter().enumerate() {
            let kind = command.address >> 16 & 7;
            if !(3..=5).contains(&kind)
                || command.address & 3 != 0
                || commands[..i]
                    .iter()
                    .any(|other| other.address == command.address)
            {
                return Err(Error::BadCommand);
            }
        }
        if let Some(ledger) = &self.ledger {
            ledger.validate(commands)?;
        }
        // Both active TCSes must still be idle. Never overwrite a firmware or
        // unexpected owner's command; one serialized slot suffices here.
        for tcs in 0..self.layout.active_count {
            if io.read(
                Block::Rsc,
                self.layout.tcs_offset + 672 * tcs + self.offsets.enable,
            )? != 0
                || io.read(
                    Block::Rsc,
                    self.layout.tcs_offset + 672 * tcs + self.offsets.status,
                )? == 0
            {
                return Err(Error::Busy);
            }
        }
        if let Some(ledger) = &mut self.ledger {
            ledger.begin(commands)?;
        }
        self.pending[..commands.len()].copy_from_slice(commands);
        self.pending_count = commands.len();
        // Every failure after this point retains uncertain ownership. No Drop
        // implementation sends off-votes or silently takes the TCS back.
        self.poisoned = true;
        if let Err(error) = self.transfer(io, commands) {
            if let Some(ledger) = &mut self.ledger {
                ledger.uncertain(commands);
            }
            return Err(error);
        }
        if let Some(ledger) = &mut self.ledger {
            ledger.acknowledged(commands);
        }
        self.pending_count = 0;
        self.completed += 1;
        self.poisoned = false;
        Ok(())
    }

    fn write_sync<R: Registers>(&self, io: &mut R, offset: u32, value: u32) -> Result<()> {
        io.write(Block::Rsc, offset, value)?;
        wait(io, Block::Rsc, offset, u32::MAX, value, 1000)
    }

    fn transfer<R: Registers>(&self, io: &mut R, commands: &[Command]) -> Result<()> {
        let tcs = self.layout.tcs_offset;
        // Clear only our active TCS0 completion, preserve all other TCS state.
        io.write(Block::Rsc, tcs + 8, 1)?;
        update(io, Block::Rsc, tcs, 1, 1)?;
        // The stock driver programs send-after-previous-completion bits.
        // Serializing every response-required command also preserves BCM VCD
        // commit ordering without relying on remote resource issue ordering.
        self.write_sync(io, tcs + self.offsets.wait, (1u32 << commands.len()) - 1)?;
        for (index, command) in commands.iter().enumerate() {
            let base = tcs + self.offsets.command + self.offsets.stride * index as u32;
            io.write(Block::Rsc, base, 8 | 1 << 8 | 1 << 16)?; // length8, response required, write
            io.write(Block::Rsc, base + 4, command.address)?;
            io.write(Block::Rsc, base + 8, command.data)?;
        }
        self.write_sync(io, tcs + self.offsets.enable, (1u32 << commands.len()) - 1)?;
        let control = tcs + self.offsets.control;
        let value = io.read(Block::Rsc, control)? & !(1 << 24);
        self.write_sync(io, control, value)?;
        self.write_sync(io, control, value & !(1 << 16))?;
        self.write_sync(io, control, 1 << 16)?;
        io.write(Block::Rsc, control, 1 << 16 | 1 << 24)?;
        wait(io, Block::Rsc, tcs + 4, 1, 1, 100_000)?;
        for index in 0..commands.len() {
            let status = tcs + self.offsets.command + self.offsets.stride * index as u32 + 12;
            if io.read(Block::Rsc, status)? & (1 << 8 | 1 << 16) != (1 << 8 | 1 << 16) {
                return Err(Error::BadCommand);
            }
        }
        // Completion is response-required for every command. Release only our
        // command-enable slots and IRQ after the hardware reports completion.
        self.write_sync(io, tcs + self.offsets.enable, 0)?;
        self.write_sync(io, tcs + self.offsets.wait, 0)?;
        io.write(Block::Rsc, tcs + 8, 1)?;
        wait(io, Block::Rsc, tcs + 4, 1, 0, 1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, collections::BTreeMap, vec::Vec};
    struct Fake {
        r: BTreeMap<u32, u32>,
        time: Cell<u64>,
        trace: Vec<(u32, u32)>,
        complete: bool,
    }
    impl Fake {
        fn new() -> Self {
            Self {
                r: BTreeMap::from([
                    (0, 0x00010100),
                    (12, 0x80008104),
                    (0xd18, 1),
                    (0xd18 + 672, 1),
                ]),
                time: Cell::new(0),
                trace: Vec::new(),
                complete: true,
            }
        }
    }
    impl Registers for Fake {
        fn read(&self, b: Block, o: u32) -> Result<u32> {
            assert_eq!(b, Block::Rsc);
            Ok(*self.r.get(&o).unwrap_or(&0))
        }
        fn write(&mut self, b: Block, o: u32, v: u32) -> Result<()> {
            assert_eq!(b, Block::Rsc);
            self.trace.push((o, v));
            self.r.insert(o, v);
            if o == 0xd08 {
                self.r.insert(0xd04, 0);
            }
            if o == 0xd14 && v & (1 << 24) != 0 && self.complete {
                self.r.insert(0xd04, 1);
                for index in 0..16 {
                    self.r.insert(0xd3c + 20 * index, 1 << 8 | 1 << 16);
                }
            }
            Ok(())
        }
        fn now_us(&self) -> u64 {
            self.time.get()
        }
        fn pause(&mut self) {
            self.time.set(self.time.get() + 100);
        }
    }
    fn layout() -> Layout {
        Layout {
            driver: 2,
            tcs_offset: 0xd00,
            active_first: 0,
            active_count: 2,
            total_count: 8,
        }
    }
    #[test]
    fn only_active_tcs0_is_written_and_pending_ownership_ends_after_ack() {
        let mut io = Fake::new();
        let mut r = Rsc::claim(&io, layout()).unwrap();
        assert!(io.trace.is_empty());
        r.send(
            &mut io,
            &[Command {
                address: 0x40004,
                data: 1,
            }],
        )
        .unwrap();
        assert!(
            io.trace
                .iter()
                .all(|&(offset, _)| (0xd00..0xd00 + 672).contains(&offset))
        );
        assert_eq!(r.completed(), 1);
        assert!(r.pending().is_empty());
        assert!(!r.poisoned());
    }
    #[test]
    fn uncompleted_transfer_retains_ownership_and_never_retries_or_sends_off_votes() {
        let mut io = Fake::new();
        io.complete = false;
        let mut r = Rsc::claim(&io, layout()).unwrap();
        let command = Command {
            address: 0x40004,
            data: 1,
        };
        assert!(matches!(
            r.send(&mut io, &[command]),
            Err(Error::Timeout(..))
        ));
        assert!(r.poisoned());
        assert_eq!(r.pending(), [command]);
        let writes = io.trace.len();
        assert_eq!(r.send(&mut io, &[command]), Err(Error::Poisoned));
        assert_eq!(io.trace.len(), writes);
    }
    #[test]
    fn occupied_tcs_and_invalid_hardware_are_read_only_refusals() {
        let mut io = Fake::new();
        io.r.insert(0xd1c + 672, 1);
        assert!(matches!(Rsc::claim(&io, layout()), Err(Error::Busy)));
        assert!(io.trace.is_empty());
        io.r.insert(0, 9 << 16);
        assert!(matches!(Rsc::claim(&io, layout()), Err(Error::Unsupported)));
    }
    #[test]
    fn malformed_commands_cannot_touch_registers() {
        let mut io = Fake::new();
        let mut r = Rsc::claim(&io, layout()).unwrap();
        assert_eq!(
            r.send(
                &mut io,
                &[Command {
                    address: 0,
                    data: 1
                }]
            ),
            Err(Error::BadCommand)
        );
        assert!(io.trace.is_empty());
    }
    #[test]
    fn frozen_ledger_rejects_unknown_lower_votes_before_mmio_and_retains_uncertain() {
        let mut io = Fake::new();
        let mut r = Rsc::claim(&io, layout()).unwrap();
        let command = Command {
            address: 0x30000,
            data: 7,
        };
        let mut ledger = crate::ledger::Ledger::new();
        ledger.register_fixed(command).unwrap();
        r.install_ledger(ledger).unwrap();
        assert_eq!(
            r.send(&mut io, &[Command { data: 6, ..command }]),
            Err(Error::BadCommand)
        );
        assert!(io.trace.is_empty());
        io.complete = false;
        assert!(r.send(&mut io, &[command]).is_err());
        assert_eq!(r.pending(), &[command]);
        assert_eq!(
            r.ledger().unwrap().entries()[0].state,
            crate::ledger::State::Uncertain
        );
        assert!(r.poisoned());
        let writes = io.trace.len();
        assert_eq!(r.send(&mut io, &[command]), Err(Error::Poisoned));
        assert_eq!(io.trace.len(), writes);
    }
}
