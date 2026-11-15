// SPDX-License-Identifier: GPL-2.0-or-later
//! CPU model of the BCM4387 PCIe interface and a minimal firmware, enough to run
//! `start`, `preinit` and `escan` end to end.
extern crate std;
use super::*;
use std::collections::BTreeMap;
use std::vec::Vec;
use std::vec;
use std::string::String;

const IOVA: u64 = 0x100000;
const DMA_LEN: usize = 1 << 20;
const RAMSIZE: u32 = 6 * 64 * 8192;
const SHARED: u32 = RAMBASE + 0x200000;
const RINGINFO: u32 = SHARED + 0x200;
const RINGMEM: u32 = SHARED + 0x300;
const CONSOLE: u32 = SHARED + 0x400;
const CONSOLE_BUF: u32 = SHARED + 0x500;
const MAX_SUB: u16 = 42;
const MAX_CMPL: u16 = 5;
const RX_OFFSET: u32 = 8;

struct Fake {
    cfg: BTreeMap<u16, u32>,
    backplane: BTreeMap<u32, u32>,
    pcie: BTreeMap<u32, u32>,
    tcm: Vec<u8>,
    dma: *mut u8,
    now: u64,
    running: bool,
    resp_bufs: Vec<(u32, u64)>,
    event_bufs: Vec<(u32, u64)>,
    h2d_read: [u16; 2],
    d2h_write: [u16; 3],
    log: Vec<String>,
    flow: Option<(u64, u16)>,
    flow_read: u16,
    sent: Vec<Vec<u8>>,
    joins: usize,
    fail_first_join: bool,
    ioctls: Vec<(u32, Vec<u8>)>,
    seed_seen: bool,
    msi: bool,
    /// Whether MSI was on when the host signalled ready.
    ready_with_msi: Option<bool>,
}
impl Fake {
    fn new(dma: *mut u8) -> Self {
        let mut backplane = BTreeMap::new();
        backplane.insert(CC, 0x10074387);
        backplane.insert(CR4_WRAP + IOCTL, 0x21);
        backplane.insert(CR4_WRAP + RESET_CTL, 0);
        for w in D11_WRAPS {
            backplane.insert(w + IOCTL, 0);
            backplane.insert(w + RESET_CTL, 1);
        }
        backplane.insert(CR4 + 4, 0x06);
        Self {
            cfg: BTreeMap::new(),
            backplane,
            pcie: BTreeMap::new(),
            tcm: vec![0xa5; 0x1000000],
            dma,
            now: 0,
            running: false,
            resp_bufs: Vec::new(),
            event_bufs: Vec::new(),
            h2d_read: [0; 2],
            d2h_write: [0; 3],
            log: Vec::new(),
            flow: None,
            flow_read: 0,
            sent: Vec::new(),
            msi: false,
            ready_with_msi: None,
            joins: 0,
            fail_first_join: false,
            ioctls: Vec::new(),
            seed_seen: false,
        }
    }
    fn t32(&self, a: u32) -> u32 {
        u32::from_le_bytes(self.tcm[a as usize..a as usize + 4].try_into().unwrap())
    }
    fn t16(&self, a: u32) -> u16 {
        u16::from_le_bytes(self.tcm[a as usize..a as usize + 2].try_into().unwrap())
    }
    fn st32(&mut self, a: u32, v: u32) {
        self.tcm[a as usize..a as usize + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn st16(&mut self, a: u32, v: u16) {
        self.tcm[a as usize..a as usize + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn dma_ptr(&self, iova: u64, len: usize) -> *mut u8 {
        assert!(iova >= IOVA && (iova - IOVA) as usize + len <= DMA_LEN, "device DMA outside region: {iova:#x}");
        unsafe { self.dma.add((iova - IOVA) as usize) }
    }
    fn dma_read(&self, iova: u64, len: usize) -> Vec<u8> {
        let p = self.dma_ptr(iova, len);
        (0..len).map(|i| unsafe { p.add(i).read_volatile() }).collect()
    }
    fn dma_write(&self, iova: u64, data: &[u8]) {
        let p = self.dma_ptr(iova, data.len());
        for (i, b) in data.iter().enumerate() {
            unsafe { p.add(i).write_volatile(*b) }
        }
    }
    fn hostaddr(&self, field: u32) -> u64 {
        self.t32(RINGINFO + field) as u64 | (self.t32(RINGINFO + field + 4) as u64) << 32
    }
    fn idx(&self, field: u32, slot: u32) -> u16 {
        let b = self.dma_read(self.hostaddr(field) + slot as u64 * 2, 2);
        u16::from_le_bytes([b[0], b[1]])
    }
    fn set_idx(&self, field: u32, slot: u32, v: u16) {
        self.dma_write(self.hostaddr(field) + slot as u64 * 2, &v.to_le_bytes());
    }
    fn ring(&self, id: u32) -> (u64, u16, u16) {
        let mem = RINGMEM + id * 16;
        (self.t32(mem + 8) as u64 | (self.t32(mem + 12) as u64) << 32, self.t16(mem + 4), self.t16(mem + 6))
    }
    fn boot(&mut self) {
        // Firmware checks the random-seed footer below NVRAM.
        let top = RAMBASE + RAMSIZE;
        let nv_len = {
            let token = self.t32(top - 4);
            assert_eq!(token >> 16, !token & 0xffff, "NVRAM length token");
            (token & 0xffff) * 4 + 4
        };
        let footer = top - nv_len - 8;
        assert_eq!(self.t32(footer + 4), 0xfeedc0de);
        assert_eq!(self.t32(footer), 0x100);
        self.seed_seen = true;
        let flags = 7 | SHARED_DMA_INDEX | SHARED_DMA_2B_IDX | SHARED_HOSTRDY_DB1 | SHARED_DAR | SHARED_USE_MAILBOX;
        self.st32(SHARED, flags);
        self.st16(SHARED + 34, 255);
        self.st32(SHARED + 36, RX_OFFSET);
        self.st32(SHARED + 48, RINGINFO);
        self.st32(SHARED + 20, CONSOLE);
        self.st32(CONSOLE + 8, CONSOLE_BUF);
        self.st32(CONSOLE + 12, 64);
        let text = b"RTE (PCIE) up\nwl0: ready\n";
        self.tcm[CONSOLE_BUF as usize..CONSOLE_BUF as usize + text.len()].copy_from_slice(text);
        self.st32(CONSOLE + 16, text.len() as u32);
        self.st32(RINGINFO, RINGMEM);
        self.st16(RINGINFO + 52, MAX_SUB - 2);
        self.st16(RINGINFO + 54, MAX_SUB);
        self.st16(RINGINFO + 56, MAX_CMPL);
        self.st32(top - 4, SHARED);
        self.running = true;
    }
    fn complete(&mut self, ring: usize, item: &[u8]) {
        let id = 2 + ring as u32;
        let (base, depth, size) = self.ring(id);
        let w = self.d2h_write[ring];
        let mut padded = item.to_vec();
        padded.resize(size as usize, 0);
        self.dma_write(base + w as u64 * size as u64, &padded);
        self.d2h_write[ring] = (w + 1) % depth;
        self.set_idx(36, ring as u32, self.d2h_write[ring]);
    }
    fn event(&mut self, kind: u32, status: u32, data: &[u8]) {
        let (id, addr) = self.event_bufs.remove(0);
        let mut frame = vec![0u8; RX_OFFSET as usize];
        frame.extend_from_slice(&[0xff; 12]);
        frame.extend_from_slice(&[0x88, 0x6c]);
        frame.extend_from_slice(&[0; 10]);
        let mut msg = [0u8; 48];
        msg[..2].copy_from_slice(&2u16.to_be_bytes());
        msg[4..8].copy_from_slice(&kind.to_be_bytes());
        msg[8..12].copy_from_slice(&status.to_be_bytes());
        msg[20..24].copy_from_slice(&(data.len() as u32).to_be_bytes());
        frame.extend_from_slice(&msg);
        frame.extend_from_slice(data);
        self.dma_write(addr, &frame);
        let mut item = [0u8; 24];
        item[0] = 0x0e;
        item[4..8].copy_from_slice(&id.to_le_bytes());
        item[12..14].copy_from_slice(&((frame.len() - RX_OFFSET as usize) as u16).to_le_bytes());
        self.complete(0, &item);
    }
    fn bss(ssid: &[u8], bssid: [u8; 6], rssi: i16) -> Vec<u8> {
        let mut b = vec![0u8; 128 + 22];
        b[..4].copy_from_slice(&109u32.to_le_bytes());
        let n = b.len() as u32;
        b[4..8].copy_from_slice(&n.to_le_bytes());
        b[8..14].copy_from_slice(&bssid);
        b[16..18].copy_from_slice(&0x0411u16.to_le_bytes());
        b[18] = ssid.len() as u8;
        b[19..19 + ssid.len()].copy_from_slice(ssid);
        b[72..74].copy_from_slice(&0x1006u16.to_le_bytes());
        b[78..80].copy_from_slice(&rssi.to_le_bytes());
        b[88] = 6;
        b[116..118].copy_from_slice(&128u16.to_le_bytes());
        b[120..124].copy_from_slice(&22u32.to_le_bytes());
        b[128..150].copy_from_slice(&[0x30, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0x80, 0]);
        b
    }
    fn doorbell(&mut self) {
        assert!(self.running, "doorbell before firmware start");
        // Completions follow: the firmware rings D2H0 doorbell 0.
        *self.pcie.entry(MAILBOXINT).or_insert(0) |= 1;
        for ring in 0..2u32 {
            let (base, depth, size) = self.ring(ring);
            loop {
                let w = self.idx(20, ring);
                let r = self.h2d_read[ring as usize];
                if w == r {
                    break;
                }
                let item = self.dma_read(base + r as u64 * size as u64, size as usize);
                self.h2d_read[ring as usize] = (r + 1) % depth;
                self.set_idx(28, ring, self.h2d_read[ring as usize]);
                if ring == 1 {
                    assert_eq!(item[0], 0x11);
                    continue;
                }
                let id = u32::from_le_bytes(item[4..8].try_into().unwrap());
                match item[0] {
                    3 => {
                        let addr = u64::from_le_bytes(item[32..40].try_into().unwrap());
                        let depth = u16::from_le_bytes(item[28..30].try_into().unwrap());
                        assert_eq!(u16::from_le_bytes(item[30..32].try_into().unwrap()), 48);
                        assert_eq!(u16::from_le_bytes(item[22..24].try_into().unwrap()), 2);
                        self.flow = Some((addr, depth));
                        let mut c = [0u8; 24];
                        c[0] = 4;
                        c[10..12].copy_from_slice(&2u16.to_le_bytes());
                        self.complete(0, &c);
                    }
                    11 => self.resp_bufs.push((id, u64::from_le_bytes(item[16..24].try_into().unwrap()))),
                    13 => self.event_bufs.push((id, u64::from_le_bytes(item[16..24].try_into().unwrap()))),
                    9 => self.ioctl(&item),
                    other => panic!("unexpected control item {other:#x}"),
                }
            }
        }
    }
    fn flow_doorbell(&mut self) {
        let Some((base, depth)) = self.flow else { return };
        loop {
            let w = self.idx(20, 2);
            if w == self.flow_read {
                break;
            }
            let item = self.dma_read(base + self.flow_read as u64 * 48, 48);
            self.flow_read = (self.flow_read + 1) % depth;
            self.set_idx(28, 2, self.flow_read);
            assert_eq!(item[0], 0x0f);
            let len = u16::from_le_bytes(item[42..44].try_into().unwrap()) as usize;
            let addr = u64::from_le_bytes(item[32..40].try_into().unwrap());
            let mut frame = item[8..22].to_vec();
            frame.extend_from_slice(&self.dma_read(addr, len));
            self.sent.push(frame);
            let mut c = [0u8; 24];
            c[0] = 0x10;
            c[4..8].copy_from_slice(&item[4..8]);
            self.complete(1, &c);
        }
    }
    fn ioctl(&mut self, item: &[u8]) {
        let cmd = u32::from_le_bytes(item[8..12].try_into().unwrap());
        let trans = u16::from_le_bytes(item[12..14].try_into().unwrap());
        let in_len = u16::from_le_bytes(item[14..16].try_into().unwrap()) as usize;
        let addr = u64::from_le_bytes(item[24..32].try_into().unwrap());
        let input = self.dma_read(addr, in_len);
        self.ioctls.push((cmd, input.clone()));
        let name: Vec<u8> = input.iter().take_while(|&&b| b != 0).copied().collect();
        let mut status = 0i16;
        let mut reply = input.clone();
        let mut after = Vec::new();
        if cmd == control::GET_VAR {
            match &name[..] {
                b"ver" => reply = b"wl0: Feb 1 2024 version 20.10.1001.4 FWID 01-test\0".to_vec(),
                b"cur_etheraddr" => reply = vec![2, 0x11, 0x22, 0x33, 0x44, 0x55],
                b"scan_ver" => reply = vec![1, 0, 6, 0, 2, 0],
                b"event_msgs" => {
                    if input.len() < 26 {
                        status = -23;
                    } else {
                        reply = vec![0; 26];
                    }
                }
                b"clmver" => reply = b"API: 20.1\nData: test\0".to_vec(),
                _ => status = -23,
            }
        } else if cmd == control::SET_VAR && name == b"escan" {
            let sync = u16::from_le_bytes(input[name.len() + 7..name.len() + 9].try_into().unwrap());
            for (ssid, last) in [(&b"home"[..], 1u8), (&b"cafe"[..], 2)] {
                let bss = Self::bss(ssid, [0x02, 1, 2, 3, 4, last], -50 - last as i16);
                let mut data = Vec::new();
                data.extend_from_slice(&((12 + bss.len()) as u32).to_le_bytes());
                data.extend_from_slice(&109u32.to_le_bytes());
                data.extend_from_slice(&sync.to_le_bytes());
                data.extend_from_slice(&1u16.to_le_bytes());
                data.extend_from_slice(&bss);
                after.push((69, 8, data));
            }
            after.push((69, 0, Vec::new()));
        }
        if cmd == C_SET_SSID {
            self.joins += 1;
            after.push((0, 0, Vec::new()));
            after.push((16, 0, Vec::new()));
            if self.fail_first_join && self.joins == 1 {
                after.push((46, 8, Vec::new()));
                after.push((6, 0, Vec::new()));
            } else {
                after.push((46, 6, Vec::new()));
            }
        }
        let (id, buf) = self.resp_bufs.remove(0);
        self.dma_write(buf, &reply);
        let mut c = [0u8; 24];
        c[0] = 0x0c;
        c[4..8].copy_from_slice(&id.to_le_bytes());
        c[8..10].copy_from_slice(&status.to_le_bytes());
        c[12..14].copy_from_slice(&(reply.len() as u16).to_le_bytes());
        c[14..16].copy_from_slice(&trans.to_le_bytes());
        c[16..20].copy_from_slice(&cmd.to_le_bytes());
        self.complete(0, &c);
        for (kind, status, data) in after {
            self.event(kind, status, &data);
        }
    }
}
impl Bus for Fake {
    fn enable_msi(&mut self) {
        assert!(self.running, "MSI before firmware start");
        self.msi = true;
    }
    fn cfg_read32(&mut self, offset: u16) -> u32 {
        *self.cfg.get(&offset).unwrap_or(&0)
    }
    fn cfg_write32(&mut self, offset: u16, value: u32) {
        self.cfg.insert(offset, value);
    }
    fn reg_read32(&mut self, offset: u32) -> u32 {
        if offset >= PCIE_ENUM {
            return *self.pcie.get(&(offset - PCIE_ENUM)).unwrap_or(&0);
        }
        assert!(offset < 0x1000);
        let addr = self.cfg_read32(BAR0_WINDOW) + offset;
        if addr == CR4 + 0x44 {
            return 0x3f;
        }
        *self.backplane.get(&addr).unwrap_or(&0)
    }
    fn reg_write32(&mut self, offset: u32, value: u32) {
        if offset >= PCIE_ENUM {
            let reg = offset - PCIE_ENUM;
            // MAILBOXINT is write-one-to-clear.
            let value = if reg == MAILBOXINT { self.pcie.get(&reg).copied().unwrap_or(0) & !value } else { value };
            self.pcie.insert(reg, value);
            if reg == H2D_MAILBOX_1_64 {
                self.ready_with_msi.get_or_insert(self.msi);
            }
            if reg == H2D_MAILBOX_0_64 {
                self.doorbell();
                self.flow_doorbell();
            }
            assert_ne!(reg, H2D_MAILBOX_0, "DAR firmware needs the 64-bit doorbell");
            return;
        }
        let addr = self.cfg_read32(BAR0_WINDOW) + offset;
        if addr == CR4_WRAP + IOCTL && value == 1 {
            assert_eq!(self.backplane[&(CR4_WRAP + RESET_CTL)], 0);
            self.boot();
        }
        self.backplane.insert(addr, value);
    }
    fn tcm_read32(&mut self, offset: u32) -> u32 {
        self.t32(offset)
    }
    fn tcm_write32(&mut self, offset: u32, value: u32) {
        self.st32(offset, value)
    }
    fn tcm_read16(&mut self, offset: u32) -> u16 {
        self.t16(offset)
    }
    fn tcm_write16(&mut self, offset: u32, value: u16) {
        self.st16(offset, value)
    }
    fn tcm_read8(&mut self, offset: u32) -> u8 {
        self.tcm[offset as usize]
    }
    fn now_ns(&mut self) -> u64 {
        self.now += 1000;
        self.now
    }
    fn sleep_us(&mut self, us: u64) {
        self.now += us * 1000;
    }
    fn random(&mut self, out: &mut [u8]) {
        out.fill(0x5a)
    }
    fn dma_release(&mut self) {}
    fn dma_acquire(&mut self) {}
    fn log(&mut self, args: fmt::Arguments<'_>) {
        self.log.push(alloc::format!("{args}"));
    }
}

fn firmware() -> Vec<u8> {
    let mut code = vec![0u8; 0x1000];
    code[..4].copy_from_slice(&0xb432f362u32.to_le_bytes());
    for (i, b) in code.iter_mut().enumerate().skip(4) {
        *b = i as u8;
    }
    code
}

#[test]
fn cold_start_preinit_and_scan_run_against_the_model() {
    let mut memory = vec![0u8; DMA_LEN];
    let fake = Fake::new(memory.as_mut_ptr());
    let code = firmware();
    let fw = Firmware {
        code: &code,
        nvram: b"boardtype=0x093c\nNVRAMRev=$Rev: 1 $\n",
        clm: &[7; 3000],
        txcap: &[8; 100],
        calibration: &[9; 50],
        mac: [2, 0x11, 0x22, 0x33, 0x44, 0x55],
    };
    let dma = unsafe { Dma::new(memory.as_mut_ptr() as usize, IOVA, DMA_LEN) };
    let mut dev = match start(fake, dma, &fw) {
        Ok(d) => d,
        Err(e) => panic!("start {e:?}"),
    };
    assert!(dev.bus.seed_seen);
    assert_eq!(dev.ramsize, RAMSIZE);
    assert_eq!(dev.bus.t32(0), 0xb432f362, "reset vector");
    assert_eq!(dev.bus.t32(RAMBASE + 0x100), u32::from_le_bytes(code[0x100..0x104].try_into().unwrap()));
    assert_eq!(dev.bus.pcie[&H2D_MAILBOX_1_64], 1, "host ready");
    let host_cap = dev.bus.t32(SHARED + 84);
    assert_eq!(host_cap & 0xff, 7);
    assert!(host_cap & HOSTCAP_H2D_DAR != 0);
    // All control buffers and receive buffers are posted.
    assert_eq!(dev.bus.resp_bufs.len(), CTL_BUFFERS);
    assert_eq!(dev.bus.event_bufs.len(), CTL_BUFFERS);
    dev.console();
    assert!(dev.bus.log.iter().any(|l| l == "wifi-fw: wl0: ready"), "{:#?}", dev.bus.log);
    let ver = dev.preinit(&fw).unwrap();
    assert!(ver.contains("20.10.1001.4"));
    // CLM: 3000 bytes in 1400-byte chunks, BEGIN on the first, END on the last.
    let clm: Vec<_> = dev.bus.ioctls.iter().filter(|(_, i)| i.starts_with(b"clmload\0")).collect();
    assert_eq!(clm.len(), 3);
    let flag = |i: &Vec<u8>| u16::from_le_bytes([i[8], i[9]]);
    assert_eq!(flag(&clm[0].1), 0x1002);
    assert_eq!(flag(&clm[1].1), 0x1000);
    assert_eq!(flag(&clm[2].1), 0x1004);
    // start() routed MSI and unmasked the D2H doorbells before host-ready.
    assert_eq!(dev.bus.ready_with_msi, Some(true));
    assert_eq!(dev.bus.pcie[&MAILBOXMASK], 0xffff);
    dev.acknowledge_interrupt();
    dev.enable_events(&[69]).unwrap();
    // The ioctl's completion rang the doorbell; acknowledging clears it.
    assert_eq!(dev.acknowledge_interrupt(), 1);
    assert_eq!(dev.acknowledge_interrupt(), 0);
    let set = dev.bus.ioctls.iter().rev().find(|(c, i)| *c == control::SET_VAR && i.starts_with(b"event_msgs\0")).unwrap();
    assert_eq!(set.1[11 + 69 / 8] & (1 << (69 % 8)), 1 << (69 % 8));
    dev.set_int(C_UP, 1).unwrap();
    dev.set_power_save(true).unwrap();
    assert!(dev.bus.ioctls.iter().any(|(c, i)| *c == C_SET_PM && i[..4] == PM_FAST.to_le_bytes()));
    let ret = dev.bus.ioctls.iter().rev().find(|(c, i)| *c == control::SET_VAR && i.starts_with(b"pm2_sleep_ret\0")).unwrap();
    assert_eq!(ret.1[14..18], 2000u32.to_le_bytes());
    dev.set_power_save(false).unwrap();
    assert_eq!(dev.bus.ioctls.last().map(|(c, i)| (*c, i[..4].to_vec())), Some((C_SET_PM, PM_OFF.to_le_bytes().to_vec())));
    let seen = escan(&mut dev, 1_000_000_000).unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].ssid, b"home");
    assert_eq!(seen[1].rssi, -52);
    assert_eq!(join(&mut dev, b"home", Security::Wpa2Psk(b"correct horse"), parse_rsn(&seen[0].ies).as_ref(), 1_000_000_000).unwrap(), Joined::Authorized);
    let pmk = dev.bus.ioctls.iter().find(|(c, _)| *c == control::SET_WSEC_PMK).unwrap();
    assert_eq!(pmk.1.len(), 262);
    assert_eq!(&pmk.1[..4], &[32, 0, 0, 0]);
    assert_eq!(pmk.1[4..36], crate::pmk::wpa2_pmk(b"correct horse", b"home"));
    let wpaie = dev.bus.ioctls.iter().find(|(_, i)| i.starts_with(b"wpaie\0")).unwrap();
    // AP is MFP capable: our element asks for MFP capable too.
    assert_eq!(&wpaie.1[6..], &[48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0x80, 0][..]);
    assert_eq!(parse_rsn(&seen[0].ies).unwrap().caps, 0x80);
    let ssid = dev.bus.ioctls.iter().find(|(c, _)| *c == C_SET_SSID).unwrap();
    assert_eq!(&ssid.1[..8], &[4, 0, 0, 0, b'h', b'o', b'm', b'e']);
    assert_eq!(&ssid.1[36..42], &[0xff; 6]);
    assert!(matches!(join(&mut dev, b"x", Security::Wpa2Psk(b"short"), None, 1), Err(Error::Malformed)));
    // A failed attempt's events must not decide the next attempt.
    dev.bus.joins = 0;
    dev.bus.fail_first_join = true;
    assert!(matches!(join(&mut dev, b"home", Security::Wpa2Psk(b"correct horse"), None, 1_000_000_000).unwrap(), Joined::Failed { event: 46, status: 8, .. }));
    assert_eq!(join(&mut dev, b"home", Security::Wpa2Psk(b"correct horse"), None, 1_000_000_000).unwrap(), Joined::Authorized);
    let mut frame = vec![0u8; 14 + 300];
    frame[..6].copy_from_slice(&[0xff; 6]);
    frame[6..12].copy_from_slice(&[2, 0x11, 0x22, 0x33, 0x44, 0x55]);
    frame[12..14].copy_from_slice(&[0x08, 0x00]);
    frame[20] = 0x42;
    for _ in 0..100 {
        dev.send(&frame).unwrap();
        dev.poll().unwrap();
    }
    assert_eq!(dev.bus.sent.len(), 100);
    assert!(dev.bus.sent.iter().all(|f| *f == frame));
    assert_eq!(dev.tx_status_errors, 0);
    // Every control buffer was reposted after use.
    assert_eq!(dev.bus.resp_bufs.len(), CTL_BUFFERS);
    assert_eq!(dev.bus.event_bufs.len(), CTL_BUFFERS);
    // Small frames (ACKs, ping replies) take the small buffers first, so 320 can be in flight before a send
    // must wait for completions; the small frames' bytes reach the firmware intact.
    assert_eq!(dev.tx_in_flight(), 0);
    let mut small = frame[..14 + 60].to_vec();
    small[30] = 0x77;
    for _ in 0..TX_SMALL {
        dev.send(&small).unwrap();
    }
    for _ in 0..TX_BUFFERS {
        dev.send(&frame).unwrap();
    }
    assert_eq!(dev.tx_in_flight(), TX_SMALL + TX_BUFFERS);
    let (used, len) = dev.dma_used();
    assert!(used <= len, "DMA {used:#x} of {len:#x}");
    dev.poll().unwrap();
    assert_eq!(dev.tx_in_flight(), 0);
    assert!(dev.bus.sent.iter().any(|f| *f == small));
}
