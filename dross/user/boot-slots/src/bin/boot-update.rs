//! boot-update: the boot image slots on this machine's FAT boot partition, through a block channel from its storage
//! driver (on hallow, apple-ans `@x=block2 %partition2=<DROSSBOOT> %writable2=1`).
//!
//! `%command=` picks what:
//!   status                 logs the slots
//!   install                copies `%image=` (a path on `files`) into the slots after checking it against
//!                          `%sha256=`; `%trial=1` makes it a trial that must be confirmed
//!   confirm | revert       a trial booted OK | failed: see boot-slots
//!   rollback | clear       the manual rollback marker
//!   check-write            writes, reads back and removes dross/write-check.txt; the slots stay as they were
//!   apply                  the service's mode: if the staging files hold .dross-boot/update/pending (one line: the
//!                          image's SHA-256, then `trial` for a trial), installs .dross-boot/update/boot.bin, writes
//!                          .dross-boot/update/result and removes the staged image; with nothing pending it only
//!                          logs the slots, so an ordinary boot writes nothing to the boot partition
//!                          `%slot=` (init's $dross-boot-slot, what stage 1 loaded) then settles a trial: `trial`
//!                          confirms it once this start has run TRIAL_OK_SECONDS (the line comes late in the graph,
//!                          after the desktop); `previous` with the trial marker still set means the trial failed
//!                          and stage 1 fell back, so the slots are put back (the failed image kept as failed.bin);
//!                          a confirmation is also sent on `@watchdog`, so apple-watchdog stops the trial's timer;
//!                          a trial start init never reported booted OK asks powerd on `@restart` (power-menu/NAME)
//!                          for a restart once the slots are written, so stage 1 loads the previous image without
//!                          waiting for its watchdog
//! Files come from `@files` (an fsd directory: on hallow, the internal dross-data partition's, so updates need no USB
//! data disk) or `@view` (a broker view with `files:files`).
//! Run from a `service` line it stays up after its command, idle, until init asks it to stop: init restarts a
//! service that exits, and a restart (ship.py --restart boot-update) is how a staged image applies without a reboot.
//! It logs one `boot-update: ...` result line and exits 0 on success.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use boot_slots::{Outcome, Status, block_channel::Channel, update::{self, Staging, Start}};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::{directory, filesystem::{Directory, File, FileError, open_flags::{CREATE, READ, TRUNCATE, WRITE}}, schema},
    sys,
};
// Its main thread reached at most 4.1 KiB of stack on the VAIO, confirming a trial: 64 KiB on 32-bit, where the 1 MiB
// every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 64 << 10);


fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(60))
}

fn sha256_of(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

/// The staging files: `@files`, or the `files` service through the broker view `@view`.
fn files(boot: &Bootstrap) -> Outcome<Directory> {
    if let Some(files) = boot.handle("files") {
        // SAFETY: the bootstrap's handle, used only here.
        return Directory::new(unsafe { OwnedHandle::from_raw(files) }).map_err(|e| format!("files: {e:?}"));
    }
    let view = boot.handle("view").ok_or("no @files or @view")?;
    // SAFETY: the bootstrap's handle, used only here.
    let mut broker = directory::Client::new(unsafe { OwnedHandle::from_raw(view) });
    let mut last = None;
    for _ in 0..150 {
        match broker.connect("files", schema::PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, soon()) {
            Ok(connection) => return Directory::new(connection.endpoint).map_err(|e| format!("files: {e:?}")),
            Err(error) => last = Some(error),
        }
        dross_rt::thread::sleep(Duration::from_millis(200));
    }
    Err(format!("files service: {last:?}"))
}

/// The staging files through fsd, keeping the file being copied open.
struct Folder {
    root: Directory,
    open: Option<(String, File)>,
}

impl Folder {
    fn file(&mut self, path: &str) -> Outcome<&mut File> {
        if self.open.as_ref().is_none_or(|(name, _)| name != path) {
            let file = self.root.open(path, READ, soon()).map_err(|e| format!("{path}: {e:?}"))?;
            self.open = Some((String::from(path), file));
        }
        Ok(&mut self.open.as_mut().unwrap().1)
    }
}

impl Staging for Folder {
    fn read_small(&mut self, path: &str, limit: usize) -> Outcome<Option<Vec<u8>>> {
        match self.root.open(path, READ, soon()) {
            Ok(mut file) => file.read_to_end(limit, soon()).map(Some).map_err(|e| format!("{path}: {e:?}")),
            Err(FileError::NotFound) => Ok(None),
            Err(error) => Err(format!("{path}: {error:?}")),
        }
    }
    fn size(&mut self, path: &str) -> Outcome<u64> {
        self.file(path)?.info(soon()).map(|info| info.size).map_err(|e| format!("{path}: {e:?}"))
    }
    fn read_at(&mut self, path: &str, at: u64, buf: &mut [u8]) -> Outcome<usize> {
        let piece = self.file(path)?.read(at, buf.len(), soon()).map_err(|e| format!("{path} at {at}: {e:?}"))?;
        buf[..piece.len()].copy_from_slice(&piece);
        Ok(piece.len())
    }
    fn write(&mut self, path: &str, text: &str) -> Outcome<()> {
        let mut file = match self.root.open(path, WRITE | CREATE | TRUNCATE, soon()) {
            Ok(file) => file,
            // A data disk no update has been staged on yet has no .dross-boot: its folders first, then again.
            Err(_) => {
                for (at, _) in path.match_indices('/') {
                    let _ = self.root.create_directory(&path[..at], soon());
                }
                self.root.open(path, WRITE | CREATE | TRUNCATE, soon()).map_err(|e| format!("{path}: {e:?}"))?
            }
        };
        file.write_all(0, text.as_bytes(), soon()).map_err(|e| format!("{path}: {e:?}"))?;
        file.sync(soon()).map_err(|e| format!("{path}: {e:?}"))
    }
    fn remove(&mut self, path: &str) {
        if self.open.as_ref().is_some_and(|(name, _)| name == path) {
            self.open = None;
        }
        let _ = self.root.remove(path, soon());
    }
    fn sync(&mut self) {
        let _ = self.root.sync(soon());
    }
}

/// This start: what stage 1 loaded, init's booted-OK word, and apple-watchdog's channel.
struct ThisStart<'a> {
    boot: &'a Bootstrap,
}

impl Start for ThisStart<'_> {
    fn slot(&self) -> Option<&str> {
        self.boot.value("slot")
    }
    fn booted(&mut self) -> bool {
        // Init's word on @booted once the desktop session has started and SSH listens. Without the channel (older
        // graphs), TRIAL_OK_SECONDS of this start stands in for it.
        match self.boot.handle("booted") {
            Some(booted) => {
                let mut word = [0u8; 16];
                sys::channel_read(booted, &mut word, &mut [], sys::after_ms(BOOTED_WAIT_SECONDS * 1000)).is_ok()
            }
            None => {
                dross_rt::thread::sleep(Duration::from_secs(TRIAL_OK_SECONDS));
                true
            }
        }
    }
    fn confirmed(&mut self) {
        if let Some(watchdog) = self.boot.handle("watchdog") {
            let _ = sys::channel_write(watchdog, b"ok", &[]);
        }
    }
    fn log(&mut self, line: &str) {
        println!("{line}");
    }
    fn serving(&mut self) -> Option<u64> {
        serving(self.boot)
    }
}

/// Where boot-image's image starts on the volume (`@boot-image`, dross_rt::protocol::boot_image INFO), if it serves one.
fn serving(boot: &Bootstrap) -> Option<u64> {
    let channel = boot.handle("boot-image")?;
    // SAFETY: a bootstrap handle, borrowed here and kept by the bootstrap for the life of the program.
    let channel = unsafe { dross_rt::owned::BorrowedHandle::<dross_rt::owned::Untyped>::from_raw(channel) };
    let duplicate = channel.try_duplicate(dross_abi::rights::READ | dross_abi::rights::WRITE | dross_abi::rights::WAIT).ok()?;
    let mut client = dross_rt::protocol::boot_image::Client::new(duplicate);
    match client.info(Deadline::from_now(Duration::from_secs(10))) {
        Ok(at) => Some(at),
        Err(error) => {
            println!("boot-update: boot-image did not say what it serves ({error:?})");
            None
        }
    }
}

fn install(boot: &Bootstrap, fs: &fatfs::FileSystem<boot_slots::Disk<Channel>>) -> Outcome<Status> {
    let path = boot.value("image").ok_or("install needs %image")?;
    let sha256 = boot.value("sha256").and_then(sha256_of).ok_or("install needs %sha256 (64 hex digits)")?;
    let mut folder = Folder { root: files(boot)?, open: None };
    update::running_image_kept(fs, &mut ThisStart { boot })?;
    let started = sys::clock();
    let status = update::install_from(fs, &mut folder, path, sha256, boot.value("trial") == Some("1"))?;
    println!("boot-update: installed from {path} in {} ms", (sys::clock() - started) / 1_000_000);
    Ok(status)
}

const TRIAL_OK_SECONDS: u64 = 30;
/// Inside apple-watchdog's 180 s trial window, so a confirmation is never late for it.
const BOOTED_WAIT_SECONDS: u64 = 150;

/// Settles a trial, then installs a staged image if one is pending (boot_slots::update). Sets FAILED_TRIAL when this
/// start was a trial init never reported booted OK.
fn apply(boot: &Bootstrap, fs: &fatfs::FileSystem<boot_slots::Disk<Channel>>, failed_trial: &mut bool) -> Outcome<Status> {
    let mut start = ThisStart { boot };
    // Settle before waiting on the staging files: they may never come.
    let settled = update::settle(fs, &mut start)?;
    *failed_trial = update::not_confirmed(settled.as_deref());
    let mut folder = files(boot).map(|root| Folder { root, open: None });
    let staging: Outcome<&mut dyn Staging> = match &mut folder {
        Ok(folder) => Ok(folder),
        Err(error) => Err(error.clone()),
    };
    update::apply_settled(fs, &mut start, settled, staging)
}

fn run(boot: &Bootstrap, failed_trial: &mut bool, settled: &mut bool) -> Outcome<Status> {
    let block = boot.handle("block").ok_or("no @block")?;
    let channel = Channel::open(block)?;
    println!("boot-update: partition of {} blocks of {} bytes", channel.blocks, channel.block_bytes);
    let fs = boot_slots::open(channel)?;
    let result = match boot.value("command").unwrap_or("status") {
        "status" => Ok(boot_slots::status(&fs)),
        "install" => install(boot, &fs),
        "confirm" => boot_slots::confirm(&fs),
        "revert" => boot_slots::revert(&fs),
        "rollback" => boot_slots::rollback(&fs),
        "clear" => boot_slots::clear(&fs),
        "check-write" => boot_slots::check_write(&fs),
        "apply" => apply(boot, &fs, failed_trial),
        other => Err(format!("unknown %command={other}")),
    };
    *settled = boot.handle("s3-owner").is_some() && !*failed_trial && result.is_ok() && boot_slots::settled_for_sleep(&fs);
    fs.unmount().map_err(|e| format!("unmount: {e:?}"))?;
    result
}

/// A trial that never booted OK, with the slots written and unmounted: asks powerd on `@restart` (a
/// `power-menu/NAME` route, as unixd's reboot has) to end the session with a restart, the kernel's own (on the VAIO
/// `restart=cycle`: S4 or S5 and the clock's alarm, never the warm reset that stops in its BIOS after USB). Stage 1
/// then finds the trial tried and loads the previous image, whose boot-update puts the slots back. Without the route,
/// or without powerd's answer, the stage 1 watchdog ends the trial.
fn restart_for_previous(boot: &Bootstrap) {
    let Some(power) = boot.handle("restart") else {
        println!("boot-update: no @restart route: the watchdog ends the trial");
        return;
    };
    println!("boot-update: restarting the machine, so that stage 1 starts the previous image");
    if let Err(error) = sys::channel_write(power, b"rest", &[]) {
        println!("boot-update: the restart request failed ({error:?}): the watchdog ends the trial");
        return;
    }
    let mut reply = [0u8; 8];
    match sys::channel_read(power, &mut reply, &mut [], sys::after_ms(30_000)) {
        Ok((2, 0)) if &reply[..2] == b"ok" => println!("boot-update: powerd is ending the session for the restart"),
        other => println!("boot-update: no answer from powerd ({other:?}): the watchdog ends the trial"),
    }
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("boot-update bootstrap");
    let mut failed_trial = false;
    let mut settled = false;
    let code = match run(&boot, &mut failed_trial, &mut settled) {
        Ok(status) => {
            println!("boot-update: ok {status:?}");
            0
        }
        Err(error) => {
            println!("boot-update: failed: {error}");
            1
        }
    };
    if failed_trial {
        restart_for_previous(&boot);
    }
    // As a service, wait for init's stop. The block channel stays open, so the storage driver keeps serving.
    let service = dross_rt::service::Service::from(&boot);
    if let Some(stop) = service.stop_channel() {
        if let Some(ch) = boot.handle("s3-owner") {
            // A transaction executes once, synchronously, before this loop. Until its
            // unmount completes there is no CHECK proof. Init holds live restart
            // across the park, so there cannot be another writer behind this gate.
            use dross_rt::protocol::vaio_sleep::{Gate, Status as Ack};
            let wake = sys::notify_create().expect("boot-update notify");
            sys::channel_bind(ch, wake, 1).expect("boot-update S3");
            sys::channel_bind(stop, wake, 2).expect("boot-update stop");
            let mut gate = Gate::default();
            loop {
                if let Err(e) = gate.poll(ch, |_| if code == 0 && settled { Ack::Done } else { Ack::Refused }) {
                    println!("boot-update: S3 control: {e:?}");
                }
                if !gate.parked() && service.stop_requested() { break; }
                let _ = sys::notify_wait(wake, dross_rt::FOREVER);
            }
        } else {
            loop {
                if service.stop_requested() {
                    break;
                }
                let mut message = [0u8; 8];
                match sys::channel_read(stop, &mut message, &mut [], sys::after_ms(60_000)) {
                    Ok((4, 0)) => break,
                    Ok(_) | Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {}
                    Err(_) => break,
                }
            }
        }
        println!("boot-update: stopping");
    }
    code
}
