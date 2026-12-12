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
//!   `disk2`, `%file2`, `%partition2`, `%writable2`, and so on to 4: another file of the same disk, on a channel of
//!                  its own. The disk's server has one client, so every file of one disk is served by one run; no two
//!                  of them may share a cluster (a later one that does isn't served).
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
use filedisk::{Config, Filesystem, Found, Map, Refusal, Refused, SECTOR, locate};
// Its main thread reached at most 6.7 KiB of stack on the VAIO, serving D:'s two files: 64 KiB on 32-bit, where the
// 1 MiB every process had adds up (dross_rt::main!).
dross_rt::main!(main, stack = 64 << 10);

/// The most files one run serves: `disk` and `%file`, then `disk2` and `%file2`, up to 4.
const MOST: usize = 4;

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
    /// The disk's server came back with another disk (GENERATION's low half changed) though the file is where it was:
    /// the client must be told its disk changed.
    changed: bool,
    unconfirmed_logged: bool,
}

impl File<'_> {
    fn refuse(&mut self, refused: Refused) {
        println!("filedisk: not serving {}: {refused}", self.config.path);
        self.map = None;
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
            match locate(lower, &file.config, &mut notes) {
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
        found.map.size(), found.fragments, found.map.extents().len())
}

/// The windows and handshake states the last run handed over, one for each of `files` files: none unless it served as
/// many.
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

fn run(boot: &Bootstrap, service: &Service, left: Option<Handoff>) -> Result<(), Error> {
    let below = boot.handle("block").ok_or(Error::BadHandle)?;
    let mut files = Files { lower: None, files: Vec::new() };
    for index in 0..MOST {
        let Some(channel) = boot.handle(&named("disk", index)) else { break };
        let path = boot.value(&named("file", index)).unwrap_or("");
        let partition = boot.value_u64(&named("partition", index)).map(|n| n.min(u32::MAX as u64) as u32);
        let writable = boot.value(&named("writable", index)) == Some("1");
        files.files.push(File { config: Config { path, partition }, channel, map: None, writable, changed: false,
            unconfirmed_logged: false });
    }
    if files.files.is_empty() {
        return Err(Error::BadHandle);
    }
    if boot.handle(&named("disk", MOST)).is_some() {
        println!("filedisk: serving the first {MOST} files of the line; the rest aren't served");
    }

    let adopted = left.as_ref().and_then(|left| adopt(left, files.files.len()));
    if let (Some(left), None) = (&left, &adopted) {
        println!("filedisk: the last run's handoff is unusable; starting with new windows");
        left.handles.iter().for_each(|&h| { let _ = sys::close(h); });
    }
    let handed_over = adopted.is_some();
    let mut servers = Vec::new();
    match adopted {
        Some(adopted) => {
            for (window, state) in adopted {
                servers.push(Server::resumed(window, service, &state));
            }
        }
        None => {
            for _ in &files.files {
                servers.push(Server::new(Window::new(WINDOW)?, service));
            }
        }
    }
    // After a crash: ESTALE unasked, for a client waiting on an answer the dead run never sent. The file is the same,
    // so the disk is not called changed: the client sends again what was lost.
    for (server, file) in servers.iter().zip(&files.files) {
        server.announce(file.channel)?;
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
            let found = locate(lower, &file.config, &mut notes);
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
            // Each client writes only inside its own file: one that shares a cluster with a file before it isn't served.
            let earlier = files.files[..index].iter().find(|other| other.map.as_ref().is_some_and(|map| map.overlaps(&found.map)));
            if let Some(earlier) = earlier {
                let path = String::from(earlier.config.path);
                files.files[index].refuse(Refused { partition: Some(found.partition.number), refusal: Refusal::Shared(path),
                    searching: false });
                continue;
            }
            let file = &mut files.files[index];
            println!("filedisk: run {}, generation {:#x}: serving {} {}: {}; {}", service.start(), server.generation(),
                file.config.path, if file.writable { "writable" } else { "read-only" }, describe(&found),
                if handed_over { "the last run's window" } else { "a new window" });
            if file.writable && lower.generation().is_none() {
                println!("filedisk: the disk's server gave no GENERATION: nothing will be written");
            }
            file.map = Some(found.map);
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
            let channel = files.files[index].channel;
            answered |= server.answer_next(&mut Serving { files: &mut files, index }, channel)?;
        }
        // A restart of the disk's server is found by whichever file's request met it, and every file is found again.
        for (server, file) in servers.iter_mut().zip(&mut files.files) {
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
    for server in &servers {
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
