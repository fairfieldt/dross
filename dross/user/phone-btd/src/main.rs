//! btd: the OnePlus 6's long-lived Bluetooth owner (phone/plans/bluetooth.md, "The long-lived
//! owner"). A session starts it once. It serves `bluetooth/control` through the broker from start
//! to end, starting with Bluetooth off, and powers the controller only while Bluetooth is on
//! (bt_owner::radio): SetPower(true) runs qca-bt's start-up and bt-host's, SetPower(false)
//! bt-host's reset and qca-bt's shutdown (pre-shutdown command, power-off byte). It takes power
//! profile 8 and the UART of engine 6 at the first power-on and holds them to the session's end:
//! until then it touches nothing, and its acquisition stays clear of the session's own at
//! start-up (dwc3d does not ask again after a Busy). Receive only: discovery is a passive LE
//! scan; pairing and connections are refused (Denied). Counts and signal strength only on the
//! console.
//!
//! When the session ends (`%session-ms` after btd starts) it powers the controller off, prints the
//! UART counters and the session's verdict, writes `done` on its `done` channel and exits, so the
//! session's `reboot` finds the controller idle.
//!
//! The phone shell runs it as an init service (dross/DRIVER-RESTART.md). Asked to stop, it ends the
//! session at once the same way, without `done`, and exits; init starts it again, or the build
//! `ship.py --restart btd` shipped. A later run registers `bluetooth/control` again on the same
//! admin connection (the broker replaces the old registration; its clients connect again) and
//! takes over power profile 8 and the attached UART when Bluetooth is next turned on: the kernel
//! passes both to it once the old run has gone. Each power-on starts with the power-off byte, so
//! a controller a crashed run left on is reset.
//!
//! Bootstrap: `services`, a broker admin connection on which it registers `bluetooth/control`;
//! `resource/qcom-bt-power`; `firmware/crbtfw21` and `firmware/crnv21` with their lengths
//! `%bt-patch-bytes` and `%bt-nvm-bytes`; `%session-ms` (default 12000, inside a boot without a
//! USB session; at most 600000; 0 for a phone in normal use, which has no end); `done`, optional.
//!
//! In a session (init.conf), with the modules `btd` (this program), `crbtfw21`, `crnv21` and
//! `serviced` (the broker):
//!
//! ```text
//! channel btadmin
//! channel btdone
//! channel btui
//! channel btstore
//! broker @btadmin=admin/bluetooth @btui=view/bluetooth @btstore=view/bluetooth-store %rules/bluetooth=bluetooth/control:bluetooth %rules/store=bluetooth:files
//! native btd @btadmin=services @btdone=done @btstore=store @resource/qcom-bt-power=resource/qcom-bt-power @module/crbtfw21=firmware/crbtfw21 @module/crnv21=firmware/crnv21 %bt-patch-bytes=217676 %bt-nvm-bytes=4619 %session-ms=SESSION_MS %headset-peer=HEAD_SET_ADDRESS
//! ...
//! wait btdone 5000
//! ```
//!
//! The headset (plan `bluetooth-headset-mic.md`): `%headset-peer` names the one classic device
//! this owner may pair with or connect to, by its 12 hex digits, and `@btstore` is the private
//! Bluetooth store (`bluetooth:files`) where the link key lives. Settings pairs it through
//! `bluetooth/control`'s Pair (a classic DeviceId), answers a comparison with Confirm and drops it
//! with Forget; the key never leaves the store, the controller and this owner's memory, and is
//! never printed or in an image, a command line or an init file. With no `%headset-peer` the owner
//! is what it was: a receive-only scan, with every classic packet refused.
//!
//! A client (a Settings panel) gets `@btui=view` (its broker view) and connects to
//! `bluetooth/control` with `oscar_bluetooth_control::client`.
//!
//! The probe watchdog: power profile 8's acquisition borrows the boot guard for 5 s, once; the
//! held lease and the UART steps borrow nothing. A session longer than 15 s needs a holder that
//! keeps the watchdog fed (dwc3d's USB session). An acquisition that meets another holder's turn
//! (Busy, ShouldWait) is asked again for up to 3 s. If the profile or the UART cannot be had, the
//! service stays, described as unavailable.
#![no_std]
#![no_main]
extern crate alloc;
mod phone;
use bt_owner::radio::{Files, Platform, Radio, Service};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::Duration,
    owned::OwnedHandle,
    println,
    service::Service as Run,
    sys,
};
use oscar_bluetooth_control::{
    links,
    server::Server,
    service::{Backend, Controller},
};
use phone::{ATTACHED_PORT, HANDOFF_OK, PASS, Uart, added, counters, entropy, module, now_ms};
dross_rt::main!(main);

/// Without `%session-ms`: inside a boot's 15 s probe watchdog.
const FINITE_MS: u64 = 12_000;
/// The longest USB session the kernel allows.
const SESSION_MAX_MS: u64 = 600_000;
/// For the power acquisition when another holder's turn is in flight.
const ACQUIRE_MS: u64 = 3000;
/// Between polls while nothing runs: a client's request waits at most this.
const IDLE_MS: u64 = 10;

fn main(handle: Handle) -> i32 {
    let code = match Bootstrap::read(handle) {
        Ok(boot) => {
            let started = sys::clock();
            // `%session-ms=0` is a phone in normal use (phone/WATCHDOG.md): no end. The figure is only large.
            let session_ms = match boot.value_u64("session-ms") {
                Some(0) => u64::MAX / 4000,
                asked => asked.unwrap_or(FINITE_MS).min(SESSION_MAX_MS),
            };
            let (code, stopped) = run(&boot, started, session_ms);
            // A stop is init's, not the session's end.
            if let Some(done) = boot.handle("done").filter(|_| !stopped) {
                let _ = sys::channel_write(done, b"done", &[]);
            }
            code
        }
        Err(e) => {
            println!("bootstrap refused {e:?}");
            1
        }
    };
    sys::log_written();
    code
}

/// The exit code, and whether init asked this run to stop.
fn run(boot: &Bootstrap, started: u64, session_ms: u64) -> (i32, bool) {
    let supervised = Run::from(boot);
    let code = |code| (code, false);
    let Some(authority) = boot.handle("resource/qcom-bt-power") else {
        println!("FAIL at power: no resource/qcom-bt-power");
        return code(1);
    };
    let (patch, nvm) = match (
        module(boot, "firmware/crbtfw21", "bt-patch-bytes"),
        module(boot, "firmware/crnv21", "bt-nvm-bytes"),
    ) {
        (Ok(p), Ok(m)) => (p, m),
        (Err(e), _) | (_, Err(e)) => {
            println!("FAIL at firmware: {e}");
            return code(1);
        }
    };
    // The TLV header's length must cover exactly the module's named length.
    if patch.len() < 4 || (u32::from_le_bytes([patch[0], patch[1], patch[2], patch[3]]) >> 8) as usize + 4 != patch.len() {
        println!("FAIL at firmware: patch length differs from its TLV header");
        return code(1);
    }
    // Registered before the controller is touched, so a client can connect while it starts.
    let Some(services) = boot.handle("services") else {
        println!("FAIL at services: no broker admin connection");
        return code(1);
    };
    // SAFETY: the bootstrap's handle, used only here.
    let services = unsafe { OwnedHandle::from_raw(services) };
    let registered = if supervised.start() > 1 { Server::resume(services) } else { Server::register(services) };
    let server = match registered {
        Ok(server) => server,
        Err(e) => {
            println!("FAIL at services: bluetooth/control not registered: {e:?}");
            return code(1);
        }
    };
    let store = boot.handle("store");
    // SAFETY: the bootstrap's handle, used only by this store.
    let store = store.map(|v| links::Files::new(Some(unsafe { OwnedHandle::from_raw(v) }), supervised.start() > 1));
    let mut platform = Phone { authority, lease: None, server, at_ready: None, store };
    if session_ms > SESSION_MAX_MS {
        println!("serving bluetooth/control; Bluetooth off");
    } else {
        println!("serving bluetooth/control for {} s; Bluetooth off", session_ms / 1000);
    }
    let end_us = started / 1000 + session_ms * 1000;
    // The one classic peer: the user's own headset, selected in the image's configuration by its
    // address (never a key), with the bond the store holds. Nothing else is paired with or paged.
    let (peer, bond) = match headset(boot) {
        Ok(found) => found,
        Err(e) => {
            println!("headset configuration refused: {e}");
            (None, None)
        }
    };
    let mut radio = Radio::new(Files { patch, nvm }, entropy);
    if let Some(peer) = peer {
        radio.set_headset(peer, bond);
        println!("headset: one selected peer, {}", if bond.is_some() { "bonded" } else { "not yet paired" });
    }
    let mut service = Service::new(radio, end_us);
    let mut stopped = false;
    while !service.step(&mut platform) {
        if !stopped && supervised.stop_requested() {
            println!("asked to stop: Bluetooth off");
            stopped = true;
            service.end();
        }
    }
    let stats = service.radio().stats.clone();
    if stats.denied > 0 {
        println!("denied {} pair and connect requests", stats.denied);
    }
    if let Some(ms) = stats.ready_ms {
        println!("HCI ready at most {ms} ms after the first UART byte, {} power-ons", stats.ready);
    }
    // No counters when Bluetooth was never on: the UART was not taken.
    let counts = platform.lease.and_then(|lease| sys::uart_counters(lease).ok()).map(counters);
    let verdict = service.radio().verdict(counts.map(|c| c[0]), counts.map(|c| c[1]));
    println!("{}", verdict.line());
    (if verdict.passed() { 0 } else { 1 }, stopped)
}

/// The selected headset, from the image's configuration (`%headset-peer`, its 12 hex digits) and
/// the bond in fsd's private Bluetooth store (`@store`, a view whose rule is `bluetooth:files`).
/// The address is the user's and lives in `~/.config/dross/` and the image; the key lives only in
/// the store, and a key found anywhere else is not used.
fn headset(boot: &Bootstrap) -> Result<(Option<[u8; 6]>, Option<[u8; 16]>), &'static str> {
    let Some(text) = boot.value("headset-peer") else {
        return Ok((None, None));
    };
    let mut peer = [0u8; 6];
    hex(text, &mut peer).ok_or("the headset's address is not 12 hex digits")?;
    // The controller carries an address least significant byte first; the digits are written the
    // other way round.
    peer.reverse();
    let view = boot.handle("store");
    // SAFETY: the bootstrap's handle, used only by this store.
    let mut store = links::Files::new(view.map(|v| unsafe { OwnedHandle::from_raw(v) }), false);
    let bond = store
        .load()
        .map_err(|_| "the link-key store could not be read")?
        .iter()
        .find(|link| link.address.0 == peer)
        .map(|link| link.key);
    Ok((Some(peer), bond))
}

/// Reads hex digits, colons allowed, into `out`. Nothing else is accepted.
fn hex(text: &str, out: &mut [u8]) -> Option<()> {
    let digits: alloc::vec::Vec<u8> = text.bytes().filter(|b| *b != b':').collect();
    if digits.len() != out.len() * 2 {
        return None;
    }
    let value = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    for (i, pair) in digits.chunks(2).enumerate() {
        out[i] = (value(pair[0])? << 4) | value(pair[1])?;
    }
    Some(())
}

/// The owner's platform on the phone: the hardware, the console, the UART's counters, the
/// broker's clients.
struct Phone {
    authority: Handle,
    /// Power profile 8, once taken.
    lease: Option<Handle>,
    server: Server,
    /// The UART's counters at HCI ready.
    at_ready: Option<u64>,
    /// The private store, when the image gave this owner one.
    store: Option<links::Files>,
}

impl Platform<Uart> for Phone {
    /// Power profile 8, asked again while another holder's turn is in flight, then UART_ATTACH.
    fn acquire(&mut self) -> Option<Uart> {
        let give_up = now_ms() + ACQUIRE_MS;
        let lease = loop {
            match sys::platform_power_acquire(self.authority) {
                Ok(lease) => break lease,
                Err(Error::Busy | Error::ShouldWait) if now_ms() < give_up => {
                    dross_rt::thread::sleep(Duration::from_millis(10))
                }
                Err(e) => {
                    println!("power profile 8 refused: {e:?}");
                    return None;
                }
            }
        };
        self.lease = Some(lease);
        // The kernel prints the attach line, or the inventory and why it refused.
        match sys::uart_attach(lease) {
            Ok(word) if word & ATTACHED_PORT != 0 => Some(Uart::new(lease)),
            Ok(word) => {
                println!(
                    "UART_ATTACH refused: word {word:x} (inventory {}, engine {})",
                    if word & PASS != 0 { "ok" } else { "failed" },
                    if word & HANDOFF_OK != 0 { "idle" } else { "refused" }
                );
                None
            }
            Err(e) => {
                println!("UART_ATTACH refused: {e:?}");
                None
            }
        }
    }
    fn now_us(&mut self, _: Option<&mut Uart>) -> u64 {
        sys::clock() / 1000
    }
    fn line(&mut self, text: &str) {
        println!("{text}");
    }
    fn starting(&mut self, port: &mut Uart) {
        port.fresh();
    }
    fn failed(&mut self, port: &mut Uart) {
        port.print_refusal();
        port.print_stop("at the failure");
    }
    /// Receive errors from HCI ready to the shutdown fail the session; those at the power bytes
    /// and the baud switch do not (as btcheck).
    fn on_period(&mut self, port: &mut Uart, ending: bool) -> bool {
        let now = sys::uart_counters(port.lease).ok();
        if !ending {
            self.at_ready = now;
            return true;
        }
        let same = now.is_some() && now.map(counters) == self.at_ready.map(counters);
        if !same {
            println!("uart errors since HCI ready: {}", added(self.at_ready, now));
        }
        same
    }
    fn off(&mut self, port: &mut Uart) {
        match sys::uart_counters(port.lease) {
            Ok(word) => {
                let [overrun, framing, brk, parity] = counters(word);
                println!("uart overrun {overrun} framing {framing} break {brk} parity {parity}");
            }
            Err(e) => println!("uart counters refused {e:?}"),
        }
    }
    fn serve<B: Backend>(&mut self, controller: &mut Controller<B>) -> usize {
        self.server.poll(controller);
        // The headset session: packets in and out, its console lines, and a key the controller made
        // during a pairing, which goes to the store and nowhere else.
        let now = now_ms();
        let backend = controller.backend();
        backend.classic_poll(now);
        for line in backend.classic_lines() {
            println!("{line}");
        }
        if let Some((address, key, key_type)) = backend.take_classic_bond() {
            match self.store.as_mut() {
                Some(store) => {
                    let link = links::Link { address: bt_host::addr::Address(address), key, key_type };
                    match store.save(&[link]) {
                        Ok(()) => println!("headset: the link key is stored"),
                        Err(_) => println!("headset: the link key COULD NOT be stored"),
                    }
                }
                // No store: the key is not kept, and the pairing is not usable again. Said, not
                // hidden.
                None => println!("headset: no link-key store; the key is not kept"),
            }
        }
        if backend.take_classic_forget() {
            match self.store.as_mut() {
                Some(store) => {
                    let _ = store.save(&[]);
                    println!("headset: the stored link key is gone");
                }
                None => println!("headset: no link-key store to drop"),
            }
        }
        self.server.clients()
    }
    fn idle(&mut self, _: Option<&mut Uart>, busy: bool) {
        if busy {
            sys::yield_now();
        } else {
            dross_rt::thread::sleep(Duration::from_millis(IDLE_MS));
        }
    }
}
