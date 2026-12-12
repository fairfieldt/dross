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
use boot_slots::{BlockDevice, Outcome, Status, update::{self, Staging, Start}};
use dross_abi::vm;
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

/// The block protocol's client side (user/fsd/README.md, "Block channel").
struct Channel {
    channel: Handle,
    window: &'static mut [u8],
    block_bytes: usize,
    blocks: u64,
}

impl Channel {
    fn open(channel: Handle) -> Result<Channel, String> {
        // RESET first (dross_rt::protocol::block): init keeps this channel across this service's runs, so a provider
        // may hold an earlier run's answers and already count it informed, sending no window with INFO. A provider
        // without RESET answers it with a status alone, and the INFO below goes on as before.
        let nonce = sys::clock().max(1);
        let mut reset = [0u8; 9];
        reset[0] = 5;
        reset[1..].copy_from_slice(&nonce.to_le_bytes());
        sys::channel_write(channel, &reset, &[]).map_err(|e| format!("block RESET: {e:?}"))?;
        // Older answers come first, then RESET's. A status with no RESET reply after it is a provider without RESET.
        let mut wait = 120_000;
        loop {
            let mut answer = [0u8; 20];
            match sys::channel_read(channel, &mut answer, &mut [], sys::after_ms(wait)) {
                Ok((16, _)) if answer[..8] == *b"blkreset" && answer[8..16] == nonce.to_le_bytes() => break,
                Ok(_) => wait = 500,
                Err(dross_rt::Error::TimedOut) if wait == 500 => break,
                Err(e) => return Err(format!("block RESET reply: {e:?}")),
            }
        }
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
}

fn install(boot: &Bootstrap, fs: &fatfs::FileSystem<boot_slots::Disk<Channel>>) -> Outcome<Status> {
    let path = boot.value("image").ok_or("install needs %image")?;
    let sha256 = boot.value("sha256").and_then(sha256_of).ok_or("install needs %sha256 (64 hex digits)")?;
    let mut folder = Folder { root: files(boot)?, open: None };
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

fn run(boot: &Bootstrap, failed_trial: &mut bool) -> Outcome<Status> {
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
    let code = match run(&boot, &mut failed_trial) {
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
