// SPDX-License-Identifier: GPL-2.0-only
//! CPU-only native Client/Session fixture with synthetic power and pin words.
//! No physical resource, IRQ, DMA, GPIO or system-power capability is used.
#![no_std]
#![no_main]
extern crate alloc;
use apple_pinctrl::{
    PowerProof,
    client::{Client, ClientError},
    engine::{Backend, Engine, Kind},
    service::Session,
    wire::{self, Operation, Reply, Request, Status},
};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use dross_rt::{Error, Handle, deadline::Duration, sys, thread};
dross_rt::main!(main);
static STOP: AtomicBool = AtomicBool::new(false);
static RAW: AtomicU32 = AtomicU32::new(0x74621);
static WRITES: AtomicU64 = AtomicU64::new(0);
static READS: AtomicU64 = AtomicU64::new(0);
static POWERS: AtomicU64 = AtomicU64::new(0);
struct Synthetic;
impl Backend for Synthetic {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn power(&mut self, _deadline: u64) -> Result<PowerProof, Kind> {
        POWERS.fetch_add(1, Ordering::SeqCst);
        Ok(PowerProof {
            raw: 255,
            measured_ns: sys::clock(),
            uncertain: false,
        })
    }
    fn read_pin(&mut self) -> Result<u32, Kind> {
        READS.fetch_add(1, Ordering::SeqCst);
        Ok(RAW.load(Ordering::SeqCst))
    }
    fn write_pin(&mut self, value: u32) -> Result<(), Kind> {
        WRITES.fetch_add(1, Ordering::SeqCst);
        RAW.store(value, Ordering::SeqCst);
        Ok(())
    }
}
fn receive(channel: Handle) -> Result<(alloc::vec::Vec<u8>, usize), Error> {
    let mut b = alloc::vec![0;wire::REPLY_BYTES];
    let mut hs = [Handle(0); dross_abi::MSG_HANDLES];
    let (n, c) = sys::channel_read(channel, &mut b, &mut hs, sys::after_ms(1000))?;
    for h in &hs[..c] {
        sys::close(*h).unwrap();
    }
    b.truncate(n);
    Ok((b, c))
}
fn main(_boot: Handle) -> i32 {
    let (client, server) = sys::channel_create().unwrap();
    let (malicious, attack) = sys::channel_create().unwrap();
    let (replay, repeat) = sys::channel_create().unwrap();
    let worker = thread::spawn_joinable(thread::ANY_CPU, move || {
        let mut engine = Engine::new(Synthetic);
        // Multiple synthetic endpoints exercise per-session rejection. The
        // physical owner binary admits exactly one private reset endpoint.
        let mut sessions = [
            Session::new(server).unwrap(),
            Session::new(attack).unwrap(),
            Session::new(repeat).unwrap(),
        ];
        while !STOP.load(Ordering::Acquire) {
            for s in &mut sessions {
                s.poll(&mut engine);
            }
            thread::sleep(Duration::from_millis(1));
        }
    })
    .unwrap();
    let mut client = Client::new(client).unwrap();
    let first = client.read_state(sys::after_ms(500)).unwrap();
    assert!(first.bank_active_stable());
    assert!(!first.owner_asserted);
    assert!(!first.reset_asserted);
    assert_eq!(
        client.deassert_reset(sys::after_ms(500)),
        Err(ClientError::Rejected(Status::NoOwnedAssertion))
    );
    assert_eq!(WRITES.load(Ordering::SeqCst), 0);
    let request = Request {
        operation: Operation::AssertReset,
        id: 1,
        deadline: sys::after_ms(500),
    };
    let (witness, attached) = sys::channel_create().unwrap();
    sys::channel_write(malicious, &request.encode().unwrap(), &[attached]).unwrap();
    assert_eq!(receive(malicious), Err(Error::PeerClosed));
    assert_eq!(receive(witness), Err(Error::PeerClosed));
    assert_eq!(WRITES.load(Ordering::SeqCst), 0);
    let request = Request {
        operation: Operation::ReadState,
        id: 1,
        deadline: sys::after_ms(500),
    };
    let bytes = request.encode().unwrap();
    sys::channel_write(replay, &bytes, &[]).unwrap();
    assert!(receive(replay).is_ok());
    sys::channel_write(replay, &bytes, &[]).unwrap();
    assert_eq!(receive(replay), Err(Error::PeerClosed));
    assert_eq!(WRITES.load(Ordering::SeqCst), 0);
    let low = client.assert_reset(sys::after_ms(500)).unwrap();
    assert!(low.reset_asserted && low.owner_asserted && low.bank_active_stable());
    assert_eq!(low.raw, (0x74621 & !0x6f) | 2);
    assert_eq!(WRITES.load(Ordering::SeqCst), 1);
    let fresh = client.read_state(sys::after_ms(500)).unwrap();
    assert!(fresh.reset_asserted && fresh.owner_asserted);
    let high = client.deassert_reset(sys::after_ms(500)).unwrap();
    assert!(!high.reset_asserted && !high.owner_asserted);
    assert_eq!(high.raw, low.raw | 1);
    assert_eq!(WRITES.load(Ordering::SeqCst), 2);
    assert!(
        client
            .assert_reset(sys::after_ms(500))
            .unwrap()
            .owner_asserted
    );
    RAW.fetch_xor(1 << 7, Ordering::SeqCst); // Inject an unexpected same-word change.
    assert_eq!(
        client.read_state(sys::after_ms(500)),
        Err(ClientError::Rejected(Status::Changed))
    );
    assert_eq!(
        client.deassert_reset(sys::after_ms(500)),
        Err(ClientError::Rejected(Status::Poisoned))
    );
    assert_eq!(WRITES.load(Ordering::SeqCst), 3);
    assert_eq!(
        POWERS.load(Ordering::SeqCst),
        READS.load(Ordering::SeqCst) + WRITES.load(Ordering::SeqCst)
    );
    STOP.store(true, Ordering::Release);
    worker.join().unwrap();
    sys::log(
        "pinctrl CPU: actual private sessions, ownership/readback, single-store mask, power-before-each-access, stale ID and attachment denial PASS",
    );
    let (channel, peer) = sys::channel_create().unwrap();
    let attacker = thread::spawn_joinable(thread::ANY_CPU, move || {
        let (bytes, count) = receive(peer).unwrap();
        let mut request = Request::decode(&bytes, count, sys::clock()).unwrap();
        request.id += 1;
        let reply = Reply {
            status: Status::NoOwnedAssertion,
            observation: None,
        }
        .encode(request)
        .unwrap();
        let (witness, attachment) = sys::channel_create().unwrap();
        sys::channel_write(peer, &reply, &[attachment]).unwrap();
        assert_eq!(receive(witness), Err(Error::PeerClosed));
        sys::close(witness).unwrap();
        sys::close(peer).unwrap();
    })
    .unwrap();
    let mut bad = Client::new(channel).unwrap();
    assert_eq!(
        bad.read_state(sys::after_ms(500)),
        Err(ClientError::InvalidReply)
    );
    assert!(bad.lost());
    assert_eq!(bad.read_state(sys::after_ms(500)), Err(ClientError::Lost));
    attacker.join().unwrap();
    let (channel, peer) = sys::channel_create().unwrap();
    let stalled = thread::spawn_joinable(thread::ANY_CPU, move || {
        receive(peer).unwrap();
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            sys::channel_write(peer, b"late", &[]),
            Err(Error::PeerClosed)
        );
        sys::close(peer).unwrap();
    })
    .unwrap();
    let mut lost = Client::new(channel).unwrap();
    assert_eq!(
        lost.assert_reset(sys::after_ms(10)),
        Err(ClientError::Transport(Error::TimedOut))
    );
    assert!(lost.lost());
    assert_eq!(
        lost.deassert_reset(sys::after_ms(500)),
        Err(ClientError::Lost)
    );
    stalled.join().unwrap();
    sys::log(
        "pinctrl CPU: invalid attached replies and post-send timeout close client; no stale operation proof PASS",
    );
    sys::log(
        "pinctrl CPU: PASS synthetic registers/power only; no physical GPIO or powered-link acceptance",
    );
    0
}
