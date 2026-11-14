//! Which of two links new connections leave by, from how each is doing now. The first link is preferred, as a wired
//! link's lower metric is on Linux. Every 2 s each link sends one ICMP echo from its own address to its own router (its
//! address's table keeps it on that link); the last 10 answers give its loss and median round trip. When the
//! preferred link's are far worse than the other's, new connections, the default route and DNS move to the other
//! (`Engine::avoid_link`); connections already made stay where they are. They move back once it has been as good for
//! 30 s. Each move is logged with the figures behind it.
use alloc::collections::VecDeque;
use dross_rt::sys;
use oscar_netstack3_engine::{Endpoint, Engine, Error, Family, IpEndpoint, SocketId};

const MS: u64 = 1_000_000;
const EVERY: u64 = 2000 * MS;
/// An answer later than this counts as lost.
const TIMEOUT: u64 = 1000 * MS;
const WINDOW: usize = 10;
/// Answers each link needs before a move.
const ENOUGH: usize = 5;
const RECOVERY: u64 = 30_000 * MS;
const NAMES: [&str; 2] = ["eth0", "eth1"];

#[derive(Default)]
struct Probe {
    /// The echo socket, and the address it is bound to.
    socket: Option<(SocketId, [u8; 4])>,
    sequence: u16,
    /// The request awaiting its answer: its sequence number and when it went.
    waiting: Option<(u16, u64)>,
    /// The last answers' round trips; None for one lost.
    answers: VecDeque<Option<u64>>,
    next: u64,
}
#[derive(Default)]
pub struct Health {
    probes: [Probe; 2],
    avoided: Option<usize>,
    /// When the avoided link last looked far worse.
    worse_at: u64,
}

struct Figures {
    lost: usize,
    count: usize,
    median: Option<u64>,
}
impl Probe {
    fn figures(&self) -> Figures {
        let mut times: alloc::vec::Vec<u64> = self.answers.iter().flatten().copied().collect();
        times.sort_unstable();
        Figures { lost: self.answers.len() - times.len(), count: self.answers.len(), median: times.get(times.len() / 2).copied() }
    }
    fn stop(&mut self, engine: &mut Engine) {
        if let Some((socket, _)) = self.socket.take() {
            let _ = engine.close(socket);
        }
        self.waiting = None;
        self.answers.clear();
    }
    fn record(&mut self, answer: Option<u64>) {
        if self.answers.len() == WINDOW {
            self.answers.pop_front();
        }
        self.answers.push_back(answer);
    }
    fn service(&mut self, engine: &mut Engine, now: u64, address: [u8; 4], router: [u8; 4]) -> Result<(), Error> {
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
                self.next = now;
                socket
            }
        };
        let mut reply = [0u8; 64];
        while let Ok(got) = engine.echo_recv_from(socket, &mut reply, false) {
            let from_router = matches!(got.sender, IpEndpoint::V4(e) if e.address == router);
            let sequence = u16::from_be_bytes([reply[6], reply[7]]);
            if let Some((waiting, sent)) = self.waiting {
                if from_router && got.copied >= 8 && sequence == waiting {
                    self.waiting = None;
                    self.record(Some(now - sent));
                }
            }
        }
        if let Some((_, sent)) = self.waiting {
            if now >= sent + TIMEOUT {
                self.waiting = None;
                self.record(None);
            }
        }
        if self.waiting.is_none() && now >= self.next {
            self.sequence = self.sequence.wrapping_add(1);
            let mut request = [0u8; 16];
            request[0] = 8;
            request[6..8].copy_from_slice(&self.sequence.to_be_bytes());
            request[8..].copy_from_slice(b"netd-up?");
            // A link whose queue is full this moment tries at its next turn; that counts as no answer either.
            match engine.echo_send_to(socket, &request, router) {
                Ok(_) => self.waiting = Some((self.sequence, now)),
                Err(_) => self.record(None),
            }
            self.next = now + EVERY;
        }
        Ok(())
    }
}

/// Far worse: at least 3 more of the last 10 lost, or a median round trip both 4 times the other's and 20 ms more.
fn far_worse(a: &Figures, b: &Figures) -> bool {
    let loss = a.lost >= b.lost + 3;
    let slow = match (a.median, b.median) {
        (Some(x), Some(y)) => x > 4 * y && x > y + 20 * MS,
        (None, Some(_)) => true,
        _ => false,
    };
    loss || slow
}
fn describe(k: usize, f: &Figures) -> alloc::string::String {
    match f.median {
        Some(m) => alloc::format!("{} median {}.{} ms, {} of {} lost", NAMES[k], m / MS, m % MS / (MS / 10), f.lost, f.count),
        None => alloc::format!("{} no answers, {} of {} lost", NAMES[k], f.lost, f.count),
    }
}

impl Health {
    pub fn service(&mut self, engine: &mut Engine, now: u64) {
        let mut both = engine.links() == 2;
        for k in 0..2 {
            match engine.probe_target(k) {
                Some((address, router)) => {
                    if self.probes[k].service(engine, now, address, router).is_err() {
                        self.probes[k].stop(engine);
                        both = false;
                    }
                }
                None => {
                    self.probes[k].stop(engine);
                    both = false;
                }
            }
        }
        let wanted = if !both {
            None
        } else {
            let figures = [self.probes[0].figures(), self.probes[1].figures()];
            if figures.iter().any(|f| f.count < ENOUGH) {
                self.avoided
            } else {
                match self.avoided {
                    None if far_worse(&figures[0], &figures[1]) => {
                        self.worse_at = now;
                        Some(0)
                    }
                    None => None,
                    Some(k) if far_worse(&figures[k], &figures[1 - k]) => {
                        self.worse_at = now;
                        Some(k)
                    }
                    Some(k) if far_worse(&figures[1 - k], &figures[k]) => None,
                    Some(k) => (now < self.worse_at + RECOVERY).then_some(k),
                }
            }
        };
        if wanted != self.avoided {
            let figures = [self.probes[0].figures(), self.probes[1].figures()];
            let (a, b) = (describe(0, &figures[0]), describe(1, &figures[1]));
            sys::log(&match wanted {
                Some(k) => alloc::format!("netd: {a}, {b}: new connections leave by {}", NAMES[1 - k]),
                None if both => alloc::format!("netd: {a}, {b}: new connections leave by {} again", NAMES[0]),
                None => alloc::format!("netd: one link: new connections leave by whichever is up"),
            });
            self.avoided = wanted;
            engine.avoid_link(wanted);
        }
    }
    pub fn deadline(&self) -> u64 {
        self.probes
            .iter()
            .filter(|p| p.socket.is_some())
            .map(|p| p.waiting.map_or(p.next, |(_, sent)| sent + TIMEOUT))
            .min()
            .unwrap_or(u64::MAX)
    }
}
