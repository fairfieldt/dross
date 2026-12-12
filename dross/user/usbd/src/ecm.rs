//! CDC-ECM configuration and MAC-string parsing, independent of controller access.
//! Descriptor facts: USB CDC Ethernet Networking Control Model; Linux cdc_ether.c.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub number: u8,
    pub mps: u16,
    pub burst: u8,
    pub interval: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub value: u8,
    pub control: u8,
    pub data: u8,
    pub alternate: u8,
    pub mac_string: u8,
    pub input: Endpoint,
    pub output: Endpoint,
    pub notify: Endpoint,
}

fn descriptors(mut b: &[u8], mut visit: impl FnMut(&[u8]) -> Option<()>) -> Option<()> {
    while !b.is_empty() {
        let len = *b.first()? as usize;
        if len < 2 {
            return None;
        }
        visit(b.get(..len)?)?;
        b = &b[len..];
    }
    Some(())
}

fn endpoint(d: &[u8]) -> Option<Endpoint> {
    if d.len() < 7 || d[2] & 0xf == 0 {
        return None;
    }
    let mps = u16::from_le_bytes([d[4], d[5]]) & 0x7ff;
    if mps == 0 || mps > 1024 || !mps.is_power_of_two() {
        return None;
    }
    Some(Endpoint {
        number: d[2] & 15,
        mps,
        burst: 0,
        interval: d[6],
    })
}

impl Config {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 9 || bytes[0] != 9 || bytes[1] != 2 || bytes[5] == 0 {
            return None;
        }
        let len = u16::from_le_bytes([bytes[2], bytes[3]]) as usize;
        let bytes = bytes.get(..len)?;
        let mut current = None;
        let (mut control, mut data, mut mac, mut segment, mut notify) =
            (None, None, None, None, None);
        descriptors(bytes, |d| {
            match d[1] {
                4 => {
                    if d.len() < 9 {
                        return None;
                    }
                    current = Some(d[2]);
                    if d[3] == 0 && d[5..8] == [2, 6, 0] {
                        if control.replace(d[2]).is_some() {
                            return None;
                        }
                    }
                }
                0x24 if current == control && control.is_some() => match *d.get(2)? {
                    6 => {
                        if d.len() != 5 || Some(d[3]) != control {
                            return None;
                        }
                        data = Some(d[4]);
                    }
                    15 => {
                        if d.len() < 13 {
                            return None;
                        }
                        mac = Some(d[3]);
                        segment = Some(u16::from_le_bytes([d[8], d[9]]));
                    }
                    _ => {}
                },
                5 if current == control
                    && control.is_some()
                    && d.len() >= 7
                    && d[2] & 0x80 != 0
                    && d[3] & 3 == 3 =>
                {
                    notify = Some(endpoint(d)?);
                }
                _ => {}
            }
            Some(())
        })?;
        let (control, data, mac_string, notify) = (control?, data?, mac?, notify?);
        if control == data || mac_string == 0 || segment? < 1514 {
            return None;
        }
        let (mut active, mut alternate, mut input, mut output, mut last) =
            (false, 0, None, None, None);
        descriptors(bytes, |d| {
            match d[1] {
                4 => {
                    if d.len() < 9 {
                        return None;
                    }
                    active = d[2] == data && d[5] == 10 && d[3] != 0;
                    if active {
                        if input.is_some() || output.is_some() {
                            return None;
                        }
                        alternate = d[3];
                    }
                    last = None;
                }
                5 if active && d.len() >= 7 && d[3] & 3 == 2 => {
                    let ep = endpoint(d)?;
                    let dir = d[2] & 0x80 != 0;
                    let target = if dir { &mut input } else { &mut output };
                    if target.replace(ep).is_some() {
                        return None;
                    }
                    last = Some(dir);
                }
                0x30 if active => {
                    let ep = if last.take()? {
                        input.as_mut()?
                    } else {
                        output.as_mut()?
                    };
                    ep.burst = *d.get(2)?;
                    if ep.burst > 15 {
                        return None;
                    }
                }
                _ => {}
            }
            Some(())
        })?;
        let input = input?;
        if input.number == notify.number || notify.mps < 8 {
            return None;
        }
        Some(Self {
            value: bytes[5],
            control,
            data,
            alternate,
            mac_string,
            input,
            output: output?,
            notify,
        })
    }
}

pub fn mac_string(bytes: &[u8]) -> Option<[u8; 6]> {
    if bytes.len() < 26 || bytes[0] != 26 || bytes[1] != 3 {
        return None;
    }
    let mut mac = [0u8; 6];
    for (index, pair) in bytes[2..26].chunks_exact(4).enumerate() {
        if pair[1] != 0 || pair[3] != 0 {
            return None;
        }
        let nibble = |c| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        };
        mac[index] = nibble(pair[0])? << 4 | nibble(pair[2])?;
    }
    if mac[0] & 1 != 0 || mac == [0; 6] {
        return None;
    }
    Some(mac)
}

/// What a CDC notification on the ECM function's interrupt endpoint says (CDC 1.2 6.3.3 and 6.3.7; ECM 1.2 6.3):
/// NETWORK_CONNECTION's wValue, or CONNECTION_SPEED_CHANGE's two bit rates (downstream, then upstream).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    Connection(bool),
    Speed { down: u32, up: u32 },
}

/// A notification from the function whose interfaces are `control` and `data` (QEMU's usb-net names the data
/// interface, Linux's f_ecm the control one), or None for anything else: another function's, a split speed change
/// (its rates in the next packet, which Linux's usbnet also ignores), or not a CDC notification at all.
pub fn notice(b: &[u8], control: u8, data: u8) -> Option<Notice> {
    if b.len() < 8 || b[0] != 0xa1 {
        return None;
    }
    let interface = u16::from_le_bytes([b[4], b[5]]);
    if interface != control as u16 && interface != data as u16 {
        return None;
    }
    match b[1] {
        0x00 => match u16::from_le_bytes([b[2], b[3]]) {
            0 => Some(Notice::Connection(false)),
            1 => Some(Notice::Connection(true)),
            _ => None,
        },
        0x2a if b.len() >= 16 => Some(Notice::Speed {
            down: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
            up: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
        }),
        _ => None,
    }
}

/// SET_ETHERNET_PACKET_FILTER for the control interface (ECM 1.2 6.2.4): directed, broadcast and all multicast frames,
/// as Linux's usbnet_cdc_update_filter sets for an interface with IPv6's multicast addresses.
pub fn packet_filter(control: u8) -> [u8; 8] {
    [0x21, 0x43, 0x0e, 0, control, 0, 0, 0]
}

/// The smallest frame put on the wire (60 bytes before the FCS), as the xHCI engine pads.
pub const MIN_FRAME: usize = 60;
/// The largest frame without its FCS (ETH_FRAME_LEN).
pub const MAX_FRAME: usize = 1514;

/// Whether a frame of `len` bytes needs a zero-length packet after it on a bulk OUT endpoint of `max_packet` bytes:
/// it ends on a packet boundary, so without one the device can't tell where it ends (ECM 1.2 3.3.1; Linux usbnet
/// sends one unless the driver pads instead).
pub fn needs_zlp(len: usize, max_packet: u16) -> bool {
    max_packet != 0 && len != 0 && len.is_multiple_of(max_packet as usize)
}
