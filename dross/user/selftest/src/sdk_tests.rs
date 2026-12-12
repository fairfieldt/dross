use super::*;
use alloc::vec::Vec;
use dross_abi::{CHANNEL_DEPTH, MSG_BYTES, MSG_HANDLES, event};
use dross_rt::deadline::{Deadline, Duration};
use dross_rt::events::Events;
use dross_rt::owned::{self, Channel, EventQueue, Memory, Message, Timer};

const EXHAUSTION_LIMIT: u64 = 32 << 20;

/// A receive that can't allocate leaves its message queued, with its attachments.
pub fn exhaustion() -> i32 {
    let maximum = [0u8; MSG_BYTES];
    let (sender, peer) = Channel::pair().unwrap();
    let memory = Memory::create(4096, 0).unwrap();
    let mut queued = Message::try_from_bytes(b"still queued").unwrap();
    queued.try_push_handle(memory.into_untyped()).unwrap();
    sender.try_send(queued).unwrap();
    let mut storage: Vec<Message> = Vec::new();
    storage.try_reserve_exact(4096).unwrap();
    let mut exhausted = false;
    for _ in 0..512 {
        match Message::try_from_bytes(&maximum) {
            Ok(message) => storage.push(message),
            Err(Error::NoMemory) => {
                exhausted = true;
                break;
            }
            Err(error) => panic!("SDK storage: {error:?}"),
        }
    }
    // Then smaller ones, until not even a short message's room (sys::FIRST_READ_BYTES) is left.
    let mut size = MSG_BYTES / 2;
    while exhausted && size >= 16 {
        while storage.len() < storage.capacity() {
            match Message::try_from_bytes(&maximum[..size]) {
                Ok(message) => storage.push(message),
                Err(Error::NoMemory) => break,
                Err(error) => panic!("SDK storage: {error:?}"),
            }
        }
        size /= 2;
    }
    let room = storage.len() < storage.capacity();
    let result = peer.receive(Deadline::IMMEDIATE);
    // Return heap space before assertions or formatting can need it.
    drop(storage);
    assert!(exhausted && room);
    assert_eq!(result.unwrap_err(), Error::NoMemory);
    let mut queued = peer.receive(Deadline::IMMEDIATE).unwrap();
    assert_eq!(queued.bytes(), b"still queued");
    assert_eq!(
        queued
            .take_handle(0)
            .unwrap()
            .try_into_memory()
            .unwrap()
            .size(),
        Ok(4096)
    );
    0
}

pub fn run(t: &mut Tally, boot: &Bootstrap) {
    let (a, b) = Channel::pair().unwrap();
    let duplicate = a
        .as_handle()
        .try_duplicate(rights::READ | rights::WRITE | rights::WAIT)
        .unwrap();
    assert_eq!(
        duplicate.try_duplicate(rights::ALL).unwrap_err(),
        Error::AccessDenied
    );
    let original = a.as_handle().as_raw();
    drop(a);
    assert_eq!(
        sys::channel_write(original, &[], &[]),
        Err(Error::BadHandle)
    );
    duplicate
        .try_send(Message::try_from_bytes(b"owned").unwrap())
        .unwrap();
    assert_eq!(b.receive(Deadline::IMMEDIATE).unwrap().bytes(), b"owned");
    let raw = duplicate.into_raw();
    // SAFETY: into_raw transferred exactly one valid channel owner to this scope.
    let duplicate = unsafe { Channel::from_raw(raw) };
    drop(duplicate);
    assert_eq!(
        b.receive(Deadline::IMMEDIATE).unwrap_err(),
        Error::PeerClosed
    );
    t.check(
        "SDK owned drop, borrowed duplication and raw roundtrip",
        true,
        "",
    );

    let (sender, peer) = Channel::pair().unwrap();
    let memory = Memory::create(4096, 0).unwrap();
    let original = memory.as_handle().as_raw();
    let mut message = Message::try_from_bytes(b"retry").unwrap();
    message.try_push_handle(memory.into_untyped()).unwrap();
    drop(peer);
    let error = sender.try_send(message).unwrap_err();
    assert_eq!(error.error, Error::PeerClosed);
    assert_eq!(error.message.bytes(), b"retry");
    assert_eq!(sys::mem_size(original), Ok(4096));
    let (sender, peer) = Channel::pair().unwrap();
    sender.try_send(error.message).unwrap();
    assert_eq!(sys::mem_size(original), Err(Error::BadHandle));
    let mut received = peer.receive(Deadline::IMMEDIATE).unwrap();
    let memory = received.take_handle(0).unwrap().try_into_memory().unwrap();
    assert!(received.take_handle(0).is_none());
    assert_eq!(memory.size(), Ok(4096));
    assert_eq!(received.handles_len(), 1);
    assert_eq!(received.remaining_handles(), 0);
    assert_eq!(
        sender.try_send(received).unwrap_err().error,
        Error::InvalidArgs
    );
    t.check(
        "SDK failed send returns ownership and successful send transfers it",
        true,
        "",
    );

    let (attachment, observer) = Channel::pair().unwrap();
    let mut malformed = Message::try_from_bytes(b"not a valid service header").unwrap();
    malformed
        .try_push_handle(attachment.into_untyped())
        .unwrap();
    sender.try_send(malformed).unwrap();
    let malformed = peer.receive(Deadline::IMMEDIATE).unwrap();
    assert_eq!(malformed.handle_count(), 1);
    // Rejected input still owns and closes its unused attachments.
    drop(malformed);
    assert_eq!(
        observer.receive(Deadline::IMMEDIATE).unwrap_err(),
        Error::PeerClosed
    );
    let (attachment, observer) = Channel::pair().unwrap();
    let mut message = Message::new();
    message.try_push_handle(attachment.into_untyped()).unwrap();
    sender.try_send(message).unwrap();
    let mut message = peer.receive(Deadline::IMMEDIATE).unwrap();
    let wrong = message
        .take_handle(0)
        .unwrap()
        .try_into_memory()
        .unwrap_err();
    assert_eq!(wrong.error, Error::WrongType);
    assert_eq!(
        observer.receive(Deadline::IMMEDIATE).unwrap_err(),
        Error::TimedOut
    );
    drop(wrong);
    assert_eq!(
        observer.receive(Deadline::IMMEDIATE).unwrap_err(),
        Error::PeerClosed
    );
    t.check(
        "SDK rejected input and failed type checks own every attachment",
        true,
        "",
    );

    let (sender, peer) = Channel::pair().unwrap();
    for _ in 0..CHANNEL_DEPTH {
        sender.try_send(Message::new()).unwrap();
    }
    let mut pending = Message::try_from_bytes(b"full").unwrap();
    pending.try_push_handle(memory.into_untyped()).unwrap();
    let pending = sender.try_send(pending).unwrap_err();
    assert_eq!(pending.error, Error::ShouldWait);
    assert_eq!(pending.message.remaining_handles(), 1);
    peer.receive(Deadline::IMMEDIATE).unwrap();
    sender.try_send(pending.message).unwrap();
    for _ in 1..CHANNEL_DEPTH {
        peer.receive(Deadline::IMMEDIATE).unwrap();
    }
    let mut received = peer.receive(Deadline::IMMEDIATE).unwrap();
    assert_eq!(received.bytes(), b"full");
    assert_eq!(
        received
            .take_handle(0)
            .unwrap()
            .try_into_memory()
            .unwrap()
            .size(),
        Ok(4096)
    );
    t.check(
        "SDK channel backpressure preserves the retry message",
        true,
        "",
    );

    let memory = Memory::create(4096, 0).unwrap();
    let mut message = Message::new();
    for _ in 0..MSG_HANDLES {
        message
            .try_push_handle(memory.try_duplicate(rights::ALL).unwrap().into_untyped())
            .unwrap();
    }
    let extra = memory.try_duplicate(rights::ALL).unwrap().into_untyped();
    let raw = extra.as_handle().as_raw();
    let overflow = message.try_push_handle(extra).unwrap_err();
    assert_eq!(overflow.error, Error::InvalidArgs);
    assert_eq!(sys::mem_size(raw), Ok(4096));
    drop(overflow);
    assert_eq!(sys::mem_size(raw), Err(Error::BadHandle));
    let mut bytes = Message::try_from_bytes(b"kept").unwrap();
    let maximum = [0u8; MSG_BYTES];
    assert_eq!(bytes.try_extend_bytes(&maximum), Err(Error::InvalidArgs));
    assert_eq!(bytes.bytes(), b"kept");
    drop(message);
    drop(memory);
    t.check(
        "SDK message bounds preserve bytes and rejected handle ownership",
        true,
        "",
    );

    let memory = Memory::create(4096, 0).unwrap();
    let mapping = memory.map(0, 4096, vm::READ | vm::WRITE).unwrap();
    let address = mapping.address();
    drop(memory);
    // SAFETY: fresh backing was never delegated or mapped elsewhere; this scope
    // owns the only mapping and accesses only its first byte.
    unsafe {
        mapping.as_mut_ptr().unwrap().write_volatile(0x5a);
        assert_eq!(mapping.as_ptr().read_volatile(), 0x5a);
    }
    mapping.unmap().unwrap();
    assert_eq!(sys::vm_memory(address), Err(Error::NotFound));
    let memory = Memory::create(4096, 0).unwrap();
    let mapping = memory.map(0, 4096, vm::READ).unwrap();
    assert!(mapping.as_mut_ptr().is_none());
    drop(mapping);
    drop(memory);
    t.check(
        "SDK mappings outlive handles and expose no safe shared references",
        true,
        "",
    );

    // The heap grows to the program's budget, so running out takes a child with a small one.
    let system = boot.handle("resource/system").unwrap();
    let image = boot.handle("module/selftest").unwrap();
    let account = sys::account_create(system, EXHAUSTION_LIMIT).unwrap();
    let child = dross_rt::bootstrap::spawn_in(
        account,
        image,
        "sdk-exhaustion",
        Builder::default().value("mode", "sdk-exhaustion"),
        u64::MAX,
    )
    .unwrap();
    assert_eq!(sys::process_wait(child, sys::after_ms(10_000)), Ok(0));
    sys::close(child).unwrap();
    sys::close(account).unwrap();
    t.check(
        "SDK receive allocation failure leaves queued attachments intact",
        true,
        "",
    );

    let queue = EventQueue::create(1).unwrap();
    let timer = Timer::create().unwrap();
    let subscription = queue
        .subscribe(timer.as_handle(), event::EXPIRED, 71)
        .unwrap();
    assert_eq!(
        queue.wait_until(Deadline::IMMEDIATE).unwrap_err(),
        Error::TimedOut
    );
    let deadline = Deadline::from_now(Duration::from_millis(20));
    timer.arm(deadline).unwrap();
    let event = queue.wait_until(Deadline::FOREVER).unwrap();
    assert_eq!(event.subscription, subscription.id());
    assert_eq!(event.key, 71);
    assert!(sys::clock() >= deadline.as_monotonic_ns());
    subscription.rearm().unwrap();
    assert_eq!(
        queue.wait_until(Deadline::IMMEDIATE).unwrap().subscription,
        subscription.id()
    );
    timer.cancel().unwrap();
    subscription.rearm().unwrap();
    assert_eq!(queue.wait_until(deadline).unwrap_err(), Error::TimedOut);
    assert_eq!(queue.wait_until(deadline).unwrap_err(), Error::TimedOut);
    drop(timer);
    assert_eq!(subscription.rearm(), Err(Error::PeerClosed));
    drop(subscription);
    assert_eq!(
        Deadline::after_at(u64::MAX - 1, Duration::from_millis(1)),
        Deadline::FOREVER
    );
    t.check(
        "SDK absolute deadlines, timer latch and registration cleanup",
        true,
        "",
    );

    // A watch reports for as long as its source shows the signal, and stops when held or forgotten.
    let mut events = Events::new(4).unwrap();
    let (a, b) = Channel::pair().unwrap();
    let watch = events.watch(a.as_handle(), event::READABLE, 5).unwrap();
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap_err(), Error::TimedOut);
    b.try_send(Message::try_from_bytes(b"x").unwrap()).unwrap();
    for _ in 0..3 {
        let taken = events.wait(Deadline::IMMEDIATE).unwrap();
        assert_eq!((taken.len(), taken[0].key, taken[0].subscription), (1, 5, watch));
    }
    events.hold(watch);
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap_err(), Error::TimedOut);
    events.release(watch);
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap()[0].key, 5);
    a.receive(Deadline::IMMEDIATE).unwrap();
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap_err(), Error::TimedOut);
    b.try_send(Message::try_from_bytes(b"x").unwrap()).unwrap();
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap()[0].key, 5);
    events.forget(watch).unwrap();
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap_err(), Error::TimedOut);
    a.receive(Deadline::IMMEDIATE).unwrap();
    // A closed source just stops, and its place comes back.
    let (c, d) = Channel::pair().unwrap();
    events.watch(c.as_handle(), event::READABLE, 6).unwrap();
    d.try_send(Message::try_from_bytes(b"x").unwrap()).unwrap();
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap()[0].key, 6);
    drop(c);
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap_err(), Error::TimedOut);
    // A call's reply is one event with its key, and the registration ends with it.
    let call = a.as_handle().as_untyped();
    events.call_async(call, Message::try_from_bytes(b"ask").unwrap(), 7).unwrap();
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap_err(), Error::TimedOut);
    assert_eq!(b.receive(Deadline::IMMEDIATE).unwrap().bytes(), b"ask");
    b.try_send(Message::try_from_bytes(b"answer").unwrap()).unwrap();
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap()[0].key, 7);
    assert_eq!(a.receive(Deadline::IMMEDIATE).unwrap().bytes(), b"answer");
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap_err(), Error::TimedOut);
    // A call that can't be sent gives its message back and holds no place.
    drop(b);
    for _ in 0..8 {
        let failure = events.call_async(call, Message::try_from_bytes(b"ask").unwrap(), 9).unwrap_err();
        assert_eq!((failure.error, failure.message.bytes()), (Error::PeerClosed, &b"ask"[..]));
    }
    drop(a);
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap_err(), Error::TimedOut);
    t.check("SDK events watch, hold, forget and call", true, "");

    // Another thread can add events; and with a clone, take its turn at them.
    let poster = events.poster().unwrap();
    poster.post(11, 110).unwrap();
    {
        let taken = events.wait(Deadline::IMMEDIATE).unwrap();
        assert_eq!((taken[0].subscription, taken[0].key, taken[0].observed), (0, 11, 110));
    }
    let mut other = events.try_clone().unwrap();
    let (e, f) = Channel::pair().unwrap();
    let shared = events.watch(e.as_handle(), event::READABLE, 12).unwrap();
    f.try_send(Message::try_from_bytes(b"x").unwrap()).unwrap();
    assert_eq!(other.wait(Deadline::IMMEDIATE).unwrap()[0].key, 12);
    // Until the one that has it waits again.
    assert_eq!(events.wait(Deadline::IMMEDIATE).unwrap_err(), Error::TimedOut);
    assert_eq!(other.wait(Deadline::IMMEDIATE).unwrap()[0].key, 12);
    events.forget(shared).unwrap();
    other.hold(shared);
    let woken = dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || {
        assert_eq!(other.wait(Deadline::from_now(Duration::from_secs(5))).unwrap()[0].key, 13);
    }).unwrap();
    poster.post(13, 0).unwrap();
    woken.join().unwrap();
    t.check("SDK events posted across threads and a shared queue", true, "");

    let transport = Memory::create(4096, 0).unwrap().into_untyped();
    let error = owned::try_send(
        transport.as_handle(),
        Message::try_from_bytes(b"wrong").unwrap(),
    )
    .unwrap_err();
    assert_eq!(error.error, Error::WrongType);
    assert_eq!(error.message.bytes(), b"wrong");
    t.check(
        "SDK untyped transports retain kernel type checking",
        true,
        "",
    );
}
