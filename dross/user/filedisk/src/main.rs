//! filedisk: one file on a Windows partition, served as a block device: an ext4 image that Windows keeps as
//! C:\dross\data.img, which fsd mounts. See README.md.
//!
//! Bootstrap:
//!   `block`        the whole disk: a channel to its block server (atad; ramdiskd in tests), as fsd's `block` is
//!   `disk`         the channel this serves the file on (fsd's `@...=block`)
//!   `%file`        the file's path from the partition's root, `/` or `\`, without case: `%file=/dross/data.img`
//!   `%partition=N` only this partition (1-4 primary, 5 on logical); without it, the one NTFS or FAT32 partition
//!                  that holds the path
//!   `%writable=1`  serve writes; without it every WRITE is refused (EROFS) and nothing is ever written
//!
//! Every run finds the file again (the MBR, the volume, the file) and checks everything the library checks; refused,
//! it says why and what to do from Windows in one line, and answers every request with EIO, so the client fails
//! cleanly instead of waiting. A second file is a second line with its own two channels.
//!
//! As an init `service`, a stopping run flushes the disk and hands its window to the next run, which serves the client
//! at once. A run after a crash starts with a new window and an unasked ESTALE (dross_rt::protocol::block); fsd then
//! sends again what the dead run lost. When the disk's own server restarts (ESTALE from below), this run reconnects,
//! finds the file again, and sends the request again only if the file is where it was.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use dross_rt::protocol::block::{Device, ESTALE, Geometry, Server, WINDOW, Window};
use dross_rt::service::{Handoff, Reader, Service, Writer, stop_message};
use dross_rt::{Error, FOREVER, Handle, bootstrap::Bootstrap, println, sys};
use filedisk::io::{read_through, write_through};
use filedisk::lower::{EIO, EROFS, Lower};
use filedisk::{Config, Filesystem, Found, Map, Refusal, Refused, SECTOR, locate};
dross_rt::main!(main);

/// The file being served, or the reason it isn't.
struct File<'a> {
    config: Config<'a>,
    lower: Option<Lower>,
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
    /// The disk's server restarted: reconnect and find the file again. True if it is where it was.
    fn recover(&mut self) -> bool {
        let (Some(lower), Some(map)) = (self.lower.as_mut(), self.map.as_ref()) else { return false };
        let (before, after) = match lower.reconnect() {
            Ok(generations) => generations,
            Err(status) => {
                self.refuse(Refused::disk(Refusal::NoDisk(status)));
                return false;
            }
        };
        let mut notes = Vec::new();
        match locate(lower, &self.config, &mut notes) {
            Ok(found) if found.map == *map => {
                let changed = before.map(|g| g as u32) != after.map(|g| g as u32);
                println!("filedisk: {}: the disk's server restarted; the file is where it was ({}): sending again",
                    self.config.path, if changed { "a new disk generation: the client is told" } else { "the same disk" });
                self.changed |= changed;
                true
            }
            Ok(_) => {
                self.refuse(Refused::disk(Refusal::Moved));
                false
            }
            Err(refused) => {
                self.refuse(refused);
                false
            }
        }
    }
    /// A request through the map, sent again once if the disk's server restarted under it.
    fn through(&mut self, mut op: impl FnMut(&Map, &mut Lower) -> Result<(), i64>) -> i64 {
        for attempt in 0..2 {
            let (Some(lower), Some(map)) = (self.lower.as_mut(), self.map.as_ref()) else { return EIO };
            match op(map, lower) {
                Ok(()) => return 0,
                Err(status) if (status == ESTALE || lower.stale()) && attempt == 0 => {
                    if !self.recover() {
                        return EIO;
                    }
                }
                Err(EROFS) if lower.generation().is_none() => {
                    if !core::mem::replace(&mut self.unconfirmed_logged, true) {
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

impl Device for File<'_> {
    fn geometry(&mut self) -> Result<Geometry, i64> {
        match &self.map {
            Some(map) => Ok(Geometry { block_size: SECTOR as u32, blocks: map.size() / SECTOR as u64 }),
            None => Err(EIO),
        }
    }
    fn read(&mut self, lba: u64, window: &mut [u8]) -> i64 {
        let status = self.through(|map, lower| read_through(map, lower, lba, window));
        if self.changed { ESTALE } else { status }
    }
    fn write(&mut self, lba: u64, window: &[u8]) -> i64 {
        if !self.writable {
            return EROFS;
        }
        let status = self.through(|map, lower| write_through(map, lower, lba, window));
        if self.changed { ESTALE } else { status }
    }
    fn flush(&mut self) -> i64 {
        if !self.writable {
            return 0;
        }
        let status = self.through(|_, lower| lower.flush());
        if self.changed { ESTALE } else { status }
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

/// The window and handshake state the last run handed over.
fn adopt(handoff: &Handoff) -> Option<(Window, [u8; 8])> {
    let mut reader = Reader::new(handoff);
    let window = reader.handle()?;
    let state = reader.u64()?.to_le_bytes();
    if !reader.done() {
        return None;
    }
    Some((Window::adopt(window).ok()?, state))
}

fn run(boot: &Bootstrap, service: &Service, left: Option<Handoff>) -> Result<(), Error> {
    let below = boot.handle("block").ok_or(Error::BadHandle)?;
    let channel = boot.handle("disk").ok_or(Error::BadHandle)?;
    let path = boot.value("file").unwrap_or("");
    let partition = boot.value_u64("partition").map(|n| n.min(u32::MAX as u64) as u32);
    let writable = boot.value("writable") == Some("1");
    let mut file = File { config: Config { path, partition }, lower: None, map: None, writable, changed: false,
        unconfirmed_logged: false };

    let adopted = left.as_ref().and_then(adopt);
    if let (Some(left), None) = (&left, &adopted) {
        println!("filedisk: the last run's handoff is unusable; starting with a new window");
        left.handles.iter().for_each(|&h| { let _ = sys::close(h); });
    }
    let handed_over = adopted.is_some();
    let mut server = match adopted {
        Some((window, state)) => Server::resumed(window, service, &state),
        None => Server::new(Window::new(WINDOW)?, service),
    };
    // After a crash: ESTALE unasked, for a client waiting on an answer the dead run never sent. The file is the same,
    // so the disk is not called changed: the client sends again what was lost.
    server.announce(channel)?;

    if path.is_empty() {
        file.refuse(Refused::disk(Refusal::BadPath("is missing from filedisk's line")));
    } else {
        match Lower::open(below) {
            Err(refusal) => file.refuse(Refused::disk(refusal)),
            Ok(mut lower) => {
                let mut notes = Vec::new();
                let found = locate(&mut lower, &file.config, &mut notes);
                for note in &notes {
                    println!("filedisk: {note}");
                }
                match found {
                    Ok(found) => {
                        println!("filedisk: run {}, generation {:#x}: serving {} {}: {}; {}", service.start(),
                            server.generation(), path, if writable { "writable" } else { "read-only" }, describe(&found),
                            if handed_over { "the last run's window" } else { "a new window" });
                        if writable && lower.generation().is_none() {
                            println!("filedisk: the disk's server gave no GENERATION: nothing will be written");
                        }
                        file.map = Some(found.map);
                    }
                    Err(refused) => file.refuse(refused),
                }
                file.lower = Some(lower);
            }
        }
    }

    let stop = service.stop_channel();
    let wake = sys::notify_create()?;
    sys::channel_bind(channel, wake, 1)?;
    if let Some(stop) = stop {
        sys::channel_bind(stop, wake, 2)?;
    }
    loop {
        if stop.is_some_and(stop_message) {
            break;
        }
        if !server.answer_next(&mut file, channel)? {
            sys::notify_wait(wake, FOREVER)?;
        }
        if core::mem::take(&mut file.changed) {
            // The disk below is another: the client's next request gets ESTALE, and after it resets, a new generation.
            server.disk_changed();
            server.new_client();
        }
    }
    let _ = sys::close(wake);
    if let (true, Some(_), Some(lower)) = (writable, &file.map, file.lower.as_mut())
        && let Err(status) = lower.flush()
    {
        println!("filedisk: the flush at the stop failed ({status})");
    }
    let mut writer = Writer::default();
    writer.handle(server.window().memory).u64(u64::from_le_bytes(server.handoff_state()));
    match service.stopped(&writer.bytes, &writer.handles) {
        Ok(()) => println!("filedisk: run {} stopped; its window goes to the next run", service.start()),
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
