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
//!                          a confirmation is also sent on `@watchdog`, so apple-watchdog stops the trial's timer
//! Files come from `@files` (an fsd directory: on hallow, the internal dross-data partition's, so updates need no USB
//! data disk) or `@view` (a broker view with `files:files`).
//! Run from a `service` line it stays up after its command, idle, until init asks it to stop: init restarts a
//! service that exits, and a restart (ship.py --restart boot-update) is how a staged image applies without a reboot.
//! It logs one `boot-update: ...` result line and exits 0 on success.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String};
use boot_slots::{BlockDevice, Outcome, Status};
use dross_abi::vm;
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::{directory, filesystem::{Directory, FileError, open_flags::{CREATE, READ, TRUNCATE, WRITE}}, schema},
    sys,
};
dross_rt::main!(main);

/// The block protocol's client side (user/fsd/README.md, "Block channel").
struct Channel {
    channel: Handle,
    window: &'static mut [u8],
    block_bytes: usize,
    blocks: u64,
}

impl Channel {
    fn open(channel: Handle) -> Result<Channel, String> {
        let mut reply = [0u8; 20];
        let mut handles = [Handle(0); 1];
        sys::channel_write(channel, &[0], &[]).map_err(|e| format!("block INFO: {e:?}"))?;
        let (length, attached) = sys::channel_read(channel, &mut reply, &mut handles, sys::after_ms(120_000))
            .map_err(|e| format!("block INFO reply: {e:?}"))?;
        if length != 20 || attached != 1 || reply[..8] != [0; 8] {
            return Err(format!("block INFO: status {}", i64::from_le_bytes(reply[..8].try_into().unwrap())));
        }
        let size = sys::mem_size(handles[0]).map_err(|e| format!("window: {e:?}"))?;
        let at = sys::vm_map(handles[0], 0, size, 0, vm::READ | vm::WRITE).map_err(|e| format!("window: {e:?}"))?;
        Ok(Channel {
            channel,
            // SAFETY: a mapping of the window that stays for the life of the program.
            window: unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) },
            block_bytes: u32::from_le_bytes(reply[8..12].try_into().unwrap()) as usize,
            blocks: u64::from_le_bytes(reply[12..20].try_into().unwrap()),
        })
    }

    fn ask(&self, request: &[u8]) -> i64 {
        if sys::channel_write(self.channel, request, &[]).is_err() {
            return i64::MIN;
        }
        let mut reply = [0u8; 8];
        match sys::channel_read(self.channel, &mut reply, &mut [], sys::after_ms(120_000)) {
            Ok((8, _)) => i64::from_le_bytes(reply),
            _ => i64::MIN,
        }
    }

    fn io(&self, operation: u8, lba: u64, count: u32) -> i64 {
        let mut request = [0u8; 13];
        request[0] = operation;
        request[1..9].copy_from_slice(&lba.to_le_bytes());
        request[9..13].copy_from_slice(&count.to_le_bytes());
        self.ask(&request)
    }
}

impl BlockDevice for Channel {
    type Error = i64;
    fn block_bytes(&self) -> usize {
        self.block_bytes
    }
    fn blocks(&self) -> u64 {
        self.blocks
    }
    fn most_blocks(&self) -> u32 {
        (self.window.len() / self.block_bytes) as u32
    }
    fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), i64> {
        let count = (buf.len() / self.block_bytes) as u32;
        match self.io(1, lba, count) {
            0 => {
                buf.copy_from_slice(&self.window[..buf.len()]);
                Ok(())
            }
            status => Err(status),
        }
    }
    fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), i64> {
        self.window[..buf.len()].copy_from_slice(buf);
        match self.io(2, lba, (buf.len() / self.block_bytes) as u32) {
            0 => Ok(()),
            status => Err(status),
        }
    }
    fn flush(&mut self) -> Result<(), i64> {
        match self.ask(&[3]) {
            0 => Ok(()),
            status => Err(status),
        }
    }
}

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

fn install(boot: &Bootstrap, fs: &fatfs::FileSystem<boot_slots::Disk<Channel>>) -> Outcome<Status> {
    let path = boot.value("image").ok_or("install needs %image")?;
    let sha256 = boot.value("sha256").and_then(sha256_of).ok_or("install needs %sha256 (64 hex digits)")?;
    let mut root = files(boot)?;
    install_from(&mut root, path, sha256, boot.value("trial") == Some("1"), fs)
}

fn install_from(root: &mut Directory, path: &str, sha256: [u8; 32], trial: bool,
                fs: &fatfs::FileSystem<boot_slots::Disk<Channel>>) -> Outcome<Status> {
    let mut file = root.open(path, READ, soon()).map_err(|e| format!("{path}: {e:?}"))?;
    let size = file.info(soon()).map_err(|e| format!("{path}: {e:?}"))?.size;
    let mut at = 0u64;
    let mut source = |buf: &mut [u8]| -> Outcome<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            let piece = file.read(at, buf.len() - filled, soon()).map_err(|e| format!("{path} at {at}: {e:?}"))?;
            if piece.is_empty() {
                break;
            }
            buf[filled..filled + piece.len()].copy_from_slice(&piece);
            filled += piece.len();
            at += piece.len() as u64;
        }
        Ok(filled)
    };
    let started = sys::clock();
    let status = boot_slots::install(fs, size, sha256, &mut source, trial)?;
    let ms = (sys::clock() - started) / 1_000_000;
    println!("boot-update: installed {size} bytes from {path} in {ms} ms");
    Ok(status)
}

const PENDING: &str = ".dross-boot/update/pending";
const TRIAL_OK_SECONDS: u64 = 30;
/// Inside apple-watchdog's 180 s trial window, so a confirmation is never late for it.
const BOOTED_WAIT_SECONDS: u64 = 150;
const STAGED: &str = ".dross-boot/update/boot.bin";
const RESULT: &str = ".dross-boot/update/result";

fn write_file(root: &mut Directory, path: &str, text: &str) -> Result<(), FileError> {
    let mut file = root.open(path, WRITE | CREATE | TRUNCATE, soon())?;
    file.write_all(0, text.as_bytes(), soon())?;
    file.sync(soon())
}

/// Confirms or puts back a trial, by what stage 1 loaded. Needs only the boot partition, so a start whose data disk is
/// missing or unreadable still settles; returns the line for RESULT, if anything happened.
fn settle(boot: &Bootstrap, fs: &fatfs::FileSystem<boot_slots::Disk<Channel>>) -> Outcome<Option<String>> {
    let status = boot_slots::status(fs);
    if !status.trial {
        return Ok(None);
    }
    match boot.value("slot") {
        Some("trial") => {
            // Booted OK: init's word on @booted once the desktop session has started and SSH listens. Without the
            // channel (older graphs), TRIAL_OK_SECONDS of this start stands in for it.
            if let Some(booted) = boot.handle("booted") {
                println!("boot-update: a trial start; confirming when init reports booted OK");
                let mut word = [0u8; 16];
                if let Err(error) = sys::channel_read(booted, &mut word, &mut [], sys::after_ms(BOOTED_WAIT_SECONDS * 1000)) {
                    println!("boot-update: no booted OK from init ({error:?}); leaving the trial for the watchdog");
                    return Ok(Some(String::from("trial not confirmed: init never reported booted OK; the next start \
                        goes back to the previous image\n")));
                }
            } else {
                println!("boot-update: a trial start; confirming after {TRIAL_OK_SECONDS} s");
                dross_rt::thread::sleep(Duration::from_secs(TRIAL_OK_SECONDS));
            }
            boot_slots::confirm(fs)?;
            // apple-watchdog stops stage 1's recovery timer on this.
            if let Some(watchdog) = boot.handle("watchdog") {
                let _ = sys::channel_write(watchdog, b"ok", &[]);
            }
            println!("boot-update: trial confirmed");
            Ok(Some(String::from("confirmed: the trial image booted OK and is now the current one\n")))
        }
        Some("previous") => {
            let after = boot_slots::revert(fs)?;
            println!("boot-update: the trial failed; previous image restored as current");
            Ok(Some(format!("trial failed: stage 1 went back to the previous image, which is current again; the failed \
                image is dross/failed.bin. {after:?}\n")))
        }
        other => {
            println!("boot-update: trial marker set, slot {other:?}: leaving it");
            Ok(None)
        }
    }
}

/// Settles a trial, then installs a staged image if one is pending; otherwise only reports. Outcomes go to RESULT.
/// The staging files are needed only for the staged image and RESULT: without them (no staging disk, or one fsd won't
/// mount) the trial still settles and this reports the slots.
fn apply(boot: &Bootstrap, fs: &fatfs::FileSystem<boot_slots::Disk<Channel>>) -> Outcome<Status> {
    let settled = settle(boot, fs)?;
    let mut root = match files(boot) {
        Ok(root) => root,
        Err(error) => {
            println!("boot-update: no staging files ({error}); nothing can be pending");
            return Ok(boot_slots::status(fs));
        }
    };
    if let Some(text) = settled {
        let _ = write_file(&mut root, RESULT, &text);
        let _ = root.sync(soon());
    }
    let pending = match root.open(PENDING, READ, soon()) {
        Ok(mut file) => String::from_utf8(file.read_to_end(256, soon()).map_err(|e| format!("{PENDING}: {e:?}"))?)
            .map_err(|_| String::from("pending is not text"))?,
        Err(FileError::NotFound) => {
            println!("boot-update: nothing pending");
            return Ok(boot_slots::status(fs));
        }
        Err(error) => return Err(format!("{PENDING}: {error:?}")),
    };
    let mut words = pending.split_whitespace();
    let sha256 = words.next().and_then(sha256_of).ok_or("pending: no SHA-256")?;
    let trial = words.next() == Some("trial");
    // Take the request first, so a failure isn't retried at every start.
    let _ = root.remove(PENDING, soon());
    let outcome = install_from(&mut root, STAGED, sha256, trial, fs);
    let text = match &outcome {
        Ok(status) => format!("installed {pending}: {status:?}\n"),
        Err(error) => format!("failed {pending}: {error}\n"),
    };
    let _ = write_file(&mut root, RESULT, &text);
    let _ = root.remove(STAGED, soon());
    let _ = root.sync(soon());
    outcome
}

fn run(boot: &Bootstrap) -> Outcome<Status> {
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
        "apply" => apply(boot, &fs),
        other => Err(format!("unknown %command={other}")),
    };
    fs.unmount().map_err(|e| format!("unmount: {e:?}"))?;
    result
}

fn main(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).expect("boot-update bootstrap");
    let code = match run(&boot) {
        Ok(status) => {
            println!("boot-update: ok {status:?}");
            0
        }
        Err(error) => {
            println!("boot-update: failed: {error}");
            1
        }
    };
    // As a service, wait for init's stop. The block channel stays open, so the storage driver keeps serving.
    let service = dross_rt::service::Service::from(&boot);
    if let Some(stop) = service.stop_channel() {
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
        println!("boot-update: stopping");
    }
    code
}
