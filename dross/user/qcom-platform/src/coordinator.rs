// SPDX-License-Identifier: GPL-2.0-only
//! Pure single-owner APSS coordinator. Kernel wrappers retain its real owner and issue scoped lease objects.
//! Neither a wire request nor an enum can supply the hardware receipt required by a trusted transaction.
use crate::{
    Error, Registers, Result,
    ledger::Ledger,
    rpmh::{Layout, Rsc},
};
use core::mem::ManuallyDrop;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Profile {
    Ufs = 0,
    Adreno = 1,
    Wcn3990 = 2,
    Touch = 3,
    Adsp = 4,
    Usb = 5,
    /// Bluetooth UART engine 6 controller votes (phone/plans/bluetooth.md).
    /// 6, after Usb = 5.
    Bluetooth = 6,
    /// IPA v3.5.1: the IP0 core clock and the nine BCMs its three interconnect paths touch (ipa.rs).
    /// 7, after Bluetooth = 6.
    Ipa = 7,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Prepared,
    Applying,
    Held,
    ClientLost,
    Uncertain,
}
/// Created only after a trusted, exclusive hardware transaction succeeds. The actual receipt remains owned.
pub struct Held<T> {
    profile: Profile,
    epoch: u64,
    receipt: T,
}
impl<T> Held<T> {
    pub fn profile(&self) -> Profile {
        self.profile
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn receipt(&self) -> &T {
        &self.receipt
    }
}
pub struct Coordinator<R: Registers> {
    io: ManuallyDrop<R>,
    rsc: Rsc,
    epoch: u64,
    states: [State; 8],
    poisoned: bool,
    attempted: bool,
    /// A failed profile poisons only itself unless the RSC itself failed (`isolate_failures`).
    isolate: bool,
}
impl<R: Registers> Coordinator<R> {
    /// Claim and freeze every source-qualified floor before the first hardware mutation.
    pub fn new(io: R, layout: Layout, ledger: Ledger, epoch: u64) -> Result<Self> {
        if epoch == 0 {
            return Err(Error::BadCommand);
        }
        let mut rsc = Rsc::claim(&io, layout)?;
        rsc.install_ledger(ledger)?;
        Ok(Self {
            io: ManuallyDrop::new(io),
            rsc,
            epoch,
            states: [State::Prepared; 8],
            poisoned: false,
            attempted: false,
            isolate: false,
        })
    }
    /// From now on a profile whose acquisition or retained operation fails is left Uncertain, never acquired or used
    /// again, while the others go on. The RSC failing (a command set that never completed) still poisons everything,
    /// since every profile sends through it. Normal images ask for this; a probe keeps the boot-wide rule.
    pub fn isolate_failures(&mut self) {
        self.isolate = true;
    }
    /// The failure of `profile`: it is Uncertain for good, and so is everything unless failures are isolated.
    fn failed(&mut self, profile: Profile) {
        self.states[profile as usize] = State::Uncertain;
        if !self.isolate || self.rsc.poisoned() {
            self.poisoned = true;
        }
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn state(&self, profile: Profile) -> State {
        self.states[profile as usize]
    }
    pub fn poisoned(&self) -> bool {
        self.poisoned || self.rsc.poisoned()
    }
    pub fn ledger(&self) -> &Ledger {
        self.rsc
            .ledger()
            .expect("coordinator has frozen floor policy")
    }
    pub fn completed(&self) -> u64 {
        self.rsc.completed()
    }
    pub fn observe<T>(&self, read: impl FnOnce(&R) -> Result<T>) -> Result<T> {
        read(&self.io)
    }
    /// # Safety
    /// Called only by the trusted kernel profile owner with exclusive real hardware scopes. The closure must
    /// perform the complete source-qualified power/clock acknowledgements and device handoff, returning its
    /// actual owned receipt. It must not construct success from a client flag or suppress a hardware failure.
    pub unsafe fn acquire<T>(
        &mut self,
        profile: Profile,
        apply: impl FnOnce(&mut R, &mut Rsc) -> Result<T>,
    ) -> Result<Held<T>> {
        if self.poisoned() {
            return Err(Error::Poisoned);
        }
        if self.state(profile) != State::Prepared {
            return Err(Error::Busy);
        }
        self.states[profile as usize] = State::Applying;
        self.attempted = true;
        match apply(&mut self.io, &mut self.rsc) {
            Ok(receipt) if !self.rsc.poisoned() => {
                self.states[profile as usize] = State::Held;
                Ok(Held {
                    profile,
                    epoch: self.epoch,
                    receipt,
                })
            }
            Ok(_) => {
                self.failed(profile);
                Err(Error::Poisoned)
            }
            Err(error) => {
                self.failed(profile);
                Err(error)
            }
        }
    }
    /// # Safety
    /// The caller has resolved a live process/epoch-bound kernel lease for this profile. Only a fixed,
    /// source-qualified retained-power operation may run; no raw user-supplied MMIO/data is accepted.
    pub unsafe fn retained_operation<T>(
        &mut self,
        profile: Profile,
        apply: impl FnOnce(&mut R, &mut Rsc) -> Result<T>,
    ) -> Result<T> {
        if self.poisoned() {
            return Err(Error::Poisoned);
        }
        if self.state(profile) != State::Held {
            return Err(Error::Busy);
        }
        match apply(&mut self.io, &mut self.rsc) {
            Ok(v) => Ok(v),
            Err(e) => {
                self.failed(profile);
                Err(e)
            }
        }
    }
    pub fn client_lost(&mut self, profile: Profile) {
        if self.state(profile) == State::Held {
            self.states[profile as usize] = State::ClientLost;
        }
    }
}
impl<R: Registers> Drop for Coordinator<R> {
    fn drop(&mut self) {
        // A live/uncertain hardware owner never invokes a register-owner destructor. Kernel integration keeps
        // this singleton until reset; an early, purely read-only construction can release its mappings.
        if !self.attempted {
            unsafe { ManuallyDrop::drop(&mut self.io) }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Block, rpmh::Command};
    use core::cell::Cell;
    use std::{collections::BTreeMap, vec::Vec};
    struct Bus {
        r: BTreeMap<u32, u32>,
        trace: Vec<u32>,
        time: Cell<u64>,
    }
    impl Bus {
        fn new() -> Self {
            Self {
                r: [(0, 0x10100), (12, 0x80008104), (0xd18, 1), (0xd18 + 672, 1)].into(),
                trace: Vec::new(),
                time: Cell::new(0),
            }
        }
    }
    impl Registers for Bus {
        fn read(&self, b: Block, o: u32) -> Result<u32> {
            assert_eq!(b, Block::Rsc);
            Ok(*self.r.get(&o).unwrap_or(&0))
        }
        fn write(&mut self, b: Block, o: u32, v: u32) -> Result<()> {
            assert_eq!(b, Block::Rsc);
            self.trace.push(o);
            self.r.insert(o, v);
            if o == 0xd08 {
                self.r.insert(0xd04, 0);
            }
            if o == 0xd14 && v & (1 << 24) != 0 {
                self.r.insert(0xd04, 1);
                self.r.insert(0xd3c, (1 << 8) | (1 << 16));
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
    fn owner() -> Coordinator<Bus> {
        let mut l = Ledger::new();
        l.register_fixed(Command {
            address: 0x30000,
            data: 7,
        })
        .unwrap();
        Coordinator::new(
            Bus::new(),
            Layout {
                driver: 2,
                tcs_offset: 0xd00,
                active_first: 0,
                active_count: 2,
                total_count: 8,
            },
            l,
            1,
        )
        .unwrap()
    }
    #[test]
    fn two_profiles_share_one_serial_rsc_and_retained_floor() {
        let mut o = owner();
        let c = Command {
            address: 0x30000,
            data: 7,
        };
        let a = unsafe {
            o.acquire(Profile::Ufs, |io, rsc| {
                rsc.send(io, &[c])?;
                Ok("UFS real test acknowledgement")
            })
        }
        .unwrap();
        let b = unsafe {
            o.acquire(Profile::Adreno, |io, rsc| {
                rsc.send(io, &[c])?;
                Ok("GPU real test acknowledgement")
            })
        }
        .unwrap();
        assert_eq!(a.profile(), Profile::Ufs);
        assert_eq!(b.profile(), Profile::Adreno);
        assert_eq!(o.completed(), 2);
        assert_eq!(o.ledger().entries()[0].state, crate::ledger::State::Held);
        o.client_lost(Profile::Ufs);
        assert_eq!(o.state(Profile::Ufs), State::ClientLost);
        assert_eq!(o.state(Profile::Adreno), State::Held);
    }
    #[test]
    fn partial_failure_poisoning_blocks_other_clients_and_retries() {
        let mut o = owner();
        let c = Command {
            address: 0x30000,
            data: 7,
        };
        assert!(matches!(
            unsafe {
                o.acquire::<()>(Profile::Ufs, |io, rsc| {
                    rsc.send(io, &[c])?;
                    Err(Error::HandoffChanged)
                })
            },
            Err(Error::HandoffChanged)
        ));
        let writes = o.observe(|io| Ok(io.trace.len())).unwrap();
        assert!(matches!(
            unsafe { o.acquire(Profile::Adreno, |_, _| Ok(())) },
            Err(Error::Poisoned)
        ));
        assert!(matches!(
            unsafe { o.acquire(Profile::Ufs, |_, _| Ok(())) },
            Err(Error::Poisoned)
        ));
        assert_eq!(o.observe(|io| Ok(io.trace.len())).unwrap(), writes);
    }
    #[test]
    fn isolated_failure_poisons_only_its_profile() {
        let mut o = owner();
        o.isolate_failures();
        let c = Command {
            address: 0x30000,
            data: 7,
        };
        assert!(matches!(
            unsafe {
                o.acquire::<()>(Profile::Ufs, |io, rsc| {
                    rsc.send(io, &[c])?;
                    Err(Error::HandoffChanged)
                })
            },
            Err(Error::HandoffChanged)
        ));
        assert!(!o.poisoned());
        assert_eq!(o.state(Profile::Ufs), State::Uncertain);
        // The failed profile is never acquired again; another is.
        assert!(matches!(unsafe { o.acquire(Profile::Ufs, |_, _| Ok(())) }, Err(Error::Busy)));
        unsafe { o.acquire(Profile::Adreno, |_, _| Ok(())) }.unwrap();
        // A failed retained operation is its profile's alone too.
        assert!(unsafe { o.retained_operation::<()>(Profile::Adreno, |_, _| Err(Error::Mapping)) }.is_err());
        assert!(!o.poisoned());
        assert_eq!(o.state(Profile::Adreno), State::Uncertain);
    }
}
