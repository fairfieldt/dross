//! Reproducible operation orders plus a barrier-released cross-CPU schedule.
use super::*;
use dross_abi::event;

fn read(end: Handle) { sys::channel_read(end, &mut [0], &mut [], sys::after_ms(2000)).unwrap(); }
fn send(end: Handle) { sys::channel_write(end, b"x", &[]).unwrap(); }

fn ordered(order: u64, operation: impl FnOnce(), other: impl FnOnce() + Send + 'static) {
    let (control, worker_end) = sys::channel_create().unwrap();
    let mut worker = thread::spawn_joinable((sys::cpu_count() - 1) as u64, move || {
        send(worker_end); read(worker_end); other(); send(worker_end);
        sys::close(worker_end).unwrap();
    }).unwrap();
    read(control);
    match order {
        0 => { send(control); read(control); operation(); }
        1 => { operation(); send(control); read(control); }
        _ => { send(control); operation(); read(control); }
    }
    worker.wait_until(sys::after_ms(2000)).unwrap();
    sys::close(control).unwrap();
}

pub fn run(t: &mut Tally, boot: &Bootstrap) {
    const SEED: u64 = 0x4f53434152;
    let account = sys::account_create(boot.handle("resource/system").unwrap(), 8 << 20).unwrap();
    for iteration in 0..24 {
        let order = (SEED + iteration) % 3;
        println!("race: seed={SEED} iteration={iteration} operation=close/send schedule={order} begin");
        let (sender, receiver) = sys::channel_create().unwrap();
        let memory = sys::mem_create_in(account, 4096, 0).unwrap();
        ordered(order, || {
            let result = sys::channel_write(sender, b"payload", &[memory]);
            match result {
                Ok(()) => { assert_ne!(order, 0); assert_eq!(sys::mem_size(memory), Err(Error::BadHandle)); }
                Err(Error::PeerClosed) => {
                    assert_ne!(order, 1);
                    assert_eq!(sys::mem_size(memory), Ok(4096));
                    sys::close(memory).unwrap();
                }
                other => panic!("close/send seed={SEED} iteration={iteration}: {other:?}"),
            }
        }, move || { sys::close(receiver).unwrap(); });
        sys::close(sender).unwrap();
        let deadline = sys::after_ms(2000);
        while sys::account_info(account).unwrap()[0] != 0 && sys::clock() < deadline { sys::yield_now(); }
        assert_eq!(sys::account_info(account).unwrap()[0], 0);
        println!("race: seed={SEED} iteration={iteration} operation=close/send complete");
    }
    sys::close(account).unwrap();
    t.check("race: controlled close/send schedules preserve attachment ownership", true, "");

    for iteration in 0..24 {
        let order = (SEED + iteration) % 3;
        println!("race: seed={SEED} iteration={iteration} operation=rearm/signal schedule={order} begin");
        let n = sys::notify_create().unwrap();
        let q = sys::event_queue_create(1).unwrap();
        sys::notify_signal(n, 1).unwrap();
        let id = sys::object_subscribe(q, n, event::PENDING, iteration).unwrap();
        sys::event_queue_wait(q, 0).unwrap(); sys::notify_wait(n, 0).unwrap();
        ordered(order, || { sys::subscription_rearm(q, id).unwrap(); }, move || { sys::notify_signal(n, 1).unwrap(); });
        let observed = sys::event_queue_wait(q, sys::after_ms(2000)).unwrap();
        assert_eq!((observed.subscription, observed.key), (id, iteration));
        assert_eq!(sys::event_queue_wait(q, 0), Err(Error::TimedOut));
        sys::subscription_cancel(q, id).unwrap(); sys::close(q).unwrap(); sys::close(n).unwrap();
        println!("race: seed={SEED} iteration={iteration} operation=rearm/signal complete");
    }
    t.check("race: controlled event-rearm schedules deliver exactly once", true, "");

    for iteration in 0..24 {
        let order = (SEED + iteration) % 3;
        println!("race: seed={SEED} iteration={iteration} operation=exit/wait schedule={order} begin");
        let (control, child_end) = sys::channel_create().unwrap();
        let child = bootstrap::spawn(boot.handle("module/selftest").unwrap(), "ordered-exit",
            Builder::default().value("mode", "event-child").handle("control", child_end),
            (sys::cpu_count() - 1) as u64).unwrap();
        let q = sys::event_queue_create(1).unwrap();
        let id = sys::object_subscribe(q, child, event::EXITED, iteration).unwrap();
        if order == 1 { assert_eq!(sys::process_wait(child, 0), Err(Error::TimedOut)); }
        send(control);
        if order == 0 { assert_eq!(sys::event_queue_wait(q, sys::after_ms(2000)).unwrap().subscription, id); }
        assert_eq!(sys::process_wait(child, sys::after_ms(2000)), Ok(42));
        assert_eq!(sys::process_wait(child, 0), Ok(42));
        if order != 0 { assert_eq!(sys::event_queue_wait(q, sys::after_ms(2000)).unwrap().subscription, id); }
        sys::subscription_cancel(q, id).unwrap(); sys::close(q).unwrap();
        sys::close(child).unwrap(); sys::close(control).unwrap();
        println!("race: seed={SEED} iteration={iteration} operation=exit/wait complete");
    }
    t.check("race: controlled exit/wait schedules retain exit status", true, "");
}
