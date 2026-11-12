//! Fixed finite OnePlus6 qualification: one UTRD,8KiB control DMA, LUN0 metadata only.
//! No HCE/UIC/PHY reset, IS acknowledgement, descriptor write, block read/write,
//! REPORT LUNS or boot-LUN request. Any uncertain DMA completion is terminal.
use crate::{
    Error, Refusal, Result,
    hci::{Hardware, Hci, cap, is, reg},
    scsi::{self, Cdb, Sense},
    upiu::{self, Direction},
};
use dma_memory::DmaMemory;
pub const CONTROL_BYTES: usize = 8192;
const UCD: usize = 2048;
const RESPONSE: usize = 2560;
const RESPONSE_BYTES: usize = 512;
const PRDT: usize = 3072;
const SMALL: usize = 4096;
const SMALL_BYTES: usize = 512;
const BAD_IS: u32 = is::FATAL | is::UE;
const REQUEST_MS: u64 = 500;
const WHOLE_MS: u64 = 4000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identification {
    pub blocks: u64,
    pub block_bytes: u32,
    pub inquiry: [u8; 36],
}
pub struct Probe<H: Hardware, C: DmaMemory> {
    hci: Hci<H>,
    control: C,
    deadline: u64,
    uncertain: bool,
    started: bool,
}
impl<H: Hardware, C: DmaMemory> Probe<H, C> {
    /// Caller must acquire the actual kernel UFS power/stop lease and isolated
    /// SMMU domain before supplying this buffer. Hardware state corroborates
    /// those owners; it never substitutes for either of them.
    pub fn attach(hci: Hci<H>, control: C) -> Result<Self> {
        let end = control
            .device_address()
            .checked_add(control.len() as u64)
            .ok_or(Error::BadMemory)?;
        if control.len() < CONTROL_BYTES
            || control.device_address() % 4096 != 0
            || hci.read(reg::CAP) != 0x1587031f
            || hci.read(reg::VERSION) != 0x210
            || hci.read(reg::CAP) & cap::ADDRESS_64 == 0 && end > 1 << 32
        {
            return Err(Error::BadMemory);
        }
        if hci.read(reg::HCE) != 1
            || hci.read(reg::HCS) != 0x10f
            || hci.read(reg::UTRLRSR) != 0
            || hci.read(reg::UTMRLRSR) != 0
            || hci.read(reg::UTRLDBR) != 0
            || hci.read(reg::UTMRLDBR) != 0
            || hci.read(reg::IS) & BAD_IS != 0
        {
            return Err(Error::NotRunning);
        }
        let deadline = hci.deadline(WHOLE_MS);
        let mut p = Self {
            hci,
            control,
            deadline,
            uncertain: false,
            started: false,
        };
        p.control.write(0, &[0; CONTROL_BYTES]);
        p.control.flush(0, CONTROL_BYTES);
        p.hci.write(reg::IE, 0);
        let base = p.control.device_address();
        p.hci.write(reg::UTRLBA, base as u32);
        p.hci.write(reg::UTRLBAU, (base >> 32) as u32);
        // Task list stays stopped; its empty owned address replaces firmware's.
        p.hci.write(reg::UTMRLBA, (base + 1024) as u32);
        p.hci.write(reg::UTMRLBAU, ((base + 1024) >> 32) as u32);
        p.hci.write(reg::UTRLRSR, 1);
        p.started = true;
        if p.hci.read(reg::UTRLRSR) != 1 {
            return Err(Error::NotRunning);
        }
        Ok(p)
    }
    pub fn uncertain(&self) -> bool {
        self.uncertain
    }
    fn fail<T>(&mut self, e: Error) -> Result<T> {
        self.uncertain = true;
        Err(e)
    }
    fn healthy(&mut self) -> Result<()> {
        if self.uncertain {
            return Err(Error::Poisoned);
        }
        if self.hci.expired(self.deadline) {
            return self.fail(Error::Timeout);
        }
        if !self.started
            || self.hci.read(reg::HCE) != 1
            || self.hci.read(reg::HCS) != 0x10f
            || self.hci.read(reg::UTRLRSR) != 1
            || self.hci.read(reg::UTMRLRSR) != 0
            || self.hci.read(reg::UTMRLDBR) != 0
        {
            return self.fail(Error::NotRunning);
        }
        let status = self.hci.read(reg::IS);
        if status & BAD_IS != 0 {
            return self.fail(Error::Fatal(status & BAD_IS));
        }
        Ok(())
    }
    fn transact(&mut self, request: &[u8; 32], bytes: usize) -> Result<[u8; RESPONSE_BYTES]> {
        self.healthy()?;
        if bytes > SMALL_BYTES || self.hci.read(reg::UTRLDBR) != 0 {
            return self.fail(Error::NotRunning);
        }
        let direction = if bytes == 0 {
            Direction::None
        } else {
            Direction::FromDevice
        };
        self.control.write(UCD, request);
        self.control.flush(UCD, 32);
        self.control.write(RESPONSE, &[0; RESPONSE_BYTES]);
        self.control.flush(RESPONSE, RESPONSE_BYTES);
        let entries = if bytes == 0 {
            0
        } else {
            self.control.write(SMALL, &[0; SMALL_BYTES]);
            self.control.flush(SMALL, SMALL_BYTES);
            self.control.invalidate(SMALL, SMALL_BYTES);
            self.control.write(
                PRDT,
                &upiu::prd(
                    self.control.device_address() + SMALL as u64,
                    bytes.next_multiple_of(4) as u32,
                ),
            );
            self.control.flush(PRDT, upiu::PRD_BYTES);
            1
        };
        let descriptor = upiu::utrd(
            direction,
            self.control.device_address() + UCD as u64,
            512,
            RESPONSE_BYTES,
            1024,
            entries,
        );
        self.control.write(0, &descriptor);
        self.control.flush(0, 128);
        // The sole doorbell is issued only after all CPU-owned structures are
        // clean and device-owned destinations have isolated cache lines.
        self.hci.write(reg::UTRLDBR, 1);
        let end = self.hci.deadline(REQUEST_MS);
        let mut complete = false;
        for _ in 0..1_000_000 {
            self.healthy()?;
            if self.hci.read(reg::UTRLDBR) == 0 {
                complete = true;
                break;
            }
            if self.hci.expired(end) {
                return self.fail(Error::Timeout);
            }
            self.hci.pause();
        }
        if !complete {
            return self.fail(Error::Timeout);
        }
        self.control.invalidate(0, 128);
        self.control.invalidate(RESPONSE, RESPONSE_BYTES);
        if bytes != 0 {
            self.control.invalidate(SMALL, SMALL_BYTES)
        }
        let mut descriptor = [0; 32];
        self.control.read(0, &mut descriptor);
        if descriptor[8] & 15 != 0 {
            return self.fail(Error::Ocs(descriptor[8] & 15));
        }
        let mut response = [0; RESPONSE_BYTES];
        self.control.read(RESPONSE, &mut response);
        if response[3] != 0 {
            return self.fail(Error::Malformed);
        }
        Ok(response)
    }
    fn query(&mut self, opcode: u8, idn: u8, length: u16) -> Result<[u8; RESPONSE_BYTES]> {
        // Two fixed read queries only. No arbitrary descriptor/flag/write API.
        if !((opcode == upiu::OP_READ_FLAG && idn == upiu::FLAG_DEVICE_INIT && length == 0)
            || (opcode == upiu::OP_READ_DESCRIPTOR
                && idn == upiu::DESCRIPTOR_UNIT
                && length == 255))
        {
            return Err(Error::Refused(Refusal::Gate));
        }
        let request = upiu::query(0, upiu::QUERY_READ, opcode, idn, 0, length);
        let response = self.transact(&request, 0)?;
        if response[0] != upiu::QUERY_RESPONSE || response[12..16] != request[12..16] {
            return self.fail(Error::Malformed);
        }
        if response[6] != 0 {
            return Err(Error::Query(response[6]));
        }
        Ok(response)
    }
    fn scsi_raw(&mut self, cdb: &Cdb, bytes: usize) -> Result<[u8; RESPONSE_BYTES]> {
        let admitted = (*cdb == scsi::test_unit_ready() && bytes == 0)
            || (*cdb == scsi::inquiry() && bytes == 36)
            || (*cdb == scsi::read_capacity() && bytes == 8)
            || (*cdb == scsi::request_sense() && bytes == 18);
        if !admitted {
            return Err(Error::Refused(Refusal::Gate));
        }
        let direction = if bytes == 0 {
            Direction::None
        } else {
            Direction::FromDevice
        };
        let response = self.transact(&upiu::command(0, 0, direction, bytes as u32, cdb), bytes)?;
        if response[0] != upiu::RESPONSE || response[2] != 0 {
            return self.fail(Error::Malformed);
        }
        if response[6] != 0 {
            return Err(Error::Response(response[6]));
        }
        if bytes != 0 && response[1] & (upiu::FLAG_UNDERFLOW | upiu::FLAG_OVERFLOW) != 0 {
            return Err(Error::Residual);
        }
        Ok(response)
    }
    fn scsi(&mut self, cdb: &Cdb, bytes: usize) -> Result<()> {
        let response = self.scsi_raw(cdb, bytes)?;
        match response[7] {
            scsi::GOOD => Ok(()),
            scsi::CHECK_CONDITION => {
                let segment = u16::from_be_bytes([response[10], response[11]]) as usize;
                let length = (u16::from_be_bytes([response[32], response[33]]) as usize)
                    .min(segment.saturating_sub(2))
                    .min(RESPONSE_BYTES - 34);
                if let Some(sense) = Sense::parse(&response[34..34 + length]) {
                    return Err(Error::Sense(sense));
                }
                let response = self.scsi_raw(&scsi::request_sense(), 18)?;
                if response[7] != scsi::GOOD {
                    return Err(Error::Status(response[7]));
                }
                let mut bytes = [0; 18];
                self.control.read(SMALL, &mut bytes);
                Err(Sense::parse(&bytes)
                    .map(Error::Sense)
                    .unwrap_or(Error::Malformed))
            }
            status => Err(Error::Status(status)),
        }
    }
    pub fn identify_lun0(&mut self) -> Result<Identification> {
        let response = self.transact(&upiu::nop_out(0), 0)?;
        if response[0] != upiu::NOP_IN || response[6] != 0 {
            return self.fail(Error::Malformed);
        }
        if self.query(upiu::OP_READ_FLAG, upiu::FLAG_DEVICE_INIT, 0)?[23] & 1 != 0 {
            return Err(Error::NotRunning);
        }
        let response = self.query(upiu::OP_READ_DESCRIPTOR, upiu::DESCRIPTOR_UNIT, 255)?;
        let length = u16::from_be_bytes([response[18], response[19]]) as usize;
        if !(0x13..=255).contains(&length)
            || response[32] as usize != length
            || response[33] != upiu::DESCRIPTOR_UNIT
            || response[34] != 0
        {
            return self.fail(Error::Malformed);
        }
        if response[35] == 0 {
            return Err(Error::Refused(Refusal::LunDisabled));
        }
        if response[36] != 0 {
            return Err(Error::Refused(Refusal::BootLun(0)));
        }
        let unit_block = 1u32
            .checked_shl(response[42] as u32)
            .ok_or(Error::Malformed)?;
        let unit_blocks = u64::from_be_bytes(response[43..51].try_into().unwrap());
        let mut ready = false;
        for _ in 0..4 {
            match self.scsi(&scsi::test_unit_ready(), 0) {
                Ok(()) => {
                    ready = true;
                    break;
                }
                Err(Error::Sense(s)) if matches!(s.key, scsi::UNIT_ATTENTION | scsi::NOT_READY) => {
                }
                Err(e) => return Err(e),
            }
        }
        if !ready {
            return Err(Error::NotRunning);
        }
        self.scsi(&scsi::inquiry(), 36)?;
        let mut inquiry = [0; 36];
        self.control.read(SMALL, &mut inquiry);
        if inquiry[0] != 0 {
            return Err(Error::Refused(Refusal::NotDisk));
        }
        self.scsi(&scsi::read_capacity(), 8)?;
        let mut capacity = [0; 8];
        self.control.read(SMALL, &mut capacity);
        let last = u32::from_be_bytes(capacity[..4].try_into().unwrap());
        let block_bytes = u32::from_be_bytes(capacity[4..].try_into().unwrap());
        let blocks = u64::from(last) + 1;
        if last == u32::MAX
            || !(512..=4096).contains(&block_bytes)
            || !block_bytes.is_power_of_two()
            || block_bytes != unit_block
            || blocks != unit_blocks
        {
            return Err(Error::Refused(Refusal::Geometry));
        }
        Ok(Identification {
            blocks,
            block_bytes,
            inquiry,
        })
    }
    /// Stops only this admitted transfer engine; task engine was never started.
    /// Unknown completion never earns a stop/cleanup success or a fresh retry.
    pub fn finish(&mut self) -> Result<()> {
        self.healthy()?;
        if self.hci.read(reg::UTRLDBR) != 0 {
            return self.fail(Error::NotRunning);
        }
        self.hci.write(reg::UTRLRSR, 0);
        let end = self.hci.deadline(100);
        for _ in 0..1_000_000 {
            if self.hci.read(reg::UTRLRSR) == 0
                && self.hci.read(reg::UTMRLRSR) == 0
                && self.hci.read(reg::UTRLDBR) == 0
                && self.hci.read(reg::UTMRLDBR) == 0
            {
                self.started = false;
                return Ok(());
            }
            if self.hci.expired(end) || self.hci.expired(self.deadline) {
                return self.fail(Error::Timeout);
            }
            self.hci.pause();
        }
        self.fail(Error::Timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{self, Bus, Event, Fault, Match, Rig};
    use std::{cell::RefCell, rc::Rc};
    struct Audit {
        bus: Bus,
        access: Rc<RefCell<Vec<(bool, usize, u32)>>>,
    }
    impl Hardware for Audit {
        fn read32(&self, o: usize) -> u32 {
            let v = self.bus.read32(o);
            self.access.borrow_mut().push((false, o, v));
            v
        }
        fn write32(&mut self, o: usize, v: u32) {
            self.access.borrow_mut().push((true, o, v));
            self.bus.write32(o, v)
        }
        fn deadline(&self, ms: u64) -> u64 {
            self.bus.deadline(ms)
        }
        fn expired(&self, d: u64) -> bool {
            self.bus.expired(d)
        }
        fn pause(&mut self) {
            self.bus.pause()
        }
        fn delay_us(&mut self, us: u32) {
            self.bus.delay_us(us)
        }
    }
    fn rig() -> Rig {
        let r = Rig::phone();
        r.bring_up().unwrap().into_parts();
        let mut h = r.hci();
        h.write(reg::UTRLRSR, 0);
        h.write(reg::UTMRLRSR, 0);
        {
            let mut f = r.fake.borrow_mut();
            f.capabilities = 0x1587031f;
            f.hcs = 0x10f;
            f.is = 0x400;
            f.vendor.insert(reg::VERSION, 0x210);
            f.log.clear();
            f.trace.borrow_mut().clear();
        }
        r
    }
    fn attach(
        r: &Rig,
    ) -> (
        Probe<Audit, fake::Shared>,
        Rc<RefCell<Vec<(bool, usize, u32)>>>,
    ) {
        let access = Rc::new(RefCell::new(Vec::new()));
        let h = Hci::new(Audit {
            bus: Bus(r.fake.clone()),
            access: access.clone(),
        });
        (Probe::attach(h, r.control.clone()).unwrap(), access)
    }
    #[test]
    fn exact_metadata_only_scope_and_no_reset_clear_or_block_io() {
        let r = rig();
        let (mut p, access) = attach(&r);
        let v = p.identify_lun0().unwrap();
        assert_eq!((v.blocks, v.block_bytes), (256, 4096));
        p.finish().unwrap();
        let log = &r.fake.borrow().log;
        for e in log {
            match e {
                Event::Nop => {}
                Event::Query {
                    function,
                    opcode,
                    idn,
                    index,
                } => {
                    assert_eq!(*function, upiu::QUERY_READ);
                    assert_eq!(*index, 0);
                    assert!(
                        (*opcode == upiu::OP_READ_FLAG && *idn == upiu::FLAG_DEVICE_INIT)
                            || (*opcode == upiu::OP_READ_DESCRIPTOR
                                && *idn == upiu::DESCRIPTOR_UNIT)
                    );
                }
                Event::Scsi { lun, opcode, .. } => {
                    assert_eq!(*lun, 0);
                    assert!(
                        [
                            scsi::TEST_UNIT_READY,
                            scsi::REQUEST_SENSE,
                            scsi::INQUIRY,
                            scsi::READ_CAPACITY_10
                        ]
                        .contains(opcode)
                    );
                }
            }
        }
        for &(write, o, _) in access.borrow().iter() {
            assert!(
                ![
                    reg::HCE,
                    reg::IS,
                    reg::UICCMD,
                    reg::UCMDARG1,
                    reg::UCMDARG2,
                    reg::UCMDARG3,
                    reg::UTRLCLR
                ]
                .contains(&o)
                    || !write
            );
            assert!(![reg::UECPA, reg::UECDL, reg::UECN, reg::UECT, reg::UECDME].contains(&o));
        }
        assert_eq!(r.fake.borrow().is & 0x400, 0x400);
        r.assert_clean();
    }
    #[test]
    fn boot_lun0_marking_refuses_before_scsi() {
        let r = rig();
        r.fake.borrow_mut().luns.get_mut(&0).unwrap().boot_lun = 1;
        let (mut p, _) = attach(&r);
        assert_eq!(p.identify_lun0(), Err(Error::Refused(Refusal::BootLun(0))));
        assert!(
            !r.fake
                .borrow()
                .log
                .iter()
                .any(|e| matches!(e, Event::Scsi { .. }))
        );
        p.finish().unwrap();
    }
    #[test]
    fn uncertain_timeout_never_clears_retries_or_stops_the_dma_engine() {
        let r = rig();
        r.fake.borrow_mut().inject(Match::Nop, Fault::Hang);
        let (mut p, access) = attach(&r);
        assert_eq!(p.identify_lun0(), Err(Error::Timeout));
        assert!(p.uncertain());
        let before = access.borrow().iter().filter(|a| a.0).count();
        assert_eq!(p.finish(), Err(Error::Poisoned));
        assert_eq!(p.identify_lun0(), Err(Error::Poisoned));
        assert_eq!(before, access.borrow().iter().filter(|a| a.0).count());
        assert_eq!(r.fake.borrow().doorbells, 4); // three startup requests precede trace reset
    }
    #[test]
    fn exact_handoff_rejected_before_control_mmio_writes() {
        let r = rig();
        r.fake.borrow_mut().hcs = 0xf;
        let access = Rc::new(RefCell::new(Vec::new()));
        let h = Hci::new(Audit {
            bus: Bus(r.fake.clone()),
            access: access.clone(),
        });
        assert!(Probe::attach(h, r.control.clone()).is_err());
        assert!(!access.borrow().iter().any(|a| a.0));
    }
    #[test]
    fn uic_error_is_terminal_without_clear_on_read_registers() {
        let r = rig();
        r.fake.borrow_mut().inject(Match::Nop, Fault::Uic(0, 0));
        let (mut p, access) = attach(&r);
        assert_eq!(p.identify_lun0(), Err(Error::Fatal(is::UE)));
        assert!(p.uncertain());
        assert!(
            !access.borrow().iter().any(|a| [
                reg::UECPA,
                reg::UECDL,
                reg::UECN,
                reg::UECT,
                reg::UECDME
            ]
            .contains(&a.1))
        );
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;
    use crate::fake::Rig;
    fn rig() -> Rig {
        let r = Rig::phone();
        r.bring_up().unwrap().into_parts();
        let mut h = r.hci();
        h.write(reg::UTRLRSR, 0);
        h.write(reg::UTMRLRSR, 0);
        {
            let mut f = r.fake.borrow_mut();
            f.capabilities = 0x1587031f;
            f.hcs = 0x10f;
            f.is = 0x400;
            f.vendor.insert(reg::VERSION, 0x210);
            f.log.clear();
        }
        r
    }
    #[test]
    fn no_write_query_block_read_or_write_can_reach_the_controller() {
        let r = rig();
        let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
        let before = r.fake.borrow().doorbells;
        assert_eq!(
            p.query(upiu::OP_SET_FLAG, upiu::FLAG_DEVICE_INIT, 0),
            Err(Error::Refused(Refusal::Gate))
        );
        for opcode in [scsi::READ_10, scsi::WRITE_10] {
            assert_eq!(
                p.scsi_raw(&scsi::read_write_10(opcode, 0, 1).unwrap(), 4096),
                Err(Error::Refused(Refusal::Gate))
            );
        }
        let mut malformed = scsi::inquiry();
        malformed[1] = 1;
        assert_eq!(
            p.scsi_raw(&malformed, 36),
            Err(Error::Refused(Refusal::Gate))
        );
        assert_eq!(r.fake.borrow().doorbells, before);
        p.finish().unwrap();
    }
    #[test]
    fn geometry_must_match_the_unit_descriptor_before_success() {
        let r = rig();
        r.fake.borrow_mut().luns.get_mut(&0).unwrap().capacity_lie = Some(99);
        let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
        assert_eq!(p.identify_lun0(), Err(Error::Refused(Refusal::Geometry)));
        p.finish().unwrap();
    }
    #[test]
    fn split_cache_views_detect_missing_small_response_invalidation() {
        let r = rig();
        let mut p = Probe::attach(r.hci(), r.control.clone()).unwrap();
        r.control.skip_invalidate(SMALL, SMALL_BYTES);
        assert!(p.identify_lun0().is_err());
    }
}
