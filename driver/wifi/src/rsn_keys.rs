// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Software CCMP key lifecycle and replay counters around unchanged hostap CCMP.
use super::os;
use crate::{Error, Result};
use alloc::vec::Vec;
use core::ffi::c_void;
unsafe extern "C" {
    fn ccmp_encrypt(
        key: *const u8,
        frame: *mut u8,
        len: usize,
        header: usize,
        qos: *const u8,
        a1: *const u8,
        a2: *const u8,
        a3: *const u8,
        pn: *const u8,
        index: i32,
        size: *mut usize,
    ) -> *mut u8;
    fn ccmp_decrypt(
        key: *const u8,
        header: *const c_void,
        a1: *const u8,
        a2: *const u8,
        a3: *const u8,
        data: *const u8,
        len: usize,
        size: *mut usize,
    ) -> *mut u8;
}
struct Key {
    bytes: [u8; 16],
    tx: u64,
    rx: [u64; 17],
}
impl Key {
    fn new(bytes: &[u8; 16], initial: u64) -> Self {
        Self { bytes: *bytes, tx: 0, rx: [initial; 17] }
    }
    fn same(&self, bytes: &[u8; 16]) -> bool {
        let mut different = 0;
        for (index, byte) in bytes.iter().enumerate() {
            different |= unsafe { self.bytes.as_ptr().add(index).read_volatile() } ^ byte;
        }
        different == 0
    }
    fn raise_rsc(&mut self, initial: u64) {
        for pn in &mut self.rx {
            *pn = (*pn).max(initial);
        }
    }
}
impl Drop for Key {
    fn drop(&mut self) {
        os::wipe(&mut self.bytes);
    }
}
pub(super) struct Keys {
    active: Option<Key>,
    next: Option<Key>,
    groups: [Option<Key>; 4],
    pub(super) installations: u32,
}
impl Default for Keys {
    fn default() -> Self {
        Self { active: None, next: None, groups: core::array::from_fn(|_| None), installations: 0 }
    }
}
impl Keys {
    pub(super) fn clear(&mut self) {
        // `Option::take` moves a staged key but can leave its old bytes in a
        // None payload. Drop live keys, wipe the complete dead representation,
        // then rebuild a valid empty store without reading the wiped value.
        let at = self as *mut Self;
        unsafe {
            core::ptr::drop_in_place(at);
            os::wipe_raw(at.cast::<u8>(), core::mem::size_of::<Self>());
            at.write(Self::default());
        }
    }
    pub(super) fn active(&self) -> bool {
        self.active.is_some()
    }
    pub(super) fn install(&mut self, index: i32, group: bool, bytes: &[u8; 16], rsc: &[u8], flags: u32) -> Result<()> {
        if rsc.len() > 6 {
            return Err(Error::InvalidConfiguration);
        }
        let mut sequence = [0u8; 8];
        sequence[..rsc.len()].copy_from_slice(rsc);
        let initial = u64::from_le_bytes(sequence);
        if group {
            if !(0..4).contains(&index) || flags != 20 {
                return Err(Error::InvalidConfiguration);
            }
            let slot = &mut self.groups[index as usize];
            if let Some(key) = slot.as_mut().filter(|key| key.same(bytes)) {
                key.raise_rsc(initial);
            } else {
                *slot = Some(Key::new(bytes, initial));
                self.installations += 1;
            }
        } else {
            if index != 0 {
                return Err(Error::InvalidConfiguration);
            }
            match flags {
                164 => {
                    // KEY_FLAG_PAIRWISE_NEXT: stage RX before M4 is sent.
                    if let Some(key) = self.active.as_mut().filter(|key| key.same(bytes)) {
                        key.raise_rsc(initial);
                    } else if let Some(key) = self.next.as_mut().filter(|key| key.same(bytes)) {
                        key.raise_rsc(initial);
                    } else {
                        self.next = Some(Key::new(bytes, initial));
                        self.installations += 1;
                    }
                }
                44 => {
                    // KEY_FLAG_PAIRWISE_RX_TX: activate without PN reset.
                    if let Some(key) = self.active.as_mut().filter(|key| key.same(bytes)) {
                        key.raise_rsc(initial);
                    } else if self.next.as_ref().is_some_and(|key| key.same(bytes)) {
                        self.active = self.next.take();
                        self.active.as_mut().unwrap().raise_rsc(initial);
                    } else {
                        self.active = Some(Key::new(bytes, initial));
                        self.installations += 1;
                    }
                }
                _ => return Err(Error::InvalidConfiguration),
            }
        }
        Ok(())
    }
    pub(super) fn encrypt(&mut self, frame: &mut [u8]) -> Result<Vec<u8>> {
        if !(32..=2304).contains(&frame.len()) {
            return Err(Error::InvalidFrame);
        }
        let key = self.active.as_mut().ok_or(Error::Busy)?;
        if key.tx == 0xffff_ffff_ffff {
            return Err(Error::InvalidConfiguration);
        }
        // Consume a PN even if allocation/encryption fails; never reuse a nonce.
        key.tx += 1;
        let full = key.tx.to_be_bytes();
        let pn = &full[2..];
        let mut size = 0;
        let none = core::ptr::null();
        let result = unsafe {
            ccmp_encrypt(
                key.bytes.as_ptr(),
                frame.as_mut_ptr(),
                frame.len(),
                24,
                none,
                none,
                none,
                none,
                pn.as_ptr(),
                0,
                &mut size,
            )
        };
        if result.is_null() {
            return Err(Error::Checksum);
        }
        if size != frame.len() + 16 {
            unsafe { os::os_free(result.cast()) };
            return Err(Error::InvalidFrame);
        }
        let bytes = unsafe { core::slice::from_raw_parts(result, size) }.to_vec();
        unsafe { os::os_free(result.cast()) };
        Ok(bytes)
    }
    /// The caller validates a non-QoS, unfragmented, FromDS header and BSSID.
    pub(super) fn decrypt(&mut self, frame: &[u8], group: bool) -> Result<Vec<u8>> {
        if !(40..=2320).contains(&frame.len()) {
            return Err(Error::InvalidFrame);
        }
        let iv = &frame[24..32];
        if iv[2] != 0 || iv[3] & 0x3f != 0x20 {
            return Err(Error::InvalidFrame);
        }
        let index = (iv[3] >> 6) as usize;
        if !group && index != 0 {
            return Err(Error::InvalidFrame);
        }
        let key = if group { self.groups[index].as_mut() } else { self.active.as_mut() }.ok_or(Error::Busy)?;
        let pn = u64::from_le_bytes([iv[0], iv[1], iv[4], iv[5], iv[6], iv[7], 0, 0]);
        if pn <= key.rx[16] {
            return Err(Error::InvalidFrame);
        }
        let mut size = 0;
        let none = core::ptr::null();
        let result = unsafe {
            ccmp_decrypt(
                key.bytes.as_ptr(),
                frame.as_ptr().cast(),
                none,
                none,
                none,
                frame.as_ptr().add(24),
                frame.len() - 24,
                &mut size,
            )
        };
        if result.is_null() {
            return Err(Error::Checksum);
        }
        if size != frame.len() - 40 {
            unsafe { os::os_free(result.cast()) };
            return Err(Error::InvalidFrame);
        }
        let bytes = unsafe { core::slice::from_raw_parts(result, size) }.to_vec();
        unsafe { os::os_free(result.cast()) };
        // An unauthenticated high PN must not suppress a later valid packet.
        key.rx[16] = pn;
        Ok(bytes)
    }
}
