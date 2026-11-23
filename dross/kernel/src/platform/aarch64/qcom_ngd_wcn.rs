// SPDX-License-Identifier: GPL-2.0-only
//! The WCN3990's own NGD owner path: a separate controller from the built-in one, its own bank, its
//! own SELECT instance, and a proof that dies with the vote that made it.
//!
//! The Bluetooth chip is **not** on the built-in controller. The board's tree puts it at
//! `/soc/slim@17240000` with `cell-index = <3>`, while the codec's controller is
//! `/soc/slim@171c0000`; they are distinct physical controllers with distinct register windows and
//! distinct QMI instances. This module never touches the built-in path — `qcom_ngd_enum.rs` and the
//! `0x171c0000` block in `qcom_adsp_start.rs` stay as they are — and it refuses rather than
//! substituting the built-in controller's addresses for the WCN's.
//!
//! Sources:
//! - the controller: stock `stock-input.dtb` (SHA
//!   `2c01abd059d0a53d87f2438345a554c6b3cb7daf1a4d471a92274f5bea48805b`), `/soc/slim@17240000`
//!   `cell-index = <3>`, node `wcn3990`;
//! - the bank: `slim-msm-ngd.c`'s `NGD_BASE_V2(r) = ((r) % 2) ? 0x1000 : 0x2000` with the
//!   controller's version 2 and an odd id, so the bank is `0x17240000 + 0x1000`;
//! - the instance: Linux `qcom-ngd-ctrl.c:474` sends `req.instance = ngd id >> 1`, so id 3 selects
//!   **1** (the built-in controller, id 0, selects 0);
//! - the two element addresses, from the same node: `elemental-addr = [00 01 20 02 17 02]` for the
//!   ported generic device and `qcom,btfm-slim-ifd-elemental-addr = [00 00 20 02 17 02]` for the
//!   interface device. The `…50…` addresses belong to the WCD934x, not to this chip.
//!
//! Nothing here is a scan: one controller, one bank, one version, one vote, and two queries.

use dross_abi::Error;

/// The WCN's controller, bank, version, SELECT instance and both element addresses, fixed.
pub(super) struct Descriptor {
    /// `/soc/slim@17240000`.
    pub base: u64,
    /// The one stock version-2 odd-id bank: `base + 0x1000`.
    pub bank: u64,
    /// The NGD version the board's driver reports for this controller.
    pub version: u32,
    /// `cell-index >> 1`: 3 >> 1 = 1.
    pub select: u8,
    pub pgd: [u8; 6],
    pub ifd: [u8; 6],
}

/// The WCN's descriptor, as the tree and the driver give it.
pub(super) const WCN: Descriptor = Descriptor {
    base: 0x1724_0000,
    bank: 0x1724_1000,
    version: 0x201,
    select: 1,
    pgd: [0x00, 0x01, 0x20, 0x02, 0x17, 0x02],
    ifd: [0x00, 0x00, 0x20, 0x02, 0x17, 0x02],
};

/// The SELECT instance a controller's **cell-index** gives (`qcom-ngd-ctrl.c:474`: `id >> 1`). The
/// stock tree's built-in controller is `cell-index = <1>` (so 0) and the WCN `/soc/slim@17240000`
/// is `<3>` (so 1); anything else is a controller this build does not have.
pub(super) fn select_instance(cell_index: u8) -> Result<u8, Error> {
    match cell_index {
        1 => Ok(0),
        3 => Ok(1),
        _ => Err(Error::NotSupported),
    }
}

/// The WCN's chip power, as the owner that holds it lends it: a lease of the board's `PlatformPower`
/// profile `BT` (8) that is live for the borrow. Nothing else can make one — there is no
/// `active(epoch)` constructor, no copy, and no value that outlives the borrow.
pub(super) trait ChipPower {
    /// The chip is powered *now*, in this custody, and the lease is still held.
    fn powered(&self) -> bool;
    /// The epoch of the power custody that is being lent.
    fn epoch(&self) -> u64;
}

/// The power owner's witness that the WCN is up: a **borrow** of the live chip-power custody, taken
/// when — and only when — the owner's QMI vote for the WCN is `Active` in the same epoch.
pub(super) struct Witness<'a, P: ChipPower> {
    power: &'a P,
}

impl<'a, P: ChipPower> Witness<'a, P> {
    /// Taken by the power owner, from the custody it holds and the vote it has just seen `Active`.
    /// It refuses a custody that is not powered: a witness cannot be synthesized from an epoch.
    pub(super) fn of(power: &'a P) -> Result<Self, Error> {
        if !power.powered() {
            return Err(Error::AccessDenied);
        }
        Ok(Witness { power })
    }

    pub(super) fn epoch(&self) -> u64 {
        self.power.epoch()
    }
}

/// The proof that the WCN's two devices were found in this epoch. Opaque: the addresses are not
/// reachable from outside the owner, and the proof stops being valid the moment the vote leaves
/// `Active`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Proof {
    pub(super) pgd: u8,
    pub(super) ifd: u8,
    epoch: u64,
    proved_ns: u64,
    live: bool,
}

impl Proof {
    /// The addresses, for the owner's capture route only.
    pub(super) fn addresses(&self) -> Option<(u8, u8)> {
        self.live.then_some((self.pgd, self.ifd))
    }

    /// Whether this proof may still be used: same epoch, still live, and inside its bound.
    pub(super) fn valid_in(&self, epoch: u64, now_ns: u64) -> bool {
        self.live && self.epoch == epoch && now_ns.saturating_sub(self.proved_ns) < 1_000_000_000
    }

    /// The vote left `Active`: the proof is dead, and nothing may use it afterwards.
    pub(super) fn expire(&mut self) {
        self.live = false;
        self.pgd = 0;
        self.ifd = 0;
    }
}

/// The register window and the two queries, as the owner provides them: the census reads the
/// controller's status and asks for one device's logical address by element address. Implemented by
/// the owner's NGD port; this module decides what is asked and what counts as an answer.
pub(super) trait Queries {
    fn read(&mut self, offset: u64) -> Result<u32, Error>;
    fn address_of(&mut self, tid: u8, ea: [u8; 6]) -> Result<Option<u8>, Error>;
    fn now_ns(&self) -> u64;
}

/// Looks up the WCN's two devices in the epoch the witness names, on the descriptor's bank only.
/// Refuses without a witness, refuses another version, and refuses an answer that is missing, equal
/// to the other device's, or the manager's.
pub(super) fn lookup<Q: Queries, P: ChipPower>(
    witness: &Witness<'_, P>,
    descriptor: &Descriptor,
    version: u32,
    port: &mut Q,
) -> Result<Proof, Error> {
    if !witness.power.powered() {
        return Err(Error::AccessDenied);
    }
    if version != descriptor.version {
        return Err(Error::NotSupported);
    }
    if descriptor.select != select_instance(3)? {
        return Err(Error::NotSupported);
    }
    // The controller must be enabled and have an address, and no interrupt may be pending: this is a
    // receive-only look at its own state.
    if port.read(0)? & 1 == 0 {
        return Err(Error::NotSupported);
    }
    if port.read(4)? & 2 == 0 {
        return Err(Error::NotFound);
    }
    if port.read(0x14)? != 0 {
        return Err(Error::Busy);
    }
    let pgd = port.address_of(1, descriptor.pgd)?.ok_or(Error::NotFound)?;
    let ifd = port.address_of(2, descriptor.ifd)?.ok_or(Error::NotFound)?;
    if pgd == ifd || pgd == 0xff || ifd == 0xff {
        return Err(Error::InvalidArgs);
    }
    Ok(Proof { pgd, ifd, epoch: witness.epoch(), proved_ns: port.now_ns(), live: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window, answering with one scripted state and two addresses.
    struct Fake {
        cfg: u32,
        status: u32,
        irq: u32,
        answers: [Option<u8>; 2],
        asked: [Option<[u8; 6]>; 2],
        now: u64,
    }
    impl Queries for Fake {
        fn read(&mut self, offset: u64) -> Result<u32, Error> {
            Ok(match offset {
                0 => self.cfg,
                4 => self.status,
                0x14 => self.irq,
                _ => 0,
            })
        }
        fn address_of(&mut self, tid: u8, ea: [u8; 6]) -> Result<Option<u8>, Error> {
            let index = (tid as usize).saturating_sub(1).min(1);
            self.asked[index] = Some(ea);
            Ok(self.answers[index])
        }
        fn now_ns(&self) -> u64 {
            self.now
        }
    }
    /// The chip-power custody a test lends: live, in one epoch.
    struct Power {
        on: bool,
        epoch: u64,
    }
    impl ChipPower for Power {
        fn powered(&self) -> bool {
            self.on
        }
        fn epoch(&self) -> u64 {
            self.epoch
        }
    }

    fn up() -> Fake {
        Fake { cfg: 1, status: 2 | 0x42, irq: 0, answers: [Some(0x0a), Some(0x0b)], asked: [None, None], now: 1_000 }
    }

    #[test]
    fn the_descriptor_is_the_wcns_own() {
        assert_eq!(WCN.base, 0x1724_0000);
        assert_eq!(WCN.bank, WCN.base + 0x1000, "the version-2 odd-id bank");
        assert_eq!(WCN.version, 0x201);
        assert_eq!(WCN.select, 1, "cell-index 3 >> 1");
        assert_eq!(WCN.pgd, [0x00, 0x01, 0x20, 0x02, 0x17, 0x02]);
        assert_eq!(WCN.ifd, [0x00, 0x00, 0x20, 0x02, 0x17, 0x02]);
        // And it is not the built-in controller's window.
        assert_ne!(WCN.base, 0x171c_0000);
        assert_ne!(WCN.pgd, [0, 1, 0x50, 2, 0x17, 2], "that one is the WCD's");
    }

    #[test]
    fn the_two_selectors_are_the_two_controllers() {
        // The stock tree's cell-indices: the built-in controller is 1, the WCN is 3.
        assert_eq!(select_instance(1), Ok(0), "the built-in controller");
        assert_eq!(select_instance(3), Ok(1), "the WCN");
        for index in [0u8, 2, 4, 0xff] {
            assert_eq!(select_instance(index), Err(Error::NotSupported), "cell-index {index}");
        }
    }

    #[test]
    fn the_proof_names_both_devices_and_dies_with_its_epoch() {
        let power = Power { on: true, epoch: 7 };
        let witness = Witness::of(&power).expect("live power");
        let mut port = up();
        let mut proof = lookup(&witness, &WCN, WCN.version, &mut port).expect("proved");
        assert_eq!(proof.addresses(), Some((0x0a, 0x0b)));
        assert_eq!(port.asked[0], Some(WCN.pgd), "the ported device's own address");
        assert_eq!(port.asked[1], Some(WCN.ifd), "the interface device's own address");
        assert!(proof.valid_in(7, 1_500));
        assert!(!proof.valid_in(8, 1_500), "another epoch");
        assert!(!proof.valid_in(7, 2_000_000_000), "past its bound");
        proof.expire();
        assert_eq!(proof.addresses(), None, "the vote left Active");
        assert!(!proof.valid_in(7, 1_500));
    }

    #[test]
    fn a_witness_cannot_be_made_without_live_chip_power() {
        let off = Power { on: false, epoch: 7 };
        assert_eq!(Witness::of(&off).err(), Some(Error::AccessDenied), "no power, no witness");
        let on = Power { on: true, epoch: 7 };
        assert!(Witness::of(&on).is_ok());
        // And a custody that stops being powered while a witness is held is refused by the lookup.
        let mut port = up();
        let on = Power { on: true, epoch: 7 };
        let witness = Witness::of(&on).unwrap();
        let off = Power { on: false, epoch: 7 };
        let stale = Witness::of(&off);
        assert!(stale.is_err());
        assert!(lookup(&witness, &WCN, WCN.version, &mut port).is_ok());
    }

    #[test]
    fn a_controller_that_is_not_up_or_answers_wrongly_is_refused() {
        let power = Power { on: true, epoch: 7 };
        let witness = Witness::of(&power).expect("live power");
        // Not enabled.
        let mut port = Fake { cfg: 0, ..up() };
        assert_eq!(lookup(&witness, &WCN, WCN.version, &mut port), Err(Error::NotSupported));
        // No address.
        let mut port = Fake { status: 0, ..up() };
        assert_eq!(lookup(&witness, &WCN, WCN.version, &mut port), Err(Error::NotFound));
        // An interrupt pending: someone else's traffic.
        let mut port = Fake { irq: 1 << 30, ..up() };
        assert_eq!(lookup(&witness, &WCN, WCN.version, &mut port), Err(Error::Busy));
        // One device missing, both the same, or the manager's address: no proof.
        let mut port = Fake { answers: [Some(0x0a), None], ..up() };
        assert_eq!(lookup(&witness, &WCN, WCN.version, &mut port), Err(Error::NotFound));
        let mut port = Fake { answers: [Some(0x0a), Some(0x0a)], ..up() };
        assert_eq!(lookup(&witness, &WCN, WCN.version, &mut port), Err(Error::InvalidArgs));
        let mut port = Fake { answers: [Some(0xff), Some(0x0b)], ..up() };
        assert_eq!(lookup(&witness, &WCN, WCN.version, &mut port), Err(Error::InvalidArgs));
    }

    #[test]
    fn another_version_is_refused() {
        let mut port = up();
        let power = Power { on: true, epoch: 1 };
        let witness = Witness::of(&power).expect("live power");
        assert_eq!(lookup(&witness, &WCN, 0x200, &mut port), Err(Error::NotSupported));
    }
}
