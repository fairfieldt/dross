// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Private, length-delimited station bootstrap. Never format the secret.
use crate::{Error, Result};
use alloc::boxed::Box;
pub const CAP_NAME: &str = "wifi/credentials";
pub const HEADER_SIZE: usize = 20;
pub enum Secret<'a> {
    Passphrase(&'a [u8]),
    Pmk(&'a [u8; 32]),
}
pub struct Credentials {
    pub country: [u8; 2],
    pub channel: u8,
    pub bssid: Option<[u8; 6]>,
    ssid: [u8; 32],
    ssid_len: u8,
    // Moving the owner (including Option::take) must move only this pointer,
    // rather than leave copies of the password in stale stack payloads.
    secret: Box<[u8; 63]>,
    secret_len: u8,
    kind: u8,
}
impl Credentials {
    pub fn parse_padded(bytes: &[u8]) -> Result<Self> {
        let header = bytes.get(..HEADER_SIZE).ok_or(Error::Truncated)?;
        if &header[..4] != b"DWFI"
            || header[4] != 1
            || !matches!(header[5], 1 | 2)
            || &header[6..8] != b"US"
            || header[8] != 48
            || !(1..=32).contains(&header[9])
            || header[11] != 0
            || header[18..20] != [0, 0]
        {
            return Err(Error::InvalidConfiguration);
        }
        let secret_len = header[10] as usize;
        if (header[5] == 1 && !(8..=63).contains(&secret_len)) || (header[5] == 2 && secret_len != 32) {
            return Err(Error::InvalidConfiguration);
        }
        let end = HEADER_SIZE + header[9] as usize + secret_len;
        let data = bytes.get(..end).ok_or(Error::Truncated)?;
        let padding = &bytes[end..];
        if padding.len() >= 4096 || padding.iter().any(|&byte| byte != 0) {
            return Err(Error::InvalidConfiguration);
        }
        let bssid: [u8; 6] = header[12..18].try_into().unwrap();
        if bssid != [0; 6] && bssid[0] & 1 != 0 {
            return Err(Error::InvalidConfiguration);
        }
        let secret = &data[HEADER_SIZE + header[9] as usize..];
        if header[5] == 1 && secret.contains(&0) {
            return Err(Error::InvalidConfiguration);
        }
        let mut credentials = Self {
            country: *b"US",
            channel: 48,
            bssid: if bssid == [0; 6] { None } else { Some(bssid) },
            ssid: [0; 32],
            ssid_len: header[9],
            secret: Box::new([0; 63]),
            secret_len: header[10],
            kind: header[5],
        };
        credentials.ssid[..header[9] as usize].copy_from_slice(&data[HEADER_SIZE..HEADER_SIZE + header[9] as usize]);
        credentials.secret[..secret_len].copy_from_slice(secret);
        Ok(credentials)
    }
    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..self.ssid_len as usize]
    }
    pub fn secret(&self) -> Secret<'_> {
        if self.kind == 1 {
            Secret::Passphrase(&self.secret[..self.secret_len as usize])
        } else {
            Secret::Pmk(self.secret[..32].try_into().unwrap())
        }
    }
}
impl Drop for Credentials {
    fn drop(&mut self) {
        for byte in self.secret.iter_mut() {
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> alloc::vec::Vec<u8> {
        let mut bytes = alloc::vec![0;20];
        bytes[..4].copy_from_slice(b"DWFI");
        bytes[4] = 1;
        bytes[5] = 1;
        bytes[6..8].copy_from_slice(b"US");
        bytes[8] = 48;
        bytes[9] = 4;
        bytes[10] = 8;
        bytes.extend_from_slice(b"IEEEpassword");
        bytes
    }
    #[test]
    fn private_bootstrap_checks_all_lengths_and_only_allows_final_zero_page_padding() {
        let bytes = fixture();
        let credentials = Credentials::parse_padded(&bytes).unwrap();
        assert_eq!(credentials.ssid(), b"IEEE");
        assert!(credentials.bssid.is_none());
        assert!(matches!(credentials.secret(),Secret::Passphrase(secret) if secret==b"password"));
        for end in 0..bytes.len() {
            assert!(Credentials::parse_padded(&bytes[..end]).is_err());
        }
        let mut padded = bytes.clone();
        padded.resize(4096, 0);
        assert!(Credentials::parse_padded(&padded).is_ok());
        padded[4095] = 1;
        assert!(Credentials::parse_padded(&padded).is_err());
        padded = bytes.clone();
        padded.resize(bytes.len() + 4096, 0);
        assert!(Credentials::parse_padded(&padded).is_err());
        for (offset, value) in
            [(4, 2), (5, 0), (6, b'D'), (8, 52), (9, 33), (10, 7), (11, 1), (12, 1), (18, 1), (24, 0)]
        {
            let mut invalid = bytes.clone();
            invalid[offset] = value;
            assert!(Credentials::parse_padded(&invalid).is_err());
        }
        let mut pmk = bytes[..20].to_vec();
        pmk[5] = 2;
        pmk[10] = 32;
        pmk.extend_from_slice(b"IEEE");
        pmk.extend_from_slice(&[0x11; 32]);
        assert!(matches!(Credentials::parse_padded(&pmk).unwrap().secret(),Secret::Pmk(key) if key==&[0x11;32]));
    }
}
