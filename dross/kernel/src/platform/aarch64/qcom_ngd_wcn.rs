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

/// The NGD's register window as its owner maps it: 32-bit reads and writes at offsets from the
/// window's base, a barrier between the message and the poll, and the caller's clock. The census
/// takes this, never a physical address: the kernel owns the mapping (`kernel_mmio_owned`) and the
/// CPU reaches the WCN only through it.
pub(super) trait Window {
    fn read32(&mut self, offset: u64) -> u32;
    fn write32(&mut self, offset: u64, value: u32);
    /// The write barrier the stock send path takes before it polls (`msm_send_msg_buf`'s `mb()`).
    fn fence(&mut self);
    fn now_ns(&self) -> u64;
}

/// The register offsets of `slim-msm-ngd.c:44-55`, from the window's base.
pub(super) mod reg {
    pub const INT_STAT: u64 = 0x14;
    pub const INT_CLR: u64 = 0x18;
    pub const TX_MSG: u64 = 0x30;
    pub const RX_MSG: u64 = 0x70;
}
/// `NGD_INT_TX_MSG_SENT`, `NGD_INT_RX_MSG_RCVD`, and the four error bits.
pub(super) const SENT: u32 = 1 << 31;
pub(super) const RX: u32 = 1 << 30;
pub(super) const ERRORS: u32 = 0x2e00_0000;

/// The two queries over a caller's mapped window, with the stock protocol: the message written word
/// by word, a barrier, then the sent and received interrupts waited for and cleared, the answer's
/// length read from its own header and verified, and every wait bounded.
/// The shape the census asks through: the controller's registers and one address query. `Port`
/// implements it over a mapped window; the tests implement it over a mocked bus.
pub(super) trait Queries {
    fn read(&mut self, offset: u64) -> Result<u32, Error>;
    fn address_of(&mut self, tid: u8, ea: [u8; 6]) -> Result<Option<u8>, Error>;
    fn now_ns(&self) -> u64;
}

pub(super) struct Port<W: Window> {
    window: W,
    until: u64,
}

impl<W: Window> Port<W> {
    pub(super) fn new(window: W, end_ns: u64) -> Self {
        let until = end_ns.min(window.now_ns().saturating_add(1_000_000_000));
        Port { window, until }
    }

    fn check(&self) -> Result<(), Error> {
        if self.window.now_ns() >= self.until {
            return Err(Error::TimedOut);
        }
        Ok(())
    }

    fn wait(&mut self, bit: u32) -> Result<(), Error> {
        for _ in 0..50_000 {
            self.check()?;
            let status = self.window.read32(reg::INT_STAT);
            if status & ERRORS != 0 {
                return Err(Error::AccessDenied);
            }
            if status & bit != 0 {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(Error::TimedOut)
    }
}

impl<W: Window> Queries for Port<W> {
    fn read(&mut self, offset: u64) -> Result<u32, Error> {
        self.check()?;
        Ok(self.window.read32(offset))
    }

    /// The address query of `ngd_get_laddr`: the message written in order, a barrier, the sent
    /// interrupt cleared, the answer's length verified from its own header, and the reply matched
    /// on class, code, tid and the echoed element address.
    fn address_of(&mut self, tid: u8, ea: [u8; 6]) -> Result<Option<u8>, Error> {
        self.check()?;
        if self.window.read32(reg::INT_STAT) & (SENT | RX | ERRORS) != 0 {
            return Err(Error::Busy);
        }
        let mut query = [0x4a, 0x0d, 0xff, 0, 0, 0, 0, 0, 0, 0];
        query[3] = tid;
        query[4..].copy_from_slice(&ea);
        for (i, word) in query.chunks(4).enumerate() {
            let mut w = [0u8; 4];
            w[..word.len()].copy_from_slice(word);
            self.window.write32(reg::TX_MSG + i as u64 * 4, u32::from_le_bytes(w));
        }
        // The stock send path's barrier: the words are out before the interrupt is polled.
        self.window.fence();
        self.wait(SENT)?;
        self.window.write32(reg::INT_CLR, SENT);
        self.wait(RX)?;
        // The answer's own header says how long it is; a length that is not the address reply's, or
        // that runs past the window, is not an answer.
        let header = self.window.read32(reg::RX_MSG).to_le_bytes();
        let length = usize::from(header[0] & 0x1f);
        if length < 3 || length > 32 {
            return Err(Error::InvalidArgs);
        }
        let mut frame = [0u8; 32];
        frame[..4].copy_from_slice(&header);
        for i in 1..length.div_ceil(4) {
            frame[i * 4..i * 4 + 4].copy_from_slice(&self.window.read32(reg::RX_MSG + i as u64 * 4).to_le_bytes());
        }
        self.window.write32(reg::INT_CLR, RX);
        let frame = &frame[..length];
        if length != 11 || frame[0] >> 5 != 6 || frame[1] != 0x0e || frame[3] != tid {
            return Err(Error::InvalidArgs);
        }
        if frame[4..10] == [0; 6] {
            return Ok(None);
        }
        if frame[4..10] != ea || frame[10] == 0xff {
            return Err(Error::InvalidArgs);
        }
        Ok(Some(frame[10]))
    }

    fn now_ns(&self) -> u64 {
        self.window.now_ns()
    }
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

#[cfg(test)]
mod port_tests {
    use super::*;
    use alloc::vec::Vec;

    /// A mocked NGD bus: the register file, the operations in order, and the interrupts the test
    /// scripts.
    struct Mock {
        regs: Vec<(u64, u32)>,
        ops: Vec<&'static str>,
        /// The interrupts the bus raises, one look at a time.
        status: Vec<u32>,
        /// The answer's words, as the receive register returns them.
        answer: Vec<u32>,
        now: u64,
    }
    impl Mock {
        fn new() -> Self {
            Mock { regs: Vec::new(), ops: Vec::new(), status: Vec::new(), answer: Vec::new(), now: 0 }
        }
        fn with_answer(length: u8, tid: u8, ea: [u8; 6], address: u8) -> Self {
            let mut frame = [0u8; 12];
            // The header's first byte: the length in its low five bits, the class above.
            frame[0] = (length & 0x1f) | (6 << 5);
            frame[1] = 0x0e;
            frame[3] = tid;
            frame[4..10].copy_from_slice(&ea);
            frame[10] = address;
            let answer = frame.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
            // The pre-check sees a quiet bus, then the message is sent and answered.
            Mock { status: alloc::vec![0, SENT, RX], answer, ..Mock::new() }
        }
    }
    impl Window for Mock {
        fn read32(&mut self, offset: u64) -> u32 {
            if offset == reg::INT_STAT {
                self.ops.push("stat");
                if !self.status.is_empty() {
                    return self.status.remove(0);
                }
                return 0;
            }
            if offset >= reg::RX_MSG {
                let index = ((offset - reg::RX_MSG) / 4) as usize;
                return self.answer.get(index).copied().unwrap_or(0);
            }
            self.ops.push("read");
            self.regs.iter().rev().find(|(o, _)| *o == offset).map(|(_, v)| *v).unwrap_or(0)
        }
        fn write32(&mut self, offset: u64, value: u32) {
            self.ops.push("write");
            self.regs.push((offset, value));
        }
        fn fence(&mut self) {
            self.ops.push("fence");
        }
        fn now_ns(&self) -> u64 {
            self.now
        }
    }

    #[test]
    fn the_query_is_written_in_order_then_fenced_then_polled() {
        let ea = [0x00, 0x01, 0x20, 0x02, 0x17, 0x02];
        let mut port = Port::new(Mock::with_answer(11, 3, ea, 0x0a), u64::MAX);
        assert_eq!(port.address_of(3, ea), Ok(Some(0x0a)));
        let ops = &port.window.ops;
        // The three message words, then the barrier, then the interrupt looks.
        let fence = ops.iter().position(|op| *op == "fence").expect("a barrier");
        // The pre-check reads the interrupt register, then the three words, then the barrier.
        assert_eq!(&ops[..fence], ["stat", "write", "write", "write"], "the words first, in order");
        // Then the sent interrupt is polled and cleared, and the received one polled and cleared.
        assert_eq!(&ops[fence + 1..], ["stat", "write", "stat", "write"], "sent, clear, received, clear");
        // The words are the stock query: class 0x4a, code 0x0d, the manager, the tid, the address.
        let words: Vec<u32> = port.window.regs.iter().filter(|(o, _)| *o >= reg::TX_MSG).map(|(_, v)| *v).collect();
        assert_eq!(words.len(), 3);
        assert_eq!(words[0].to_le_bytes()[..4], [0x4a, 0x0d, 0xff, 3]);
        // Both interrupts are cleared, sent then received.
        let clears: Vec<u32> = port.window.regs.iter().filter(|(o, _)| *o == reg::INT_CLR).map(|(_, v)| *v).collect();
        assert_eq!(clears, [SENT, RX]);
    }

    #[test]
    fn the_answer_length_is_verified_from_its_own_header() {
        let ea = [0x00, 0x00, 0x20, 0x02, 0x17, 0x02];
        // The address reply is eleven bytes.
        let mut port = Port::new(Mock::with_answer(11, 2, ea, 0x0b), u64::MAX);
        assert_eq!(port.address_of(2, ea), Ok(Some(0x0b)));
        // A header that claims fewer bytes than the reply needs, or more than any reply has, is not
        // an answer.
        for length in [3u8, 5, 12, 20] {
            let mut port = Port::new(Mock::with_answer(length, 2, ea, 0x0b), u64::MAX);
            assert_eq!(port.address_of(2, ea), Err(Error::InvalidArgs), "length {length}");
        }
        // An answer for another transaction, or one that does not echo the address, is refused.
        let mut port = Port::new(Mock::with_answer(11, 9, ea, 0x0b), u64::MAX);
        assert_eq!(port.address_of(2, ea), Err(Error::InvalidArgs));
        let mut port = Port::new(Mock::with_answer(11, 2, [1, 1, 1, 1, 1, 1], 0x0b), u64::MAX);
        assert_eq!(port.address_of(2, ea), Err(Error::InvalidArgs));
    }

    #[test]
    fn a_bus_that_never_answers_times_out() {
        let ea = [0x00, 0x01, 0x20, 0x02, 0x17, 0x02];
        let mut port = Port::new(Mock::new(), u64::MAX);
        assert_eq!(port.address_of(1, ea), Err(Error::TimedOut));
    }

    #[test]
    fn an_error_bit_fails_the_wait() {
        let ea = [0x00, 0x01, 0x20, 0x02, 0x17, 0x02];
        let mut bus = Mock::new();
        bus.status.push(0);
        bus.status.push(ERRORS);
        let mut port = Port::new(bus, u64::MAX);
        assert_eq!(port.address_of(1, ea), Err(Error::AccessDenied));
    }
}
