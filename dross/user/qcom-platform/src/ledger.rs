// SPDX-License-Identifier: GPL-2.0-only
//! Fixed boot-floor admission for the single APSS coordinator. No client-supplied raw votes.
use crate::{Error, Result, cmd_db::Resource, rpmh::Command};
const MAX: usize = 96;
const COMMIT: u32 = 1 << 30;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Declared,
    Pending,
    Held,
    Uncertain,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BcmEncoding {
    Scalar,
    EnableMask(u16),
}
#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub address: u32,
    pub retained: u32,
    pub vcd: Option<u8>,
    pub state: State,
}
const EMPTY: Entry = Entry {
    address: 0,
    retained: 0,
    vcd: None,
    state: State::Declared,
};
pub struct Ledger {
    entries: [Entry; MAX],
    count: usize,
}
impl Ledger {
    pub const fn new() -> Self {
        Self {
            entries: [EMPTY; MAX],
            count: 0,
        }
    }
    pub fn entries(&self) -> &[Entry] {
        &self.entries[..self.count]
    }
    /// Merge an optional profile atomically before this ledger is frozen into
    /// the RSC. A missing/malformed optional plan cannot leave partial votes
    /// behind or change the policies already accepted for other profiles.
    pub fn register_profile(
        &mut self,
        register: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        if self
            .entries()
            .iter()
            .any(|entry| entry.state != State::Declared)
        {
            return Err(Error::Busy);
        }
        let mut candidate = Self {
            entries: self.entries,
            count: self.count,
        };
        register(&mut candidate)?;
        *self = candidate;
        Ok(())
    }

    fn insert(&mut self, entry: Entry) -> Result<()> {
        if let Some(old) = self.entries[..self.count]
            .iter()
            .find(|old| old.address == entry.address)
        {
            if old.retained == entry.retained && old.vcd == entry.vcd {
                return Ok(());
            }
            return Err(Error::BadCommand);
        }
        if self.count == MAX {
            return Err(Error::Unsupported);
        }
        self.entries[self.count] = entry;
        self.count += 1;
        Ok(())
    }
    /// ARC/VRM board-qualified boot maxima and modes are exact. A second profile
    /// cannot silently lower them, change a shared mode, or invent a higher voltage.
    pub fn register_fixed(&mut self, command: Command) -> Result<()> {
        if !matches!(command.address >> 16 & 7, 3 | 4) || command.address & 3 != 0 {
            return Err(Error::BadCommand);
        }
        self.insert(Entry {
            address: command.address,
            retained: command.data,
            vcd: None,
            state: State::Declared,
        })
    }
    /// One exact BCM word that carries no bandwidth encoding: a clock's enable word. clk-rpmh's `DEFINE_CLK_RPMH_BCM`
    /// resources are BCM-typed with the active-only flag, not a unit/width pair, so they are admitted as a fixed
    /// value with no VCD arithmetic, and no second profile may move them.
    pub fn register_bcm_word(&mut self, address: u32, retained: u32) -> Result<()> {
        if address >> 16 & 7 != 5 || address & 3 != 0 {
            return Err(Error::BadCommand);
        }
        self.insert(Entry { address, retained, vcd: None, state: State::Declared })
    }
    pub fn register_bcm(&mut self, resource: Resource<'_>, encoding: BcmEncoding) -> Result<()> {
        let aux = resource.bcm_aux()?;
        let retained = match encoding {
            BcmEncoding::Scalar => aux.scalar_boot_vote()?,
            BcmEncoding::EnableMask(mask) => aux.enable_vote(mask)?,
        };
        if resource.address & 3 != 0 {
            return Err(Error::BadCommand);
        }
        self.insert(Entry {
            address: resource.address,
            retained,
            vcd: Some(aux.vcd),
            state: State::Declared,
        })
    }
    pub fn validate(&self, commands: &[Command]) -> Result<()> {
        if commands.is_empty() || commands.len() > 16 {
            return Err(Error::BadCommand);
        }
        let mut previous = None;
        let mut bcm = None;
        for (index, command) in commands.iter().enumerate() {
            if commands[..index]
                .iter()
                .any(|old| old.address == command.address)
            {
                return Err(Error::BadCommand);
            }
            let entry = self
                .entries()
                .iter()
                .find(|entry| entry.address == command.address)
                .ok_or(Error::BadCommand)?;
            if entry.state == State::Uncertain {
                return Err(Error::Poisoned);
            }
            if bcm.is_some_and(|b| b != entry.vcd.is_some()) {
                return Err(Error::BadCommand);
            }
            bcm = Some(entry.vcd.is_some());
            match entry.vcd {
                None => {
                    if command.data != entry.retained {
                        return Err(Error::BadCommand);
                    }
                }
                Some(vcd) => {
                    if command.data & !COMMIT != entry.retained
                        || previous.is_some_and(|old| old > vcd)
                    {
                        return Err(Error::BadCommand);
                    }
                    let next = commands.get(index + 1).map(|next| {
                        self.entries()
                            .iter()
                            .find(|entry| entry.address == next.address)
                            .and_then(|entry| entry.vcd)
                    });
                    let last = next != Some(Some(vcd));
                    if (command.data & COMMIT != 0) != last {
                        return Err(Error::BadCommand);
                    }
                    previous = Some(vcd);
                }
            }
        }
        Ok(())
    }
    pub(crate) fn begin(&mut self, commands: &[Command]) -> Result<()> {
        self.validate(commands)?;
        self.mark(commands, State::Pending);
        Ok(())
    }
    pub(crate) fn acknowledged(&mut self, commands: &[Command]) {
        self.mark(commands, State::Held);
    }
    pub(crate) fn uncertain(&mut self, commands: &[Command]) {
        self.mark(commands, State::Uncertain);
    }
    fn mark(&mut self, commands: &[Command], state: State) {
        for command in commands {
            self.entries[..self.count]
                .iter_mut()
                .find(|entry| entry.address == command.address)
                .expect("validated ledger command")
                .state = state;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd_db::BCM;
    #[test]
    fn shared_exact_floors_cannot_change_or_lower() {
        let mut l = Ledger::new();
        let c = Command {
            address: 0x30000,
            data: 7,
        };
        l.register_fixed(c).unwrap();
        l.register_fixed(c).unwrap();
        assert_eq!(l.entries().len(), 1);
        assert_eq!(
            l.register_fixed(Command { data: 6, ..c }),
            Err(Error::BadCommand)
        );
        assert_eq!(
            l.validate(&[Command { data: 6, ..c }]),
            Err(Error::BadCommand)
        );
        assert_eq!(
            l.validate(&[Command {
                address: 0x30004,
                ..c
            }]),
            Err(Error::BadCommand)
        );
        l.begin(&[c]).unwrap();
        assert_eq!(l.entries()[0].state, State::Pending);
        l.uncertain(&[c]);
        assert_eq!(l.validate(&[c]), Err(Error::Poisoned));
        assert_eq!(l.entries()[0].retained, 7);
    }
    #[test]
    fn typed_bcm_words_and_vcd_commits_are_enforced() {
        let mut l = Ledger::new();
        let scalar = [0, 0x80, 0, 0, 4, 0, 5, 0];
        let mask = [0x40, 0x42, 0xf, 0, 0, 0, 11, 0];
        l.register_bcm(
            Resource {
                address: 0x500a8,
                kind: BCM,
                auxiliary: &scalar,
            },
            BcmEncoding::Scalar,
        )
        .unwrap();
        l.register_bcm(
            Resource {
                address: 0x5000c,
                kind: BCM,
                auxiliary: &mask,
            },
            BcmEncoding::EnableMask(8),
        )
        .unwrap();
        let cmds = [
            Command {
                address: 0x500a8,
                data: 0x6fffffff,
            },
            Command {
                address: 0x5000c,
                data: 0x60000008,
            },
        ];
        l.validate(&cmds).unwrap();
        for data in [0x60004001, 0x2fffffff, 0x7fffffff] {
            assert_eq!(
                l.validate(&[Command { data, ..cmds[0] }]),
                Err(Error::BadCommand)
            );
        }
        assert_eq!(l.validate(&[cmds[1], cmds[0]]), Err(Error::BadCommand));
        l.begin(&cmds).unwrap();
        l.acknowledged(&cmds);
        assert!(l.entries().iter().all(|entry| entry.state == State::Held));
    }
}

#[cfg(test)]
mod optional_profile_tests {
    use super::*;
    #[test]
    fn optional_failure_keeps_existing_floor_and_discards_partial_additions() {
        let mut ledger = Ledger::new();
        let shared = Command {
            address: 0x30010,
            data: 7,
        };
        ledger.register_fixed(shared).unwrap();
        assert_eq!(
            ledger.register_profile(|candidate| {
                candidate.register_fixed(Command {
                    address: 0x30020,
                    data: 4,
                })?;
                candidate.register_fixed(Command {
                    address: shared.address,
                    data: 6,
                })
            }),
            Err(Error::BadCommand)
        );
        assert_eq!(ledger.entries().len(), 1);
        ledger.validate(&[shared]).unwrap();
        assert_eq!(
            ledger.validate(&[Command {
                address: 0x30020,
                data: 4
            }]),
            Err(Error::BadCommand)
        );
    }
    #[test]
    fn optional_success_unions_exact_shared_votes_before_freeze() {
        let mut ledger = Ledger::new();
        let shared = Command {
            address: 0x30010,
            data: 7,
        };
        ledger.register_fixed(shared).unwrap();
        ledger
            .register_profile(|candidate| {
                candidate.register_fixed(shared)?;
                candidate.register_fixed(Command {
                    address: 0x30020,
                    data: 4,
                })
            })
            .unwrap();
        assert_eq!(ledger.entries().len(), 2);
        ledger
            .validate(&[
                shared,
                Command {
                    address: 0x30020,
                    data: 4,
                },
            ])
            .unwrap();
        ledger.begin(&[shared]).unwrap();
        assert_eq!(ledger.register_profile(|_| Ok(())), Err(Error::Busy));
    }
}
