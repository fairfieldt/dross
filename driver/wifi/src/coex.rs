// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2018-2019 Realtek Corporation
// Copyright(c) 2026 Tom Fairfield
//! RTL8822C's indirect LTE/Wi-Fi/Bluetooth grants for a bounded passive receiver.
//! Based on rtw8822c_coex_cfg_rfe_type and rtw_coex_set_ant_path in rtw88.
use crate::{Io, Result, poll32};
fn read(io: &mut impl Io, address: u16, deadline: u64) -> Result<u32> {
    poll32(io, 0x1700, 1 << 29, 1 << 29, 10_000, deadline)?;
    io.write32(0x1700, 0x800f_0000 | address as u32);
    Ok(io.read32(0x1708))
}
fn write(io: &mut impl Io, address: u16, value: u32, deadline: u64) -> Result<()> {
    poll32(io, 0x1700, 1 << 29, 1 << 29, 10_000, deadline)?;
    io.write32(0x1704, value);
    io.write32(0x1700, 0xc00f_0000 | address as u32);
    Ok(())
}
#[derive(Debug)]
pub struct Snapshot {
    owner: u8,
    control: u32,
    wifi: u32,
    bluetooth: u32,
}
impl Snapshot {
    /// Restore shared grants even if one indirect write fails. Caller keeps MAC
    /// powered and supplies a separate cleanup deadline.
    pub fn restore(&self, io: &mut impl Io, deadline: u64) -> Result<()> {
        let a = write(io, 0xa0, self.wifi, deadline);
        let b = write(io, 0xa4, self.bluetooth, deadline);
        let c = write(io, 0x38, self.control, deadline);
        io.update8(0x73, 4, self.owner & 4);
        a.and(b).and(c)
    }
}
/// Use Linux's 5 GHz antenna path: GNT_WL software high, GNT_BT hardware PTA,
/// path ownership Wi-Fi. In 2.4 GHz the native driver has no Bluetooth stack;
/// use the Wi-Fi-only path with BT software low for this bounded receive test.
/// All prior shared-register values are returned for restoration.
pub fn receive_path(io: &mut impl Io, channel: u8, deadline: u64) -> Result<Snapshot> {
    let state = Snapshot {
        owner: io.read8(0x73),
        control: read(io, 0x38, deadline)?,
        wifi: read(io, 0xa0, deadline)?,
        bluetooth: read(io, 0xa4, deadline)?,
    };
    let result = (|| {
        write(io, 0xa0, (state.wifi & !0xffff) | 0xffff, deadline)?;
        write(io, 0xa4, (state.bluetooth & !0xffff) | 0xffff, deadline)?;
        let bt = if channel > 14 { 0 } else { 0x4400 };
        let control = (state.control & !(0xff00 | 0x80)) | 0x3300 | bt;
        write(io, 0x38, control, deadline)?;
        io.update8(0x73, 4, 4);
        Ok(())
    })();
    if let Err(error) = result {
        let cleanup = io.now_us().saturating_add(100_000);
        let _ = state.restore(io, cleanup);
        return Err(error);
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_io::Mock;
    use std::collections::BTreeMap;
    struct Device {
        io: Mock,
        indirect: BTreeMap<u16, u32>,
        stuck: bool,
    }
    impl Default for Device {
        fn default() -> Self {
            let mut io = Mock::default();
            io.write8(0x73, 0x91);
            Self {
                io,
                indirect: BTreeMap::from([(0x38, 0x1234_5678), (0xa0, 0xabcde123), (0xa4, 0x98765432)]),
                stuck: false,
            }
        }
    }
    impl Io for Device {
        fn read8(&self, r: u16) -> u8 {
            self.io.read8(r)
        }
        fn read16(&self, r: u16) -> u16 {
            self.io.read16(r)
        }
        fn read32(&self, r: u16) -> u32 {
            if r == 0x1700 { if self.stuck { 0 } else { 1 << 29 } } else { self.io.read32(r) }
        }
        fn write8(&mut self, r: u16, v: u8) {
            self.io.write8(r, v)
        }
        fn write16(&mut self, r: u16, v: u16) {
            self.io.write16(r, v)
        }
        fn write32(&mut self, r: u16, v: u32) {
            self.io.write32(r, v);
            if r == 0x1700 {
                let address = v as u16;
                if v & 0xc0000000 == 0xc0000000 {
                    self.indirect.insert(address, self.io.read32(0x1704));
                } else {
                    self.io.write32(0x1708, *self.indirect.get(&address).unwrap_or(&0));
                }
            }
        }
        fn now_us(&self) -> u64 {
            self.io.now_us()
        }
        fn delay_us(&mut self, us: u32) {
            self.io.delay_us(us)
        }
    }
    #[test]
    fn passive_path_sets_upstream_grants_and_restores_every_shared_register() {
        for channel in [1, 48] {
            let mut d = Device::default();
            let old = d.indirect.clone();
            let snapshot = receive_path(&mut d, channel, 1000).unwrap();
            let control = d.indirect[&0x38];
            assert_eq!(control & 0x3300, 0x3300);
            assert_eq!(control & 0xcc00, if channel > 14 { 0 } else { 0x4400 });
            assert_eq!(control & 0x80, 0);
            assert_eq!(d.indirect[&0xa0], 0xabcdffff);
            assert_eq!(d.indirect[&0xa4], 0x9876ffff);
            assert_eq!(d.read8(0x73), 0x95);
            snapshot.restore(&mut d, 1000).unwrap();
            assert_eq!(d.indirect, old);
            assert_eq!(d.read8(0x73), 0x91);
        }
    }
    #[test]
    fn failed_shared_register_restore_still_restores_owner_and_obeys_deadline() {
        let mut d = Device::default();
        let snapshot = receive_path(&mut d, 48, 1000).unwrap();
        d.stuck = true;
        assert!(snapshot.restore(&mut d, 1000).is_err());
        assert!(d.now_us() <= 1000);
        assert_eq!(d.read8(0x73), 0x91);
    }
}
