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
    muted_wake_deadline_control();
    muted_initialization_controls();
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

fn muted_initialization_controls() {
    use apple_pmgr::{
        muted,
        muted_service::{NativeBackend, Session as MutedSession},
    };
    for timeout in [false, true] {
        let (requester, server) = sys::channel_create().unwrap();
        let (_deny_sender, deny) = sys::channel_create().unwrap();
        let (_transport_sender, transport) = sys::channel_create().unwrap();
        let (reader, observer) = sys::channel_create().unwrap();
        let (audio, a) = sys::channel_create().unwrap();
        let (wifi, w) = sys::channel_create().unwrap();
        let mut before = [0u64; 6];
        sys::raw(
            dross_abi::sys::OBJECT_INFO,
            [deny.0 as u64, before.as_mut_ptr() as u64, 0, 0, 0, 0],
        )
        .unwrap();
        let worker = thread::spawn_joinable(thread::ANY_CPU, move || {
            let mut engine = Engine::new(Synthetic([255; 12]));
            let mut muted = MutedSession::new(
                server,
                7,
                NativeBackend {
                    channel: server,
                    deny: Some(deny),
                    transport: if timeout { Some(transport) } else { None },
                    boot: 7,
                    diagnostic: Default::default(), guard_pmgr:None,
                },
            )
            .unwrap();
            let mut sessions = [
                Session::new(observer, Authority::Observe).unwrap(),
                Session::new(a, Authority::Audio).unwrap(),
                Session::new(w, Authority::Wifi).unwrap(),
            ];
            let end = sys::after_ms(1000);
            while sys::clock() < end {
                muted.poll(&mut engine);
                for s in &mut sessions {
                    s.poll(&mut engine);
                }
                thread::sleep(Duration::from_millis(1));
            }
            assert!(muted.attempt.used());
            assert!(engine.poisoned());
            let mut after = [0u64; 6];
            sys::raw(
                dross_abi::sys::OBJECT_INFO,
                [deny.0 as u64, after.as_mut_ptr() as u64, 0, 0, 0, 0],
            )
            .unwrap();
            assert_eq!(after, before); // original private capability remains in the table
        })
        .unwrap();
        let start = sys::clock();
        let request = muted::Request {
            boot: 7,
            session: 1,
            deadline: start + 50_000_000,
        };
        let stores = STORE_COUNT.load(Ordering::SeqCst);
        sys::channel_write(requester, &request.encode(), &[]).unwrap();
        let mut bytes = [0; muted::DIAGNOSTIC_BYTES];
        let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
        let (n, h) =
            sys::channel_read(requester, &mut bytes, &mut handles, sys::after_ms(500)).unwrap();
        assert_eq!((n, h), (muted::DIAGNOSTIC_BYTES, 0));
        let diagnostic =
            apple_pmgr::diagnostic::Diagnostic::decode(&bytes[muted::SNAPSHOT_BYTES..]).unwrap();
        assert_eq!(
            diagnostic.site,
            if timeout {
                apple_pmgr::diagnostic::Site::DenyDescriptor
            } else {
                apple_pmgr::diagnostic::Site::Capsules
            }
        );
        assert_eq!(diagnostic.flags & 1, 0); // no kernel deny handle was claimed in this fixture
        assert_eq!(bytes[80], 0);
        assert_eq!(bytes[81], 0);
        assert_eq!(
            bytes[82],
            if timeout {
                admac_muted_plan::Fault::Deadline as u8 + 1
            } else {
                3
            }
        );
        let mut observe = Client::new(reader).unwrap();
        let mut audio = Client::new(audio).unwrap();
        let mut wifi = Client::new(wifi).unwrap();
        for _ in 0..3 {
            let observed = observe
                .read_state(Domain::Gpio, sys::after_ms(500))
                .unwrap();
            assert!(observed.uncertain);
            assert_eq!(
                audio.ensure_on(Domain::I2c1, sys::after_ms(500)),
                Err(ClientError::Rejected(Status::Poisoned))
            );
            assert_eq!(
                wifi.ensure_on(Domain::PcieGp, sys::after_ms(500)),
                Err(ClientError::Rejected(Status::Poisoned))
            );
        }
        assert_eq!(STORE_COUNT.load(Ordering::SeqCst), stores);
        sys::channel_write(requester, &request.encode(), &[]).unwrap(); // consumed attempt cannot reopen
        worker.join().unwrap();
    }
    sys::log(
        "PMGR CPU: private diagnostic envelope distinguishes missing capsules from descriptor timeout; kernel cache unavailable PASS",
    );
    sys::log(
        "PMGR CPU: real muted NativeBackend missing-transport/deadline failures retain capabilities, reply, keep Audio/Wifi/Observe responsive and make zero stores PASS",
    );
}

fn muted_wake_deadline_control() {
    use admac_muted_plan::{Binding, Fault as F, Guard, Plan, WAKE_NS};
    struct G {
        binding: Binding,
        before: [u32; 54],
        sequence: u64,
    }
    impl apple_pmgr::muted::Guards for G {
        fn now(&mut self) -> Result<u64, F> {
            Ok(sys::clock())
        }
        fn fresh(&mut self) -> Result<Guard, F> {
            let start = sys::clock();
            self.sequence += 1;
            let mut image = self.before;
            image[14] = 0x102;
            image[21] = 4;
            image[24] = 0;
            Ok(Guard {
                binding: self.binding,
                sequence: self.sequence,
                started: start,
                finished: sys::clock(),
                deny_phase: 11,
                deny_error: 0,
                image,
            })
        }
        fn prepare_store(&mut self) -> Result<(), F> {
            let until = sys::clock() + WAKE_NS;
            while sys::clock() < until {
                core::hint::spin_loop();
            }
            Ok(())
        }
        fn sizes(&mut self, _: u16) -> Result<u32, F> {
            panic!("size read after expired wake")
        }
    }
    let binding = Binding {
        boot: 7,
        deny_epoch: 1,
        pmgr_session: 1,
        kernel_source: [1; 32],
        pmgr_source: [1; 32],
    };
    let before = apple_sio_admac_deny_probe::model::image();
    let mut guard = G {
        binding,
        before,
        sequence: 0,
    };
    let mut plan = Plan::new(binding, before);
    let mut values = [255; 12];
    values[11] = 0x200;
    let mut engine = Engine::new(Synthetic(values));
    let deadline = sys::after_ms(100);
    let stores = STORE_COUNT.load(Ordering::SeqCst);
    assert_eq!(
        engine.muted_probe(&mut plan, &mut guard, deadline),
        Err(F::Deadline)
    );
    assert!(sys::clock() < deadline);
    assert_eq!(STORE_COUNT.load(Ordering::SeqCst), stores);
    assert!(engine.poisoned());
    sys::log(
        "PMGR CPU: actual shared writer final audit crosses wake-only deadline; zero stores PASS",
    );
}
