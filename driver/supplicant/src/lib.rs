// SPDX-License-Identifier: BSD-3-Clause
//! The WPA2-PSK supplicant for Wi-Fi drivers whose chip leaves the 4-way and group-key handshakes to the host: the
//! unchanged hostap 2.12 RSN state machine (vendor/hostap2.12, PROVENANCE in driver/wifi), behind a bridge
//! (shim/entry.c) and the OS adapter it calls (os.rs). One implementation for every such driver (unified architecture
//! §2.5): the phones' WCN3990 owner links it; the Deck's rtw88 driver still has its own adapter over the same C.
//!
//! The driver supplies a `Host`: it sends EAPOL to the AP and installs keys, in the order hostap asks (message 4, then
//! the pairwise key, then the group key). A chip that encrypts in hardware installs them in the firmware. Keys and the
//! PMK never leave the session except through `Host::install_key`, and nothing here prints them.
#![no_std]
extern crate alloc;
#[cfg(not(target_os = "none"))]
extern crate std;

mod os;

use alloc::{boxed::Box, vec::Vec};
use core::{
    ffi::c_void,
    ptr::NonNull,
    sync::atomic::{AtomicPtr, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The network, addresses or elements given can't make a session.
    Configuration,
    /// Another session is inside a call on this thread's behalf.
    Busy,
    /// hostap or the host refused a frame or a key.
    Refused,
}

/// Which CCMP key hostap installs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// The new pairwise key for receiving only, before message 4 is sent (KEY_FLAG_PAIRWISE_NEXT). A chip that installs
    /// keys in firmware can wait for `Pairwise`, which follows once message 4 is out.
    PairwiseNext,
    /// The pairwise key for both directions (KEY_FLAG_PAIRWISE_RX_TX).
    Pairwise,
    /// A group key, with its index (1 to 3).
    Group(u8),
}

/// What the driver does for the supplicant.
pub trait Host {
    /// An EAPOL frame (the 802.1X payload, EtherType 0x888e) for the AP. False if it can't be queued.
    fn send(&mut self, payload: &[u8]) -> bool;
    /// A CCMP key. `sequence` is the receive sequence counter the AP gave (up to 6 bytes, little endian). False if it
    /// can't be installed.
    fn install_key(&mut self, which: Key, key: &[u8; 16], sequence: &[u8]) -> bool;
}
const KEY_FLAG_PAIRWISE_NEXT: u32 = 164;
const KEY_FLAG_PAIRWISE_RX_TX: u32 = 44;
const KEY_FLAG_GROUP_RX: u32 = 20;

const COMPLETED: u32 = 9;
const MAX_TIMERS: usize = 32;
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
    #[allow(clippy::too_many_arguments)]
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
    fn pbkdf2_sha1(password: *const u8, ssid: *const u8, ssid_len: usize, iterations: i32, out: *mut u8, size: usize) -> i32;
}

struct Inner {
    core: *mut c_void,
    bssid: [u8; 6],
    state: u32,
    timers: Vec<Timer>,
    refused: bool,
    disconnected: Option<u16>,
    /// The host of the call in progress; null between calls.
    host: Option<*mut (dyn Host + 'static)>,
}

/// The session whose call is in progress, for hostap's timer callbacks.
static CURRENT: AtomicPtr<Inner> = AtomicPtr::new(core::ptr::null_mut());
struct Enter(*mut Inner);
impl Enter {
    fn new(inner: *mut Inner, host: &mut dyn Host) -> Result<Self, Error> {
        CURRENT.compare_exchange(core::ptr::null_mut(), inner, Ordering::Acquire, Ordering::Relaxed).map_err(|_| Error::Busy)?;
        // SAFETY: only for this call; Drop clears it before `host`'s borrow ends.
        let host: *mut (dyn Host + 'static) = unsafe { core::mem::transmute(host as *mut dyn Host) };
        unsafe { (*inner).host = Some(host) };
        Ok(Self(inner))
    }
}
impl Drop for Enter {
    fn drop(&mut self) {
        unsafe { (*self.0).host = None };
        CURRENT.store(core::ptr::null_mut(), Ordering::Release);
    }
}

/// One association's RSN state: made for a BSS before association, told `associated`, fed the AP's EAPOL frames.
pub struct Session {
    inner: NonNull<Inner>,
}
impl Session {
    /// `ap_rsn_ie` and `assoc_ie` are whole RSN elements (ID, length, body): the AP's from its beacon, and ours from
    /// the association request. `ap_rsnxe` is the AP's RSNXE, or empty.
    pub fn new(own: [u8; 6], bssid: [u8; 6], ssid: &[u8], pmk: &[u8; 32], ap_rsn_ie: &[u8], ap_rsnxe: &[u8], assoc_ie: &[u8]) -> Result<Self, Error> {
        let element = |ie: &[u8], id: u8| ie.len() >= 2 && ie[0] == id && ie[1] as usize + 2 == ie.len();
        if ssid.is_empty() || ssid.len() > 32 || !element(ap_rsn_ie, 48) || !element(assoc_ie, 48)
            || (!ap_rsnxe.is_empty() && !element(ap_rsnxe, 244))
            || [own, bssid].iter().any(|a| a[0] & 1 != 0 || a.iter().all(|&b| b == 0))
        {
            return Err(Error::Configuration);
        }
        let inner = Box::into_raw(Box::new(Inner { core: core::ptr::null_mut(), bssid, state: 0, timers: Vec::with_capacity(MAX_TIMERS), refused: false, disconnected: None, host: None }));
        struct Nobody;
        impl Host for Nobody {
            fn send(&mut self, _: &[u8]) -> bool { false }
            fn install_key(&mut self, _: Key, _: &[u8; 16], _: &[u8]) -> bool { false }
        }
        let enter = match Enter::new(inner, &mut Nobody) {
            Ok(enter) => enter,
            Err(e) => {
                drop(unsafe { Box::from_raw(inner) });
                return Err(e);
            }
        };
        let ops = Operations { context: inner.cast(), state, disconnect, key, send };
        let core = unsafe {
            deck_rsn_create(
                &ops, own.as_ptr(), bssid.as_ptr(), pmk.as_ptr(), ssid.as_ptr(), ssid.len(), ap_rsn_ie.as_ptr(), ap_rsn_ie.len(),
                if ap_rsnxe.is_empty() { core::ptr::null() } else { ap_rsnxe.as_ptr() }, ap_rsnxe.len(),
                assoc_ie.as_ptr(), assoc_ie.len(),
            )
        };
        drop(enter);
        if core.is_null() {
            drop(unsafe { Box::from_raw(inner) });
            return Err(Error::Configuration);
        }
        unsafe { (*inner).core = core };
        Ok(Self { inner: NonNull::new(inner).unwrap() })
    }
    fn call<T>(&mut self, host: &mut dyn Host, f: impl FnOnce(&mut Inner) -> T) -> Result<T, Error> {
        let _enter = Enter::new(self.inner.as_ptr(), host)?;
        let inner = unsafe { &mut *self.inner.as_ptr() };
        inner.refused = false;
        let value = f(inner);
        if inner.refused { Err(Error::Refused) } else { Ok(value) }
    }
    /// The station is associated: the handshake starts with the AP's message 1.
    pub fn associated(&mut self, host: &mut dyn Host) -> Result<(), Error> {
        self.call(host, |inner| unsafe { deck_rsn_associated(inner.core) })
    }
    /// An EAPOL frame from the AP. Ok(true) if hostap took it.
    pub fn eapol(&mut self, host: &mut dyn Host, payload: &[u8]) -> Result<bool, Error> {
        self.eapol_encrypted(host, payload, false)
    }
    /// An EAPOL frame from the AP, with whether the 802.11 frame was CCMP/TKIP protected
    /// (`true` for post-handshake GTK rekey frames, required by hostap's `FRAME_ENCRYPTED` check).
    pub fn eapol_encrypted(&mut self, host: &mut dyn Host, payload: &[u8], encrypted: bool) -> Result<bool, Error> {
        if payload.len() < 4 || payload.len() > 1500 {
            return Err(Error::Refused);
        }
        let enc = i32::from(encrypted);
        self.call(host, |inner| unsafe { deck_rsn_receive(inner.core, inner.bssid.as_ptr(), payload.as_ptr(), payload.len(), enc) == 1 })
    }
    /// Runs hostap's timers that are due.
    pub fn poll(&mut self, host: &mut dyn Host) -> Result<(), Error> {
        self.call(host, |inner| {
            for _ in 0..MAX_TIMERS {
                let now = os::clock_us();
                let Some(at) = inner.timers.iter().position(|t| t.deadline <= now) else { break };
                let timer = inner.timers.remove(at);
                unsafe { (timer.handler)(timer.context, timer.user) };
            }
        })
    }
    /// The handshake has finished and every key is installed.
    pub fn completed(&self) -> bool {
        unsafe { self.inner.as_ref().state == COMPLETED }
    }
    /// hostap gave up on the association, with this reason code.
    pub fn disconnected(&self) -> Option<u16> {
        unsafe { self.inner.as_ref().disconnected }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        struct Nobody;
        impl Host for Nobody {
            fn send(&mut self, _: &[u8]) -> bool { false }
            fn install_key(&mut self, _: Key, _: &[u8; 16], _: &[u8]) -> bool { false }
        }
        let inner = self.inner.as_ptr();
        // Erases the PMK and keys in the C state; then the Rust side.
        let _ = self.call(&mut Nobody, |inner| unsafe {
            deck_rsn_disassociated(inner.core);
            deck_rsn_destroy(inner.core);
        });
        unsafe {
            core::ptr::drop_in_place(inner);
            os::wipe_raw(inner.cast::<u8>(), core::mem::size_of::<Inner>());
            alloc::alloc::dealloc(inner.cast(), alloc::alloc::Layout::new::<Inner>());
        }
    }
}

/// The PMK for a WPA2 passphrase and SSID (IEEE 802.11-2020 J.4, hostap's PBKDF2-SHA1), or None if either is invalid.
pub fn derive_pmk(passphrase: &[u8], ssid: &[u8]) -> Option<[u8; 32]> {
    if !(8..=63).contains(&passphrase.len()) || passphrase.contains(&0) || ssid.is_empty() || ssid.len() > 32 {
        return None;
    }
    let mut password = passphrase.to_vec();
    password.push(0);
    let mut pmk = [0; 32];
    let result = unsafe { pbkdf2_sha1(password.as_ptr(), ssid.as_ptr(), ssid.len(), 4096, pmk.as_mut_ptr(), pmk.len()) };
    os::wipe(&mut password);
    if result == 0 {
        Some(pmk)
    } else {
        os::wipe(&mut pmk);
        None
    }
}

fn host(inner: &mut Inner) -> Option<&mut dyn Host> {
    inner.host.map(|h| unsafe { &mut *h })
}
unsafe extern "C" fn state(context: *mut c_void, value: u32) {
    unsafe { (*context.cast::<Inner>()).state = value };
}
unsafe extern "C" fn disconnect(context: *mut c_void, reason: u16) {
    let inner = unsafe { &mut *context.cast::<Inner>() };
    inner.state = 0;
    inner.disconnected = Some(reason);
}
#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn key(context: *mut c_void, index: i32, group: i32, rsc: *const u8, rsc_len: usize, bytes: *const u8, size: usize, flags: u32) -> i32 {
    let inner = unsafe { &mut *context.cast::<Inner>() };
    let which = match (group != 0, index, flags) {
        (true, 1..=3, KEY_FLAG_GROUP_RX) => Some(Key::Group(index as u8)),
        (false, 0, KEY_FLAG_PAIRWISE_NEXT) => Some(Key::PairwiseNext),
        (false, 0, KEY_FLAG_PAIRWISE_RX_TX) => Some(Key::Pairwise),
        _ => None,
    };
    let Some(which) = which.filter(|_| size == 16 && !bytes.is_null() && rsc_len <= 6 && (rsc_len == 0 || !rsc.is_null())) else {
        inner.refused = true;
        return -1;
    };
    let sequence = if rsc_len == 0 { &[][..] } else { unsafe { core::slice::from_raw_parts(rsc, rsc_len) } };
    let key: &[u8; 16] = unsafe { &*bytes.cast() };
    if host(inner).is_some_and(|h| h.install_key(which, key, sequence)) {
        0
    } else {
        {
            inner.refused = true;
            -1
        }
    }
}
unsafe extern "C" fn send(context: *mut c_void, destination: *const u8, protocol: u16, bytes: *const u8, size: usize) -> i32 {
    let inner = unsafe { &mut *context.cast::<Inner>() };
    if destination.is_null() || bytes.is_null() || size > 1500 || protocol != 0x888e
        || unsafe { core::slice::from_raw_parts(destination, 6) } != inner.bssid
    {
        inner.refused = true;
        return -1;
    }
    let payload = unsafe { core::slice::from_raw_parts(bytes, size) };
    if host(inner).is_some_and(|h| h.send(payload)) {
        0
    } else {
        {
            inner.refused = true;
            -1
        }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn eloop_register_timeout(seconds: u32, microseconds: u32, handler: Timeout, context: *mut c_void, user: *mut c_void) -> i32 {
    let current = CURRENT.load(Ordering::Acquire);
    if current.is_null() {
        return -1;
    }
    let inner = unsafe { &mut *current };
    if inner.timers.len() == MAX_TIMERS {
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
    inner.timers.retain(|t| {
        !(t.handler as usize == handler as usize
            && (context as usize == usize::MAX || t.context == context)
            && (user as usize == usize::MAX || t.user == user))
    });
    (before - inner.timers.len()) as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// hostap runs one session's call at a time per process (`CURRENT`; a second one is Busy), so the tests take
    /// turns: in parallel they failed now and then with Busy.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    unsafe extern "C" {
        fn deck_rsn_fixture_m3(pmk: *const u8, own: *const u8, ap: *const u8, m2: *const u8, m2_len: usize, replay: u8, out: *mut u8, capacity: usize) -> i32;
    }
    const RSN: [u8; 22] = [48, 20, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 4, 1, 0, 0, 15, 172, 2, 0, 0];
    #[derive(Default)]
    struct Recorded {
        sent: Vec<Vec<u8>>,
        keys: Vec<(Key, [u8; 16])>,
        /// Everything in order: 's' for a frame, 'k' for a key.
        order: Vec<char>,
    }
    impl Host for Recorded {
        fn send(&mut self, payload: &[u8]) -> bool {
            self.sent.push(payload.to_vec());
            self.order.push('s');
            true
        }
        fn install_key(&mut self, which: Key, key: &[u8; 16], _: &[u8]) -> bool {
            self.keys.push((which, *key));
            self.order.push('k');
            true
        }
    }
    fn message_1() -> [u8; 99] {
        let mut m1 = [0u8; 99];
        m1[..9].copy_from_slice(&[2, 3, 0, 95, 2, 0, 0x8a, 0, 16]);
        m1[16] = 1;
        m1[17..49].fill(0x42);
        m1
    }

    #[test]
    fn the_pmk_is_ieee_802_11_j4s() {
        let _serial = serial();
        assert_eq!(derive_pmk(b"password", b"IEEE").unwrap()[..4], [0xf4, 0x2c, 0x6f, 0xc5]);
        assert_eq!(derive_pmk(b"short", b"IEEE"), None);
    }

    #[test]
    fn a_handshake_sends_message_4_then_installs_the_pairwise_and_group_keys() {
        let _serial = serial();
        let (own, ap) = ([2, 0, 0, 0, 0, 1], [2, 0, 0, 0, 0, 2]);
        let pmk = derive_pmk(b"password", b"IEEE").unwrap();
        let mut host = Recorded::default();
        let mut s = Session::new(own, ap, b"IEEE", &pmk, &RSN, &[], &RSN).unwrap();
        s.associated(&mut host).unwrap();
        assert!(s.eapol(&mut host, &message_1()).unwrap());
        assert_eq!(host.sent.len(), 1, "message 2");
        let m2 = host.sent[0].clone();
        let mut m3 = vec![0u8; 512];
        let n = unsafe { deck_rsn_fixture_m3(pmk.as_ptr(), own.as_ptr(), ap.as_ptr(), m2.as_ptr(), m2.len(), 2, m3.as_mut_ptr(), m3.len()) };
        assert!(n > 0);
        assert!(!s.completed());
        assert!(s.eapol(&mut host, &m3[..n as usize]).unwrap());
        assert!(s.completed());
        // Message 2; the pairwise key staged for receiving; message 4; the pairwise key for both ways; the group key.
        assert_eq!(host.order, ['s', 'k', 's', 'k', 'k']);
        assert_eq!(host.keys.iter().map(|k| k.0).collect::<Vec<_>>(), [Key::PairwiseNext, Key::Pairwise, Key::Group(1)]);
        assert_eq!(host.keys[0].1, host.keys[1].1);
        assert_eq!(host.keys[2].1, [0x77; 16]);
    }

    #[test]
    fn a_message_3_under_another_passphrase_installs_nothing() {
        let _serial = serial();
        let (own, ap) = ([2, 0, 0, 0, 0, 1], [2, 0, 0, 0, 0, 2]);
        let mut host = Recorded::default();
        let mut s = Session::new(own, ap, b"IEEE", &derive_pmk(b"not the password", b"IEEE").unwrap(), &RSN, &[], &RSN).unwrap();
        s.associated(&mut host).unwrap();
        s.eapol(&mut host, &message_1()).unwrap();
        let m2 = host.sent[0].clone();
        let ap_pmk = derive_pmk(b"password", b"IEEE").unwrap();
        let mut m3 = vec![0u8; 512];
        let n = unsafe { deck_rsn_fixture_m3(ap_pmk.as_ptr(), own.as_ptr(), ap.as_ptr(), m2.as_ptr(), m2.len(), 2, m3.as_mut_ptr(), m3.len()) };
        assert!(n > 0);
        let _ = s.eapol(&mut host, &m3[..n as usize]);
        assert!(!s.completed());
        assert!(host.keys.is_empty());
    }
}
