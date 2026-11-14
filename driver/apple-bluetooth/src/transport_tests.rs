// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU model of the BCM4387 Bluetooth function: boot loader, RTI states, the
//! control ring and a small HCI controller, enough to run `start`, `setup`,
//! commands, events and ACL data in both directions.
extern crate std;
use super::*;
use std::collections::BTreeMap;
use std::string::String;
use std::vec;
use std::vec::Vec;

const IOVA: u64 = 0x400000;
const DMA_LEN: usize = 2 << 20;

#[derive(Clone, Copy, Default)]
struct DevXfer {
    iova: u64,
    footer: usize,
    n: u16,
    completion: u16,
    flags: u16,
    created: bool,
}
#[derive(Clone, Copy, Default)]
struct DevCompletion {
    iova: u64,
    footer: usize,
    n: u16,
    created: bool,
}

struct Fake {
    dma: *mut u8,
    cfg: BTreeMap<u16, u32>,
    bar0: BTreeMap<u32, u32>,
    bar2: BTreeMap<u32, u32>,
    otp: [u8; otp::SIZE],
    now: u64,
    log: Vec<String>,
    expected_code: Vec<u8>,
    context: Vec<u8>,
    xfer: [DevXfer; 9],
    completion: [DevCompletion; 6],
    /// The device's own read position in each transfer ring.
    tail: [u16; 9],
    commands: Vec<(u16, Vec<u8>)>,
    acl: Vec<Vec<u8>>,
    address: [u8; 6],
    awake_writes: u32,
    stall_boot: bool,
    rti_error: bool,
    drop_ack: bool,
}

impl Fake {
    fn new(dma: *mut u8, code: &[u8]) -> Self {
        Self {
            dma,
            cfg: BTreeMap::from([(CFG_SUBSYSTEM_CTRL, 0x000a_0000)]),
            bar0: BTreeMap::new(),
            bar2: BTreeMap::new(),
            otp: otp_image(),
            now: 0,
            log: Vec::new(),
            expected_code: code.to_vec(),
            context: Vec::new(),
            xfer: [DevXfer::default(); 9],
            completion: [DevCompletion::default(); 6],
            tail: [0; 9],
            commands: Vec::new(),
            acl: Vec::new(),
            address: [0x93, 0x76, 0x00, 0x12, 0x87, 0x43],
            awake_writes: 0,
            stall_boot: false,
            rti_error: false,
            drop_ack: false,
        }
    }
    fn mem(&self, iova: u64, n: usize) -> &mut [u8] {
        assert!(iova >= IOVA && iova + n as u64 <= IOVA + DMA_LEN as u64, "device DMA outside the mapping: {iova:#x}+{n}");
        unsafe { core::slice::from_raw_parts_mut(self.dma.add((iova - IOVA) as usize), n) }
    }
    fn ctx64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.context[at..at + 8].try_into().unwrap())
    }
    fn index(&self, table: usize, ring: usize) -> u16 {
        let m = self.mem(self.ctx64(table) + 2 * ring as u64, 2);
        u16::from_le_bytes([m[0], m[1]])
    }
    fn set_index(&self, table: usize, ring: usize, v: u16) {
        self.mem(self.ctx64(table) + 2 * ring as u64, 2).copy_from_slice(&v.to_le_bytes());
    }
    /// Appends one completion entry with an optional footer payload.
    fn complete(&mut self, ring: usize, transfer: u16, msg_id: u16, flags: u8, len: u32, footer: &[u8]) {
        let c = self.completion[ring];
        assert!(c.created, "completion ring {ring} not created");
        let head = self.index(16, ring);
        let size = 16 + c.footer;
        let entry = self.mem(c.iova + head as u64 * size as u64, size);
        entry.fill(0);
        entry[0] = flags;
        entry[2..4].copy_from_slice(&transfer.to_le_bytes());
        entry[4..6].copy_from_slice(&msg_id.to_le_bytes());
        entry[6..10].copy_from_slice(&len.to_le_bytes());
        entry[16..16 + footer.len()].copy_from_slice(footer);
        self.set_index(16, ring, (head + 1) % c.n);
    }
    /// Delivers an HCI event through the virtual HCI ring.
    fn hci_event(&mut self, event: &[u8]) {
        let head = self.index(40, X_HCI_D2H);
        assert_ne!(self.tail[X_HCI_D2H], head, "host gave the device no HCI event entries");
        self.tail[X_HCI_D2H] = (self.tail[X_HCI_D2H] + 1) % self.xfer[X_HCI_D2H].n;
        self.complete(C_HCI_ACL_EVENT, X_HCI_D2H as u16, 0, 0, event.len() as u32, event);
    }
    /// Delivers ACL data: small packets in the footer, large ones in a host buffer.
    fn acl_in(&mut self, data: &[u8]) {
        let ring = self.xfer[X_ACL_D2H];
        let head = self.index(40, X_ACL_D2H);
        assert_ne!(self.tail[X_ACL_D2H], head, "host gave the device no ACL buffers");
        let entry = self.mem(ring.iova + self.tail[X_ACL_D2H] as u64 * 16, 16).to_vec();
        self.tail[X_ACL_D2H] = (self.tail[X_ACL_D2H] + 1) % ring.n;
        let id = u16::from_le_bytes([entry[12], entry[13]]);
        if data.len() <= self.completion[C_HCI_ACL_EVENT].footer {
            self.complete(C_HCI_ACL_EVENT, X_ACL_D2H as u16, id, 0, data.len() as u32, data);
        } else {
            assert_eq!(entry[0], FLAG_MAPPED);
            assert!(data.len() <= u16::from_le_bytes([entry[1], entry[2]]) as usize);
            let buffer = u64::from_le_bytes(entry[4..12].try_into().unwrap());
            self.mem(buffer, data.len()).copy_from_slice(data);
            self.complete(C_HCI_ACL_EVENT, X_ACL_D2H as u16, id, FLAG_MAPPED, data.len() as u32, &[]);
        }
    }
    fn command_complete(&mut self, opcode: u16, returned: &[u8]) {
        let mut e = vec![0x0e, 3 + returned.len() as u8, 1];
        e.extend_from_slice(&opcode.to_le_bytes());
        e.extend_from_slice(returned);
        self.hci_event(&e);
    }
    fn hci_command(&mut self, packet: &[u8]) {
        let opcode = u16::from_le_bytes([packet[0], packet[1]]);
        assert_eq!(packet[2] as usize, packet.len() - 3);
        let p = packet[3..].to_vec();
        self.commands.push((opcode, p.clone()));
        match opcode {
            0x1009 => {
                let mut r = vec![0];
                r.extend_from_slice(&self.address);
                self.command_complete(opcode, &r);
            }
            0xfc01 => {
                self.address = p[..6].try_into().unwrap();
                self.command_complete(opcode, &[0]);
            }
            // An unsolicited event first: it must stay queued behind the answer.
            0x0c03 => {
                self.hci_event(&[0xff, 1, 0x55]);
                self.command_complete(opcode, &[0]);
            }
            0x0406 => self.hci_event(&[0x0f, 4, 0x02, 1, 0x06, 0x04]),
            0x2fff => {}
            _ => self.command_complete(opcode, &[0]),
        }
    }
    fn control(&mut self, m: &[u8]) {
        let id = u16::from_le_bytes([m[4], m[5]]) as usize;
        assert_eq!(id as u16, u16::from_le_bytes([m[6], m[7]]));
        let iova = u64::from_le_bytes(m[8..16].try_into().unwrap());
        match m[0] {
            2 => {
                assert_eq!(&m[18..22], &[0xff; 4]);
                assert_eq!(&m[32..36], &[0xff; 4]);
                self.completion[id] =
                    DevCompletion { iova, footer: m[2] as usize * 4, n: u16::from_le_bytes([m[16], m[17]]), created: true };
            }
            1 => {
                let completion = u16::from_le_bytes([m[26], m[27]]);
                assert!(self.completion[completion as usize].created, "transfer ring before its completion ring");
                self.xfer[id] = DevXfer {
                    iova,
                    footer: m[2] as usize * 4,
                    n: u16::from_le_bytes([m[24], m[25]]),
                    completion,
                    flags: u16::from_le_bytes([m[30], m[31]]),
                    created: true,
                };
                self.tail[id] = 0;
            }
            other => panic!("control message {other}"),
        }
    }
    /// The device's reaction to a doorbell: consume host-to-device entries.
    fn ring_doorbell(&mut self, value: u32) {
        assert_ne!(value & 1 << 5, 0);
        let (doorbell, head) = ((value >> 8) as u8, (value >> 16) as u16);
        let ring = match doorbell {
            0 => X_CONTROL,
            1 => X_HCI_H2D,
            3 => X_ACL_H2D,
            2 | 4 | 6 => return,
            other => panic!("doorbell {other}"),
        };
        assert_eq!(head, self.index(40, ring), "doorbell value is the ring head");
        let x = self.xfer[ring];
        while self.tail[ring] != head {
            let size = 16 + x.footer;
            let entry = self.mem(x.iova + self.tail[ring] as u64 * size as u64, size).to_vec();
            let len = u16::from_le_bytes([entry[1], entry[2]]) as usize;
            let id = u16::from_le_bytes([entry[12], entry[13]]);
            let payload = match entry[0] {
                FLAG_IN_FOOTER => entry[16..16 + len].to_vec(),
                FLAG_MAPPED => self.mem(u64::from_le_bytes(entry[4..12].try_into().unwrap()), len).to_vec(),
                other => panic!("entry flags {other}"),
            };
            self.tail[ring] = (self.tail[ring] + 1) % x.n;
            self.set_index(24, ring, self.tail[ring]);
            match ring {
                X_CONTROL => {
                    assert_eq!(len, CONTROL_MSG);
                    self.control(&payload);
                }
                X_HCI_H2D => self.hci_command(&payload),
                _ => self.acl.push(payload),
            }
            if !self.drop_ack {
                self.complete(x.completion as usize, ring as u16, id, 0, 0, &[]);
            }
        }
    }
    fn rti(&mut self, state: u32) {
        if self.rti_error {
            self.bar2.insert(BAR2_RTI_STATUS, 5);
            return;
        }
        if state == 2 {
            assert_eq!(self.bar2[&BAR2_RTI_WINDOW_SIZE], DMA_MASK);
            let iova = self.bar2[&BAR2_CONTEXT_ADDR_LO] as u64 | (self.bar2[&BAR2_CONTEXT_ADDR_HI] as u64) << 32;
            self.context = self.mem(iova, 0x68).to_vec();
            let c = &self.context;
            let w = |at: usize| u16::from_le_bytes([c[at], c[at + 1]]);
            assert_eq!((w(0), w(2), u32::from_le_bytes(c[4..8].try_into().unwrap())), (1, 0x68, 2));
            assert_eq!((w(48), w(50)), (6, 9));
            assert_eq!((w(72), w(74), w(76), w(78)), (0, 0xffff, 0, 0));
            assert_eq!(&c[80..84], &[0, 13, 0, 0]);
            self.completion[C_CONTROL_ACK] = DevCompletion { iova: self.ctx64(52), footer: 0, n: w(70), created: true };
            self.xfer[X_CONTROL] = DevXfer { iova: self.ctx64(60), footer: 0x34, n: w(68), completion: 0, flags: 0, created: true };
            // The 0x20-byte peripheral info the device writes.
            self.mem(self.ctx64(8), 0x20).fill(0x5a);
        }
        self.bar2.insert(BAR2_RTI_STATUS, state);
    }
}

fn otp_image() -> [u8; otp::SIZE] {
    let mut image = [0u8; otp::SIZE];
    let record = b"\x08\0\0\0s=C2\0M=TPHN V=u m=4.7\0";
    image[0] = 0x15;
    image[1] = record.len() as u8;
    image[2..2 + record.len()].copy_from_slice(record);
    image
}

impl Bus for &mut Fake {
    fn cfg_read32(&mut self, offset: u16) -> u32 {
        self.cfg.get(&offset).copied().unwrap_or(0)
    }
    fn cfg_write32(&mut self, offset: u16, value: u32) {
        self.cfg.insert(offset, value);
    }
    fn bar0_read32(&mut self, offset: u32) -> u32 {
        self.bar0.get(&offset).copied().unwrap_or(0)
    }
    fn bar0_write32(&mut self, offset: u32, value: u32) {
        self.bar0.insert(offset, value);
        match offset {
            BAR0_FW_DOORBELL if !self.stall_boot => {
                assert_eq!(self.bar0[&BAR0_HOST_WINDOW_SIZE], DMA_MASK);
                let iova = self.bar2[&BAR2_FW_LO] as u64 | (self.bar2[&BAR2_FW_HI] as u64) << 32;
                let code = self.mem(iova, self.bar2[&BAR2_FW_SIZE] as usize).to_vec();
                assert_eq!(code, self.expected_code);
                self.bar2.insert(BAR2_BOOTSTAGE, 2);
            }
            BAR0_RTI_CONTROL => self.rti(value),
            BAR0_SLEEP_CONTROL => self.awake_writes += (value == SLEEP_AWAKE) as u32,
            BAR0_DOORBELL => self.ring_doorbell(value),
            _ => {}
        }
    }
    fn bar0_read8(&mut self, offset: u32) -> u8 {
        self.otp[(offset - OTP_OFFSET) as usize]
    }
    fn bar2_read32(&mut self, offset: u32) -> u32 {
        self.bar2.get(&offset).copied().unwrap_or(0)
    }
    fn bar2_write32(&mut self, offset: u32, value: u32) {
        self.bar2.insert(offset, value);
    }
    fn now_ns(&mut self) -> u64 {
        self.now += 1000;
        self.now
    }
    fn sleep_us(&mut self, us: u64) {
        self.now += us * 1000;
    }
    fn dma_release(&mut self) {}
    fn dma_acquire(&mut self) {}
    fn log(&mut self, args: fmt::Arguments<'_>) {
        self.log.push(std::format!("{args}"));
    }
}

struct Rig {
    _backing: Vec<u64>,
    fake: Fake,
    code: Vec<u8>,
}
fn rig() -> Rig {
    let mut backing = vec![0u64; DMA_LEN / 8];
    let code: Vec<u8> = (0..300_000u32).map(|i| (i * 7 + i / 255) as u8).collect();
    let fake = Fake::new(backing.as_mut_ptr() as *mut u8, &code);
    Rig { _backing: backing, fake, code }
}
fn firmware(code: &[u8]) -> Firmware<'_> {
    Firmware { code, ptb: &[7; 520], calibration: &[1; 100], bf_calibration: &[2; 500], address: Some([1, 2, 3, 4, 5, 6]) }
}
fn start(rig: &mut Rig) -> Result<Device<&mut Fake>> {
    let dma = unsafe { Dma::new(rig.fake.dma as usize, IOVA, DMA_LEN) };
    Device::start(&mut rig.fake, dma, &firmware(&rig.code))
}

#[test]
fn boots_and_creates_every_ring_in_the_reference_order() {
    let mut rig = rig();
    let device = start(&mut rig).unwrap();
    assert_eq!((device.identity.stepping.as_str(), device.identity.vendor.as_str()), ("c2", "u"));
    assert_eq!(device.stray, 0);
    drop(device);
    let f = &rig.fake;
    assert_eq!(f.cfg[&CFG_BAR0_WINDOW1], 0x18002000);
    assert_eq!(f.cfg[&CFG_BAR0_WINDOW2], 0x18109000);
    assert_eq!(f.cfg[&CFG_BAR0_CORE2_WINDOW1], 0x18011000);
    assert_eq!(f.cfg[&CFG_BAR0_CORE2_WINDOW2], 0x18106000);
    assert_eq!(f.cfg[&CFG_BAR2_WINDOW], 0x19000000);
    assert_eq!(f.cfg[&CFG_SUBSYSTEM_CTRL], 0x0003_0000);
    for (id, footer, n) in [(1, 0, 256), (2, 264, 256), (3, 0, 128), (4, 260, 128)] {
        let c = f.completion[id];
        assert!(c.created);
        assert_eq!((c.footer, c.n), (footer, n));
    }
    for (id, footer, completion, flags) in
        [(1, 264, 1, 0), (2, 0, 2, 0x80), (3, 260, 3, 0x100), (4, 0, 4, 0x180), (5, 0, 1, 0), (6, 0, 2, 0)]
    {
        let x = f.xfer[id];
        assert!(x.created);
        assert_eq!((x.footer, x.completion, x.flags, x.n), (footer, completion, flags, 128));
    }
    // Device-to-host rings were primed with 15 entries each.
    for ring in [X_HCI_D2H, X_SCO_D2H, X_ACL_D2H] {
        assert_eq!(f.index(40, ring), 0xf);
    }
    // Every ACL receive entry names its own buffer.
    let ring = f.xfer[X_ACL_D2H];
    let buffers: std::collections::BTreeSet<u64> =
        (0..128).map(|i| u64::from_le_bytes(f.mem(ring.iova + i * 16, 16)[4..12].try_into().unwrap())).collect();
    assert_eq!(buffers.len(), 128);
    assert!(f.awake_writes >= 10);
}

#[test]
fn setup_sends_beamforming_calibration_ptb_and_the_loader_address() {
    let mut rig = rig();
    let mut device = start(&mut rig).unwrap();
    device.setup(&firmware(&[])).unwrap();
    drop(device);
    let commands = &rig.fake.commands;
    let calibration: Vec<_> = commands.iter().filter(|c| c.0 == 0xfd97).collect();
    assert_eq!(calibration.len(), 3);
    assert_eq!(calibration[0].1.len(), 3 + 0xe6);
    assert_eq!(&calibration[0].1[..4], &[3, 2, 0, 2]);
    assert_eq!(&calibration[2].1[..4], &[3, 0, 0, 2]);
    // The last block is zero padded after the 500 - 2 * 230 = 40 remaining bytes.
    assert_eq!(calibration[2].1[3 + 39], 2);
    assert_eq!(calibration[2].1[3 + 40], 0);
    let ptb: Vec<_> = commands.iter().filter(|c| c.0 == 0xfe0d).collect();
    assert_eq!(ptb.len(), 3);
    assert_eq!(&ptb[0].1[..3], &[2, 0, 7]);
    assert_eq!(&ptb[2].1[..3], &[0, 0, 7]);
    assert_eq!(rig.fake.address, [1, 2, 3, 4, 5, 6]);
    let order: Vec<u16> = commands.iter().map(|c| c.0).collect();
    assert_eq!(order, [0xfd97, 0xfd97, 0xfd97, 0xfe0d, 0xfe0d, 0xfe0d, 0x1009, 0xfc01]);
}

#[test]
fn a_real_address_is_kept() {
    let mut rig = rig();
    rig.fake.address = [9, 8, 7, 6, 5, 4];
    let mut device = start(&mut rig).unwrap();
    device.setup(&firmware(&[])).unwrap();
    drop(device);
    assert_eq!(rig.fake.address, [9, 8, 7, 6, 5, 4]);
    assert!(rig.fake.commands.iter().all(|c| c.0 != 0xfc01));
}

#[test]
fn commands_return_their_parameters_and_leave_other_events_queued() {
    let mut rig = rig();
    let mut device = start(&mut rig).unwrap();
    assert_eq!(device.command(0x0c03, &[], INIT_NS).unwrap(), [0]);
    assert_eq!(device.recv(), Some(Packet { kind: Kind::Event, data: vec![0xff, 1, 0x55] }));
    assert_eq!(device.recv(), None);
    // Command Status with an error, and a command nothing answers.
    assert_eq!(device.command(0x0406, &[0, 0, 0x13], INIT_NS), Err(Error::Hci(0x0406, 2)));
    assert_eq!(device.command(0x2fff, &[], 50_000_000), Err(Error::TimedOut("HCI command")));
    assert_eq!(device.stray, 0);
}

#[test]
fn many_commands_wrap_the_rings() {
    let mut rig = rig();
    let mut device = start(&mut rig).unwrap();
    for i in 0..700u32 {
        assert_eq!(device.command(0x0c01, &i.to_le_bytes(), INIT_NS).unwrap(), [0]);
    }
    assert_eq!(device.stray, 0);
    drop(device);
    assert_eq!(rig.fake.commands.len(), 700);
    assert_eq!(rig.fake.commands[699].1, 699u32.to_le_bytes());
}

#[test]
fn acl_data_goes_out_mapped_and_comes_back_inline_or_mapped() {
    let mut rig = rig();
    let mut device = start(&mut rig).unwrap();
    let small: Vec<u8> = (0..27u8).collect();
    let large: Vec<u8> = (0..MAX_ACL).map(|i| (i % 251) as u8).collect();
    device.send(Kind::Acl, &small).unwrap();
    device.send(Kind::Acl, &large).unwrap();
    assert_eq!(device.send(Kind::Acl, &vec![0; MAX_ACL + 1]), Err(Error::Limit));
    assert_eq!(device.send(Kind::Event, &[0]), Err(Error::Malformed));
    device.poll().unwrap();
    device.bus().acl_in(&small);
    device.bus().acl_in(&large);
    // More packets than the 15 entries first offered: each receive returns one.
    for round in 0..40u8 {
        device.poll().unwrap();
        while let Some(p) = device.recv() {
            assert_eq!(p.kind, Kind::Acl);
            assert!(p.data == small || p.data == large || p.data == [round - 1; 300]);
        }
        device.bus().acl_in(&[round; 300]);
    }
    assert_eq!(device.stray, 0);
    drop(device);
    assert_eq!(rig.fake.acl, [small, large]);
}

#[test]
fn failures_are_bounded_and_named() {
    let mut rig = rig();
    rig.fake.stall_boot = true;
    assert_eq!(start(&mut rig).err(), Some(Error::TimedOut("firmware boot")));

    let mut rig = self::rig();
    rig.fake.bar2.insert(BAR2_BOOTSTAGE, 2);
    assert_eq!(start(&mut rig).err(), Some(Error::State("bootstage before firmware", 2)));

    let mut rig = self::rig();
    rig.fake.rti_error = true;
    assert_eq!(start(&mut rig).err(), Some(Error::Rti(5)));

    let mut rig = self::rig();
    rig.fake.drop_ack = true;
    assert_eq!(start(&mut rig).err(), Some(Error::TimedOut("create completion ring")));

    let mut rig = self::rig();
    rig.fake.otp = [0; otp::SIZE];
    assert_eq!(start(&mut rig).err(), Some(Error::Otp));
}

#[test]
fn stray_completions_are_counted_not_followed() {
    let mut rig = rig();
    let mut device = start(&mut rig).unwrap();
    // An acknowledgement for an unused id, one for a ring this completion
    // ring does not serve, and an event longer than the footer.
    device.bus().complete(C_HCI_ACL_ACK, X_HCI_H2D as u16, 0x0105, 0, 0, &[]);
    device.bus().complete(C_HCI_ACL_ACK, X_SCO_H2D as u16, 0, 0, 0, &[]);
    device.bus().complete(C_HCI_ACL_EVENT, X_HCI_D2H as u16, 0, 0, 5000, &[]);
    device.poll().unwrap();
    assert_eq!(device.stray, 3);
    assert_eq!(device.recv(), None);
    assert_eq!(device.command(0x0c03, &[], INIT_NS).unwrap(), [0]);
}
