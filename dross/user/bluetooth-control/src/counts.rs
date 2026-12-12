//! A session that only receives, for real hardware where the radio may not transmit: Describe
//! until ready, Status, SetPower(true), Describe again (what works now that it is on), one Discover
//! read to its end, SetPower(false). A backend
//! whose description says it cannot pair or connect is also asked to pair with and connect to a
//! made-up device, and must refuse both. What it keeps is counts and signal strength: the pages'
//! addresses and names are dropped as they are read, and [`Counts`] holds none.
use crate::{
    BackendKind, DeviceId, DiscoverRequest, DiscoveryState, Error, Power, Readiness, Result, Transport, operation,
    wire::{Reply, Request},
};
use alloc::{format, string::String, vec::Vec};

/// How the session reaches the service: a broker connection on a machine, the codec in tests.
pub trait Session {
    fn call(&mut self, request: Request) -> Result<Reply>;
    /// Monotonic milliseconds.
    fn now_ms(&mut self) -> u64;
    /// Wait about `ms` before asking again.
    fn pause(&mut self, ms: u64);
    /// The discovery is done and the radio still on: the owner holds the most it will (a machine's
    /// check may ask for a memory census here).
    fn discovered(&mut self) {}
}

/// For the controller's start-up to finish.
pub const READY_MS: u64 = 8000;
/// For SetPower to show.
pub const POWER_MS: u64 = 2000;
/// For a discovery to complete: an LE scan and an inquiry of about 5 s each, and slack.
pub const DISCOVERY_MS: u64 = 15_000;

/// How long each step may take. A controller whose supply is switched and which then comes onto a
/// bus (the VAIO's USB module) needs longer for power than one that is always there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub ready_ms: u64,
    pub power_ms: u64,
    pub discovery_ms: u64,
}

impl Bounds {
    pub const DEFAULT: Bounds = Bounds { ready_ms: READY_MS, power_ms: POWER_MS, discovery_ms: DISCOVERY_MS };
}

/// Asked to pair with and connect to: no device has this address.
pub const MADE_UP: DeviceId = DeviceId { transport: Transport::Le, address_type: 1, address: [0; 6] };

/// What one session saw. No address, name or advertising data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Counts {
    pub backend: BackendKind,
    pub operations: u32,
    pub transports: u32,
    /// Power when first read, and from SetPower(true) to Status showing On.
    pub power_before: Power,
    pub power_on_ms: u64,
    /// From the Discover that started the discovery to its pages showing Complete.
    pub scan_ms: u64,
    pub le: u32,
    pub classic: u32,
    /// Over the devices heard with a signal strength: weakest, median (the lower middle one
    /// for an even count) and strongest, dBm.
    pub rssi: Option<(i8, i8, i8)>,
    pub no_rssi: u32,
    /// The refusals of Pair and Connect, or None when not asked (the backend says it can do them).
    pub refused: Option<(Error, Error)>,
    /// From SetPower(false) to Status showing Off.
    pub power_off_ms: u64,
}

impl Counts {
    /// The lines a check prints, each short enough for one row of a phone's console.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        out.push(format!(
            "backend {:?} ready, ops {:#x}, transports {:#x}",
            self.backend, self.operations, self.transports
        ));
        out.push(format!("power {:?}, on after {} ms", self.power_before, self.power_on_ms));
        out.push(format!("scan {} ms: {} LE, {} BR/EDR devices", self.scan_ms, self.le, self.classic));
        let mut rssi = match self.rssi {
            Some((min, median, max)) => format!("RSSI per device min/median/max {min}/{median}/{max} dBm"),
            None => String::from("no RSSI"),
        };
        if self.no_rssi > 0 {
            rssi.push_str(&format!(", {} without", self.no_rssi));
        }
        out.push(rssi);
        out.push(match self.refused {
            Some((pair, connect)) => format!("pair and connect refused: {pair:?}, {connect:?}"),
            None => String::from("pair and connect not tried: the backend can"),
        });
        out.push(format!("power off after {} ms", self.power_off_ms));
        out
    }
}

/// Status until its power is `want`, within `bound` ms; the time it took.
fn power<S: Session>(s: &mut S, want: Power, since: u64, bound: u64) -> core::result::Result<u64, &'static str> {
    loop {
        let Ok(Reply::Status(status)) = s.call(Request::Status) else { return Err("status") };
        let now = s.now_ms();
        if status.power == want {
            return Ok(now - since);
        }
        if now - since > bound {
            return Err(if want == Power::On { "power on time" } else { "power off time" });
        }
        s.pause(20);
    }
}

/// Runs the session with the default bounds. Err names the step that failed.
pub fn run<S: Session>(s: &mut S) -> core::result::Result<Counts, &'static str> {
    run_with(s, Bounds::DEFAULT)
}

/// Runs the session. Err names the step that failed.
pub fn run_with<S: Session>(s: &mut S, bounds: Bounds) -> core::result::Result<Counts, &'static str> {
    let start = s.now_ms();
    let description = loop {
        let Ok(Reply::Describe(d)) = s.call(Request::Describe) else { return Err("describe") };
        if d.readiness == Readiness::Ready {
            break d;
        }
        if s.now_ms() - start > bounds.ready_ms {
            return Err("not ready");
        }
        s.pause(50);
    };
    // A radio that is off may offer only its switch: what else works is asked once it is on.
    if description.operations & operation::POWER == 0 {
        return Err("cannot power");
    }
    let Ok(Reply::Status(status)) = s.call(Request::Status) else { return Err("status") };
    let power_before = status.power;

    let at = s.now_ms();
    if !matches!(s.call(Request::SetPower(true)), Ok(Reply::Status(_))) {
        return Err("power on");
    }
    let power_on_ms = power(s, Power::On, at, bounds.power_ms)?;
    let Ok(Reply::Describe(description)) = s.call(Request::Describe) else { return Err("describe") };
    if description.operations & operation::DISCOVER == 0 {
        return Err("cannot discover");
    }

    let since = s.now_ms();
    let Ok(Reply::Discover(first)) = s.call(Request::Discover(DiscoverRequest { generation: 0, cursor: 0 })) else {
        return Err("discover");
    };
    let generation = first.generation;
    drop(first);
    let (le, classic, mut rssi, no_rssi) = loop {
        let (mut le, mut classic, mut rssi, mut no_rssi) = (0u32, 0u32, Vec::new(), 0u32);
        let mut cursor = 0;
        let state = loop {
            let request = Request::Discover(DiscoverRequest { generation, cursor });
            let Ok(Reply::Discover(page)) = s.call(request) else { return Err("discovery page") };
            for d in &page.entries {
                if d.id.transport == Transport::Classic { classic += 1 } else { le += 1 }
                match d.rssi {
                    Some(r) => rssi.push(r),
                    None => no_rssi += 1,
                }
            }
            match page.next_cursor {
                Some(next) if next > cursor => cursor = next,
                _ => break page.state,
            }
        };
        match state {
            DiscoveryState::Complete => break (le, classic, rssi, no_rssi),
            DiscoveryState::Running if s.now_ms() - since <= bounds.discovery_ms => s.pause(200),
            DiscoveryState::Running => return Err("discovery time"),
            _ => return Err("discovery failed"),
        }
    };
    let scan_ms = s.now_ms() - since;
    s.discovered();
    rssi.sort_unstable();
    let rssi = (!rssi.is_empty()).then(|| (rssi[0], rssi[(rssi.len() - 1) / 2], rssi[rssi.len() - 1]));

    // Only a backend that says it cannot pair or connect is asked to: it must refuse.
    let refused = if description.operations & (operation::PAIR | operation::CONNECT) == 0 {
        let pair = match s.call(Request::Pair(MADE_UP)) {
            Err(e) => e,
            Ok(_) => return Err("pair not refused"),
        };
        let connect = match s.call(Request::Connect(MADE_UP)) {
            Err(e) => e,
            Ok(_) => return Err("connect not refused"),
        };
        Some((pair, connect))
    } else {
        None
    };

    let at = s.now_ms();
    if !matches!(s.call(Request::SetPower(false)), Ok(Reply::Status(_))) {
        return Err("power off");
    }
    let power_off_ms = power(s, Power::Off, at, bounds.power_ms)?;
    Ok(Counts {
        backend: description.backend,
        operations: description.operations,
        transports: description.transports,
        power_before,
        power_on_ms,
        scan_ms,
        le,
        classic,
        rssi,
        no_rssi,
        refused,
        power_off_ms,
    })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::{fake::Fake, server::answer, service::Controller, wire::{RequestPacket, decode_reply, encode_request}};

    /// The fake service through the codec and the server's dispatch.
    struct Wire {
        controller: Controller<Fake>,
        now: u64,
        id: u64,
    }
    impl Session for Wire {
        fn call(&mut self, request: Request) -> Result<Reply> {
            self.id += 1;
            let bytes = encode_request(&RequestPacket { request_id: self.id, request }).unwrap();
            let reply = decode_reply(&answer(&mut self.controller, &bytes, 0, self.now * 1_000_000).unwrap(), 0).unwrap();
            assert_eq!((reply.request_id, reply.ordinal), (self.id, request.ordinal()));
            reply.result
        }
        fn now_ms(&mut self) -> u64 {
            self.now
        }
        fn pause(&mut self, ms: u64) {
            self.now += ms;
        }
    }

    #[test]
    fn counts_from_the_fake_and_nothing_else() {
        let mut wire = Wire { controller: Controller::new(Fake::default()), now: 1000, id: 0 };
        let counts = run(&mut wire).unwrap();
        // The fake can pair and connect, so it is not asked to.
        assert_eq!(counts.refused, None);
        assert_eq!((counts.le, counts.classic, counts.no_rssi), (3, 1, 0));
        // -41, -42, -43, -44: the lower middle is -43.
        assert_eq!(counts.rssi, Some((-44, -43, -41)));
        assert_eq!(counts.power_before, Power::On);
        assert_eq!(wire.controller.status().power, Power::Off);
        let text = counts.lines().join("\n");
        assert!(!text.contains("Fake Keyboard") && !text.contains("c0:40") && !text.contains("C0:40"), "{text}");
        assert!(counts.lines().iter().all(|l| l.len() <= 64), "{text}");
    }
}
