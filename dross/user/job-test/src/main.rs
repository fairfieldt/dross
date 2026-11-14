//! Checks jobs from accounts (abi PROCESS_ACCOUNT, ACCOUNT_TERMINATE, ACCOUNT_PROCESSES) from a native program given its
//! own image as `image`; it plays every part itself, chosen by the bootstrap value `role`. Run by aarch64/test-virtio.py
//! jobs; each check prints `job-test: ok ...` or `job-test: FAIL ...`, and it exits 0 only if all passed.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Error, Handle, bootstrap::{Bootstrap, Builder}, deadline::Duration, println, sys, thread};

const LIMIT: u64 = 256 << 20;

fn sleep_ms(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

/// The status of a call as a number: 0, or the Error.
fn status<T>(result: Result<T, Error>) -> i64 {
    match result {
        Ok(_) => 0,
        Err(error) => error as i64,
    }
}

/// Reports a number on `report`, for the top process to read.
fn report(b: &Bootstrap, value: i64) {
    if let Some(channel) = b.handle("report") {
        let _ = sys::channel_write(channel, &value.to_le_bytes(), &[]);
    }
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let image = b.handle("image");
    match b.value("role") {
        // Runs until it is ended.
        Some("loop") => loop {
            sleep_ms(1000);
        },
        // Asks for the job of `target`, a process it holds SIGNAL on, and reports how that went.
        Some("probe") => {
            report(&b, status(sys::process_account(b.handle("target").expect("target"))));
            loop {
                sleep_ms(1000);
            }
        }
        // Starts a probe of its own, below it, that asks for the job of `target` (a process charged with this one): its
        // parent's job, above it.
        Some("relay") => {
            let child = Builder::default().value("role", "probe").handle("target", b.handle("target").expect("target"))
                .handle("report", b.handle("report").expect("report")).send()
                .and_then(|boot| sys::spawn(image.expect("image"), "job-test-probe", Some(boot), u64::MAX));
            if child.is_err() {
                report(&b, -1000);
            }
            loop {
                sleep_ms(1000);
            }
        }
        // Starts a child, then runs on: a job of two, one of them a grandchild of the top process.
        Some("nest") => {
            let _ = Builder::default().value("role", "loop").send()
                .and_then(|boot| sys::spawn(image.expect("image"), "job-test-grandchild", Some(boot), u64::MAX));
            loop {
                sleep_ms(1000);
            }
        }
        // Starts processes without pause, each starting more, so some are always being created.
        Some("spawner") => loop {
            let image = image.expect("image");
            if let Ok(child) = sys::dup(image, dross_abi::rights::ALL)
                .and_then(|copy| Builder::default().value("role", "spawner").handle("image", copy).send())
                .and_then(|boot| sys::spawn(image, "job-test-spawner", Some(boot), u64::MAX))
            {
                let _ = sys::close(child);
            }
            sleep_ms(20);
        },
        _ => top(image.expect("job-test needs its own image as `image`")),
    }
}

struct Checks {
    failed: u32,
}
impl Checks {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            println!("job-test: ok {what}");
        } else {
            println!("job-test: FAIL {what}");
            self.failed += 1;
        }
    }
}

/// A child of this program in `role`, charged to `account` if given (shared with whatever else is), else to a new
/// account below this program's; with `target` or `job` and a channel to report on, if given.
fn child(image: Handle, role: &str, account: Option<Handle>, extra: &[(&str, Handle)]) -> Result<Handle, Error> {
    let mut boot = Builder::default().value("role", role).handle("image", sys::dup(image, dross_abi::rights::ALL)?);
    for (name, handle) in extra {
        boot = boot.handle(name, *handle);
    }
    let boot = boot.send()?;
    match account {
        Some(account) => sys::spawn_in(account, image, "job-test-child", Some(boot), u64::MAX),
        None => sys::spawn(image, "job-test-child", Some(boot), u64::MAX),
    }
}

/// What a child reported, waiting up to 10 s.
fn reported(channel: Handle) -> Option<i64> {
    let mut bytes = [0u8; 8];
    let (n, _) = sys::channel_read(channel, &mut bytes, &mut [], sys::after_ms(10_000)).ok()?;
    (n == 8).then(|| i64::from_le_bytes(bytes))
}

/// Waits up to `ms` for the job to be empty.
fn emptied(job: Handle, ms: u64) -> bool {
    let until = sys::after_ms(ms);
    loop {
        if sys::account_processes(job) == Ok(0) {
            return true;
        }
        if sys::clock() >= until {
            return false;
        }
        sleep_ms(10);
    }
}

fn top(image: Handle) -> i32 {
    let mut checks = Checks { failed: 0 };
    let denied = Error::AccessDenied as i64;

    // An account from account_child can't end anything: only PROCESS_ACCOUNT gives SIGNAL on one.
    let plain = sys::account_child(Handle(0), LIMIT).expect("account");
    checks.check(sys::account_terminate(plain, -9).is_err(), "an account_child handle carries no kill authority");

    // Two processes charged to one account: either may hold SIGNAL on the other, but that account is its own job,
    // not one below it, so it can't have it. The process that made the account can.
    let shared = sys::account_child(Handle(0), LIMIT).expect("account");
    let member = child(image, "loop", Some(shared), &[]).expect("member");
    let (mine, theirs) = sys::channel_create().expect("channel");
    let prober = child(image, "probe", Some(shared), &[("target", sys::dup(member, dross_abi::rights::ALL).unwrap()), ("report", theirs)])
        .expect("prober");
    checks.check(reported(mine) == Some(denied), "a process can't get the job it shares with another (its own)");
    let shared_job = sys::process_account(member);
    checks.check(shared_job.is_ok(), "the process that made an account gets it as a job");
    let shared_job = shared_job.unwrap_or(Handle(0));
    checks.check(sys::account_processes(shared_job) == Ok(2), "a job counts both processes charged to it");

    // A third party holding SIGNAL on a member of that shared account, from a job of its own beside it, can't.
    let (mine, theirs) = sys::channel_create().expect("channel");
    let third = child(image, "probe", None, &[("target", sys::dup(prober, dross_abi::rights::ALL).unwrap()), ("report", theirs)])
        .expect("third");
    checks.check(reported(mine) == Some(denied), "a third party holding a shared-account process can't get its job");

    // A process holding its parent's job's process can't get that job: it is above it. (A job handle can't be handed
    // on at all: it carries no TRANSFER.)
    let parent_account = sys::account_child(Handle(0), LIMIT).expect("account");
    let parent = child(image, "loop", Some(parent_account), &[]).expect("parent");
    let parent_job = sys::process_account(parent).expect("parent job");
    let (mine, theirs) = sys::channel_create().expect("channel");
    let _relay = child(image, "relay", Some(parent_account),
        &[("target", sys::dup(parent, dross_abi::rights::ALL).unwrap()), ("report", theirs)]).expect("relay");
    checks.check(reported(mine) == Some(denied), "a process can't get its parent's job");
    checks.check(sys::account_processes(parent_job).unwrap_or(0) >= 3, "and that job runs on");
    let copy = sys::dup(parent_job, dross_abi::rights::ALL);
    checks.check(copy.is_ok(), "a job handle can be duplicated");
    checks.check(copy.is_ok_and(|copy| Builder::default().handle("job", copy).send().is_err()), "but not handed on");

    // Ending a job ends its grandchildren too.
    let nest = child(image, "nest", None, &[]).expect("nest");
    let nest_job = sys::process_account(nest).expect("nest job");
    let until = sys::after_ms(5000);
    while sys::account_processes(nest_job) != Ok(2) && sys::clock() < until {
        sleep_ms(10);
    }
    checks.check(sys::account_processes(nest_job) == Ok(2), "a job of a child and a grandchild counts two");
    checks.check(sys::account_terminate(nest_job, -9) == Ok(2), "ending it ends two");
    checks.check(emptied(nest_job, 2000) && sys::process_wait(nest, sys::after_ms(2000)).is_ok(),
        "the child and the grandchild have exited");

    // A job whose processes keep starting more is ended by one terminate, and stays empty.
    let spawner = child(image, "spawner", None, &[]).expect("spawner");
    let spawner_job = sys::process_account(spawner).expect("spawner job");
    sleep_ms(300);
    let before = sys::account_processes(spawner_job).unwrap_or(0);
    checks.check(before > 1, "the spawning job has grown");
    let ended = sys::account_terminate(spawner_job, -9);
    println!("job-test: the spawning job had {before} processes; one terminate ended {ended:?}");
    checks.check(emptied(spawner_job, 3000), "one terminate empties a job whose processes keep spawning");
    sleep_ms(500);
    checks.check(sys::account_processes(spawner_job) == Ok(0), "and nothing starts in it afterwards");

    // A process that never started is counted, ended, and seen to exit; the ended job takes no new one.
    let unstarted_account = sys::account_child(Handle(0), LIMIT).expect("account");
    let unstarted = sys::process_create(Some(unstarted_account), None, "job-test-unstarted", None).expect("process");
    let unstarted_job = sys::process_account(unstarted).expect("unstarted job");
    checks.check(sys::account_processes(unstarted_job) == Ok(1), "a process not yet started is counted");
    checks.check(sys::account_terminate(unstarted_job, -9) == Ok(1), "and ended");
    checks.check(sys::process_wait(unstarted, sys::after_ms(2000)).is_ok(), "a wait on it ends");
    checks.check(sys::process_create(Some(unstarted_account), None, "job-test-late", None) == Err(Error::AccessDenied),
        "an ended job takes no new process");

    // Tidy up what is still running.
    for job in [shared_job, parent_job] {
        let _ = sys::account_terminate(job, -9);
    }
    let _ = (member, prober, third, plain);
    if checks.failed == 0 {
        println!("job-test: PASS");
        0
    } else {
        println!("job-test: {} checks FAILED", checks.failed);
        1
    }
}
