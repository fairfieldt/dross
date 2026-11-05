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
