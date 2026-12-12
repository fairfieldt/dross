//! The ASIX AX88179 USB 3.0 Gigabit Ethernet adapter (0b95:1790; the VAIO PCG-C1MSX's network, behind a hub on a
//! USB 1.1 port), as Linux's drivers/net/usb/ax88179_178a.c drives it: what goes in its registers, how its bulk data
//! is framed, and what its interrupt endpoint says. Nothing here knows the host controller: the host gives register
//! access through vendor control requests (`Registers`) and moves the bulk data.
//!
//! Unproven: QEMU has no model of the chip, and no run on one has happened. Where this leaves Linux, it says so: no LED
//! setup (ax88179_led_setting only programs the LEDs from the EEPROM), no checksum offload (Linux's state after
//! `ethtool -K rx off tx off`, as usbd's CDC-ECM asks for none), every multicast frame accepted (as CDC-ECM's packet
//! filter), and no Wake-on-LAN.
use alloc::vec::Vec;
use core::ops::Range;

pub const VENDOR: u16 = 0x0b95;
pub const AX88179: u16 = 0x1790;
/// Linux drives the AX88178A with every one of the AX88179's functions.
pub const AX88178A: u16 = 0x178a;

/// Whether an interface is the adapter's: Linux binds the vendor interface (ff/ff/00) of these products only, so the
/// AX88179A's CDC configurations are left alone.
pub fn matches(vendor: u16, product: u16, class: u8, subclass: u8, protocol: u8) -> bool {
    vendor == VENDOR && matches!(product, AX88179 | AX88178A) && (class, subclass, protocol) == (0xff, 0xff, 0)
}

/// bRequest of the vendor requests (AX_ACCESS_*).
pub const ACCESS_MAC: u8 = 0x01;
pub const ACCESS_PHY: u8 = 0x02;
pub const ACCESS_EEPROM: u8 = 0x04;
/// The request ax88179_link_reset reads the TX FIFO's state with.
const FIFO_STATUS: u8 = 0x81;
const FIFO_STATUS_VALUE: u16 = 0x8c;
const FIFO_BUSY: u32 = 0x4000_0000;
/// The PHY's MDIO address.
pub const PHY_ID: u16 = 0x03;

/// MAC registers (wValue of ACCESS_MAC; wIndex is the length).
pub mod mac {
    pub const PHYSICAL_LINK_STATUS: u16 = 0x02;
    pub const USB_SS: u8 = 0x04;
    pub const USB_HS: u8 = 0x02;
    pub const RX_CTL: u16 = 0x0b;
    pub const RX_CTL_DROPCRCERR: u16 = 0x0100;
    pub const RX_CTL_IPE: u16 = 0x0200;
    pub const RX_CTL_START: u16 = 0x0080;
    pub const RX_CTL_AP: u16 = 0x0020;
    pub const RX_CTL_AB: u16 = 0x0008;
    pub const RX_CTL_AMALL: u16 = 0x0002;
    pub const RX_CTL_STOP: u16 = 0;
    pub const NODE_ID: u16 = 0x10;
    pub const MEDIUM_STATUS_MODE: u16 = 0x22;
    pub const MEDIUM_GIGAMODE: u16 = 0x01;
    pub const MEDIUM_FULL_DUPLEX: u16 = 0x02;
    pub const MEDIUM_EN_125MHZ: u16 = 0x08;
    pub const MEDIUM_RXFLOW_CTRLEN: u16 = 0x10;
    pub const MEDIUM_TXFLOW_CTRLEN: u16 = 0x20;
    pub const MEDIUM_RECEIVE_EN: u16 = 0x100;
    pub const MEDIUM_PS: u16 = 0x200;
    pub const MONITOR_MOD: u16 = 0x24;
    pub const MONITOR_MODE_RWMP: u8 = 0x04;
    pub const MONITOR_MODE_PMEPOL: u8 = 0x20;
    pub const MONITOR_MODE_PMETYPE: u8 = 0x40;
    pub const PHYPWR_RSTCTL: u16 = 0x26;
    pub const PHYPWR_RSTCTL_IPRL: u16 = 0x0020;
    pub const PHYPWR_RSTCTL_AT: u16 = 0x1000;
    pub const RX_BULKIN_QCTRL: u16 = 0x2e;
    pub const CLK_SELECT: u16 = 0x33;
    pub const CLK_SELECT_BCS: u8 = 0x01;
    pub const CLK_SELECT_ACS: u8 = 0x02;
    pub const CLK_SELECT_ULR: u8 = 0x08;
    pub const RXCOE_CTL: u16 = 0x34;
    pub const TXCOE_CTL: u16 = 0x35;
    pub const TXCOE_IP: u8 = 0x01;
    pub const PAUSE_WATERLVL_HIGH: u16 = 0x54;
    pub const PAUSE_WATERLVL_LOW: u16 = 0x55;
}

/// PHY registers (MII, and the PHY's own).
pub mod phy {
    pub const BMCR: u16 = 0x00;
    pub const BMCR_ANRESTART: u16 = 0x0200;
    pub const BMCR_ANENABLE: u16 = 0x1000;
    pub const MMD_CTRL: u16 = 0x0d;
    pub const MMD_DATA: u16 = 0x0e;
    pub const MMD_CTRL_NOINCR: u16 = 0x4000;
    pub const MMD_AN: u16 = 7;
    pub const AN_EEE_ADV: u16 = 60;
    pub const PHYSR: u16 = 0x11;
    pub const PHYSR_SMASK: u16 = 0xc000;
    pub const PHYSR_GIGA: u16 = 0x8000;
    pub const PHYSR_100: u16 = 0x4000;
    pub const PHYSR_FULL: u16 = 0x2000;
    pub const PHYSR_LINK: u16 = 0x0400;
    pub const PHYADDR: u16 = 0x19;
    pub const PAGE_SELECT: u16 = 0x1f;
    pub const PAGE0: u16 = 0;
    pub const PAGE3: u16 = 3;
}

/// RX_BULKIN_QCTRL's settings (AX88179_BULKIN_SIZE): SuperSpeed, high speed gigabit, high speed 100 Mb/s, and the
/// last for everything else, full speed among it.
const BULKIN_SIZE: [[u8; 5]; 4] = [
    [7, 0x4f, 0, 0x12, 0xff],
    [7, 0x20, 3, 0x16, 0xff],
    [7, 0xae, 7, 0x18, 0xff],
    [7, 0xcc, 0x4c, 0x18, 8],
];

/// The longest bulk IN transfer the adapter can fill with one batch of frames, for any setting above: Linux's
/// rx_urb_size, 1 KiB for each unit of the size byte, and 2 more.
pub const RX_MAX: usize = 1024 * (0x18 + 2);

/// The header in front of each frame sent, and the pad byte after one that would end on a packet boundary.
pub const TX_HEADER: usize = 8;
pub const TX_MAX: usize = TX_HEADER + 1514 + 1;

/// The setup packet of a vendor request to the device.
pub fn setup(input: bool, request: u8, value: u16, index: u16, len: u16) -> [u8; 8] {
    let ([v0, v1], [i0, i1], [l0, l1]) = (value.to_le_bytes(), index.to_le_bytes(), len.to_le_bytes());
    [if input { 0xc0 } else { 0x40 }, request, v0, v1, i0, i1, l0, l1]
}

/// The host's side: vendor requests on the default pipe, and time.
pub trait Registers {
    /// A vendor IN request (bmRequestType 0xc0); true if it read all of `into`.
    fn read(&mut self, request: u8, value: u16, index: u16, into: &mut [u8]) -> bool;
    /// A vendor OUT request (bmRequestType 0x40).
    fn write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> bool;
    fn sleep_ms(&mut self, ms: u64);
    fn now_ms(&mut self) -> u64;
}

/// Which register access failed, for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failed(pub &'static str);

struct Access<'a, R: Registers>(&'a mut R);

impl<R: Registers> Access<'_, R> {
    fn mac_write(&mut self, register: u16, data: &[u8], what: &'static str) -> Result<(), Failed> {
        self.0.write(ACCESS_MAC, register, data.len() as u16, data).then_some(()).ok_or(Failed(what))
    }
    fn mac_write16(&mut self, register: u16, value: u16, what: &'static str) -> Result<(), Failed> {
        self.mac_write(register, &value.to_le_bytes(), what)
    }
    fn mac_read<const N: usize>(&mut self, register: u16, what: &'static str) -> Result<[u8; N], Failed> {
        let mut b = [0; N];
        self.0.read(ACCESS_MAC, register, N as u16, &mut b).then_some(b).ok_or(Failed(what))
    }
    fn phy_read(&mut self, register: u16, what: &'static str) -> Result<u16, Failed> {
        let mut b = [0; 2];
        self.0.read(ACCESS_PHY, PHY_ID, register, &mut b).then_some(u16::from_le_bytes(b)).ok_or(Failed(what))
    }
    fn phy_write(&mut self, register: u16, value: u16, what: &'static str) -> Result<(), Failed> {
        self.0.write(ACCESS_PHY, PHY_ID, register, &value.to_le_bytes()).then_some(()).ok_or(Failed(what))
    }
}

/// What `bind` found and set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub mac: [u8; 6],
    /// The MAC address came from `seed`: the adapter's was not a unicast one.
    pub made_up: bool,
    /// RX_CTL while running (Linux's ax88179_set_multicast with every multicast frame accepted).
    pub rxctl: u16,
}

/// A unicast address that isn't all zeroes (is_valid_ether_addr).
pub fn valid_mac(mac: &[u8; 6]) -> bool {
    mac[0] & 1 == 0 && mac.iter().any(|&b| b != 0)
}

/// A locally administered unicast address from `seed`, for an adapter without a valid one (Linux picks a random one).
pub fn made_up_mac(seed: u64) -> [u8; 6] {
    let b = seed.to_le_bytes();
    let mut mac = [b[0], b[1], b[2], b[3], b[4], b[5]];
    mac[0] = mac[0] & !1 | 2;
    if !valid_mac(&mac) {
        mac[5] = 1;
    }
    mac
}

/// Sets the adapter up as Linux's ax88179_bind (ax88179_reset) and then usbnet's open (the receive mode) do: the PHY
/// powered and reset, the clocks on, auto-detach as the EEPROM says, the MAC address, receive on, EEE off and
/// autonegotiation restarted. The link comes up later: the interrupt endpoint says so (`link_change`), and
/// `link_reset` follows.
pub fn bind(r: &mut impl Registers, seed: u64) -> Result<Adapter, Failed> {
    let mut a = Access(r);
    a.mac_write16(mac::PHYPWR_RSTCTL, 0, "PHY power")?;
    a.mac_write16(mac::PHYPWR_RSTCTL, mac::PHYPWR_RSTCTL_IPRL, "PHY reset")?;
    a.0.sleep_ms(500);
    a.mac_write(mac::CLK_SELECT, &[mac::CLK_SELECT_ACS | mac::CLK_SELECT_BCS], "clocks")?;
    a.0.sleep_ms(200);
    // ax88179_auto_detach: on if EEPROM word 0x43 has bit 8 (and the EEPROM answers at all).
    let mut word = [0; 2];
    if a.0.read(ACCESS_EEPROM, 0x43, 1, &mut word) {
        let word = u16::from_le_bytes(word);
        if word != 0xffff && word & 0x0100 != 0 {
            let [clock] = a.mac_read::<1>(mac::CLK_SELECT, "auto-detach clocks")?;
            a.mac_write(mac::CLK_SELECT, &[clock | mac::CLK_SELECT_ULR], "auto-detach clocks")?;
            let power = u16::from_le_bytes(a.mac_read::<2>(mac::PHYPWR_RSTCTL, "auto-detach power")?);
            a.mac_write16(mac::PHYPWR_RSTCTL, power | mac::PHYPWR_RSTCTL_AT, "auto-detach power")?;
        }
    }
    let read = a.mac_read::<6>(mac::NODE_ID, "MAC address")?;
    let made_up = !valid_mac(&read);
    let address = if made_up { made_up_mac(seed) } else { read };
    a.mac_write(mac::NODE_ID, &address, "MAC address")?;
    a.mac_write(mac::RX_BULKIN_QCTRL, &BULKIN_SIZE[0], "bulk-in setting")?;
    a.mac_write(mac::PAUSE_WATERLVL_LOW, &[0x34], "pause level")?;
    a.mac_write(mac::PAUSE_WATERLVL_HIGH, &[0x52], "pause level")?;
    // Checksums are the network stack's: RX offload off, TX only the IP header's (ax88179_set_features' result
    // for `ethtool -K rx off tx off`).
    a.mac_write(mac::RXCOE_CTL, &[0], "RX checksum offload")?;
    a.mac_write(mac::TXCOE_CTL, &[mac::TXCOE_IP], "TX checksum offload")?;
    a.mac_write16(mac::RX_CTL, mac::RX_CTL_DROPCRCERR | mac::RX_CTL_IPE | mac::RX_CTL_START | mac::RX_CTL_AP
        | mac::RX_CTL_AMALL | mac::RX_CTL_AB, "receive control")?;
    a.mac_write(mac::MONITOR_MOD, &[mac::MONITOR_MODE_PMETYPE | mac::MONITOR_MODE_PMEPOL | mac::MONITOR_MODE_RWMP],
        "monitor mode")?;
    a.mac_write16(mac::MEDIUM_STATUS_MODE, mac::MEDIUM_RECEIVE_EN | mac::MEDIUM_TXFLOW_CTRLEN
        | mac::MEDIUM_RXFLOW_CTRLEN | mac::MEDIUM_FULL_DUPLEX | mac::MEDIUM_GIGAMODE, "medium mode")?;
    // ax88179_disable_eee, then EEE advertised as nothing (ax88179_ethtool_set_eee through the MMD).
    a.phy_write(phy::PAGE_SELECT, phy::PAGE3, "EEE off")?;
    a.phy_write(phy::PHYADDR, 0x3246, "EEE off")?;
    a.phy_write(phy::PAGE_SELECT, phy::PAGE0, "EEE off")?;
    a.phy_write(phy::MMD_CTRL, phy::MMD_AN, "EEE advertisement")?;
    a.phy_write(phy::MMD_DATA, phy::AN_EEE_ADV, "EEE advertisement")?;
    a.phy_write(phy::MMD_CTRL, phy::MMD_AN | phy::MMD_CTRL_NOINCR, "EEE advertisement")?;
    a.phy_write(phy::MMD_DATA, 0, "EEE advertisement")?;
    // mii_nway_restart.
    let control = a.phy_read(phy::BMCR, "autonegotiation")?;
    if control & phy::BMCR_ANENABLE != 0 {
        a.phy_write(phy::BMCR, control | phy::BMCR_ANRESTART, "autonegotiation")?;
    }
    let rxctl = mac::RX_CTL_START | mac::RX_CTL_AB | mac::RX_CTL_IPE | mac::RX_CTL_AMALL;
    a.mac_write16(mac::RX_CTL, rxctl, "receive mode")?;
    Ok(Adapter { mac: address, made_up, rxctl })
}

/// The medium mode and bulk-in setting for a link the PHY reports (PHYSR) on a USB link the adapter reports
/// (PHYSICAL_LINK_STATUS), as ax88179_link_reset picks them; None with no link. Also the link's Mb/s.
pub fn link_settings(physr: u16, usb: u8) -> Option<(u16, [u8; 5], u32)> {
    if physr & phy::PHYSR_LINK == 0 {
        return None;
    }
    let fast_usb = usb & (mac::USB_SS | mac::USB_HS) != 0;
    let mut mode = mac::MEDIUM_RECEIVE_EN | mac::MEDIUM_TXFLOW_CTRLEN | mac::MEDIUM_RXFLOW_CTRLEN;
    let (bulkin, mbps) = match physr & phy::PHYSR_SMASK {
        phy::PHYSR_GIGA => {
            mode |= mac::MEDIUM_GIGAMODE | mac::MEDIUM_EN_125MHZ;
            (if usb & mac::USB_SS != 0 { 0 } else if usb & mac::USB_HS != 0 { 1 } else { 3 }, 1000)
        }
        phy::PHYSR_100 => {
            mode |= mac::MEDIUM_PS;
            (if fast_usb { 2 } else { 3 }, 100)
        }
        _ => (3, 10),
    };
    if physr & phy::PHYSR_FULL != 0 {
        mode |= mac::MEDIUM_FULL_DUPLEX;
    }
    Some((mode, BULKIN_SIZE[bulkin], mbps))
}

/// The bulk IN transfer the adapter fills under a bulk-in setting (Linux's rx_urb_size).
pub fn rx_size(bulkin: &[u8; 5]) -> usize {
    1024 * (bulkin[3] as usize + 2)
}

/// What ax88179_link_reset does when the interrupt endpoint says the link came up: receive restarted until the TX
/// FIFO is empty (up to 100 ms, after which, as in Linux, the link is left down), then the medium mode and bulk-in
/// setting for the link's speed and the USB's. The link's Mb/s, or None if it is down after all.
pub fn link_reset(r: &mut impl Registers, adapter: &Adapter) -> Result<Option<u32>, Failed> {
    let mut a = Access(r);
    let end = a.0.now_ms() + 100;
    loop {
        a.mac_write16(mac::RX_CTL, 0, "receive restart")?;
        a.mac_write16(mac::RX_CTL, adapter.rxctl, "receive restart")?;
        let mut fifo = [0; 4];
        if !a.0.read(FIFO_STATUS, FIFO_STATUS_VALUE, 0, &mut fifo) {
            return Err(Failed("TX FIFO status"));
        }
        if u32::from_le_bytes(fifo) & FIFO_BUSY == 0 {
            break;
        }
        if a.0.now_ms() > end {
            return Ok(None);
        }
    }
    let [usb] = a.mac_read::<1>(mac::PHYSICAL_LINK_STATUS, "USB link status")?;
    let physr = a.phy_read(phy::PHYSR, "PHY status")?;
    let Some((mode, bulkin, mbps)) = link_settings(physr, usb) else { return Ok(None) };
    a.mac_write(mac::RX_BULKIN_QCTRL, &bulkin, "bulk-in setting")?;
    a.mac_write16(mac::MEDIUM_STATUS_MODE, mode, "medium mode")?;
    Ok(Some(mbps))
}

/// Receive off and the PHY powered down, for a driver that stops with the adapter still there (ax88179_stop, then
/// ax88179_unbind).
pub fn stop(r: &mut impl Registers) -> Result<(), Failed> {
    let mut a = Access(r);
    let mode = u16::from_le_bytes(a.mac_read::<2>(mac::MEDIUM_STATUS_MODE, "medium mode")?);
    a.mac_write16(mac::MEDIUM_STATUS_MODE, mode & !mac::MEDIUM_RECEIVE_EN, "medium mode")?;
    a.mac_write16(mac::RX_CTL, mac::RX_CTL_STOP, "receive stop")?;
    a.mac_write(mac::CLK_SELECT, &[0], "clocks")?;
    a.mac_write16(mac::PHYPWR_RSTCTL, 0, "PHY power")
}

/// The interrupt endpoint's report (ax88179_status): the link's state, from 8 bytes or more.
pub fn link_change(report: &[u8]) -> Option<bool> {
    let word = u32::from_le_bytes(report.get(..4)?.try_into().ok()?);
    (report.len() >= 8).then_some(word & 1 << 16 != 0)
}

const RX_CRC_ERR: u32 = 1 << 29;
const RX_DROP_ERR: u32 = 1 << 31;

/// The frames in one bulk IN transfer, and how many the adapter marked bad.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Received {
    pub frames: Vec<Range<usize>>,
    pub errors: u32,
}

/// Where the Ethernet frames are in a bulk IN transfer, as ax88179_rx_fixup reads it: frames from the start, each
/// after a 2-byte pad and rounded up to 8 bytes; a 4-byte header for each (and dummy ones of length 0) from an
/// offset; and at the very end the count of headers and that offset. A batch that doesn't add up ends where it
/// stops adding up.
pub fn rx_frames(buf: &[u8]) -> Received {
    let mut out = Received::default();
    let Some(end) = buf.len().checked_sub(4) else { return out };
    let trailer = u32::from_le_bytes(buf[end..].try_into().unwrap());
    let (count, headers) = ((trailer & 0xffff) as usize, (trailer >> 16) as usize);
    if count == 0 || count * 4 + headers > end {
        return out;
    }
    let (mut at, mut left) = (0, headers);
    for i in 0..count {
        let header = u32::from_le_bytes(buf[headers + 4 * i..][..4].try_into().unwrap());
        let len = (header >> 16 & 0x1fff) as usize;
        let padded = (len + 7) & 0xfff8;
        if len == 0 {
            continue;
        }
        if padded > left {
            break;
        }
        if header & (RX_CRC_ERR | RX_DROP_ERR) != 0 || len < 2 + 14 {
            out.errors += 1;
        } else {
            out.frames.push(at + 2..at + len);
        }
        at += padded;
        left -= padded;
        if left == 0 {
            break;
        }
    }
    out
}

/// A frame to send, as ax88179_tx_fixup and usbnet frame it: an 8-byte header (the length; no segmentation), and a
/// pad byte, flagged in the header, if the transfer would otherwise end on a packet boundary and want a zero-length
/// packet.
pub fn tx_frame(frame: &[u8], max_packet: u16) -> Vec<u8> {
    let pad = max_packet > 0 && (frame.len() + TX_HEADER) % max_packet as usize == 0;
    let mut out = Vec::with_capacity(frame.len() + TX_HEADER + 1);
    out.extend_from_slice(&(frame.len() as u32).to_le_bytes());
    out.extend_from_slice(&(if pad { 0x8000_8000u32 } else { 0 }).to_le_bytes());
    out.extend_from_slice(frame);
    if pad {
        out.push(0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{collections::BTreeMap, vec};

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Op {
        Write(u8, u16, u16, Vec<u8>),
        Read(u8, u16, u16, usize),
        Sleep(u64),
    }

    #[derive(Default)]
    struct Fake {
        ops: Vec<Op>,
        reads: BTreeMap<(u8, u16, u16), Vec<u8>>,
        /// Reads of the TX FIFO state, in turn (the last repeats).
        fifo: Vec<u32>,
        clock: u64,
        fail_write: Option<(u8, u16)>,
    }

    impl Registers for Fake {
        fn read(&mut self, request: u8, value: u16, index: u16, into: &mut [u8]) -> bool {
            self.ops.push(Op::Read(request, value, index, into.len()));
            self.clock += 1;
            if request == FIFO_STATUS {
                let v = if self.fifo.len() > 1 { self.fifo.remove(0) } else { self.fifo.first().copied().unwrap_or(0) };
                into.copy_from_slice(&v.to_le_bytes());
                return true;
            }
            match self.reads.get(&(request, value, index)) {
                Some(b) if b.len() == into.len() => {
                    into.copy_from_slice(b);
                    true
                }
                _ => false,
            }
        }
        fn write(&mut self, request: u8, value: u16, index: u16, data: &[u8]) -> bool {
            self.ops.push(Op::Write(request, value, index, data.to_vec()));
            self.clock += 1;
            self.fail_write != Some((request, value))
        }
        fn sleep_ms(&mut self, ms: u64) {
            self.ops.push(Op::Sleep(ms));
            self.clock += ms;
        }
        fn now_ms(&mut self) -> u64 {
            self.clock
        }
    }

    fn mac_w(register: u16, data: &[u8]) -> Op {
        Op::Write(ACCESS_MAC, register, data.len() as u16, data.to_vec())
    }

    fn phy_w(register: u16, value: u16) -> Op {
        Op::Write(ACCESS_PHY, PHY_ID, register, value.to_le_bytes().to_vec())
    }

    const MAC: [u8; 6] = [0x00, 0x0e, 0xc6, 0x12, 0x34, 0x56];

    fn adapter() -> Fake {
        let mut f = Fake::default();
        f.reads.insert((ACCESS_MAC, mac::NODE_ID, 6), MAC.to_vec());
        f.reads.insert((ACCESS_PHY, PHY_ID, phy::BMCR), 0x1140u16.to_le_bytes().to_vec());
        f
    }

    #[test]
    fn interface_match() {
        assert!(matches(0x0b95, 0x1790, 0xff, 0xff, 0));
        assert!(matches(0x0b95, 0x178a, 0xff, 0xff, 0));
        // An AX88179A's CDC-NCM configuration, and another ASIX product.
        assert!(!matches(0x0b95, 0x1790, 2, 0x0d, 0));
        assert!(!matches(0x0b95, 0x7720, 0xff, 0xff, 0));
    }

    #[test]
    fn setup_packets() {
        assert_eq!(setup(true, ACCESS_MAC, mac::NODE_ID, 6, 6), [0xc0, 1, 0x10, 0, 6, 0, 6, 0]);
        assert_eq!(setup(false, ACCESS_PHY, PHY_ID, phy::BMCR, 2), [0x40, 2, 3, 0, 0, 0, 2, 0]);
    }

    #[test]
    fn bind_follows_linux_reset() {
        let mut f = adapter();
        let a = bind(&mut f, 0).unwrap();
        assert_eq!(a, Adapter { mac: MAC, made_up: false, rxctl: 0x028a });
        let rx = (mac::RX_CTL_DROPCRCERR | mac::RX_CTL_IPE | mac::RX_CTL_START | mac::RX_CTL_AP | mac::RX_CTL_AMALL
            | mac::RX_CTL_AB).to_le_bytes();
        let medium = (mac::MEDIUM_RECEIVE_EN | mac::MEDIUM_TXFLOW_CTRLEN | mac::MEDIUM_RXFLOW_CTRLEN
            | mac::MEDIUM_FULL_DUPLEX | mac::MEDIUM_GIGAMODE).to_le_bytes();
        assert_eq!(f.ops, vec![
            mac_w(mac::PHYPWR_RSTCTL, &[0, 0]),
            mac_w(mac::PHYPWR_RSTCTL, &[0x20, 0]),
            Op::Sleep(500),
            mac_w(mac::CLK_SELECT, &[3]),
            Op::Sleep(200),
            // No EEPROM answer: no auto-detach.
            Op::Read(ACCESS_EEPROM, 0x43, 1, 2),
            Op::Read(ACCESS_MAC, mac::NODE_ID, 6, 6),
            mac_w(mac::NODE_ID, &MAC),
            mac_w(mac::RX_BULKIN_QCTRL, &[7, 0x4f, 0, 0x12, 0xff]),
            mac_w(mac::PAUSE_WATERLVL_LOW, &[0x34]),
            mac_w(mac::PAUSE_WATERLVL_HIGH, &[0x52]),
            mac_w(mac::RXCOE_CTL, &[0]),
            mac_w(mac::TXCOE_CTL, &[1]),
            mac_w(mac::RX_CTL, &rx),
            mac_w(mac::MONITOR_MOD, &[0x64]),
            mac_w(mac::MEDIUM_STATUS_MODE, &medium),
            phy_w(phy::PAGE_SELECT, 3),
            phy_w(phy::PHYADDR, 0x3246),
            phy_w(phy::PAGE_SELECT, 0),
            phy_w(phy::MMD_CTRL, 7),
            phy_w(phy::MMD_DATA, 60),
            phy_w(phy::MMD_CTRL, 0x4007),
            phy_w(phy::MMD_DATA, 0),
            Op::Read(ACCESS_PHY, PHY_ID, phy::BMCR, 2),
            phy_w(phy::BMCR, 0x1340),
            mac_w(mac::RX_CTL, &0x028au16.to_le_bytes()),
        ]);
    }

    #[test]
    fn auto_detach_as_the_eeprom_says() {
        let mut f = adapter();
        f.reads.insert((ACCESS_EEPROM, 0x43, 1), 0x0100u16.to_le_bytes().to_vec());
        f.reads.insert((ACCESS_MAC, mac::CLK_SELECT, 1), vec![3]);
        f.reads.insert((ACCESS_MAC, mac::PHYPWR_RSTCTL, 2), 0x0020u16.to_le_bytes().to_vec());
        bind(&mut f, 0).unwrap();
        assert!(f.ops.contains(&mac_w(mac::CLK_SELECT, &[0x0b])));
        assert!(f.ops.contains(&mac_w(mac::PHYPWR_RSTCTL, &0x1020u16.to_le_bytes())));
        // An erased EEPROM leaves it off.
        let mut f = adapter();
        f.reads.insert((ACCESS_EEPROM, 0x43, 1), vec![0xff, 0xff]);
        bind(&mut f, 0).unwrap();
        assert!(!f.ops.iter().any(|op| matches!(op, Op::Read(ACCESS_MAC, mac::CLK_SELECT, ..))));
    }

    #[test]
    fn bad_addresses_are_replaced() {
        for bad in [[0; 6], [0xff; 6], [0x01, 0, 0x5e, 0, 0, 1]] {
            let mut f = adapter();
            f.reads.insert((ACCESS_MAC, mac::NODE_ID, 6), bad.to_vec());
            let a = bind(&mut f, 0x1122_3344_5566).unwrap();
            assert!(a.made_up && valid_mac(&a.mac) && a.mac[0] & 2 != 0, "{bad:02x?} -> {:02x?}", a.mac);
            assert!(f.ops.contains(&mac_w(mac::NODE_ID, &a.mac)));
        }
        assert!(valid_mac(&made_up_mac(0)));
        // Autonegotiation off: not restarted.
        let mut f = adapter();
        f.reads.insert((ACCESS_PHY, PHY_ID, phy::BMCR), 0x0140u16.to_le_bytes().to_vec());
        bind(&mut f, 0).unwrap();
        assert!(!f.ops.iter().any(|op| matches!(op, Op::Write(ACCESS_PHY, _, phy::BMCR, _))));
    }

    #[test]
    fn bind_stops_at_a_failed_write() {
        let mut f = adapter();
        f.fail_write = Some((ACCESS_MAC, mac::CLK_SELECT));
        assert_eq!(bind(&mut f, 0), Err(Failed("clocks")));
        // A missing MAC address read.
        let mut f = adapter();
        f.reads.remove(&(ACCESS_MAC, mac::NODE_ID, 6));
        assert_eq!(bind(&mut f, 0), Err(Failed("MAC address")));
    }

    #[test]
    fn link_settings_by_speed() {
        let full = phy::PHYSR_LINK | phy::PHYSR_FULL;
        let base = mac::MEDIUM_RECEIVE_EN | mac::MEDIUM_TXFLOW_CTRLEN | mac::MEDIUM_RXFLOW_CTRLEN;
        // Full-speed USB (the VAIO's OHCI): the last setting at every Ethernet speed.
        let giga = base | mac::MEDIUM_GIGAMODE | mac::MEDIUM_EN_125MHZ | mac::MEDIUM_FULL_DUPLEX;
        assert_eq!(link_settings(full | phy::PHYSR_GIGA, 0), Some((giga, [7, 0xcc, 0x4c, 0x18, 8], 1000)));
        assert_eq!(link_settings(full | phy::PHYSR_100, 0),
            Some((base | mac::MEDIUM_PS | mac::MEDIUM_FULL_DUPLEX, [7, 0xcc, 0x4c, 0x18, 8], 100)));
        assert_eq!(link_settings(phy::PHYSR_LINK, 0), Some((base, [7, 0xcc, 0x4c, 0x18, 8], 10)));
        // Faster USB.
        assert_eq!(link_settings(full | phy::PHYSR_GIGA, mac::USB_SS).unwrap().1, [7, 0x4f, 0, 0x12, 0xff]);
        assert_eq!(link_settings(full | phy::PHYSR_GIGA, mac::USB_HS).unwrap().1, [7, 0x20, 3, 0x16, 0xff]);
        assert_eq!(link_settings(full | phy::PHYSR_100, mac::USB_HS).unwrap().1, [7, 0xae, 7, 0x18, 0xff]);
        assert_eq!(link_settings(phy::PHYSR_GIGA | phy::PHYSR_FULL, 0), None);
        assert_eq!(rx_size(&[7, 0xcc, 0x4c, 0x18, 8]), RX_MAX);
        assert!(BULKIN_SIZE.iter().all(|b| rx_size(b) <= RX_MAX));
    }

    #[test]
    fn link_reset_sets_the_link_up() {
        let mut f = adapter();
        let a = bind(&mut f, 0).unwrap();
        f.ops.clear();
        f.fifo = vec![FIFO_BUSY, 0];
        f.reads.insert((ACCESS_MAC, mac::PHYSICAL_LINK_STATUS, 1), vec![0]);
        f.reads.insert((ACCESS_PHY, PHY_ID, phy::PHYSR), (phy::PHYSR_LINK | phy::PHYSR_FULL | phy::PHYSR_100)
            .to_le_bytes().to_vec());
        assert_eq!(link_reset(&mut f, &a), Ok(Some(100)));
        let restarts = f.ops.iter().filter(|op| **op == mac_w(mac::RX_CTL, &[0, 0])).count();
        assert_eq!(restarts, 2);
        assert!(f.ops.contains(&mac_w(mac::RX_BULKIN_QCTRL, &[7, 0xcc, 0x4c, 0x18, 8])));
        assert_eq!(f.ops.last(), Some(&mac_w(mac::MEDIUM_STATUS_MODE, &0x0332u16.to_le_bytes())));
        // No link after all: nothing set.
        f.ops.clear();
        f.reads.insert((ACCESS_PHY, PHY_ID, phy::PHYSR), 0u16.to_le_bytes().to_vec());
        assert_eq!(link_reset(&mut f, &a), Ok(None));
        assert!(!f.ops.iter().any(|op| matches!(op, Op::Write(ACCESS_MAC, mac::MEDIUM_STATUS_MODE, ..))));
        // A TX FIFO that never empties: left down after 100 ms, as Linux leaves it.
        f.ops.clear();
        f.fifo = vec![FIFO_BUSY];
        assert_eq!(link_reset(&mut f, &a), Ok(None));
        assert!(!f.ops.iter().any(|op| matches!(op, Op::Write(ACCESS_MAC, mac::RX_BULKIN_QCTRL, ..))));
    }

    #[test]
    fn stop_turns_receive_and_phy_off() {
        let mut f = adapter();
        f.reads.insert((ACCESS_MAC, mac::MEDIUM_STATUS_MODE, 2), 0x0133u16.to_le_bytes().to_vec());
        stop(&mut f).unwrap();
        assert_eq!(f.ops[1..], [
            mac_w(mac::MEDIUM_STATUS_MODE, &0x0033u16.to_le_bytes()),
            mac_w(mac::RX_CTL, &[0, 0]),
            mac_w(mac::CLK_SELECT, &[0]),
            mac_w(mac::PHYPWR_RSTCTL, &[0, 0]),
        ]);
    }

    #[test]
    fn interrupt_reports() {
        assert_eq!(link_change(&[0, 0, 1, 0, 0, 0, 0, 0]), Some(true));
        assert_eq!(link_change(&[0xff, 0xff, 0, 0xff, 0, 0, 0, 0]), Some(false));
        assert_eq!(link_change(&[0, 0, 1, 0]), None);
    }

    /// A batch as the adapter's current firmware lays it out: each frame after a 2-byte pad, rounded up to 8, then a
    /// header and a dummy header per frame, 4 bytes of padding, and the count and offset.
    fn batch(frames: &[(&[u8], u32)]) -> Vec<u8> {
        let mut b = Vec::new();
        let mut headers = Vec::new();
        for (frame, flags) in frames {
            b.extend_from_slice(&[0, 0]);
            b.extend_from_slice(frame);
            while b.len() % 8 != 0 {
                b.push(0xee);
            }
            headers.push(((frame.len() as u32 + 2) << 16) | flags);
            headers.push(RX_DROP_ERR);
        }
        let offset = b.len() as u32;
        for h in &headers {
            b.extend_from_slice(&h.to_le_bytes());
        }
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&((offset << 16) | headers.len() as u32).to_le_bytes());
        b
    }

    #[test]
    fn rx_batches() {
        let one = [0x11u8; 60];
        let two = [0x22u8; 1514];
        let three = [0x33u8; 64];
        let b = batch(&[(&one, 0), (&two, 0), (&three, 0)]);
        let r = rx_frames(&b);
        assert_eq!(r.errors, 0);
        let got: Vec<&[u8]> = r.frames.iter().map(|f| &b[f.clone()]).collect();
        assert_eq!(got, vec![&one[..], &two[..], &three[..]]);
        // A CRC error and a runt are counted and skipped; the rest still come.
        let runt = [0x44u8; 10];
        let b = batch(&[(&one, RX_CRC_ERR), (&runt, 0), (&three, 0)]);
        let r = rx_frames(&b);
        assert_eq!((r.errors, r.frames.len()), (2, 1));
        assert_eq!(&b[r.frames[0].clone()], &three[..]);
        // Nothing, too little, a header array past the end, and a frame past the headers.
        assert_eq!(rx_frames(&[]), Received::default());
        assert_eq!(rx_frames(&[0, 0, 0, 0]), Received::default());
        let mut b = batch(&[(&one, 0)]);
        let n = b.len();
        b[n - 2..].copy_from_slice(&0xfff0u16.to_le_bytes());
        assert_eq!(rx_frames(&b), Received::default());
        let mut b = batch(&[(&one, 0), (&three, 0)]);
        let at = 64 + 72 + 8;
        b[at + 2..at + 4].copy_from_slice(&(2000u16 + 2).to_le_bytes());
        let r = rx_frames(&b);
        assert_eq!(r.frames.len(), 1);
    }

    #[test]
    fn tx_framing() {
        let f = tx_frame(&[0xab; 60], 64);
        assert_eq!(f.len(), 68);
        assert_eq!(f[..8], [60, 0, 0, 0, 0, 0, 0, 0]);
        // 56 + 8 = 64 bytes would end on a full-speed packet boundary: one pad byte, flagged.
        let f = tx_frame(&[0xab; 56], 64);
        assert_eq!(f.len(), 65);
        assert_eq!(f[..8], [56, 0, 0, 0, 0, 0x80, 0, 0x80]);
        assert_eq!(f[64], 0);
        // The same frame on a high-speed endpoint needs none.
        assert_eq!(tx_frame(&[0xab; 56], 512).len(), 64);
        assert!(tx_frame(&[0; 1514], 64).len() <= TX_MAX);
    }
}
