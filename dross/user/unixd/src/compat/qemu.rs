use core::sync::atomic::{AtomicU32, Ordering};
static NATIVE_SHUTDOWN: AtomicU32 = AtomicU32::new(0);
/// powerd's session-end route (`power-request`), when init.conf gives powerd the other end.
static POWER_REQUEST: AtomicU32 = AtomicU32::new(0);
pub fn initialize_power(channel: dross_rt::Handle) {
    assert_eq!(POWER_REQUEST.swap(channel.0, Ordering::AcqRel), 0);
}
/// Traffic from another machine: a connection a Linux program accepted (an SSH login), or bytes it read from one.
/// powerd passes it to the watchdog, so a test session nobody can reach, or nobody has reached for 10 minutes,
/// resets itself to the gate. The first is said at once, later ones at most once a minute; powerd sends no reply.
static LAST_HERE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub fn remote_traffic() {
    let now = dross_rt::sys::clock().max(1);
    let last = LAST_HERE.load(Ordering::Acquire);
    if last != 0 && now.saturating_sub(last) < 60_000_000_000 {
        return;
    }
    if LAST_HERE.compare_exchange(last, now, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return;
    }
    let channel = POWER_REQUEST.load(Ordering::Acquire);
    if channel != 0 {
        if last == 0 {
            crate::println!("unixd: remote login reported to powerd");
        }
        let _ = dross_rt::sys::channel_write(dross_rt::Handle(channel), b"here", &[]);
    }
}
/// Asks powerd to end the session with a restart or power-off, as the launcher's menu does. On `ok`, init stops
/// the applications, unmounts through this service (on another worker) and the platform resets; this call never
/// returns. Without an answer within 2 s, the caller falls back to ending the run here.
fn end_session(reason: &str, power_off: bool) {
    let channel = POWER_REQUEST.load(Ordering::Acquire);
    if channel == 0 {
        return;
    }
    let channel = dross_rt::Handle(channel);
    let mut reply = [0u8; 2];
    let accepted = dross_rt::sys::channel_write(channel, if power_off { b"poff" } else { b"rest" }, &[]).is_ok()
        && dross_rt::sys::channel_read(channel, &mut reply, &mut [], dross_rt::sys::after_ms(2000)) == Ok((2, 0))
        && &reply == b"ok";
    if !accepted {
        crate::println!("powerd did not take the session end for {reason}; ending the run here");
        return;
    }
    crate::println!("{reason}: session ending through powerd");
    let word = AtomicU32::new(0);
    loop {
        let _ = dross_rt::sys::park(&word, 0, dross_rt::FOREVER);
    }
}
/// init's control channel (`initctl`), served to root as /dev/initctl (dross_rt::initctl).
static INITCTL: AtomicU32 = AtomicU32::new(0);
pub fn initialize_initctl(channel: dross_rt::Handle) {
    assert_eq!(INITCTL.swap(channel.0, Ordering::AcqRel), 0);
}
pub fn initctl_available() -> bool {
    INITCTL.load(Ordering::Acquire) != 0
}
/// A new connection to init's control thread for process `pid`: init is sent one end, the caller gets the other.
pub fn initctl_connect(pid: u32) -> Option<dross_rt::Handle> {
    use dross_rt::sys;
    let channel = dross_rt::Handle(INITCTL.load(Ordering::Acquire));
    if channel.0 == 0 {
        return None;
    }
    let (ours, theirs) = sys::channel_create().ok()?;
    let mut message = [0u8; 8];
    message[..4].copy_from_slice(dross_rt::initctl::CONNECT);
    message[4..].copy_from_slice(&pid.to_le_bytes());
    if sys::channel_write(channel, &message, &[theirs]).is_err() {
        let _ = sys::close(ours);
        let _ = sys::close(theirs);
        return None;
    }
    Some(ours)
}
/// A broker view whose rules name the storage services a root shell may use (ufsd's `storage/survey`).
static STORAGE_VIEW: AtomicU32 = AtomicU32::new(0);
pub fn initialize_storage(view: dross_rt::Handle) {
    assert_eq!(STORAGE_VIEW.swap(view.0, Ordering::AcqRel), 0);
}
/// A new connection to the storage service `name` speaking `protocol`, through init's view for unixd. One request at
/// a time: the view is shared by every opener.
pub fn storage_connect(name: &str, protocol: u32) -> Option<dross_rt::Handle> {
    use dross_rt::{deadline::{Deadline, Duration}, owned::OwnedHandle, protocol::directory};
    static TURN: spin::Mutex<()> = spin::Mutex::new(());
    let view = dross_rt::Handle(STORAGE_VIEW.load(Ordering::Acquire));
    if view.0 == 0 {
        return None;
    }
    let _turn = TURN.lock();
    // SAFETY: unixd holds the view for its life; the client is forgotten below so the view stays open. Request IDs
    // start from the clock, past every earlier opener's.
    let mut client = directory::Client::resumed(unsafe { OwnedHandle::from_raw(view) });
    let connected = client.connect(name, protocol, directory::ENDPOINT_RIGHTS, Deadline::from_now(Duration::from_secs(3)));
    core::mem::forget(client);
    connected.ok().map(|c| c.endpoint.into_raw())
}
/// The user's session, for a program that opens a reach's device node (dross_rt::shell_grant).
static GRANT_REQUEST: AtomicU32 = AtomicU32::new(0);
static GRANT_ID: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);
/// One question to the user at a time; a second asker is refused, not queued behind a prompt.
static GRANT_TURN: spin::Mutex<()> = spin::Mutex::new(());
pub fn initialize_grants(channel: dross_rt::Handle) {
    assert_eq!(GRANT_REQUEST.swap(channel.0, Ordering::AcqRel), 0);
}
/// Asks the user's session for `reach` on behalf of a Linux program, and waits for the answer: a standing
/// grant, or the user's reply to a prompt, for at most `shell_grant::ANSWER_MS`. The connection on success.
/// No session, a refusal and no answer in time are all a refusal here.
/// The shell's `open NAME`: asks the user's session to start an app, on the same channel and turn as a grant.
/// The launcher's status, or None with no session or no answer in time.
/// How long `open` waits for the launcher to say whether the app started: longer than a large program's first load
/// from a USB disk (Rag's 43 MB took 12 s).
const OPEN_MS: u64 = 60_000;

/// Asks the user's session to start an app (`open APP`, desktop/oscar/open.sh): the launcher's answer, 0 if it started.
/// None: no session to ask. `Error::TimedOut`: no answer within OPEN_MS. One open at a time; a second waits its turn.
pub fn request_open(kind: dross_rt::shell_grant::Kind, app: &str, argument: &str, command: &str, pid: u32) -> Option<i32> {
    use dross_rt::{shell_grant, sys};
    let channel = dross_rt::Handle(GRANT_REQUEST.load(Ordering::Acquire));
    if channel.0 == 0 {
        return None;
    }
    let _turn = GRANT_TURN.lock();
    let id = GRANT_ID.fetch_add(1, Ordering::Relaxed);
    let request = shell_grant::Request { kind, id, pid, reach: app.into(), command: command.into(), argument: argument.into() };
    sys::channel_write(channel, &request.encode(), &[]).ok()?;
    let until = sys::after_ms(OPEN_MS);
    loop {
        let mut bytes = [0u8; 16];
        let mut handles = [dross_rt::Handle(0); 2];
        let (length, count) = match sys::channel_read(channel, &mut bytes, &mut handles, until) {
            Ok(read) => read,
            Err(dross_rt::Error::TimedOut) => return Some(dross_rt::Error::TimedOut as i32),
            Err(_) => return None,
        };
        for handle in &handles[..count] {
            let _ = sys::close(*handle);
        }
        // Answers to requests this side gave up on are skipped by id.
        if let Some((got, status)) = shell_grant::decode_reply(&bytes[..length]) && got == id {
            return Some(status);
        }
    }
}

pub fn request_grant(reach: &str, command: &str, pid: u32) -> Option<dross_rt::Handle> {
    use dross_rt::{shell_grant, sys};
    let channel = dross_rt::Handle(GRANT_REQUEST.load(Ordering::Acquire));
    if channel.0 == 0 {
        return None;
    }
    let _turn = GRANT_TURN.try_lock()?;
    let id = GRANT_ID.fetch_add(1, Ordering::Relaxed);
    let request = shell_grant::Request { kind: shell_grant::Kind::Grant, id, pid, reach: reach.into(), command: command.into(), argument: alloc::string::String::new() };
    sys::channel_write(channel, &request.encode(), &[]).ok()?;
    let until = sys::after_ms(shell_grant::ANSWER_MS);
    loop {
        let mut bytes = [0u8; 16];
        let mut handles = [dross_rt::Handle(0); 2];
        let (length, count) = sys::channel_read(channel, &mut bytes, &mut handles, until).ok()?;
        let answer = shell_grant::decode_reply(&bytes[..length]);
        match (answer, count) {
            (Some((got, 0)), 1) if got == id => return Some(handles[0]),
            (Some((got, _)), _) if got == id => {
                for handle in &handles[..count] {
                    let _ = sys::close(*handle);
                }
                return None;
            }
            // An answer to a request this side gave up on.
            _ => {
                for handle in &handles[..count] {
                    let _ = sys::close(*handle);
                }
            }
        }
    }
}
/// Power off: through powerd's session end; otherwise as a reset.
pub fn power_off(reason: &str) -> ! {
    end_session(reason, true);
    reset(reason, dross_rt::abi::restart::NORMAL)
}
/// The private init owner closes applications, restores scanout and checks DMA
/// before a Unix reboot may release this native graphics epoch.
pub fn initialize_shutdown(channel: dross_rt::Handle) {
    assert_eq!(NATIVE_SHUTDOWN.swap(channel.0, Ordering::AcqRel), 0);
}
/// Restarts the machine; `restart` (`dross_abi::restart`) says what the firmware does next. Through powerd's session
/// end first, where there is one.
pub fn reset(reason: &str, restart: u64) -> ! {
    end_session(reason, false);
    let channel = NATIVE_SHUTDOWN.load(Ordering::Acquire);
    if channel != 0 {
        let channel = dross_rt::Handle(channel);
        let mut reply = [0u8; 8];
        let drained = dross_rt::sys::channel_write(channel, b"stop", &[]).is_ok()
            && dross_rt::sys::channel_read(channel, &mut reply, &mut [], dross_rt::sys::after_ms(180_000)) == Ok((8, 0))
            && i64::from_le_bytes(reply) == 0;
        if !drained {
            crate::println!("native graphics did not drain for {reason}; custody retained");
            let word = core::sync::atomic::AtomicU32::new(0);
            loop { let _ = dross_rt::sys::park(&word, 0, dross_rt::FOREVER); }
        }
    }
    crate::linux::unix::vfs::unmount_all();
    if channel != 0 {
        // The disks are unmounted: init stops the services that shut a disk's controller down (`%end-stop`, nvmed's
        // flush and NVMe shutdown) and answers once they have, or their stop bounds have passed.
        let channel = dross_rt::Handle(channel);
        let mut reply = [0u8; 8];
        let stopped = dross_rt::sys::channel_write(channel, b"down", &[]).is_ok()
            && dross_rt::sys::channel_read(channel, &mut reply, &mut [], dross_rt::sys::after_ms(65_000)) == Ok((8, 0))
            && i64::from_le_bytes(reply) == 0;
        if !stopped {
            crate::println!("{reason}: a disk controller did not stop cleanly before the reset");
        }
    }
    if let Some(h) = crate::mem::system_handle() {
        // As Linux, a reason the machine can't carry still restarts it, as usual.
        if let Err(error) = dross_rt::sys::system_reset(h, restart) {
            crate::println!("{reason}: restart reason {restart} refused ({error:?}); restarting as usual");
            let _ = dross_rt::sys::system_reset(h, dross_rt::abi::restart::NORMAL);
        }
    }
    dross_rt::sys::exit(-1)
}
