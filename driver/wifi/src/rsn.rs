// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
//! Native WPA2-PSK/CCMP adapter around the unchanged hostap RSN state machine.
//! Credentials and keys remain private; the exposed TX events contain MPDUs.
use crate::{Error, Result, station};
use alloc::{boxed::Box, collections::VecDeque, vec, vec::Vec};
use core::{
    ffi::c_void,
    ptr::NonNull,
    sync::atomic::{AtomicPtr, Ordering},
};
#[path = "rsn_keys.rs"]
mod keys;
// The OS adapter hostap calls, shared with the Wi-Fi supplicant crate (driver/supplicant).
#[path = "../../supplicant/src/os.rs"]
mod os;
const MAX_EVENTS: usize = 32;
const MAX_TIMERS: usize = 32;
const COMPLETED: u32 = 9;
const RSN_IE: &[u8] = station::RSN_IE;
type Timeout = unsafe extern "C" fn(*mut c_void, *mut c_void);
#[derive(Clone, Copy)]
struct Timer {
    deadline: u64,
    handler: Timeout,
    context: *mut c_void,
    user: *mut c_void,
}
#[repr(C)]
struct Operations {
    context: *mut c_void,
    state: unsafe extern "C" fn(*mut c_void, u32),
    disconnect: unsafe extern "C" fn(*mut c_void, u16),
    key: unsafe extern "C" fn(*mut c_void, i32, i32, *const u8, usize, *const u8, usize, u32) -> i32,
    send: unsafe extern "C" fn(*mut c_void, *const u8, u16, *const u8, usize) -> i32,
}
unsafe extern "C" {
    fn deck_rsn_create(
        ops: *const Operations,
        own: *const u8,
        ap: *const u8,
        pmk: *const u8,
        ssid: *const u8,
        ssid_len: usize,
        ap_ie: *const u8,
        ap_ie_len: usize,
        ap_rsnxe: *const u8,
        ap_rsnxe_len: usize,
        assoc_ie: *const u8,
        assoc_ie_len: usize,
    ) -> *mut c_void;
    fn deck_rsn_destroy(core: *mut c_void);
    fn deck_rsn_associated(core: *mut c_void);
    fn deck_rsn_disassociated(core: *mut c_void);
    fn deck_rsn_receive(core: *mut c_void, source: *const u8, bytes: *const u8, size: usize, encrypted: i32) -> i32;
    fn pbkdf2_sha1(
        password: *const u8,
        ssid: *const u8,
        ssid_len: usize,
        iterations: i32,
        out: *mut u8,
        size: usize,
    ) -> i32;
}
/// Only the runtime should submit `Transmit` frames, after its normal queue and
/// channel/power checks. No method in this module accesses hardware.
pub enum Event {
    Transmit(Vec<u8>),
    Disconnected(u16),
}
/// Public counters may classify a drop without retaining addresses, payloads,
/// keys or packet numbers. Integrity specifically means software CCMP failed;
/// an upstream EAPOL rejection is counted separately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropReason {
    Header,
    Peer,
    CcmpFormat,
    NoKey,
    Replay,
    Integrity,
    Llc,
    Plaintext,
    PortClosed,
    Eapol,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DataError {
    pub reason: DropReason,
    pub error: Error,
}
impl DataError {
    fn invalid(reason: DropReason) -> Self {
        Self { reason, error: Error::InvalidFrame }
    }
}
struct Inner {
    core: *mut c_void,
    own: [u8; 6],
    bssid: [u8; 6],
    state: u32,
    sequence: u16,
    keys: keys::Keys,
    timers: Vec<Timer>,
    events: VecDeque<Event>,
    fault: Option<Error>,
}
impl Inner {
    fn authorized(&self) -> bool {
        self.state == COMPLETED && self.keys.active() && self.fault.is_none()
    }
    fn push(&mut self, event: Event) -> Result<()> {
        if self.events.len() == MAX_EVENTS {
            self.fault = Some(Error::Busy);
            self.keys.clear();
            return Err(Error::Busy);
        }
        self.events.push_back(event);
        Ok(())
    }
    fn to_ds(&mut self, destination: &[u8; 6], protocol: u16, payload: &[u8]) -> Result<Vec<u8>> {
        if payload.len() > 1500 || protocol < 0x0600 {
            return Err(Error::InvalidFrame);
        }
        let mut frame = vec![0; 32 + payload.len()];
        frame[..2].copy_from_slice(&0x0108u16.to_le_bytes());
        frame[4..10].copy_from_slice(&self.bssid);
        frame[10..16].copy_from_slice(&self.own);
        frame[16..22].copy_from_slice(destination);
        frame[22..24].copy_from_slice(&(self.sequence << 4).to_le_bytes());
        self.sequence = (self.sequence + 1) & 4095;
        frame[24..30].copy_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0]);
        frame[30..32].copy_from_slice(&protocol.to_be_bytes());
        frame[32..].copy_from_slice(payload);
        // Encrypt here, while a rekey M4 still refers to the old TX key. The
        // state machine activates the staged key immediately after ether_send.
        if self.keys.active() {
            self.keys.encrypt(&mut frame)
        } else if protocol == 0x888e {
            Ok(frame)
        } else {
            Err(Error::Busy)
        }
    }
}
static CURRENT: AtomicPtr<Inner> = AtomicPtr::new(core::ptr::null_mut());
struct Enter;
impl Enter {
    fn try_new(inner: *mut Inner) -> Result<Self> {
        CURRENT
            .compare_exchange(core::ptr::null_mut(), inner, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| Self)
            .map_err(|_| Error::Busy)
    }
}
impl Drop for Enter {
    fn drop(&mut self) {
        CURRENT.store(core::ptr::null_mut(), Ordering::Release);
    }
}
/// A session owns the C state and private software keys. It is intentionally
/// not Send/Sync; a single native driver actor owns RSN and network events.
pub struct Session {
    inner: NonNull<Inner>,
}
unsafe fn free_inner(inner: *mut Inner) {
    unsafe {
        core::ptr::drop_in_place(inner);
        os::wipe_raw(inner.cast::<u8>(), core::mem::size_of::<Inner>());
        alloc::alloc::dealloc(inner.cast(), alloc::alloc::Layout::new::<Inner>());
    }
}
impl Session {
    pub fn new(
        own: [u8; 6],
        bssid: [u8; 6],
        ssid: &[u8],
        pmk: &[u8; 32],
        ap_rsn_ie: &[u8],
        ap_rsnxe: &[u8],
    ) -> Result<Self> {
        if ssid.is_empty()
            || ssid.len() > 32
            || [own, bssid].iter().any(|a| a[0] & 1 != 0 || a.iter().all(|&b| b == 0))
            || ap_rsn_ie.len() < 2
            || ap_rsn_ie[0] != 48
            || ap_rsn_ie[1] as usize + 2 != ap_rsn_ie.len()
            || !station::supports_wpa2_ccmp(&ap_rsn_ie[2..])?
            || (!ap_rsnxe.is_empty()
                && (ap_rsnxe.len() < 3 || ap_rsnxe[0] != 244 || ap_rsnxe[1] as usize + 2 != ap_rsnxe.len()))
        {
            return Err(Error::InvalidConfiguration);
        }
        let inner = Box::into_raw(Box::new(Inner {
            core: core::ptr::null_mut(),
            own,
            bssid,
            state: 0,
            sequence: 0,
            keys: keys::Keys::default(),
            timers: Vec::with_capacity(MAX_TIMERS),
            events: VecDeque::with_capacity(MAX_EVENTS),
            fault: None,
        }));
        let enter = match Enter::try_new(inner) {
            Ok(enter) => enter,
            Err(error) => {
                unsafe { free_inner(inner) };
                return Err(error);
            }
        };
        let ops = Operations { context: inner.cast(), state, disconnect, key: install_key, send };
        let core = unsafe {
            deck_rsn_create(
                &ops,
                own.as_ptr(),
                bssid.as_ptr(),
                pmk.as_ptr(),
                ssid.as_ptr(),
                ssid.len(),
                ap_rsn_ie.as_ptr(),
                ap_rsn_ie.len(),
                if ap_rsnxe.is_empty() { core::ptr::null() } else { ap_rsnxe.as_ptr() },
                ap_rsnxe.len(),
                RSN_IE.as_ptr(),
                RSN_IE.len(),
            )
        };
        if core.is_null() {
            drop(enter);
            unsafe { free_inner(inner) };
            return Err(Error::InvalidConfiguration);
        }
        unsafe { (*inner).core = core };
        drop(enter);
        Ok(Self { inner: NonNull::new(inner).unwrap() })
    }
    /// Derive and clear the temporary PMK before returning the private session.
    pub fn with_passphrase(
        own: [u8; 6],
        bssid: [u8; 6],
        ssid: &[u8],
        passphrase: &[u8],
        ap_rsn_ie: &[u8],
        ap_rsnxe: &[u8],
    ) -> Result<Self> {
        let mut pmk = derive_pmk(passphrase, ssid)?;
        let result = Self::new(own, bssid, ssid, &pmk, ap_rsn_ie, ap_rsnxe);
        os::wipe(&mut pmk);
        result
    }
    pub fn associated(&mut self, next_sequence: u16) -> Result<()> {
        if next_sequence > 4095 {
            return Err(Error::InvalidConfiguration);
        }
        let _enter = Enter::try_new(self.inner.as_ptr())?;
        unsafe {
            (*self.inner.as_ptr()).keys.clear();
            (*self.inner.as_ptr()).events.clear();
            (*self.inner.as_ptr()).fault = None;
            (*self.inner.as_ptr()).sequence = next_sequence;
            deck_rsn_associated((*self.inner.as_ptr()).core);
        }
        Ok(())
    }
    pub fn authorized(&self) -> bool {
        unsafe { self.inner.as_ref().authorized() }
    }
    /// Build a leaving notification using this connection's sequence space.
    /// The owner must close RSN before reporting link down and never transmit
    /// queued Ethernet after this boundary. No key state is encoded here.
    pub fn leaving_frame(&mut self)->Result<Vec<u8>> {
        let _enter=Enter::try_new(self.inner.as_ptr())?;
        unsafe {
            let inner=self.inner.as_mut();let mut frame=vec![0;26];
            station::Peer{own:inner.own,bssid:inner.bssid}.deauthentication(&mut frame,inner.sequence)?;
            inner.sequence=(inner.sequence+1)&4095;
            Ok(frame)
        }
    }
    /// Close the controlled port and erase temporal keys and the core PMK before
    /// link-down is announced. A new connection needs a new private session.
    pub fn close(&mut self) -> Result<()> {
        let _enter = Enter::try_new(self.inner.as_ptr())?;
        unsafe {
            let inner = self.inner.as_mut();
            inner.state = 0;
            inner.keys.clear();
            inner.events.clear();
            deck_rsn_disassociated(inner.core);
            inner.timers.clear();
        }
        Ok(())
    }
    pub fn pop(&mut self) -> Option<Event> {
        unsafe { self.inner.as_mut().events.pop_front() }
    }
    /// An EAPOL payload whose Ethernet source was already verified by MLME.
    pub fn eapol(&mut self, source: [u8; 6], bytes: &[u8], encrypted: bool) -> Result<bool> {
        if bytes.len() > 1500 || bytes.len() < 4 || source != unsafe { self.inner.as_ref().bssid } {
            return Err(Error::InvalidFrame);
        }
        let _enter = Enter::try_new(self.inner.as_ptr())?;
        let result = unsafe {
            deck_rsn_receive(self.inner.as_ref().core, source.as_ptr(), bytes.as_ptr(), bytes.len(), encrypted as i32)
        };
        if let Some(error) = unsafe { self.inner.as_ref().fault } {
            return Err(error);
        }
        Ok(result == 1)
    }
    pub fn poll(&mut self) -> Result<()> {
        let _enter = Enter::try_new(self.inner.as_ptr())?;
        for _ in 0..MAX_TIMERS {
            let now = os::clock_us();
            let timer = unsafe {
                let inner = self.inner.as_mut();
                inner.timers.iter().position(|timer| timer.deadline <= now).map(|index| inner.timers.remove(index))
            };
            let Some(timer) = timer else {
                break;
            };
            unsafe { (timer.handler)(timer.context, timer.user) };
        }
        if let Some(error) = unsafe { self.inner.as_ref().fault } {
            return Err(error);
        }
        Ok(())
    }
    pub fn ethernet(&mut self, bytes: &[u8]) -> Result<Vec<u8>> {
        if !self.authorized() {
            return Err(Error::Busy);
        }
        if !(14..=1514).contains(&bytes.len()) {
            return Err(Error::InvalidFrame);
        }
        let destination = bytes[..6].try_into().unwrap();
        let protocol = u16::from_be_bytes(bytes[12..14].try_into().unwrap());
        let inner = unsafe { self.inner.as_mut() };
        if bytes[6..12] != inner.own {
            return Err(Error::InvalidFrame);
        }
        inner.to_ds(&destination, protocol, &bytes[14..])
    }
    /// An MPDU without FCS, with hardware decryption disabled. Only the
    /// negotiated unfragmented legacy data format is accepted.
    pub fn receive_data(&mut self, frame: &[u8]) -> Result<Option<Vec<u8>>> {
        self.receive_data_checked(frame).map_err(|error| error.error)
    }
    pub fn receive_data_checked(&mut self, frame: &[u8]) -> core::result::Result<Option<Vec<u8>>, DataError> {
        if !(32..=2320).contains(&frame.len()) {
            return Err(DataError::invalid(DropReason::Header));
        }
        let fc = u16::from_le_bytes(frame[..2].try_into().unwrap());
        if fc & 0x87ff != 0x0208 || frame[22] & 15 != 0 {
            return Err(DataError::invalid(DropReason::Header));
        }
        let inner = unsafe { self.inner.as_mut() };
        let destination: [u8; 6] = frame[4..10].try_into().unwrap();
        let group = destination[0] & 1 != 0;
        if (!group && destination != inner.own) || frame[10..16] != inner.bssid || frame[16] & 1 != 0 {
            return Err(DataError::invalid(DropReason::Peer));
        }
        let encrypted = fc & 0x4000 != 0;
        let plain = if encrypted {
            inner.keys.decrypt(frame, group).map_err(|error| DataError {
                reason: match error {
                    Error::Busy => DropReason::NoKey,
                    Error::Replay => DropReason::Replay,
                    Error::Checksum => DropReason::Integrity,
                    _ => DropReason::CcmpFormat,
                },
                error,
            })?
        } else {
            frame[24..].to_vec()
        };
        if !(8..=1508).contains(&plain.len()) || plain[..6] != [0xaa, 0xaa, 3, 0, 0, 0] {
            return Err(DataError::invalid(DropReason::Llc));
        }
        let protocol = u16::from_be_bytes(plain[6..8].try_into().unwrap());
        if protocol == 0x888e {
            if group {
                return Err(DataError::invalid(DropReason::Eapol));
            }
            let source = inner.bssid;
            let accepted = self
                .eapol(source, &plain[8..], encrypted)
                .map_err(|error| DataError { reason: DropReason::Eapol, error })?;
            if !accepted {
                return Err(DataError::invalid(DropReason::Eapol));
            }
            return Ok(None);
        }
        if !encrypted {
            return Err(DataError::invalid(DropReason::Plaintext));
        }
        if !inner.authorized() {
            return Err(DataError::invalid(DropReason::PortClosed));
        }
        if protocol < 0x0600 {
            return Err(DataError::invalid(DropReason::Llc));
        }
        let mut ethernet = Vec::with_capacity(14 + plain.len() - 8);
        ethernet.extend_from_slice(&destination);
        ethernet.extend_from_slice(&frame[16..22]);
        ethernet.extend_from_slice(&plain[6..]);
        Ok(Some(ethernet))
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _enter = loop {
            match Enter::try_new(self.inner.as_ptr()) {
                Ok(enter) => break enter,
                Err(_) => core::hint::spin_loop(),
            }
        };
        unsafe {
            deck_rsn_destroy(self.inner.as_ref().core);
            free_inner(self.inner.as_ptr())
        };
    }
}
/// WPA passphrases are8..63 non-NUL bytes. The temporary C string is wiped.
pub fn derive_pmk(passphrase: &[u8], ssid: &[u8]) -> Result<[u8; 32]> {
    if !(8..=63).contains(&passphrase.len()) || passphrase.contains(&0) || ssid.is_empty() || ssid.len() > 32 {
        return Err(Error::InvalidConfiguration);
    }
    let mut password = passphrase.to_vec();
    password.push(0);
    let mut pmk = [0; 32];
    let result =
        unsafe { pbkdf2_sha1(password.as_ptr(), ssid.as_ptr(), ssid.len(), 4096, pmk.as_mut_ptr(), pmk.len()) };
    os::wipe(&mut password);
    if result == 0 {
        Ok(pmk)
    } else {
        os::wipe(&mut pmk);
        Err(Error::Checksum)
    }
}

/// CPU/platform check with public fixtures. No device or network is accessed.
pub fn self_check() -> Result<()> {
    let mut pmk = derive_pmk(b"password", b"IEEE")?;
    if pmk
        != [
            0xf4, 0x2c, 0x6f, 0xc5, 0x2d, 0xf0, 0xeb, 0xef, 0x9e, 0xbb, 0x4b, 0x90, 0xb3, 0x8a, 0x5f, 0x90, 0x2e, 0x83,
            0xfe, 0x1b, 0x13, 0x5a, 0x70, 0xe2, 0x3a, 0xed, 0x76, 0x2e, 0x97, 0x10, 0xa1, 0x2e,
        ]
    {
        os::wipe(&mut pmk);
        return Err(Error::Checksum);
    }
    let own = [2, 0, 0, 0, 0, 1];
    let ap = [2, 0, 0, 0, 0, 2];
    let result = Session::new(own, ap, b"IEEE", &pmk, RSN_IE, &[]);
    os::wipe(&mut pmk);
    let mut session = result?;
    session.associated(2)?;
    let mut m1 = [0; 99];
    m1[..9].copy_from_slice(&[2, 3, 0, 95, 2, 0, 0x8a, 0, 16]);
    m1[16] = 1;
    m1[17..49].fill(0x42);
    if !session.eapol(ap, &m1, false)? || session.authorized() {
        return Err(Error::InvalidFrame);
    }
    let Some(Event::Transmit(frame)) = session.pop() else {
        return Err(Error::InvalidFrame);
    };
    if frame.len() < 131 || frame[..2] != [8, 1] || frame[24..32] != [0xaa, 0xaa, 3, 0, 0, 0, 0x88, 0x8e] {
        return Err(Error::InvalidFrame);
    }
    session.poll()?;
    Ok(())
}
unsafe extern "C" fn state(context: *mut c_void, value: u32) {
    unsafe { (*context.cast::<Inner>()).state = value };
}
unsafe extern "C" fn disconnect(context: *mut c_void, reason: u16) {
    let inner = unsafe { &mut *context.cast::<Inner>() };
    inner.state = 0;
    inner.keys.clear();
    let _ = inner.push(Event::Disconnected(reason));
}
unsafe extern "C" fn install_key(
    context: *mut c_void,
    index: i32,
    group: i32,
    rsc: *const u8,
    rsc_len: usize,
    bytes: *const u8,
    size: usize,
    flags: u32,
) -> i32 {
    if size != 16 || bytes.is_null() || rsc_len > 6 || (rsc_len != 0 && rsc.is_null()) {
        return -1;
    }
    let inner = unsafe { &mut *context.cast::<Inner>() };
    let sequence = if rsc_len == 0 { &[] } else { unsafe { core::slice::from_raw_parts(rsc, rsc_len) } };
    let key: &[u8; 16] = unsafe { &*bytes.cast() };
    match inner.keys.install(index, group != 0, key, sequence, flags) {
        Ok(()) => 0,
        Err(error) => {
            inner.fault = Some(error);
            inner.keys.clear();
            -1
        }
    }
}
unsafe extern "C" fn send(
    context: *mut c_void,
    destination: *const u8,
    protocol: u16,
    bytes: *const u8,
    size: usize,
) -> i32 {
    if destination.is_null() || bytes.is_null() || size > 1500 {
        return -1;
    }
    let inner = unsafe { &mut *context.cast::<Inner>() };
    let address: &[u8; 6] = unsafe { &*destination.cast() };
    if address != &inner.bssid || protocol != 0x888e {
        return -1;
    }
    let payload = unsafe { core::slice::from_raw_parts(bytes, size) };
    let result = inner.to_ds(address, protocol, payload).and_then(|frame| inner.push(Event::Transmit(frame)));
    match result {
        Ok(()) => 0,
        Err(error) => {
            inner.fault = Some(error);
            inner.keys.clear();
            -1
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn eloop_register_timeout(
    seconds: u32,
    microseconds: u32,
    handler: Timeout,
    context: *mut c_void,
    user: *mut c_void,
) -> i32 {
    let current = CURRENT.load(Ordering::Acquire);
    if current.is_null() {
        return -1;
    }
    let inner = unsafe { &mut *current };
    if inner.timers.len() == MAX_TIMERS {
        inner.fault = Some(Error::Busy);
        return -1;
    }
    let deadline = os::clock_us().saturating_add(seconds as u64 * 1_000_000).saturating_add(microseconds as u64);
    inner.timers.push(Timer { deadline, handler, context, user });
    0
}
#[unsafe(no_mangle)]
unsafe extern "C" fn eloop_cancel_timeout(handler: Timeout, context: *mut c_void, user: *mut c_void) -> i32 {
    let current = CURRENT.load(Ordering::Acquire);
    if current.is_null() {
        return 0;
    }
    let inner = unsafe { &mut *current };
    let before = inner.timers.len();
    inner.timers.retain(|timer| {
        !(timer.handler as usize == handler as usize
            && (context as usize == usize::MAX || timer.context == context)
            && (user as usize == usize::MAX || timer.user == user))
    });
    (before - inner.timers.len()) as i32
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_handshake_and_ccmp_reject_mic_replay_and_key_reinstallation() {
        assert_eq!(
            derive_pmk(b"password", b"IEEE").unwrap(),
            [
                0xf4, 0x2c, 0x6f, 0xc5, 0x2d, 0xf0, 0xeb, 0xef, 0x9e, 0xbb, 0x4b, 0x90, 0xb3, 0x8a, 0x5f, 0x90, 0x2e,
                0x83, 0xfe, 0x1b, 0x13, 0x5a, 0x70, 0xe2, 0x3a, 0xed, 0x76, 0x2e, 0x97, 0x10, 0xa1, 0x2e
            ]
        );
        let own = [2, 0, 0, 0, 0, 1];
        let ap = [2, 0, 0, 0, 0, 2];
        let mut session = Session::new(own, ap, b"IEEE", &[0x11; 32], RSN_IE, &[]).unwrap();
        session.associated(2).unwrap();
        assert!(!session.authorized());
        let mut m1 = [0u8; 99];
        m1[..9].copy_from_slice(&[2, 3, 0, 95, 2, 0, 0x8a, 0, 16]);
        m1[16] = 1;
        m1[17..49].fill(0x42);
        assert!(session.eapol(ap, &m1, false).unwrap());
        assert!(!session.authorized());
        let Some(Event::Transmit(frame)) = session.pop() else { panic!("missing M2") };
        assert_eq!(&frame[..2], &[8, 1]);
        assert_eq!(&frame[24..32], &[0xaa, 0xaa, 3, 0, 0, 0, 0x88, 0x8e]);
        assert_eq!(frame[32], 2);
        assert_eq!(frame[33], 3);
        assert!(session.ethernet(&[0; 14]).is_err());
        session.poll().unwrap();
        assert!(!session.authorized());
        unsafe extern "C" {
            fn deck_rsn_fixture_m3(
                pmk: *const u8,
                own: *const u8,
                ap: *const u8,
                m2: *const u8,
                m2_len: usize,
                replay: u8,
                out: *mut u8,
                capacity: usize,
            ) -> i32;
            fn deck_rsn_fixture_data(
                pmk: *const u8,
                own: *const u8,
                ap: *const u8,
                m2: *const u8,
                m2_len: usize,
                packet_number: u64,
                group: i32,
                out: *mut u8,
                capacity: usize,
            ) -> i32;
            fn deck_rsn_fixture_m3_rsnxe(
                pmk: *const u8,
                own: *const u8,
                ap: *const u8,
                m2: *const u8,
                m2_len: usize,
                replay: u8,
                out: *mut u8,
                capacity: usize,
            ) -> i32;
        }
        let m2 = &frame[32..];
        let mut m3 = [0; 256];
        let size = unsafe {
            deck_rsn_fixture_m3(
                [0x11; 32].as_ptr(),
                own.as_ptr(),
                ap.as_ptr(),
                m2.as_ptr(),
                m2.len(),
                2,
                m3.as_mut_ptr(),
                m3.len(),
            )
        };
        assert_eq!(size, 155);
        m3[81] ^= 1;
        assert!(!session.eapol(ap, &m3[..155], false).unwrap());
        assert!(!session.authorized());
        assert_eq!(unsafe { session.inner.as_ref().keys.installations }, 0);
        m3[81] ^= 1;
        assert!(session.eapol(ap, &m3[..155], false).unwrap());
        assert!(session.authorized());
        assert_eq!(unsafe { session.inner.as_ref().keys.installations }, 2);
        let Some(Event::Transmit(m4)) = session.pop() else { panic!("missing M4") };
        assert_eq!(&m4[..2], &[8, 1]); // First M4 precedes staged-key activation.
        assert!(!session.eapol(ap, &m3[..155], false).unwrap()); // replay
        assert!(session.pop().is_none());
        let mut ethernet = vec![0; 18];
        ethernet[..6].copy_from_slice(&[2, 0, 0, 0, 0, 3]);
        ethernet[6..12].copy_from_slice(&own);
        ethernet[12..].copy_from_slice(&[8, 0, b'd', b'a', b't', b'a']);
        let encrypted = session.ethernet(&ethernet).unwrap();
        assert_eq!(&encrypted[..2], &[8, 0x41]);
        assert_eq!(&encrypted[24..32], &[1, 0, 0, 0x20, 0, 0, 0, 0]);
        let size = unsafe {
            deck_rsn_fixture_m3(
                [0x11; 32].as_ptr(),
                own.as_ptr(),
                ap.as_ptr(),
                m2.as_ptr(),
                m2.len(),
                3,
                m3.as_mut_ptr(),
                m3.len(),
            )
        };
        assert_eq!(size, 155);
        assert!(session.eapol(ap, &m3[..155], false).unwrap());
        assert_eq!(unsafe { session.inner.as_ref().keys.installations }, 2);
        let Some(Event::Transmit(m4)) = session.pop() else { panic!("missing repeated M4") };
        assert_eq!(&m4[..2], &[8, 0x41]);
        assert_eq!(&m4[24..32], &[2, 0, 0, 0x20, 0, 0, 0, 0]); // PN was not reset.
        let mut incoming = [0; 256];
        let size = unsafe {
            deck_rsn_fixture_data(
                [0x11; 32].as_ptr(),
                own.as_ptr(),
                ap.as_ptr(),
                m2.as_ptr(),
                m2.len(),
                1,
                0,
                incoming.as_mut_ptr(),
                incoming.len(),
            )
        };
        assert_eq!(size, 52);
        incoming[51] ^= 1;
        assert_eq!(
            session.receive_data_checked(&incoming[..52]).unwrap_err(),
            DataError { reason: DropReason::Integrity, error: Error::Checksum }
        );
        incoming[51] ^= 1;
        incoming[10] ^= 2;
        assert_eq!(session.receive_data_checked(&incoming[..52]).unwrap_err().reason, DropReason::Peer);
        incoming[10] ^= 2;
        incoming[0] |= 0x80;
        assert_eq!(session.receive_data_checked(&incoming[..52]).unwrap_err().reason, DropReason::Header);
        incoming[0] &= !0x80;
        let received = session.receive_data(&incoming[..52]).unwrap().unwrap();
        assert_eq!(&received[..6], &own);
        assert_eq!(&received[6..], &[2, 0, 0, 0, 0, 3, 8, 0, b'd', b'a', b't', b'a']);
        assert_eq!(
            session.receive_data_checked(&incoming[..52]).unwrap_err(),
            DataError { reason: DropReason::Replay, error: Error::Replay }
        );
        let size = unsafe {
            deck_rsn_fixture_data(
                [0x11; 32].as_ptr(),
                own.as_ptr(),
                ap.as_ptr(),
                m2.as_ptr(),
                m2.len(),
                2,
                0,
                incoming.as_mut_ptr(),
                incoming.len(),
            )
        };
        assert_eq!(size, 52);
        incoming[31] = 255; // Forged high PN must not advance replay state.
        assert_eq!(session.receive_data(&incoming[..52]), Err(Error::Checksum));
        incoming[31] = 0;
        assert!(session.receive_data(&incoming[..52]).unwrap().is_some());
        let size = unsafe {
            deck_rsn_fixture_data(
                [0x11; 32].as_ptr(),
                own.as_ptr(),
                ap.as_ptr(),
                m2.as_ptr(),
                m2.len(),
                1,
                1,
                incoming.as_mut_ptr(),
                incoming.len(),
            )
        };
        assert_eq!(size, 52);
        assert_eq!(&session.receive_data(&incoming[..52]).unwrap().unwrap()[..6], &[255; 6]);
        assert!(session.receive_data(&incoming[..52]).is_err());
        let leaving=session.leaving_frame().unwrap();
        let next=session.leaving_frame().unwrap();
        assert_eq!(&leaving[24..],&[3,0]);
        assert_eq!(u16::from_le_bytes(next[22..24].try_into().unwrap())>>4,
            ((u16::from_le_bytes(leaving[22..24].try_into().unwrap())>>4)+1)&4095);
        session.close().unwrap();
        assert!(!session.authorized());
        assert!(session.receive_data(&incoming[..52]).is_err());
        assert!(session.ethernet(&ethernet).is_err());
        drop(session);
        let mut fresh=Session::new(own,ap,b"IEEE",&[0x11;32],RSN_IE,&[]).unwrap();
        fresh.associated(2).unwrap();assert!(!fresh.authorized());
        assert!(fresh.receive_data(&incoming[..52]).is_err());
        assert!(fresh.ethernet(&ethernet).is_err());drop(fresh);
        // RSNXE must be bound to the selected beacon too. An authenticator
        // omitting that advertised extension cannot authorize this station.
        assert!(Session::new(own, ap, b"IEEE", &[0x11; 32], RSN_IE, &[244, 2, 0]).is_err());
        let mut extended = Session::new(own, ap, b"IEEE", &[0x11; 32], RSN_IE, &[244, 1, 0]).unwrap();
        extended.associated(2).unwrap();
        extended.eapol(ap, &m1, false).unwrap();
        let Some(Event::Transmit(m2)) = extended.pop() else { panic!("missing extended M2") };
        let size = unsafe {
            deck_rsn_fixture_m3(
                [0x11; 32].as_ptr(),
                own.as_ptr(),
                ap.as_ptr(),
                m2[32..].as_ptr(),
                m2.len() - 32,
                2,
                m3.as_mut_ptr(),
                m3.len(),
            )
        };
        assert_eq!(size, 155);
        let _ = extended.eapol(ap, &m3[..155], false);
        assert!(!extended.authorized());
        assert_eq!(unsafe { extended.inner.as_ref().keys.installations }, 0);
        drop(extended);
        let mut matched = Session::new(own, ap, b"IEEE", &[0x11; 32], RSN_IE, &[244, 1, 0]).unwrap();
        matched.associated(2).unwrap();
        matched.eapol(ap, &m1, false).unwrap();
        let Some(Event::Transmit(m2)) = matched.pop() else { panic!("missing matching extended M2") };
        let size = unsafe {
            deck_rsn_fixture_m3_rsnxe(
                [0x11; 32].as_ptr(),
                own.as_ptr(),
                ap.as_ptr(),
                m2[32..].as_ptr(),
                m2.len() - 32,
                2,
                m3.as_mut_ptr(),
                m3.len(),
            )
        };
        assert_eq!(size, 163);
        assert!(matched.eapol(ap, &m3[..163], false).unwrap());
        assert!(matched.authorized());
        assert_eq!(unsafe { matched.inner.as_ref().keys.installations }, 2);
    }
}
