//! CPU-only fixture: actual native channels/client/service, injected registers.
//! No physical resource, IOMMU, interrupt, device or system-power capability.
#![no_std]
#![no_main]
extern crate alloc;
use apple_pmgr::{
    Domain,
    client::{Client, ClientError},
    engine::{Engine, Fault, Registers},
    service::Session,
    wire::{Authority, Operation, Reply, Request, Status},
};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_rt::{Error, Handle, deadline::Duration, sys, thread};
dross_rt::main!(main);

static STOP: AtomicBool = AtomicBool::new(false);
static WRITTEN: AtomicU64 = AtomicU64::new(0);
static STORE_COUNT: AtomicU64 = AtomicU64::new(0);
struct Synthetic([u32; 12]);
impl Registers for Synthetic {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn read(&mut self, node: usize) -> Result<u32, Fault> {
        Ok(self.0[node])
    }
    fn write(&mut self, node: usize, value: u32) -> Result<(), Fault> {
        self.0[node] = (value & !255) | 255;
        WRITTEN.fetch_or(1 << node, Ordering::SeqCst);
        STORE_COUNT.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn wait(&mut self) {
        thread::sleep(Duration::from_millis(1));
    }
}
fn receive(channel: Handle) -> Result<(alloc::vec::Vec<u8>, usize), Error> {
    let mut bytes = alloc::vec![0; 64];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (length, count) =
        sys::channel_read(channel, &mut bytes, &mut handles, sys::after_ms(1000))?;
    for handle in &handles[..count] {
        sys::close(*handle).unwrap();
    }
    bytes.truncate(length);
    Ok((bytes, count))
}
fn main(_boot: Handle) -> i32 {
    let (audio, a) = sys::channel_create().unwrap();
    let (wifi, w) = sys::channel_create().unwrap();
    let (observe, o) = sys::channel_create().unwrap();
    let (malicious, m) = sys::channel_create().unwrap();
    let worker = thread::spawn_joinable(thread::ANY_CPU, move || {
        let mut owner = Engine::new(Synthetic([0; 12]));
        let mut sessions = [
            Session::new(a, Authority::Audio).unwrap(),
            Session::new(w, Authority::Wifi).unwrap(),
            Session::new(o, Authority::Observe).unwrap(),
            Session::new(m, Authority::Observe).unwrap(),
        ];
        while !STOP.load(Ordering::Acquire) {
            for session in &mut sessions {
                session.poll(&mut owner);
            }
            thread::sleep(Duration::from_millis(1));
        }
    })
    .unwrap();
    let mut observer = Client::new(observe).unwrap();
    assert_eq!(
        observer
            .read_state(Domain::I2c1, sys::after_ms(500))
            .unwrap()
            .raw,
        0
    );
    assert_eq!(
        observer.ensure_on(Domain::I2c1, sys::after_ms(500)),
        Err(ClientError::Rejected(Status::Denied))
    );
    let mut audio = Client::new(audio).unwrap();
    let mut wifi = Client::new(wifi).unwrap();
    assert_eq!(
        audio.ensure_on(Domain::PcieGp, sys::after_ms(500)),
        Err(ClientError::Rejected(Status::Denied))
    );
    assert_eq!(
        wifi.ensure_on(Domain::I2c1, sys::after_ms(500)),
        Err(ClientError::Rejected(Status::Denied))
    );
    assert_eq!(STORE_COUNT.load(Ordering::SeqCst), 0);
    assert_eq!(
        audio
            .read_state(Domain::Gpio, sys::after_ms(500))
            .unwrap()
            .raw,
        0
    );
    assert_eq!(
        audio.ensure_on(Domain::Gpio, sys::after_ms(500)),
        Err(ClientError::Rejected(Status::Denied))
    );
    assert_eq!(STORE_COUNT.load(Ordering::SeqCst), 0);
    assert_eq!(
        audio
            .ensure_on(Domain::I2c1, sys::after_ms(500))
            .unwrap()
            .raw,
        255
    );
    assert_eq!(WRITTEN.load(Ordering::SeqCst), 7);
    assert_eq!(
        wifi.ensure_on(Domain::PcieGp, sys::after_ms(500))
            .unwrap()
            .raw,
        255
    );
    assert_eq!(WRITTEN.load(Ordering::SeqCst), 0xf7);
    assert_eq!(STORE_COUNT.load(Ordering::SeqCst), 7);
    sys::log(
        "PMGR CPU: actual private sessions enforce audio/Wi-Fi/observer authority and exact synthetic parent closure PASS",
    );

    let request = Request {
        operation: Operation::ReadState,
        domain: Domain::I2c1,
        id: 1,
        deadline: sys::after_ms(500),
    };
    let (witness, attachment) = sys::channel_create().unwrap();
    sys::channel_write(malicious, &request.encode().unwrap(), &[attachment]).unwrap();
    assert_eq!(receive(malicious), Err(Error::PeerClosed));
    assert_eq!(receive(witness), Err(Error::PeerClosed));
    assert_eq!(STORE_COUNT.load(Ordering::SeqCst), 7);
    assert_eq!(
        observer
            .read_state(Domain::I2c1, sys::after_ms(500))
            .unwrap()
            .raw,
        255
    );
    sys::log(
        "PMGR CPU: unexpected request attachment closed; other session and owner custody remain live PASS",
    );

    let (raw, peer) = sys::channel_create().unwrap();
    let attacker = thread::spawn_joinable(thread::ANY_CPU, move || {
        let (bytes, count) = receive(peer).unwrap();
        let mut request = Request::decode(&bytes, count, sys::clock()).unwrap();
        request.id += 1; // A well-shaped reply for the wrong accepted request.
        let bytes = Reply {
            status: Status::Denied,
            observation: None,
        }
        .encode(request);
        let (witness, attachment) = sys::channel_create().unwrap();
        sys::channel_write(peer, &bytes, &[attachment]).unwrap();
        assert_eq!(receive(witness), Err(Error::PeerClosed));
        sys::close(witness).unwrap();
        sys::close(peer).unwrap();
    })
    .unwrap();
    let mut client = Client::new(raw).unwrap();
    assert_eq!(
        client.read_state(Domain::I2c1, sys::after_ms(500)),
        Err(ClientError::InvalidReply)
    );
    assert!(client.lost());
    assert_eq!(
        client.read_state(Domain::I2c1, sys::after_ms(500)),
        Err(ClientError::Lost)
    );
    attacker.join().unwrap();

    let (raw, peer) = sys::channel_create().unwrap();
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
    let mut client = Client::new(raw).unwrap();
    assert_eq!(
        client.read_state(Domain::I2c1, sys::after_ms(10)),
        Err(ClientError::Transport(Error::TimedOut))
    );
    assert!(client.lost());
    assert_eq!(
        client.read_state(Domain::I2c1, sys::after_ms(500)),
        Err(ClientError::Lost)
    );
    stalled.join().unwrap();
    sys::log(
        "PMGR CPU: malformed attached reply and post-send timeout close the connection; stale replies cannot be retried PASS",
    );
    STOP.store(true, Ordering::Release);
    worker.join().unwrap();
    sys::log("PMGR CPU: PASS; synthetic registers only, no M2 power transition acceptance");
    0
}
