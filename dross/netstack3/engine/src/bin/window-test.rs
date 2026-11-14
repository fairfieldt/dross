//! A long path: two engines joined by a 200 Mb/s link whose frames take 90 ms each way, in logical time, each fed
//! received frames 32 at a time as netd does. Measures a 16 MiB download, clean and with every 500th data frame lost,
//! and checks the bytes, the second half's throughput (a fixed 128 KiB window caps this path at 5.8 Mb/s; 1 MiB
//! allows 46), that the engine's own output queue loses nothing, and that the rings' grown storage comes back once
//! the connection closes.
#![no_std]
#![recursion_limit = "256"]
#![no_main]
extern crate alloc;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use dross_rt::Handle;
use oscar_netstack3_engine::{Config, Endpoint, Engine, Error, SocketId, TcpInfo};
dross_rt::main!(main);
const MS: u64 = 1_000_000;
const ONE_WAY: u64 = 90 * MS;
const BYTES: usize = 16 << 20;
/// Nanoseconds a byte takes on the link: 200 Mb/s.
const NS_PER_BYTE: u64 = 40;
/// Frames the link's sender holds before it drops, as a switch port would.
const LINK_QUEUE: usize = 1000;
/// Frames netd hands the engine in one pass.
const BATCH: usize = 32;

struct Lab {
    e: [Engine; 2],
    now: u64,
    /// Frames on the wire: when each arrives, and where.
    wire: VecDeque<(u64, usize, Vec<u8>)>,
    /// When each direction's link is next free to start a frame.
    free_at: [u64; 2],
    queued: [usize; 2],
    dropped: usize,
    sent: usize,
    lose_every: usize,
    lost: usize,
}
impl Lab {
    fn new(lose_every: usize) -> Self {
        let config = |i: u8| Config { mac: [2, 0, 0, 0, 0, i], address: [10, 9, 0, i], prefix: 24, gateway: None, mtu: 1500 };
        Self { e: [Engine::new(config(1), 0).unwrap(), Engine::new(config(2), 0).unwrap()], now: 0, wire: VecDeque::new(),
               free_at: [0; 2], queued: [0; 2], dropped: 0, sent: 0, lose_every, lost: 0 }
    }
    fn step(&mut self) -> bool {
        let mut more = false;
        for e in &mut self.e {
            let p = e.pump(self.now);
            assert!(!p.failed);
            more |= p.more_work;
        }
        let mut moved = false;
        for from in 0..2 {
            while let Some(frame) = self.e[from].take_ethernet() {
                self.sent += 1;
                // Lose some full-size data frames, never ARP or the handshake.
                if self.lose_every != 0 && frame.len() > 1000 && self.sent % self.lose_every == 0 {
                    self.lost += 1;
                } else if self.queued[from] >= LINK_QUEUE {
                    self.dropped += 1;
                } else {
                    let start = self.free_at[from].max(self.now);
                    self.free_at[from] = start + frame.len() as u64 * NS_PER_BYTE;
                    self.queued[from] += 1;
                    let at = self.free_at[from] + ONE_WAY;
                    let place = self.wire.partition_point(|f| f.0 <= at);
                    self.wire.insert(place, (at, 1 - from, frame));
                }
                moved = true;
            }
        }
        let mut batch = 0;
        while batch < BATCH && self.wire.front().is_some_and(|f| f.0 <= self.now) {
            let (_, to, frame) = self.wire.pop_front().unwrap();
            self.queued[1 - to] -= 1;
            let _ = self.e[to].receive_ethernet(&frame);
            moved = true;
            batch += 1;
        }
        if moved || more {
            return true;
        }
        let next = [self.e[0].next_deadline(), self.e[1].next_deadline(), self.wire.front().map(|f| f.0)]
            .into_iter().flatten().min();
        match next {
            Some(t) => {
                self.now = self.now.max(t);
                true
            }
            None => false,
        }
    }
    #[track_caller]
    fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..50_000_000 {
            if done(self) {
                return;
            }
            assert!(self.step(), "stalled");
        }
        panic!("too many steps")
    }
}

/// Nanoseconds of logical time for the download, the second half's kb/s, the frames lost on purpose, and what the
/// sender's TCP reports at the end.
fn download(lose_every: usize) -> (u64, u64, usize, TcpInfo) {
    let mut lab = Lab::new(lose_every);
    let listener = lab.e[1].create().unwrap();
    lab.e[1].bind(listener, Endpoint { address: [0; 4], port: 80 }).unwrap();
    lab.e[1].listen(listener, 1).unwrap();
    let client = lab.e[0].create().unwrap();
    let remote = Endpoint { address: [10, 9, 0, 2], port: 80 };
    assert_eq!(lab.e[0].connect(client, remote), Err(Error::WouldBlock));
    let mut server: Option<SocketId> = None;
    lab.until(|l| {
        if server.is_none() && l.e[1].readiness(listener).unwrap().accept {
            server = Some(l.e[1].accept(listener).unwrap().0);
        }
        server.is_some() && l.e[0].connect(client, remote) == Ok(())
    });
    let server = server.unwrap();
    let start = lab.now;
    let mut marks: Vec<u32> = Vec::new();
    let data: Vec<u8> = (0..BYTES).map(|n| (n * 31 + 7) as u8).collect();
    let mut sent = 0;
    let mut got = 0usize;
    let mut scratch = alloc::vec![0u8; 64 << 10];
    let mut ok = true;
    lab.until(|l| {
        while sent < BYTES {
            match l.e[1].write(server, &data[sent..]) {
                Ok(n) => sent += n,
                Err(Error::WouldBlock) => break,
                e => panic!("write {e:?}"),
            }
        }
        loop {
            match l.e[0].read(client, &mut scratch, false) {
                Ok(0) => panic!("eof"),
                Ok(n) => {
                    ok &= scratch[..n] == data[got..got + n];
                    if (got + n) >> 20 != got >> 20 {
                        marks.push(((l.now - start) / MS) as u32);
                    }
                    got += n;
                }
                Err(Error::WouldBlock) => break,
                e => panic!("read {e:?}"),
            }
        }
        got == BYTES
    });
    assert!(ok, "the bytes differ");
    let info = lab.e[1].tcp_info(server).unwrap();
    dross_rt::println!("window-test: sender {info:?}");
    dross_rt::println!("window-test: ms at each MiB: {marks:?}");
    let tail_ms = (marks[marks.len() - 1] - marks[marks.len() / 2 - 1]).max(1) as u64;
    let steady = ((BYTES / 2) as u64 * 8) / tail_ms;
    let ns = lab.now - start;
    let _ = lab.e[0].close(client);
    let _ = lab.e[1].close(server);
    let _ = lab.e[1].close(listener);
    lab.now += 60_000 * MS;
    for e in &mut lab.e {
        let _ = e.pump(lab.now);
    }
    let lost = lab.lost;
    let queue_drops = lab.e[1].resources().dropped_frames + lab.e[0].resources().dropped_frames;
    dross_rt::println!("window-test: link dropped {} frames, engine queues {queue_drops}", lab.dropped);
    assert_eq!(queue_drops, 0, "the engine's output queue held every burst");
    drop(lab);
    (ns, steady, lost, info)
}

/// The sender's report fits the path: established, a full-size MSS, an RTT of at least the 180 ms the link adds (its
/// queue adds more), and a window in segments, not bytes, big enough for the throughput measured.
fn check_info(info: &TcpInfo, kbps: u64) {
    assert_eq!(info.state, 1, "established");
    assert!((1400..=1460).contains(&info.snd_mss), "MSS for a 1500-byte MTU");
    assert!((180_000..2_000_000).contains(&info.rtt_us), "RTT includes the 180 ms the path adds");
    assert!(info.rttvar_us > 0 && info.rto_us >= info.rtt_us);
    // `kbps` over 180 ms needs kbps * 180 / 8 bytes in flight.
    let needed = kbps * 180 / 8 / u64::from(info.snd_mss);
    assert!(u64::from(info.snd_cwnd) >= needed / 2 && info.snd_cwnd < 100_000, "cwnd in segments");
    assert!(info.segs_out > 11_000 && info.segs_in > 0, "16 MiB is 11,500 full segments");
}

fn main(_bootstrap: Handle) -> i32 {
    dross_rt::println!("window-test: 16 MiB over a 180 ms round trip");
    let (ns, kbps, _, info) = download(0);
    dross_rt::println!("window-test: clean: {} ms, second half {} kb/s", ns / MS, kbps);
    check_info(&info, kbps);
    assert!(kbps > 40_000, "a 1 MiB window should pass 40 Mb/s on this path; 128 KiB alone allows 5.8");
    let (ns, kbps, lost, info) = download(500);
    dross_rt::println!("window-test: {lost} frames lost: {} ms, second half {} kb/s", ns / MS, kbps);
    check_info(&info, kbps);
    assert!(info.retransmits >= lost as u64, "each lost frame was sent again");
    // 0.2% loss on a 180 ms path holds any loss-based TCP to about 1.8 Mb/s (Mathis et al.); this checks the bytes
    // come through out-of-order delivery into growing rings intact.
    assert!(lost > 0 && kbps > 1_000, "with loss it still finishes, the bytes right");
    let grown = oscar_netstack3_native::buffers::grown_bytes();
    dross_rt::println!("window-test: grown storage after close: {grown} bytes");
    assert_eq!(grown, 0, "closed connections give their storage back");
    dross_rt::println!("window-test: ALL PASSED");
    0
}
