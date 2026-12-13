//! filedisk: files on a Windows partition, each served as a block device: an ext4 image that Windows keeps as
//! C:\dross\data.img, which fsd mounts, and on the Sony VAIO the boot slots' FAT image beside it, which boot-update
//! writes. See README.md.
//!
//! Bootstrap:
//!   `block`        the whole disk: a channel to its block server (atad), as fsd's `block` is
//!   `disk`         the channel this serves the file on (fsd's `@...=block`)
//!   `%file`        the file's path from the partition's root, `/` or `\`, without case: `%file=/dross/data.img`
//!   `%partition=N` only this partition (1-4 primary, 5 on logical); without it, the one NTFS or FAT32 partition
//!                  that holds the path
//!   `%writable=1`  serve writes; without it every WRITE is refused (EROFS) and nothing is ever written
//!   `%window=N`    the bytes of the window the client shares, the most one READ or WRITE moves: a power of two from
//!                  64 KiB to 1 MiB, the default (dross_rt::protocol::block::WINDOW). Memory for the life of the run,
//!                  so a client that reads little at a time (boot-image) is given a small one
//!   `disk2`, `%file2`, `%partition2`, `%writable2`, and so on to 4: another file of the same disk, on a channel of
//!                  its own. The disk's server has one client, so every file of one disk is served by one run; no two
//!                  of them may share a cluster (a later one that does isn't served).
//!   `viewN`, `copyN` in place of `diskN`: file N is a read-only view. It is never written (`%writableN` is
//!                  ignored) and so may share clusters with any file of the line, a file served writable included
//!                  (the same path again is a view of that file). Every read is of what the disk holds then, so a
//!                  view shows a writable file's writes as soon as they are made. Only the way it is read differs:
//!                  `viewN`         served as a block device, as a `diskN` without `%writableN`: checked as one
//!                                  (a whole number of 4 KiB), every WRITE refused (EROFS)
//!                  `copyN`         copied whole, for whoever holds the channel: a driver's firmware from
//!                                  Windows' own folders, such as the VAIO camera's microcode (`%file3=/WINDOWS/
//!                                  system32/drivers/SONYMCAP.DAT %partition3=1`), any size from 1 byte to 1 MiB.
//!                                  Each `FCQ1` and four zero bytes is answered `FCA1`, an i32 status (0, or -5 when
//!                                  the file was refused or couldn't be read) and the u32 size, with one handle on
//!                                  success: new memory holding the file from its first byte, readable and mappable,
//!                                  not writable.
//!
//! Every run finds each file again (the MBR, the volume, the file) and checks everything the library checks; refused,
//! it says why and what to do from Windows in one line, and answers every request for that file with EIO, so its
//! client fails cleanly instead of waiting. The other files are served as before.
//!
//! As an init `service`, a stopping run flushes the disk and hands its window to the next run, which serves the client
//! at once. A run after a crash starts with a new window and an unasked ESTALE (dross_rt::protocol::block); fsd then
//! sends again what the dead run lost. When the disk's own server restarts (ESTALE from below), this run reconnects,
//! finds the file again, and sends the request again only if the file is where it was.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use dross_rt::protocol::block::{Device, ESTALE, Geometry, Server, WINDOW, Window};
use dross_rt::service::{Handoff, Reader, Service, Writer, stop_message};
use dross_rt::{Error, FOREVER, Handle, bootstrap::Bootstrap, println, sys};
use filedisk::io::{read_through, write_through};
use filedisk::lower::{EIO, EROFS, Lower};
use filedisk::{Config, Filesystem, Found, Map, Refusal, Refused, SECTOR, locate, locate_copy};
// Its main thread reached at most 6.7 KiB of stack on the VAIO, serving D:'s two files: 64 KiB on 32-bit, where the
// 1 MiB every process had adds up (dross_rt::main!). A copy is read into memory of its own, not the stack.
dross_rt::main!(main, stack = 64 << 10);

/// The most files one run serves: `disk` and `%file`, then `disk2` and `%file2`, up to 4 (each a `viewN` or `copyN`
/// instead if it is a read-only view).
const MOST: usize = 4;
/// An i32 status for a malformed copy request.
const EINVAL: i64 = -22;
/// The smallest `%windowN`: fsd's cache chunk (fsd cache::CHUNK), which it reads whole.
const SMALLEST_WINDOW: usize = 64 << 10;

/// File `index`'s bootstrap name for `base`: `file`, then `file2`, `file3`.
fn named(base: &str, index: usize) -> String {
    if index == 0 { String::from(base) } else { format!("{base}{}", index + 1) }
}

/// A file being served, or the reason it isn't.
struct File<'a> {
    config: Config<'a>,
    /// The channel it is served on.
    channel: Handle,
    /// None: refused, and every request answers EIO.
    map: Option<Map>,
    writable: bool,
    /// The window's bytes (`%windowN`).
    window: usize,
    /// A read-only view (`viewN` or `copyN`): never written, so it may share clusters with any file of the line.
    view: bool,
    /// A view only copied whole on request (`copyN`), not served as a block device.
    copy: bool,
    /// The file's size in bytes; a copy's map ends at its last sector's end.
    size: u64,
    /// A copy whose client has gone: its channel is closed.
    gone: bool,
    /// The disk's server came back with another disk (GENERATION's low half changed) though the file is where it was:
    /// the client must be told its disk changed.
    changed: bool,
    unconfirmed_logged: bool,
}

impl File<'_> {
    fn refuse(&mut self, refused: Refused) {
        println!("filedisk: not {} {}: {refused}", if self.copy { "copying" } else { "serving" }, self.config.path);
        self.map = None;
    }
    /// Finds the file on the disk, by the rules for what it is.
    fn find(&self, lower: &mut Lower, notes: &mut Vec<String>) -> Result<Found, Refused> {
        if self.copy { locate_copy(lower, &self.config, notes) } else { locate(lower, &self.config, notes) }
    }
}

/// The disk below, which every file shares, and the files.
struct Files<'a> {
    lower: Option<Lower>,
    files: Vec<File<'a>>,
}

impl Files<'_> {
    /// The disk's server restarted: reconnect, and find every file being served again. True if file `index` is where
    /// it was.
    fn recover(&mut self, index: usize) -> bool {
        let Some(lower) = self.lower.as_mut() else { return false };
        if self.files[index].map.is_none() {
            return false;
        }
        let (before, after) = match lower.reconnect() {
            Ok(generations) => generations,
            Err(status) => {
                for file in self.files.iter_mut().filter(|file| file.map.is_some()) {
                    file.refuse(Refused::disk(Refusal::NoDisk(status)));
                }
                return false;
            }
        };
        let changed = before.map(|g| g as u32) != after.map(|g| g as u32);
        for file in self.files.iter_mut().filter(|file| file.map.is_some()) {
            let mut notes = Vec::new();
            match file.find(lower, &mut notes) {
                Ok(found) if Some(&found.map) == file.map.as_ref() => {
                    println!("filedisk: {}: the disk's server restarted; the file is where it was ({}): sending again",
                        file.config.path, if changed { "a new disk generation: the client is told" } else { "the same disk" });
                    file.changed |= changed;
                }
                Ok(_) => file.refuse(Refused::disk(Refusal::Moved)),
                Err(refused) => file.refuse(refused),
            }
        }
        self.files[index].map.is_some()
    }
    /// A request to file `index` through its map, sent again once if the disk's server restarted under it.
    fn through(&mut self, index: usize, mut op: impl FnMut(&Map, &mut Lower) -> Result<(), i64>) -> i64 {
        for attempt in 0..2 {
            let (Some(lower), Some(map)) = (self.lower.as_mut(), self.files[index].map.as_ref()) else { return EIO };
            match op(map, lower) {
                Ok(()) => return 0,
                Err(status) if (status == ESTALE || lower.stale()) && attempt == 0 => {
                    if !self.recover(index) {
                        return EIO;
                    }
                }
                Err(EROFS) if lower.generation().is_none() => {
                    if !core::mem::replace(&mut self.files[index].unconfirmed_logged, true) {
                        println!("filedisk: the disk's server has not confirmed its window (no GENERATION): writing nothing");
                    }
                    return EROFS;
                }
                Err(status) => return status,
            }
        }
        EIO
    }
}

impl Files<'_> {
    /// Copy `index` read whole into new memory: the handle to send, readable and mappable only, and the size.
    fn copy(&mut self, index: usize) -> Result<(Handle, u64), i64> {
        use dross_rt::abi::{rights, vm};
        let Some(bytes) = self.files[index].map.as_ref().map(Map::size) else { return Err(EIO) };
        let size = self.files[index].size;
        let pages = bytes.next_multiple_of(4096);
        let memory = sys::mem_create(pages, 0).map_err(|_| EIO)?;
        let read = sys::vm_map(memory, 0, pages, 0, vm::READ | vm::WRITE).map_err(|_| EIO).and_then(|at| {
            // SAFETY: this run's own new mapping of `pages` bytes, unmapped below.
            let buffer = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, pages as usize) };
            let status = self.through(index, |map, lower| read_through(map, lower, 0, &mut buffer[..bytes as usize]));
            // What follows the file in its last sector is the cluster's, not the file's.
            buffer[size as usize..].fill(0);
            let _ = sys::vm_unmap(at, pages);
            if status == 0 { Ok(()) } else { Err(status) }
        });
        let shared = read.and_then(|()| sys::dup(memory, rights::READ | rights::MAP | rights::TRANSFER).map_err(|_| EIO));
        let _ = sys::close(memory);
        shared.map(|handle| (handle, size))
    }

    /// Answers every request waiting on copy `index`'s channel. True if any was answered. A channel whose client has
    /// gone is closed.
    fn answer_copies(&mut self, index: usize) -> bool {
        let file = &self.files[index];
        if file.gone {
            return false;
        }
        let channel = file.channel;
        let mut answered = false;
        let mut request = [0u8; 16];
        loop {
            let count = match sys::channel_read(channel, &mut request, &mut [], 0) {
                Ok(count) => count,
                Err(Error::ShouldWait | Error::TimedOut) => return answered,
                Err(_) => {
                    let _ = sys::close(channel);
                    self.files[index].gone = true;
                    return answered;
                }
            };
            answered = true;
            let asked = count == (8, 0) && &request[..4] == b"FCQ1" && request[4..8] == [0; 4];
            let result = if asked { self.copy(index) } else { Err(EINVAL) };
            let (status, size, handle) = match result {
                Ok((handle, size)) => (0i32, size as u32, Some(handle)),
                Err(status) => (status as i32, 0, None),
            };
            let mut reply = [0u8; 12];
            reply[..4].copy_from_slice(b"FCA1");
            reply[4..8].copy_from_slice(&status.to_le_bytes());
            reply[8..].copy_from_slice(&size.to_le_bytes());
            let path = self.files[index].config.path;
            match sys::channel_write(channel, &reply, handle.as_slice()) {
                Ok(()) => println!("filedisk: copied {path} ({size} bytes, status {status})"),
                Err(_) => {
                    if let Some(handle) = handle {
                        let _ = sys::close(handle);
                    }
                }
            }
        }
    }
}

/// File `index`, as its channel's block device.
struct Serving<'f, 'a> {
    files: &'f mut Files<'a>,
    index: usize,
}

impl Serving<'_, '_> {
    fn file(&self) -> &File<'_> {
        &self.files.files[self.index]
    }
    /// `status`, unless the disk changed under the request: then ESTALE.
    fn answer(&self, status: i64) -> i64 {
        if self.file().changed { ESTALE } else { status }
    }
}

impl Device for Serving<'_, '_> {
    fn geometry(&mut self) -> Result<Geometry, i64> {
        match &self.file().map {
            Some(map) => Ok(Geometry { block_size: SECTOR as u32, blocks: map.size() / SECTOR as u64 }),
            None => Err(EIO),
        }
    }
    fn read(&mut self, lba: u64, window: &mut [u8]) -> i64 {
        let status = self.files.through(self.index, |map, lower| read_through(map, lower, lba, window));
        self.answer(status)
    }
    fn write(&mut self, lba: u64, window: &[u8]) -> i64 {
        if !self.file().writable {
            return EROFS;
        }
        let status = self.files.through(self.index, |map, lower| write_through(map, lower, lba, window));
        self.answer(status)
    }
    fn flush(&mut self) -> i64 {
        if !self.file().writable {
            return 0;
        }
        let status = self.files.through(self.index, |_, lower| lower.flush());
        self.answer(status)
    }
}

fn describe(found: &Found) -> String {
    let filesystem = match found.filesystem {
        Filesystem::Ntfs { major, minor, cluster } => {
            alloc::format!("NTFS {major}.{minor}, {cluster}-byte clusters, MFT record {}{}", found.record,
                if found.attribute_list { ", runs through $ATTRIBUTE_LIST" } else { "" })
        }
        Filesystem::Fat32 { cluster } => alloc::format!("FAT32, {cluster}-byte clusters, first cluster {}", found.record),
    };
    alloc::format!("partition {} ({filesystem}): {} bytes in {} pieces, {} on the disk", found.partition.number,
        found.size, found.fragments, found.map.extents().len())
}

/// The windows and handshake states the last run handed over, one for each of `files` files served as block devices:
/// none unless it served as many.
fn adopt(handoff: &Handoff, files: usize) -> Option<Vec<(Window, [u8; 8])>> {
    let mut reader = Reader::new(handoff);
    let mut left = Vec::new();
    for _ in 0..files {
        let window = reader.handle()?;
        left.push((window, reader.u64()?.to_le_bytes()));
    }
    if !reader.done() {
        return None;
    }
    // Mapped only once all are read: a handoff refused part way leaves its handles to the caller to close.
    left.into_iter().map(|(window, state)| Some((Window::adopt(window).ok()?, state))).collect()
}

impl filedisk::proof::Device for Lower {
    fn sync(&mut self) -> Result<(), i64> { self.flush() }
    fn clock(&self) -> u64 { sys::clock() }
}

// Only on the physical qualification branch. Locate this file under the same rules as
// a writable image. No client can issue a request before the comparisons finish.
fn prove(lower: &mut Lower, files: &[File<'_>]) -> Result<(), i64> {
    let config = Config { path: "/dross/dma-47ca5ad1.tmp", partition: Some(5) };
    let f = locate(lower, &config, &mut Vec::new()).map_err(|_| EIO)?;
    if lower.generation().is_none() || !matches!(f.filesystem, Filesystem::Ntfs { .. })
        || files.iter().any(|file| file.map.as_ref().is_none_or(|m| f.map.overlaps(m))) {
        return Err(EIO);
    }
    println!("filedisk: isolated write check on {}: {}", config.path, describe(&f));
    let sizes = filedisk::proof::SIZES;
    let times = filedisk::proof::check(lower, &f.map, sizes)?;
    for ((write, read), size) in times.into_iter().zip(sizes) {
        println!("filedisk: scratch {} MiB write and flush {} us, full read and compare {} us", size >> 20,
            write / 1000, read / 1000);
    }
    println!("filedisk: both scratch checks passed, guard pages intact; opening desktop");
    Ok(())
}

fn run(boot: &Bootstrap, service: &Service, left: Option<Handoff>) -> Result<(), Error> {
    let below = boot.handle("block").ok_or(Error::BadHandle)?;
    let mut files = Files { lower: None, files: Vec::new() };
    for index in 0..MOST {
        // (channel name, a view, copied whole)
        let held: Vec<(Handle, bool, bool)> = [("disk", false, false), ("view", true, false), ("copy", true, true)].iter()
            .filter_map(|&(name, view, copy)| Some((boot.handle(&named(name, index))?, view, copy))).collect();
        let (channel, view, copy) = match held[..] {
            [one] => one,
            // Optional positions can be absent: the boot-image view is number four even without the camera copy.
            [] => continue,
            _ => {
                println!("filedisk: file {} has more than one of `{}`, `{}` and `{}`: none of them is served", index + 1,
                    named("disk", index), named("view", index), named("copy", index));
                break;
            }
        };
        let path = boot.value(&named("file", index)).unwrap_or("");
        let partition = boot.value_u64(&named("partition", index)).map(|n| n.min(u32::MAX as u64) as u32);
        let writable = boot.value(&named("writable", index)) == Some("1");
        if view && writable {
            println!("filedisk: {path} is a read-only view: `{}` is ignored", named("%writable", index));
        }
        let window = match boot.value_u64(&named("window", index)) {
            None => WINDOW,
            Some(bytes) if bytes.is_power_of_two() && (SMALLEST_WINDOW as u64..=WINDOW as u64).contains(&bytes) =>
                bytes as usize,
            Some(bytes) => {
                println!("filedisk: {path}: `{}={bytes}` is not a power of two from {} to {} KiB: a window of {} KiB",
                    named("%window", index), SMALLEST_WINDOW >> 10, WINDOW >> 10, WINDOW >> 10);
                WINDOW
            }
        };
        files.files.push(File { config: Config { path, partition }, channel, map: None, writable: writable && !view,
            window, view, copy, size: 0, gone: false, changed: false, unconfirmed_logged: false });
    }
    if files.files.is_empty() {
        return Err(Error::BadHandle);
    }
    if ["disk", "view", "copy"].iter().any(|name| boot.handle(&named(name, MOST)).is_some()) {
        println!("filedisk: serving the first {MOST} files of the line; the rest aren't served");
    }
    let blocks = files.files.iter().filter(|file| !file.copy).count();

    let adopted = left.as_ref().and_then(|left| adopt(left, blocks));
    if let (Some(left), None) = (&left, &adopted) {
        println!("filedisk: the last run's handoff is unusable; starting with new windows");
        left.handles.iter().for_each(|&h| { let _ = sys::close(h); });
    }
    // One block server for each file served as a block device, in the line's order; none for a copy. The last run
    // handed its windows over in the same order, one for each block server, so a copy takes none: each client keeps
    // the window it shares with its own file. `resumed` says which servers took one.
    let mut adopted = adopted.map(Vec::into_iter);
    let mut servers: Vec<Option<Server>> = Vec::new();
    let mut resumed = Vec::new();
    for file in &files.files {
        let window = if file.copy { None } else { adopted.as_mut().and_then(Iterator::next) };
        resumed.push(window.is_some());
        servers.push(match (file.copy, window) {
            (true, _) => None,
            (false, Some((window, state))) => Some(Server::resumed(window, service, &state)),
            (false, None) => Some(Server::new(Window::new(file.window)?, service)),
        });
    }
    // After a crash: ESTALE unasked, for a client waiting on an answer the dead run never sent. The file is the same,
    // so the disk is not called changed: the client sends again what was lost.
    for (server, file) in servers.iter().zip(&files.files) {
        if let Some(server) = server {
            server.announce(file.channel)?;
        }
    }

    let mut lower = match Lower::open(below) {
        Ok(lower) => Some(lower),
        Err(refusal) => {
            for file in &mut files.files {
                file.refuse(Refused::disk(refusal.clone()));
            }
            None
        }
    };
    if let Some(lower) = lower.as_mut() {
        for (index, server) in servers.iter().enumerate() {
            let file = &mut files.files[index];
            if file.config.path.is_empty() {
                file.refuse(Refused::disk(Refusal::BadPath("is missing from filedisk's line")));
                continue;
            }
            let mut notes = Vec::new();
            let found = file.find(lower, &mut notes);
            for note in &notes {
                println!("filedisk: {note}");
            }
            let found = match found {
                Ok(found) => found,
                Err(refused) => {
                    file.refuse(refused);
                    continue;
                }
            };
            if file.copy {
                println!("filedisk: copying {} on request: {}", file.config.path, describe(&found));
                (file.map, file.size) = (Some(found.map), found.size);
                continue;
            }
            // Each client writes only inside its own file: a `diskN` that shares a cluster with a `diskN` before it isn't
            // served. A view is only read, so it may share clusters with anything, and nothing is checked against it.
            let view = file.view;
            let earlier = files.files[..index].iter()
                .find(|other| !view && !other.view && other.map.as_ref().is_some_and(|map| map.overlaps(&found.map)));
            if let Some(earlier) = earlier {
                let path = String::from(earlier.config.path);
                files.files[index].refuse(Refused { partition: Some(found.partition.number), refusal: Refusal::Shared(path),
                    searching: false });
                continue;
            }
            let file = &mut files.files[index];
            let Some(server) = server else { continue };
            println!("filedisk: run {}, generation {:#x}: serving {} {}: {}; {} of {} KiB", service.start(),
                server.generation(), file.config.path, match (file.writable, file.view) {
                    (true, _) => "writable",
                    (false, false) => "read-only",
                    (false, true) => "as a read-only view",
                }, describe(&found),
                if resumed[index] { "the last run's window" } else { "a new window" }, server.window().bytes.len() >> 10);
            if file.writable && lower.generation().is_none() {
                println!("filedisk: the disk's server gave no GENERATION: nothing will be written");
            }
            (file.map, file.size) = (Some(found.map), found.size);
        }
    }
    if boot.value("scratch-check") == Some("47ca5ad1") {
        let result = lower.as_mut().ok_or(EIO).and_then(|l| prove(l, &files.files));
        if let Err(status) = result {
            println!("filedisk: scratch check failed ({status}); refusing all volumes");
            for file in &mut files.files { file.map = None; }
            lower = None;
        }
    }
    files.lower = lower;

    let stop = service.stop_channel();
    let wake = sys::notify_create()?;
    for (index, file) in files.files.iter().enumerate() {
        sys::channel_bind(file.channel, wake, 1 + index as u64)?;
    }
    if let Some(stop) = stop {
        sys::channel_bind(stop, wake, 1 + MOST as u64)?;
    }
    loop {
        if stop.is_some_and(stop_message) {
            break;
        }
        let mut answered = false;
        for (index, server) in servers.iter_mut().enumerate() {
            match server {
                Some(server) => {
                    let channel = files.files[index].channel;
                    answered |= server.answer_next(&mut Serving { files: &mut files, index }, channel)?;
                }
                None => answered |= files.answer_copies(index),
            }
        }
        // A restart of the disk's server is found by whichever file's request met it, and every file is found again.
        for (server, file) in servers.iter_mut().zip(&mut files.files) {
            // A copy is read whole each time: a new disk below changes nothing for its client.
            let Some(server) = server else {
                file.changed = false;
                continue;
            };
            if core::mem::take(&mut file.changed) {
                // The disk below is another: the client's next request gets ESTALE, and after it resets, a new generation.
                server.disk_changed();
                server.new_client();
            }
        }
        if !answered {
            sys::notify_wait(wake, FOREVER)?;
        }
    }
    let _ = sys::close(wake);
    let writing = files.files.iter().any(|file| file.writable && file.map.is_some());
    if let (true, Some(lower)) = (writing, files.lower.as_mut())
        && let Err(status) = lower.flush()
    {
        println!("filedisk: the flush at the stop failed ({status})");
    }
    let mut writer = Writer::default();
    for server in servers.iter().flatten() {
        writer.handle(server.window().memory).u64(u64::from_le_bytes(server.handoff_state()));
    }
    match service.stopped(&writer.bytes, &writer.handles) {
        Ok(()) => println!("filedisk: run {} stopped; its windows go to the next run", service.start()),
        Err(error) => println!("filedisk: run {} stopped without a handoff ({error:?})", service.start()),
    }
    Ok(())
}

fn main(bootstrap: Handle) -> i32 {
    let boot = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let mut service = Service::from(&boot);
    let left = service.handoff();
    match run(&boot, &service, left) {
        Ok(()) => 0,
        Err(error) => {
            println!("filedisk: ended {error:?}");
            1
        }
    }
}
