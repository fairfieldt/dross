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
//! acquires profile 8 and the quiesced SE6 when Bluetooth is next turned on. A crash after
//! claiming SE6 leaves it retained until reboot.
//!
//! Bootstrap: `services`, a broker admin connection on which it registers `bluetooth/control`;
//! `resource/qcom-bt-power`, `resource/qcom-bt-uart`; `firmware/crbtfw21` and `firmware/crnv21` with their lengths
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
//! native btd @btadmin=services @btdone=done @btstore=store @resource/qcom-bt-uart=resource/qcom-bt-uart @resource/qcom-bt-power=resource/qcom-bt-power @module/crbtfw21=firmware/crbtfw21 @module/crnv21=firmware/crnv21 %bt-patch-bytes=217676 %bt-nvm-bytes=4619 %session-ms=SESSION_MS
//! ...
//! wait btdone 5000
//! ```
//!
//! The headset (plan `bluetooth-headset-mic.md`): the device is the user's choice, never a
//! configured address. A client (Settings) discovers — this owner's discovery runs a passive LE
//! scan and a BR/EDR inquiry, so the classic devices nearby are offered — and pairs the one the
//! user picks, through `bluetooth/control`'s Pair with a classic DeviceId. The pairing is secure
//! simple pairing the user asked for; Confirm answers a comparison and Forget drops the bond. The
//! controller's link key goes to `@btstore`, fsd's private Bluetooth store (`bluetooth:files`), and
//! nowhere else: it is never printed, in an image, a command line or an init file, and no other
//! view on this phone can read it. With no bond the owner pages nobody; with one, it pages that
//! device at power-on. Discovery, pairing and connection happen only when a client asks.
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
use phone::{Uart, added, counters, entropy, module, now_ms};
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
    let mut platform = Phone {
        authority,
        uart: boot.handle("resource/qcom-bt-uart"),
        server,
        store,
        at_ready: None,
    };
    if session_ms > SESSION_MAX_MS {
        println!("serving bluetooth/control; Bluetooth off");
    } else {
        println!("serving bluetooth/control for {} s; Bluetooth off", session_ms / 1000);
    }
    let end_us = started / 1000 + session_ms * 1000;
    // The device the user paired in an earlier session, from the private store: its address and
    // key. No address comes from the image or a command line, and with no bond the owner pages
    // nothing until the user chooses a device it has discovered.
    let bond = match headset_bond(boot) {
        Ok(bond) => bond,
        Err(e) => {
            println!("link-key store refused: {e}");
            None
        }
    };
    let mut radio = Radio::new(Files { patch, nvm }, entropy);
    // A discovery through the service offers the classic devices nearby, a headset among them; the
    // user picks one out of it. It pages the air, so it happens only when a client asks for it.
    radio.set_discovery(bt_owner::user_discovery());
    if let Some((_, _)) = bond {
        println!("headset: one paired device in the store");
    }
    radio.set_bond(bond);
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
    let radio = service.radio();
    let counts = radio.port().and_then(|port| port.counters().ok()).map(counters);
    let verdict = radio.verdict(counts.map(|c| c[0]), counts.map(|c| c[1]));
    let mut quiesced = true;
    if radio.is_off() && stats.power_ons == stats.power_offs
        && let Some(port) = radio.port()
        && let Err(e) = port.finish()
    {
        println!("bt-uart: SE6 retained; quiescence refused {e:?}");
        quiesced = false;
    }
    println!("{}", verdict.line());
    (if verdict.passed() && quiesced { 0 } else { 1 }, stopped)
}

/// The bond in fsd's private Bluetooth store (`@store`, a view whose rule is `bluetooth:files`):
/// the one device the user paired, by its address and key. Nothing about it comes from the image, a
/// command line or an init file, and more than one record is refused rather than guessed at.
fn headset_bond(boot: &Bootstrap) -> Result<Option<([u8; 6], [u8; 16])>, &'static str> {
    let Some(view) = boot.handle("store") else {
        return Ok(None);
    };
    // SAFETY: the bootstrap's handle, used only by this store.
    let mut store = links::Files::new(Some(unsafe { OwnedHandle::from_raw(view) }), false);
    let links = store.load().map_err(|_| "the link-key store could not be read")?;
    match links.len() {
        0 => Ok(None),
        1 => Ok(Some((links[0].address.0, links[0].key))),
        _ => Err("more than one link key stored: this owner pairs with one device"),
    }
}

/// The owner's platform on the phone: the hardware, the console, the UART's counters, the
/// broker's clients.
struct Phone {
    authority: Handle,
    uart: Option<Handle>,
    server: Server,
    /// The UART's counters at HCI ready.
    at_ready: Option<u64>,
    /// The private store, when the image gave this owner one.
    store: Option<links::Files>,
}

impl Platform<Uart> for Phone {
    /// Wait for the power turn, then attach the UART for this run.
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
        match Uart::attach(lease, self.uart) {
            Ok(port) => Some(port),
            Err(e) => {
                println!("bt-uart: attach refused {e:?}");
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
        self.at_ready = None;
        port.fresh();
    }
    fn failed(&mut self, port: &mut Uart) {
        port.print_refusal();
        port.print_stop("at the failure");
    }
    /// Receive errors from HCI ready to the shutdown fail the session; those at the power bytes
    /// and the baud switch do not (as btcheck).
    fn on_period(&mut self, port: &mut Uart, ending: bool) -> bool {
        let now = port.counters().ok();
        if !ending {
            self.at_ready = now;
            return true;
        }
        let before = self.at_ready.take();
        let same = now.is_some() && now.map(counters) == before.map(counters);
        if !same {
            println!("uart errors since HCI ready: {}", added(before, now));
        }
        same
    }
    fn off(&mut self, port: &mut Uart) {
        self.at_ready = None;
        port.print_irq_wakes();
        match port.counters() {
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
            let link = links::Link { address: bt_host::addr::Address(address), key, key_type };
            let stored = match self.store.as_mut() {
                Some(store) => store.save(&[link]).is_ok(),
                // No store: the key is not kept, and the pairing is not usable again.
                None => false,
            };
            // The backend hears the answer: a key that did not reach the store is not a bond.
            backend.classic_bond_stored(stored);
            if stored {
                println!("headset: the link key is stored");
            } else {
                println!("headset: the link key could not be stored; nothing is paired");
            }
        }
        if backend.take_classic_forget() {
            // A forget is only done when the store says so: a removal that failed leaves the key
            // where it was, and the owner hears that so nothing reconnects from stale storage.
            let removed = match self.store.as_mut() {
                Some(store) => store.save(&[]).is_ok(),
                None => false,
            };
            backend.classic_bond_dropped(removed);
            if removed {
                println!("headset: the stored link key is gone");
            } else {
                println!("headset: the stored link key could NOT be removed; nothing reconnects until it is");
            }
        }
        self.server.clients()
    }
    fn idle(&mut self, port: Option<&mut Uart>, busy: bool) {
        if self.at_ready.is_some() && let Some(port) = port {
            // During discovery also run link timers and drain even if delivery
            // is delayed. At 3.2 Mbaud a 128-byte FIFO fills in 400 us.
            let wait_ns = if busy { 125_000 } else { IDLE_MS * 1_000_000 };
            if port.wait_rx(sys::clock() + wait_ns) {
                return;
            }
        }
        if busy {
            sys::yield_now();
        } else {
            dross_rt::thread::sleep(Duration::from_millis(IDLE_MS));
        }
    }
}
