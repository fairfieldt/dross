//! Which of two links new connections leave by, from how each is doing. The first link is preferred, as a wired link's
//! lower metric is on Linux. When it is doing far worse than the other, new connections, the default route and DNS
//! move to the other (`Engine::avoid_link`); connections already made stay where they are. Each move is logged with
//! the figures behind it.
//!
//! What it costs a laptop: nothing on the wire or in wakeups while both links are fine and idle.
//! - Passive: when netd is awake anyway, at most every 2 s, the TCP connections from each link's address say how it is
//!   doing (retransmitted segments; round trips to peers on its own subnet). A link that looks bad is suspect.
//! - Probes: one ICMP echo from each link's address to its own router (that address's table keeps it on its link).
//!   A burst of 8 pairs, 2 s apart, when the second link comes up, when a link is suspect, or when a single pair
//!   disagrees with what is believed; the move is decided on the burst. Otherwise one pair now and then, only when netd
//!   is awake anyway: every 1 minute doubling to 10 while neither is avoided, every 10 s doubling to 2 minutes while one
//!   is, to see it recover. Only a burst sets a wakeup, and a burst ends. Bursts after a link's first are at least 30 s
//!   apart, the gap doubling to 10 minutes while they change nothing; going back to the preferred link takes two clean
//!   bursts in a row (on hallow's old usbd, wired answered in 1 ms busy and 100 ms idle, and bursts every 25-35 s
//!   flipped new connections back and forth: results/net-perf-2045/slot-280).
use alloc::vec::Vec;
use dross_rt::sys;
use oscar_netstack3_engine::{Endpoint, Engine, Error, Family, IpEndpoint, SocketId, TcpSample};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1000 * MS;
/// An answer later than this counts as lost.
const TIMEOUT: u64 = SECOND;
const BURST: usize = 8;
const BURST_EVERY: u64 = 2 * SECOND;
const PASSIVE_EVERY: u64 = 2 * SECOND;
/// Idle pairs: (first interval, longest) while neither link is avoided, and while one is.
const IDLE: (u64, u64) = (60 * SECOND, 600 * SECOND);
const AVOIDING: (u64, u64) = (10 * SECOND, 120 * SECOND);
/// Bursts after the first: at least this far apart, the gap doubling up to the second each time one changes nothing.
const BURST_GAP: (u64, u64) = (30 * SECOND, 600 * SECOND);
/// Clean bursts in a row before new connections go back to the preferred link: one bad burst moves them off at once,
/// but a link that is slow only now and then (or one a lucky moment flatters) mustn't flip them back and forth.
const CLEAN_TO_RETURN: u32 = 2;
const NAMES: [&str; 2] = ["eth0", "eth1"];

#[derive(Default)]
struct Probe {
    /// The echo socket, and the address it is bound to.
    socket: Option<(SocketId, [u8; 4])>,
    sequence: u16,
    /// The request awaiting its answer: its sequence number and when it went.
    waiting: Option<(u16, u64)>,
    /// The latest answer's round trip, None if lost, until the pair is read.
    latest: Option<Option<u64>>,
}
impl Probe {
    fn stop(&mut self, engine: &mut Engine) {
        if let Some((socket, _)) = self.socket.take() {
            let _ = engine.close(socket);
        }
        self.waiting = None;
        self.latest = None;
    }
    /// Takes in answers and timeouts.
    fn collect(&mut self, engine: &mut Engine, now: u64, router: [u8; 4]) {
        let Some((socket, _)) = self.socket else { return };
        let mut reply = [0u8; 64];
        while let Ok(got) = engine.echo_recv_from(socket, &mut reply, false) {
            let from_router = matches!(got.sender, IpEndpoint::V4(e) if e.address == router);
            if let Some((waiting, sent)) = self.waiting {
                if from_router && got.copied >= 8 && u16::from_be_bytes([reply[6], reply[7]]) == waiting {
                    self.waiting = None;
                    self.latest = Some(Some(now - sent));
                }
            }
        }
        if self.waiting.is_some_and(|(_, sent)| now >= sent + TIMEOUT) {
            self.waiting = None;
            self.latest = Some(None);
        }
    }
    fn send(&mut self, engine: &mut Engine, now: u64, address: [u8; 4], router: [u8; 4]) -> Result<(), Error> {
        if self.socket.is_some_and(|(_, a)| a != address) {
            self.stop(engine);
        }
        let socket = match self.socket {
            Some((socket, _)) => socket,
            None => {
                let socket = engine.create_echo(Family::Ipv4)?;
                if let Err(e) = engine.echo_bind(socket, Endpoint { address, port: 0 }) {
                    let _ = engine.close(socket);
                    return Err(e);
                }
                self.socket = Some((socket, address));
                socket
            }
        };
        self.sequence = self.sequence.wrapping_add(1);
        let mut request = [0u8; 16];
        request[0] = 8;
        request[6..8].copy_from_slice(&self.sequence.to_be_bytes());
        request[8..].copy_from_slice(b"netd-up?");
        self.latest = None;
        match engine.echo_send_to(socket, &request, router) {
            Ok(_) => self.waiting = Some((self.sequence, now)),
            // A link that can't send this moment counts as no answer.
            Err(_) => self.latest = Some(None),
        }
        Ok(())
    }
}

enum Mode {
    /// Pairs every 2 s until there are enough; then the decision.
    Burst { next: u64, pairs: Vec<[Option<u64>; 2]> },
    /// One pair when netd is next awake after `next`.
    Idle { next: u64, interval: u64 },
}
pub struct Health {
    probes: [Probe; 2],
    mode: Mode,
    /// A pair has gone and its answers are awaited.
    pair_out: bool,
    avoided: Option<usize>,
    /// Clean bursts in a row while a link is avoided.
    clean: u32,
    /// No burst before this, but for a link coming up; and the gap that set it.
    burst_after: u64,
    burst_gap: u64,
    both: bool,
    passive_at: u64,
    /// Each connection's counts when last looked at.
    seen: Vec<TcpSample>,
    samples: Vec<TcpSample>,
}
impl Default for Health {
    fn default() -> Self {
        Self {
            probes: Default::default(),
            mode: Mode::Idle { next: 0, interval: IDLE.0 },
            pair_out: false,
            avoided: None,
            clean: 0,
            burst_after: 0,
            burst_gap: BURST_GAP.0,
            both: false,
            passive_at: 0,
            seen: Vec::new(),
            samples: Vec::new(),
        }
    }
}

struct Figures {
    lost: usize,
    count: usize,
    median: Option<u64>,
}
fn figures(pairs: &[[Option<u64>; 2]], k: usize) -> Figures {
    let mut times: Vec<u64> = pairs.iter().filter_map(|p| p[k]).collect();
    times.sort_unstable();
    Figures { lost: pairs.len() - times.len(), count: pairs.len(), median: times.get(times.len() / 2).copied() }
}
/// Far worse: at least 3 more lost of the burst, or a median round trip both 4 times the other's and 20 ms more.
fn far_worse(a: &Figures, b: &Figures) -> bool {
    a.lost >= b.lost + 3
        || match (a.median, b.median) {
            (Some(x), Some(y)) => x > 4 * y && x > y + 20 * MS,
            (None, Some(_)) => true,
            _ => false,
        }
}
/// One pair, as far as one pair can say: `k` lost where the other answered, or far slower.
fn pair_worse(pair: &[Option<u64>; 2], k: usize) -> bool {
    match (pair[k], pair[1 - k]) {
        (None, Some(_)) => true,
        (Some(x), Some(y)) => x > 4 * y && x > y + 20 * MS,
        _ => false,
    }
}
fn describe(k: usize, f: &Figures) -> alloc::string::String {
    match f.median {
        Some(m) => alloc::format!("{} median {}.{} ms, {} of {} lost", NAMES[k], m / MS, m % MS / (MS / 10), f.lost, f.count),
        None => alloc::format!("{} no answers, {} of {} lost", NAMES[k], f.lost, f.count),
    }
}

impl Health {
    fn burst(&mut self, now: u64) {
        if now >= self.burst_after && !matches!(self.mode, Mode::Burst { .. }) {
            self.mode = Mode::Burst { next: now, pairs: Vec::new() };
        }
    }
    /// A link the connections already on it say is doing badly: retransmitting over 5% of what it sent since last
    /// looked at, or a median round trip over 20 ms to peers on its own subnet.
    fn suspects(&mut self, engine: &mut Engine) -> [bool; 2] {
        engine.tcp_samples(&mut self.samples);
        let mut sent = [0u64; 2];
        let mut again = [0u64; 2];
        let mut near: [Vec<u64>; 2] = Default::default();
        for s in &self.samples {
            let before = self.seen.iter().find(|b| b.socket == s.socket);
            sent[s.link] += s.segments - before.map_or(0, |b| b.segments.min(s.segments));
            again[s.link] += s.retransmits - before.map_or(0, |b| b.retransmits.min(s.retransmits));
            if s.on_link {
                near[s.link].extend(s.rtt);
            }
        }
        core::mem::swap(&mut self.seen, &mut self.samples);
        core::array::from_fn(|k| {
            near[k].sort_unstable();
            (sent[k] >= 50 && again[k] * 20 > sent[k]) || near[k].get(near[k].len() / 2).is_some_and(|&t| t > 20 * MS)
        })
    }
    fn decide(&mut self, engine: &mut Engine, pairs: &[[Option<u64>; 2]], now: u64) {
        let f = [figures(pairs, 0), figures(pairs, 1)];
        let wanted = match self.avoided {
            Some(k) if !far_worse(&f[k], &f[1 - k]) => {
                self.clean += 1;
                (self.clean < CLEAN_TO_RETURN).then_some(k)
            }
            Some(k) => {
                self.clean = 0;
                Some(k)
            }
            None => far_worse(&f[0], &f[1]).then_some(0),
        };
        self.burst_gap = if wanted != self.avoided { BURST_GAP.0 } else { (self.burst_gap * 2).min(BURST_GAP.1) };
        self.burst_after = now + self.burst_gap;
        if wanted != self.avoided {
            let (a, b) = (describe(0, &f[0]), describe(1, &f[1]));
            sys::log(&match wanted {
                Some(k) => alloc::format!("netd: {a}, {b}: new connections leave by {}", NAMES[1 - k]),
                None => alloc::format!("netd: {a}, {b}: new connections leave by {} again", NAMES[0]),
            });
            self.avoided = wanted;
            self.clean = 0;
            engine.avoid_link(wanted);
        } else {
            // Bursts are rare (a link coming up, a suspect link), and what they found explains what didn't move.
            let keeps = NAMES[if wanted == Some(0) { 1 } else { 0 }];
            let pending = if self.clean > 0 { alloc::format!(" ({} of {CLEAN_TO_RETURN} clean bursts to go back)", self.clean) } else { alloc::string::String::new() };
            sys::log(&alloc::format!("netd: {}, {}: new connections keep to {keeps}{pending}", describe(0, &f[0]), describe(1, &f[1])));
        }
    }
    pub fn service(&mut self, engine: &mut Engine, now: u64) {
        let targets = [engine.probe_target(0), engine.probe_target(1)];
        let both = engine.links() == 2 && targets.iter().all(Option::is_some);
        if both != self.both {
            self.both = both;
            for p in &mut self.probes {
                p.stop(engine);
            }
            self.pair_out = false;
            self.seen.clear();
            if both {
                // A link coming up is always checked.
                self.burst_after = 0;
                self.burst_gap = BURST_GAP.0;
                self.burst(now);
            } else {
                self.mode = Mode::Idle { next: 0, interval: IDLE.0 };
                if self.avoided.take().is_some() {
                    sys::log("netd: one link: new connections leave by whichever is up");
                    engine.avoid_link(None);
                }
            }
        }
        if !both {
            return;
        }
        let targets = targets.map(Option::unwrap);
        if now >= self.passive_at + PASSIVE_EVERY {
            self.passive_at = now;
            let suspect = self.suspects(engine);
            // The link carrying new connections is the one whose trouble matters.
            let carrying = if self.avoided == Some(0) { 1 } else { 0 };
            if suspect[carrying] {
                self.burst(now);
            }
        }
        for k in 0..2 {
            self.probes[k].collect(engine, now, targets[k].1);
        }
        if self.pair_out {
            let (Some(a), Some(b)) = (self.probes[0].latest, self.probes[1].latest) else { return };
            self.pair_out = false;
            let pair = [a, b];
            let mut decided = None;
            match &mut self.mode {
                Mode::Burst { pairs, .. } => {
                    pairs.push(pair);
                    if pairs.len() >= BURST {
                        decided = Some(core::mem::take(pairs));
                    }
                }
                Mode::Idle { .. } => {
                    // A pair that disagrees with what is believed earns a burst to decide on.
                    let disagrees = match self.avoided {
                        Some(k) => !pair_worse(&pair, k),
                        None => pair_worse(&pair, 0),
                    };
                    if disagrees {
                        self.burst(now);
                    }
                }
            }
            if let Some(pairs) = decided {
                self.decide(engine, &pairs, now);
                let first = if self.avoided.is_some() { AVOIDING.0 } else { IDLE.0 };
                self.mode = Mode::Idle { next: now + first, interval: first };
            }
        }
        let due = match &mut self.mode {
            Mode::Burst { next, .. } if now >= *next => {
                *next = now + BURST_EVERY;
                true
            }
            Mode::Idle { next, interval } if now >= *next => {
                let longest = if self.avoided.is_some() { AVOIDING.1 } else { IDLE.1 };
                *next = now + *interval;
                *interval = (*interval * 2).min(longest);
                true
            }
            _ => false,
        };
        if due && !self.pair_out {
            for k in 0..2 {
                if self.probes[k].send(engine, now, targets[k].0, targets[k].1).is_err() {
                    self.probes[k].latest = Some(None);
                }
            }
            self.pair_out = true;
        }
    }
    /// Only a burst wakes netd: for its next pair, and for its answers' timeout.
    pub fn deadline(&self) -> u64 {
        let Mode::Burst { next, .. } = self.mode else { return u64::MAX };
        if !self.pair_out {
            return next;
        }
        // A pair is out: its answers wake netd, and so does the time they would be late by.
        self.probes.iter().filter_map(|p| p.waiting.map(|(_, sent)| sent + TIMEOUT)).min().unwrap_or(next)
    }
}
