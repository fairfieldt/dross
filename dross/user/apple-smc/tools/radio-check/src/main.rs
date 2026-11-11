//! CPU-only native transport boundary; synthetic SMC transcript, no MMIO.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use dross_rt::{
    Error, Handle,
    bootstrap::{Bootstrap, Builder},
    deadline::Duration,
    sys, thread,
};
use smc_radio_check::radio::{
    self, Action, Client, ClientError, Command, Completion, Fault, Operation, Reply, Request,
    Source, Status,
};
dross_rt::main!(main);
static STOP: AtomicBool = AtomicBool::new(false);
static WRITES: AtomicU32 = AtomicU32::new(0);
static TURNS: AtomicU32 = AtomicU32::new(0);
static BAD_METADATA: AtomicBool = AtomicBool::new(false);
struct Synthetic {
    high: bool,
}
impl Source for Synthetic {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn transaction(&mut self, command: Command, deadline: u64) -> Result<Completion, Fault> {
        assert!(sys::clock() < deadline);
        Ok(match command.action() {
            Action::Metadata => Completion::Metadata([
                if BAD_METADATA.load(Ordering::SeqCst) {
                    8
                } else {
                    4
                },
                b'u',
                b'i',
                b'3',
                b'2',
                0xc0,
            ]),
            Action::QueryMode => Completion::Value(1),
            Action::QueryOutput => Completion::Value(self.high as u32),
            Action::WriteHigh => {
                self.high = true;
                WRITES.fetch_add(1, Ordering::SeqCst);
                Completion::Written
            }
            Action::QueryInput => panic!("synthetic fixture should remain output"),
        })
    }
}
fn sleep(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}
fn receive(channel: Handle) -> Result<(Vec<u8>, usize), Error> {
    let mut bytes = alloc::vec![0;64];
    let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
    let (length, count) =
        sys::channel_read(channel, &mut bytes, &mut handles, sys::after_ms(1000))?;
    for handle in &handles[..count] {
        sys::close(*handle).unwrap();
    }
    bytes.truncate(length);
    Ok((bytes, count))
}
fn reporter(image: Handle, channel: Handle) {
    let process = dross_rt::bootstrap::spawn(
        image,
        "smc-radio-statecheck",
        Builder::default().handle("radio", channel),
        thread::ANY_CPU,
    )
    .unwrap();
    assert_eq!(sys::process_wait(process, sys::after_ms(1000)), Ok(0));
    sys::close(process).unwrap();
}
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).unwrap();
    let image = b.handle("module/reporter").unwrap();
    let (client, server) = sys::channel_create().unwrap();
    let (bad, bad_server) = sys::channel_create().unwrap();
    let (report, report_server) = sys::channel_create().unwrap();
    let (unavailable, unavailable_server) = sys::channel_create().unwrap();
    let worker = thread::spawn_joinable(thread::ANY_CPU, move || {
        let mut source = Synthetic { high: false };
        let mut service = radio::Service::new(server).unwrap();
        let mut bad = radio::Service::new(bad_server).unwrap();
        let mut report = radio::Service::new(report_server).unwrap();
        let mut unavailable = radio::Service::new(unavailable_server).unwrap();
        while !STOP.load(Ordering::Acquire) {
            service.step(&mut source);
            bad.step(&mut source);
            report.step(&mut source);
            unavailable.step(&mut source);
            TURNS.fetch_add(1, Ordering::SeqCst);
            sleep(1);
        }
    })
    .ok()
    .unwrap();
    reporter(image, report);
    assert_eq!(WRITES.load(Ordering::SeqCst), 0);
    BAD_METADATA.store(true, Ordering::SeqCst);
    reporter(image, unavailable);
    BAD_METADATA.store(false, Ordering::SeqCst);
    assert_eq!(WRITES.load(Ordering::SeqCst), 0);
    sys::log(
        "SMC radio CPU: actual read-only reporter handles state and classified metadata unavailability without high write PASS",
    );
    let mut client = Client::new(client).unwrap();
    let state = client.read_state(sys::after_ms(500)).unwrap();
    assert!(state.output());
    assert!(!state.high());
    assert_eq!(WRITES.load(Ordering::SeqCst), 0);
    assert!(client.ensure_on(sys::after_ms(500)).unwrap().high());
    assert_eq!(WRITES.load(Ordering::SeqCst), 1);
    assert!(client.ensure_on(sys::after_ms(500)).unwrap().high());
    assert_eq!(WRITES.load(Ordering::SeqCst), 1);
    sys::log(
        "SMC radio CPU: actual native Client/Service fresh state, one synthetic high write and fresh verified idempotence PASS",
    );
    let request = Request {
        operation: Operation::EnsureOn,
        id: 1,
        deadline: sys::after_ms(500),
    };
    let (witness, attachment) = sys::channel_create().unwrap();
    sys::channel_write(bad, &request.encode().unwrap(), &[attachment]).unwrap();
    assert_eq!(receive(bad), Err(Error::PeerClosed));
    assert_eq!(receive(witness), Err(Error::PeerClosed));
    assert!(client.read_state(sys::after_ms(500)).unwrap().high());
    assert_eq!(WRITES.load(Ordering::SeqCst), 1);
    let before_close = TURNS.load(Ordering::SeqCst);
    drop(client);
    sleep(10);
    assert!(TURNS.load(Ordering::SeqCst) > before_close);
    assert_eq!(WRITES.load(Ordering::SeqCst), 1);
    sys::log(
        "SMC radio CPU: malformed attached peer isolated; client close cannot lower rail or stop sole source PASS",
    );
    let memory = sys::mem_create(4096, 0).unwrap();
    assert!(matches!(Client::new(memory), Err(Error::AccessDenied)));
    sys::close(memory).unwrap();
    for timeout in [false, true] {
        let (ours, theirs) = sys::channel_create().unwrap();
        let adversary = thread::spawn_joinable(thread::ANY_CPU, move || {
            let (bytes, count) = receive(theirs).unwrap();
            let mut request = Request::decode(&bytes, count, sys::clock()).unwrap();
            if timeout {
                sleep(50);
            } else {
                request.id += 1;
                let reply = Reply {
                    status: Status::Poisoned,
                    observation: None,
                    uncertain: true,
                };
                sys::channel_write(theirs, &reply.encode(request), &[]).unwrap();
            }
            assert_eq!(receive(theirs), Err(Error::PeerClosed));
            sys::close(theirs).unwrap();
        })
        .ok()
        .unwrap();
        let mut client = Client::new(ours).unwrap();
        let error = client
            .read_state(sys::after_ms(if timeout { 10 } else { 500 }))
            .unwrap_err();
        assert!(if timeout {
            matches!(error, ClientError::Transport(Error::TimedOut))
        } else {
            error == ClientError::InvalidReply
        });
        assert!(client.lost());
        assert_eq!(
            client.read_state(sys::after_ms(500)),
            Err(ClientError::Lost)
        );
        adversary.join().unwrap();
    }
    sys::log(
        "SMC radio CPU: actual type, correlation and accepted-send timeout poison without stale replay PASS",
    );
    STOP.store(true, Ordering::Release);
    worker.join().unwrap();
    sys::log(
        "SMC radio CPU: PASS synthetic source only; no physical rail/PERST/PCIe/radio acceptance",
    );
    0
}
