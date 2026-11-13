// SPDX-License-Identifier: GPL-2.0-only
//! A fake arbiter with PMIC memory behind it, laid out as the v5 blocks are (see the crate root for sources).
//! It models write ownership, denial, failure, a status that is slow or never done, and records every
//! access to the channel blocks so tests can show what was and was not written.
use crate::*;
use std::collections::{HashMap, HashSet};
use std::vec::Vec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Read(u64),
    Write(u64, u32),
}

pub struct FakeArbiter {
    pub layout: Layout,
    pub version: u32,
    /// Channel map words and ownership words, by channel (APID).
    pub map: [u32; MAX_PERIPHS],
    pub owners: [u32; MAX_PERIPHS],
    /// PMIC memory by `ppid << 8 | low address byte`.
    pub pmic: HashMap<u32, u8>,
    /// Polls that read "not done" before a transaction finishes.
    pub busy_polls: u32,
    pub never_done: bool,
    /// Extra status bits (with DONE) every transaction reports; a nonzero value suppresses the data effect.
    pub fault_status: u32,
    /// Every access to a channel block (observer or read/write), in order.
    pub channel_log: Vec<Access>,
    pub pauses: u64,
    /// Peripherals that model the qpnp interrupt registers (`0x14` clear, `0x15` set, `0x16` clear enable, `0x18`).
    pub irq_ppids: HashSet<u16>,
    pub enabled: HashMap<u16, u8>,
    pub latched: HashMap<u16, u8>,
    pub acc_enable: HashMap<usize, bool>,
    pub arb_status: HashMap<usize, u8>,
    /// Every PMIC write the fake executed, in order: (key, value).
    pub pmic_writes: Vec<(u32, u8)>,
    /// PMIC addresses that silently ignore writes, to exercise read-back checks.
    pub ignore_writes: HashSet<u32>,
    /// LPG channels (PPIDs) whose enable control bits 7 and 5 take effect only when `0x47` is written, as on the phone.
    pub commit_on_sync: HashSet<u16>,
    pending_ctl: HashMap<u16, u8>,
    /// Refuse to map a channel page for a read-only look at a foreign channel.
    pub deny_map: bool,
    pending: HashMap<u64, u32>,
    rdata: HashMap<u64, [u32; 2]>,
    wdata: HashMap<u64, [u32; 2]>,
    polls: HashMap<u64, u32>,
}

impl FakeArbiter {
    pub fn new(version: u32) -> Self {
        FakeArbiter {
            layout: SDM845,
            version,
            map: [0; MAX_PERIPHS],
            owners: [0; MAX_PERIPHS],
            pmic: HashMap::new(),
            busy_polls: 0,
            never_done: false,
            fault_status: 0,
            channel_log: Vec::new(),
            pauses: 0,
            irq_ppids: HashSet::new(),
            enabled: HashMap::new(),
            latched: HashMap::new(),
            acc_enable: HashMap::new(),
            arb_status: HashMap::new(),
            pmic_writes: Vec::new(),
            ignore_writes: HashSet::new(),
            commit_on_sync: HashSet::new(),
            pending_ctl: HashMap::new(),
            deny_map: false,
            pending: HashMap::new(),
            rdata: HashMap::new(),
            wdata: HashMap::new(),
            polls: HashMap::new(),
        }
    }
    /// Map `ppid` to channel `apid`, owned for writes by `owner`.
    pub fn map_channel(&mut self, apid: usize, ppid: u16, owner: u8, irq_owner: bool) {
        self.map[apid] = ((ppid as u32) << 8) | if irq_owner { 1 << 24 } else { 0 } | 1;
        self.owners[apid] = owner as u32;
    }
    pub fn set(&mut self, slave: u8, address: u16, value: u8) {
        self.pmic.insert((ppid(slave, address) as u32) << 8 | (address & 0xff) as u32, value);
    }
    pub fn get(&self, slave: u8, address: u16) -> u8 {
        self.pmic.get(&((ppid(slave, address) as u32) << 8 | (address & 0xff) as u32)).copied().unwrap_or(0)
    }
    fn pmic_read(&self, key: u32) -> u8 {
        let (ppid, low) = ((key >> 8) as u16, (key & 0xff) as u8);
        if self.irq_ppids.contains(&ppid) {
            match low {
                0x15 => return self.enabled.get(&ppid).copied().unwrap_or(0),
                0x18 => return self.latched.get(&ppid).copied().unwrap_or(0),
                _ => {}
            }
        }
        self.pmic.get(&key).copied().unwrap_or(0)
    }
    fn pmic_write(&mut self, key: u32, value: u8) {
        self.pmic_writes.push((key, value));
        if self.ignore_writes.contains(&key) {
            return;
        }
        let (ppid, low) = ((key >> 8) as u16, (key & 0xff) as u8);
        if self.irq_ppids.contains(&ppid) {
            match low {
                0x14 => {
                    *self.latched.entry(ppid).or_insert(0) &= !value;
                    return;
                }
                0x15 => {
                    *self.enabled.entry(ppid).or_insert(0) |= value;
                    return;
                }
                0x16 => {
                    *self.enabled.entry(ppid).or_insert(0) &= !value;
                    return;
                }
                _ => {}
            }
        }
        if self.commit_on_sync.contains(&ppid) {
            if low == 0x46 {
                // Bits 7 and 5 wait for the sync; the others are live.
                self.pending_ctl.insert(ppid, value & 0xa0);
                let old = self.pmic.get(&key).copied().unwrap_or(0) & 0xa0;
                self.pmic.insert(key, old | value & !0xa0);
                return;
            }
            if low == 0x47 {
                let k = (ppid as u32) << 8 | 0x46;
                let live = self.pmic.get(&k).copied().unwrap_or(0) & !0xa0;
                self.pmic.insert(k, live | self.pending_ctl.get(&ppid).copied().unwrap_or(0));
            }
        }
        self.pmic.insert(key, value);
    }
    /// An edge on interrupt `bit` of `ppid`: latched, and visible to the arbiter if enabled at both levels.
    pub fn fire(&mut self, ppid: u16, bit: u8) {
        let mask = 1u8 << bit;
        if self.enabled.get(&ppid).copied().unwrap_or(0) & mask == 0 {
            return;
        }
        *self.latched.entry(ppid).or_insert(0) |= mask;
        for apid in 0..MAX_PERIPHS {
            if self.map[apid] != 0 && self.apid_ppid(apid) == ppid as u32 && self.acc_enable.get(&apid).copied().unwrap_or(false) {
                *self.arb_status.entry(apid).or_insert(0) |= mask;
            }
        }
    }
    pub fn channel_writes(&self) -> usize {
        self.channel_log.iter().filter(|a| matches!(a, Access::Write(..))).count()
    }
    fn apid_ppid(&self, apid: usize) -> u32 {
        (self.map[apid] >> 8) & 0xfff
    }
    fn finish(&mut self, channel: u64) {
        self.polls.insert(channel, 0);
    }
    fn status(&mut self, channel: u64) -> u32 {
        if !self.pending.contains_key(&channel) {
            return 0;
        }
        if self.never_done {
            return 0;
        }
        let polls = self.polls.entry(channel).or_insert(0);
        if *polls < self.busy_polls {
            *polls += 1;
            return 0;
        }
        STATUS_DONE | self.pending[&channel]
    }
}

impl Regs for FakeArbiter {
    fn read32(&mut self, address: u64) -> u32 {
        let l = self.layout;
        if address >= l.core && address < l.core + l.core_size {
            let off = address - l.core;
            if off == CORE_VERSION {
                return self.version;
            }
            if off >= CORE_CHANNEL_MAP && (off - CORE_CHANNEL_MAP) % 4 == 0 {
                return self.map.get(((off - CORE_CHANNEL_MAP) / 4) as usize).copied().unwrap_or(0);
            }
            return 0;
        }
        if address >= l.cnfg + CNFG_OWNERSHIP && address < l.cnfg + CNFG_OWNERSHIP + 4 * MAX_PERIPHS as u64 {
            return self.owners[((address - l.cnfg - CNFG_OWNERSHIP) / 4) as usize];
        }
        if address >= l.obsrvr && address < l.obsrvr + 0x10000 * 6 {
            self.channel_log.push(Access::Read(address));
            let channel = address & !0x7f;
            return match address & 0x7f {
                REG_STATUS => self.status(channel),
                REG_RDATA0 => self.rdata.get(&channel).map_or(0, |d| d[0]),
                REG_RDATA1 => self.rdata.get(&channel).map_or(0, |d| d[1]),
                _ => 0,
            };
        }
        if address >= l.intr && address < l.intr + INTR_EE_STRIDE * 6 {
            let (ee, word) = (((address - l.intr) / INTR_EE_STRIDE) as usize, (((address - l.intr) % INTR_EE_STRIDE) / 4) as usize);
            assert_eq!(ee, 0, "fake: only EE 0 has accumulated status");
            let mut bits = 0u32;
            for (&apid, &st) in &self.arb_status {
                if st != 0 && apid / 32 == word {
                    bits |= 1 << (apid % 32);
                }
            }
            return bits;
        }
        if address >= l.chnls && address < l.chnls + 0x10000 * MAX_PERIPHS as u64 {
            self.channel_log.push(Access::Read(address));
            let channel = address & !0xffff;
            let apid = ((address - l.chnls) / CHNL_APID_STRIDE) as usize;
            return match address & 0xffff {
                CHNL_ACC_ENABLE => self.acc_enable.get(&apid).copied().unwrap_or(false) as u32,
                CHNL_IRQ_STATUS => self.arb_status.get(&apid).copied().unwrap_or(0) as u32,
                REG_STATUS => self.status(channel),
                _ => 0,
            };
        }
        panic!("fake arbiter: read outside the modelled blocks at {address:#x}");
    }

    fn write32(&mut self, address: u64, value: u32) {
        let l = self.layout;
        if address >= l.obsrvr && address < l.obsrvr + 0x10000 * 6 {
            self.channel_log.push(Access::Write(address, value));
            assert_eq!(address & 0x7f, REG_CMD, "fake arbiter: observer write other than a command");
            let apid = (((address - l.obsrvr) & 0xffff) / OBS_APID_STRIDE) as usize;
            let channel = address & !0x7f;
            assert_eq!(value >> 27, OP_EXT_READL, "only extended read-long goes to an observer channel");
            let bytes = (value & 7) as usize + 1;
            let low = (value >> 4) & 0xff;
            let key = self.apid_ppid(apid) << 8 | low;
            let mut data = [0u8; 8];
            if self.fault_status == 0 {
                for (i, b) in data.iter_mut().enumerate().take(bytes) {
                    *b = self.pmic_read(key + i as u32);
                }
            }
            self.rdata.insert(channel, [u32::from_le_bytes(data[..4].try_into().unwrap()), u32::from_le_bytes(data[4..].try_into().unwrap())]);
            self.pending.insert(channel, self.fault_status);
            self.finish(channel);
            return;
        }
        if address >= l.chnls && address < l.chnls + 0x10000 * MAX_PERIPHS as u64 {
            self.channel_log.push(Access::Write(address, value));
            let apid = ((address - l.chnls) / CHNL_APID_STRIDE) as usize;
            let channel = address & !0xffff;
            match address & 0xffff {
                CHNL_ACC_ENABLE => {
                    self.acc_enable.insert(apid, value & 1 != 0);
                }
                CHNL_IRQ_CLEAR => {
                    *self.arb_status.entry(apid).or_insert(0) &= !(value as u8);
                }
                REG_WDATA0 => self.wdata.entry(channel).or_insert([0; 2])[0] = value,
                REG_WDATA1 => self.wdata.entry(channel).or_insert([0; 2])[1] = value,
                REG_CMD => {
                    assert_eq!(value >> 27, OP_EXT_WRITEL, "only extended write-long goes to a write channel");
                    let bytes = (value & 7) as usize + 1;
                    let low = (value >> 4) & 0xff;
                    let key = self.apid_ppid(apid) << 8 | low;
                    let w = self.wdata.get(&channel).copied().unwrap_or([0; 2]);
                    let mut data = [0u8; 8];
                    data[..4].copy_from_slice(&w[0].to_le_bytes());
                    data[4..].copy_from_slice(&w[1].to_le_bytes());
                    // The arbiter refuses a write from an EE that does not own the channel.
                    let denied = self.owners[apid] != 0;
                    if !denied && self.fault_status == 0 {
                        for (i, b) in data.iter().enumerate().take(bytes) {
                            self.pmic_write(key + i as u32, *b);
                        }
                    }
                    self.pending.insert(channel, if denied { STATUS_DENIED } else { self.fault_status });
                    self.finish(channel);
                }
                _ => {}
            }
            return;
        }
        panic!("fake arbiter: write outside the channel blocks at {address:#x}");
    }

    fn pause(&mut self) {
        self.pauses += 1;
    }

    fn map_channel(&mut self, _page: u64) -> bool {
        !self.deny_map
    }
}
