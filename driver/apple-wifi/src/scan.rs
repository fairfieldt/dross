//! Passive escan layouts selected by the actual `scan_ver` query (1..4), and
//! bounded scan-result decoding. These functions do not start the radio.
use crate::{Error, Result, le16, le32};
use alloc::{vec, vec::Vec};
use oscar_wifi_control::{Bss, Security, Ssid, valid_bssid};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version(u16);
impl Version {
    pub fn from_observed_major(major: u16) -> Result<Self> {
        if (1..=4).contains(&major) { Ok(Self(major)) } else { Err(Error::Unsupported) }
    }
    pub fn get(self) -> u16 {
        self.0
    }
}
pub fn passive_request(version: Version, sync_id: u16) -> Result<Vec<u8>> {
    if sync_id == 0 {
        return Err(Error::Malformed);
    }
    let size = match version.0 {
        1 => 64,
        2 | 3 => 72,
        4 => 76,
        _ => return Err(Error::Unsupported),
    };
    let mut b = vec![0; 8 + size];
    b[..4].copy_from_slice(&(version.0 as u32).to_le_bytes());
    b[4..6].copy_from_slice(&1u16.to_le_bytes());
    b[6..8].copy_from_slice(&sync_id.to_le_bytes());
    let p = &mut b[8..];
    if version.0 == 1 {
        p[36..42].fill(255);
        p[42] = 2;
        p[43] = 1;
        p[44..60].fill(255);
    } else {
        p[..2].copy_from_slice(&version.0.to_le_bytes());
        p[2..4].copy_from_slice(&(size as u16).to_le_bytes());
        p[40..46].fill(255);
        p[46] = 2;
        p[48..52].copy_from_slice(&1u32.to_le_bytes());
        let timing = if version.0 == 4 { 56 } else { 52 };
        p[timing..timing + 16].fill(255);
    }
    Ok(b)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartialScan<'a> {
    pub scan_version: u32,
    pub bss_version: u32,
    pub bss: Bss,
    pub ies: &'a [u8],
}
impl<'a> PartialScan<'a> {
    /// Only BRCMF_E_STATUS_PARTIAL(8) payloads belong here. The surrounding
    /// executor must also check interface/bsscfg, current firmware epoch and
    /// actual scan ownership before inserting into its bounded snapshot.
    pub fn decode(data: &'a [u8], expected_sync: u16) -> Result<Self> {
        if data.len() < 12 {
            return Err(Error::Truncated);
        }
        if le16(data, 8) != expected_sync || expected_sync == 0 {
            return Err(Error::Stale);
        }
        if le32(data, 0) as usize != data.len() || data.len() > 8192 || le16(data, 10) != 1 {
            return Err(Error::Malformed);
        }
        let b = &data[12..];
        if b.len() < 124 {
            return Err(Error::Truncated);
        }
        let version = le32(b, 0);
        let minimum = match version {
            109..=112 => 124,
            116 => 172,
            _ => return Err(Error::Unsupported),
        };
        let length = le32(b, 4) as usize;
        let offset = le16(b, 116) as usize;
        let ie_len = le32(b, 120) as usize;
        if length != b.len()
            || length < minimum
            || b[18] > 32
            || le32(b, 52) > 16
            || offset < minimum
            || offset > length
            || ie_len > length - offset
        {
            return Err(Error::Malformed);
        }
        let bssid = b[8..14].try_into().unwrap();
        if !valid_bssid(bssid) {
            return Err(Error::Malformed);
        }
        let capability = le16(b, 16);
        if capability & 2 != 0 {
            return Err(Error::Unsupported);
        }
        let ies = &b[offset..offset + ie_len];
        let security = security(capability, ies)?;
        let bss = Bss {
            bssid,
            ssid: Ssid::new(&b[19..19 + b[18] as usize]).map_err(|_| Error::Malformed)?,
            frequency_mhz: frequency(le16(b, 72), b[88])?,
            signal_dbm: le16(b, 78) as i16,
            security,
        };
        Ok(Self { scan_version: le32(data, 4), bss_version: version, bss, ies })
    }
}

/// d11ac channel layout; ctl_ch takes precedence exactly as cfg80211.c.
/// Without explicit ctl_ch, uncovered 80+80/320 MHz formats fail explicitly;
/// the 4 GHz band is always unsupported here.
pub fn frequency(chanspec: u16, ctl_ch: u8) -> Result<u16> {
    let channel = if ctl_ch != 0 {
        ctl_ch as i16
    } else {
        let center = (chanspec & 255) as i16;
        let side = (chanspec >> 8) & 7;
        center
            + match chanspec & 0x3800 {
                0x1000 => 0,
                0x1800 => match side {
                    0 => -2,
                    1 => 2,
                    _ => return Err(Error::Malformed),
                },
                0x2000 => match side {
                    0 => -6,
                    1 => -2,
                    2 => 2,
                    3 => 6,
                    _ => return Err(Error::Malformed),
                },
                0x2800 => -14 + 4 * side as i16,
                _ => return Err(Error::Unsupported),
            }
    };
    match chanspec & 0xc000 {
        0 if (1..=13).contains(&channel) => Ok(2407 + 5 * channel as u16),
        0 if channel == 14 => Ok(2484),
        0xc000 if (1..=177).contains(&channel) => Ok(5000 + 5 * channel as u16),
        0xc000 if (182..=196).contains(&channel) => Ok(4000 + 5 * channel as u16),
        0x4000 if channel == 2 => Ok(5935),
        0x4000 if (1..=233).contains(&channel) => Ok(5950 + 5 * channel as u16),
        _ => Err(Error::Unsupported),
    }
}
fn security(capability: u16, mut ies: &[u8]) -> Result<Security> {
    let mut rsn = None;
    let mut legacy_wpa = false;
    while !ies.is_empty() {
        if ies.len() < 2 || ies.len() < 2 + ies[1] as usize {
            return Err(Error::Malformed);
        }
        let len = ies[1] as usize;
        if ies[0] == 48 {
            if rsn.is_some() {
                return Err(Error::Malformed);
            }
            rsn = Some(&ies[2..2 + len]);
        } else if ies[0] == 221 {
            let vendor = &ies[2..2 + len];
            // cfg80211.c:brcmf_find_wpaie uses OUI 00:50:f2, type1.
            // WMM shares that OUI with type2 and is not protection evidence.
            if vendor.len() < 3 || (vendor.len() == 3 && vendor == [0, 0x50, 0xf2]) {
                return Err(Error::Malformed);
            }
            legacy_wpa |= vendor.starts_with(&[0, 0x50, 0xf2, 1]);
        }
        ies = &ies[2 + len..];
    }
    if legacy_wpa {
        // Unsupported WPA, including mixed/conflicting RSN+WPA, must never
        // become Open merely because the beacon's Privacy bit is absent.
        return Ok(Security::OtherProtected);
    }
    if capability & 0x10 == 0 {
        return Ok(if rsn.is_none() { Security::Open } else { Security::OtherProtected });
    }
    // Classify only the narrow WPA2/CCMP/PSK suite our first common profile can
    // request. Mixed/enterprise/PMF-required/WEP/WPA3 stay OtherProtected.
    let Some(b) = rsn else { return Ok(Security::OtherProtected) };
    let ccmp = [0, 15, 172, 4];
    let psk = [0, 15, 172, 2];
    let supported = b.len() >= 18
        && le16(b, 0) == 1
        && b[2..6] == ccmp
        && le16(b, 6) == 1
        && b[8..12] == ccmp
        && le16(b, 12) == 1
        && b[14..18] == psk
        && (b.len() == 18 || (b.len() == 20 && le16(b, 18) & 0x40 == 0));
    Ok(if supported { Security::Wpa2PersonalCcmp } else { Security::OtherProtected })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scan_versions_are_observed_and_channel_decode_never_silently_accepts_uncovered_formats() {
        for v in 1..=4 {
            let b = passive_request(Version::from_observed_major(v).unwrap(), 7).unwrap();
            assert_eq!(
                b.len(),
                match v {
                    1 => 72,
                    4 => 84,
                    _ => 80,
                }
            );
        }
        assert_eq!(Version::from_observed_major(5), Err(Error::Unsupported));
        assert_eq!(passive_request(Version::from_observed_major(2).unwrap(), 0), Err(Error::Malformed));
        assert_eq!(frequency(0xe32a, 0), Ok(5240));
        assert_eq!(frequency(0xe32a, 48), Ok(5240));
        assert_eq!(frequency(0x100e, 0), Ok(2484));
        assert_eq!(frequency(0x5002, 0), Ok(5935));
        assert_eq!(frequency(0xf02a, 0), Err(Error::Unsupported));
    }
    #[test]
    fn malformed_information_elements_cannot_become_open_or_supported_psk() {
        assert_eq!(security(0, &[48, 20]), Err(Error::Malformed));
        assert_eq!(security(0x10, &[]), Ok(Security::OtherProtected));
        let mut rsn = alloc::vec![48, 20, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 2, 0, 0];
        assert_eq!(security(0x11, &rsn), Ok(Security::Wpa2PersonalCcmp));
        rsn[20] = 0x40;
        assert_eq!(security(0x11, &rsn), Ok(Security::OtherProtected));
        rsn[20] = 0;
        rsn[19] = 8;
        assert_eq!(security(0x11, &rsn), Ok(Security::OtherProtected));
    }
    #[test]
    fn legacy_wpa_evidence_is_protected_even_without_privacy_but_wmm_is_not() {
        let wpa = [221, 22, 0, 0x50, 0xf2, 1, 1, 0, 0, 0x50, 0xf2, 2, 1, 0, 0, 0x50, 0xf2, 4, 1, 0, 0, 0x50, 0xf2, 2];
        assert_eq!(security(0, &wpa), Ok(Security::OtherProtected));
        assert_eq!(security(0x10, &wpa), Ok(Security::OtherProtected));
        let mut mixed = alloc::vec![48, 20, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 2, 0, 0];
        mixed.extend_from_slice(&wpa);
        assert_eq!(security(0x11, &mixed), Ok(Security::OtherProtected));
        assert_eq!(security(0, &wpa[..wpa.len() - 1]), Err(Error::Malformed));
        assert_eq!(security(0, &[221, 3, 0, 0x50, 0xf2]), Err(Error::Malformed));
        assert_eq!(security(0, &[221, 2, 0, 0x50]), Err(Error::Malformed));
        assert_eq!(security(0, &[221, 4, 0, 0x50, 0xf2, 1]), Ok(Security::OtherProtected));
        assert_eq!(security(0, &[221, 4, 0, 0x50, 0xf2, 2]), Ok(Security::Open));
        assert_eq!(security(0, &[221, 4, 0, 0x11, 0x22, 1]), Ok(Security::Open));
    }
}
