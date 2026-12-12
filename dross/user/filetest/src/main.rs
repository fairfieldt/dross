//! Checks fsd's directory and file capabilities from a native program with nothing else: what a directory reaches, what
//! it can't, and that files keep what is written. `%phase=write` makes changes; `%phase=verify`, on the next boot, checks
//! they lasted. linux/rwfs/native-files-test.py sets up the disk: /docs is what this program is given, as `files` or
//! through a broker's `files-view`. Where no disk outlasts a boot (i586/test-native.py), the two phases run in one
//! boot with a restart of fsd between them, each through a view of its own.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    println,
    protocol::filesystem::{Directory, FileError, open_flags::{CREATE, EXCLUSIVE, READ, TRUNCATE, WRITE}},
    sys,
};

const LARGE: usize = 3 << 20;

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(60))
}

/// Bytes that show if any part of them moved.
fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|at| (at ^ (at >> 8) ^ (at >> 16)) as u8).collect()
}

struct Checks {
    failed: u32,
}
impl Checks {
    fn check(&mut self, name: &str, ok: bool, detail: impl core::fmt::Debug) {
        if ok {
            println!("ok   {name}");
        } else {
            self.failed += 1;
            println!("FAIL {name}: {detail:?}");
        }
    }
    fn refused(&mut self, name: &str, result: Result<impl core::fmt::Debug, FileError>, expected: FileError) {
        match result {
            Err(error) => self.check(name, error == expected, error),
            Ok(value) => self.check(name, false, format!("allowed: {value:?}")),
        }
    }
}

fn read_all(directory: &mut Directory, path: &str) -> Result<Vec<u8>, FileError> {
    directory.open(path, READ, soon())?.read_to_end(16 << 20, soon())
}

fn write_all(directory: &mut Directory, path: &str, bytes: &[u8]) -> Result<(), FileError> {
    let mut file = directory.open(path, WRITE | CREATE | TRUNCATE, soon())?;
    file.write_all(0, bytes, soon())?;
    file.sync(soon())
}

fn names(directory: &mut Directory) -> Result<Vec<String>, FileError> {
    let mut all = Vec::new();
    let mut cursor = 0;
    loop {
        let (entries, next) = directory.list(cursor, soon())?;
        all.extend(entries.into_iter().map(|entry| entry.name));
        if next == 0 {
            return Ok(all);
        }
        cursor = next;
    }
}

fn confinement(t: &mut Checks, docs: &mut Directory) {
    use FileError::{Denied, Invalid};
    // /docs/link -> /secret.txt, /docs/inside -> hello.txt, /docs/up -> /, /docs/sub/back -> ..
    let got = read_all(docs, "hello.txt");
    t.check("reads what it was given", got.as_deref() == Ok(b"hello\n".as_slice()), got);
    for path in ["../secret.txt", "sub/../../secret.txt", "..", "./hello.txt", "sub//hello", "/secret.txt", "/docs/hello.txt", "hello.txt/", ""] {
        t.refused(&format!("refuses {path:?}"), docs.open(path, READ, soon()).map(|_| ()), Invalid);
    }
    t.refused("refuses a link leading out", docs.open("link", READ, soon()).map(|_| ()), Denied);
    t.refused("refuses a link even staying in", docs.open("inside", READ, soon()).map(|_| ()), Denied);
    t.refused("refuses a path through a directory link", docs.open("up/secret.txt", READ, soon()).map(|_| ()), Denied);
    t.refused("refuses a relative link upward", docs.open("sub/back/secret.txt", READ, soon()).map(|_| ()), Denied);
    t.refused("refuses a directory through a link", docs.open_directory("up", true, soon()).map(|_| ()), Denied);
    t.refused("refuses info through a link", docs.info("up/secret.txt", soon()), Denied);
    t.refused("refuses writing through a link", docs.open("link", WRITE, soon()).map(|_| ()), Denied);
    t.refused("refuses creating through a link", docs.open("up/made", WRITE | CREATE, soon()).map(|_| ()), Denied);
    t.refused("refuses a directory through a link", docs.create_directory("up/made", soon()), Denied);
    t.refused("refuses removing through a link", docs.remove("up/secret.txt", soon()), Denied);
    t.refused("refuses renaming out", docs.rename("hello.txt", "../stolen", soon()), Invalid);
    t.refused("refuses renaming in", docs.rename("../secret.txt", "got", soon()), Invalid);
    t.refused("refuses renaming through a link", docs.rename("up/secret.txt", "got", soon()), Denied);
    t.refused("refuses replacing a link", docs.rename("hello.txt", "link", soon()), Denied);
    t.refused("refuses removing itself", docs.remove("", soon()), Invalid);
}

fn narrowing(t: &mut Checks, docs: &mut Directory) {
    // A narrower capability is narrower still.
    let mut below = docs.open_directory("sub", true, soon()).expect("sub");
    let got = read_all(&mut below, "note.txt");
    t.check("a directory below reads its own", got.as_deref() == Ok(b"note\n".as_slice()), got);
    t.refused("a directory below can't reach up", below.open("../hello.txt", READ, soon()).map(|_| ()), FileError::Invalid);
    t.refused("a directory below doesn't see above", below.open("hello.txt", READ, soon()).map(|_| ()), FileError::NotFound);
    let mut read_only = docs.open_directory("sub", false, soon()).expect("read-only sub");
    let got = read_all(&mut read_only, "note.txt");
    t.check("read-only reads", got.as_deref() == Ok(b"note\n".as_slice()), got);
    use FileError::Denied;
    t.refused("read-only refuses opening to write", read_only.open("note.txt", WRITE, soon()).map(|_| ()), Denied);
    t.refused("read-only refuses creating", read_only.open("new", WRITE | CREATE, soon()).map(|_| ()), Denied);
    t.refused("read-only refuses a directory", read_only.create_directory("new", soon()), Denied);
    t.refused("read-only refuses removing", read_only.remove("note.txt", soon()), Denied);
    t.refused("read-only refuses renaming", read_only.rename("note.txt", "n", soon()), Denied);
    let mut wider = read_only.open_directory("", true, soon()).expect("the same directory");
    t.refused("writing can't be asked back", wider.open("new", WRITE | CREATE, soon()).map(|_| ()), Denied);
    let mut file = docs.open("hello.txt", READ, soon()).expect("hello");
    t.refused("a file opened to read refuses writing", file.write(0, b"x", soon()), Denied);
    t.refused("a file opened to read refuses truncating", file.truncate(0, soon()), Denied);
    t.refused("a file opened to read refuses permissions", file.set_permissions(0o600, soon()), Denied);
}

fn writing(t: &mut Checks, docs: &mut Directory) {
    let large = pattern(LARGE);
    let wrote = write_all(docs, "large.bin", &large);
    t.check("writes a large file", wrote.is_ok(), wrote);
    let got = read_all(docs, "large.bin");
    t.check("reads it back the same", got.as_deref() == Ok(large.as_slice()), got.map(|bytes| bytes.len()));
    let info = docs.info("large.bin", soon());
    t.check("knows its size", info.is_ok_and(|info| info.size == LARGE as u64 && !info.is_directory()), info);
    t.refused("won't create over a file", docs.open("large.bin", WRITE | CREATE | EXCLUSIVE, soon()).map(|_| ()), FileError::Exists);
    t.refused("won't open a missing file", docs.open("missing", READ, soon()).map(|_| ()), FileError::NotFound);
    t.refused("won't create under a missing directory", docs.open("no/file", WRITE | CREATE, soon()).map(|_| ()), FileError::NotFound);
    t.refused("won't treat a file as a directory", docs.open("hello.txt/x", READ, soon()).map(|_| ()), FileError::NotDirectory);
    t.refused("won't open a directory as a file", docs.open("sub", READ, soon()).map(|_| ()), FileError::IsDirectory);
    let made = docs.create_directory("made", soon());
    t.check("makes a directory", made.is_ok(), made);
    t.refused("won't make it twice", docs.create_directory("made", soon()), FileError::Exists);
    let wrote = write_all(docs, "made/first.txt", b"first version\n");
    t.check("writes inside it", wrote.is_ok(), wrote);
    t.refused("won't remove a full directory", docs.remove("made", soon()), FileError::NotEmpty);
    let moved = docs.rename("made/first.txt", "made/second.txt", soon());
    t.check("renames", moved.is_ok(), moved);
    let got = read_all(docs, "made/second.txt");
    t.check("finds it renamed", got.as_deref() == Ok(b"first version\n".as_slice()), got);
    let wrote = write_all(docs, "swap.txt", b"replacement\n");
    let replaced = wrote.and_then(|_| docs.rename("swap.txt", "made/second.txt", soon()));
    t.check("replaces by renaming", replaced.is_ok(), replaced);
    let got = read_all(docs, "made/second.txt");
    t.check("finds what replaced it", got.as_deref() == Ok(b"replacement\n".as_slice()), got);
    let mut file = docs.open("made/second.txt", READ | WRITE, soon()).expect("second");
    let cut = file.truncate(4, soon());
    let got = file.read_to_end(100, soon());
    t.check("truncates", cut.is_ok() && got.as_deref() == Ok(b"repl".as_slice()), got);
    // A script keeps being one when an editor replaces it with a new file.
    let made = (|| {
        let mut new = docs.open("made/script.new", WRITE | CREATE, soon())?;
        new.write_all(0, b"#!/bin/sh\n", soon())?;
        new.set_permissions(0o755, soon())?;
        drop(new);
        docs.rename("made/script.new", "made/script", soon())?;
        docs.info("made/script", soon())
    })();
    t.check("sets permissions", made.is_ok_and(|info| info.mode == 0o100755), made);
    let mut script = docs.open("made/script", WRITE, soon()).expect("the script is there");
    t.refused("refuses what isn't a permission", script.set_permissions(0o4755, soon()), FileError::Invalid);
    drop(script);
    drop(file);
    // Many open and close, more than the service holds open at once if it leaked them.
    let mut opened = true;
    for _ in 0..2000 {
        opened &= docs.open("hello.txt", READ, soon()).is_ok();
    }
    t.check("closing a file releases it", opened, "");
    let wrote = write_all(docs, "gone.txt", b"gone");
    let removed = wrote.and_then(|_| docs.remove("gone.txt", soon()));
    t.check("removes", removed.is_ok() && docs.info("gone.txt", soon()) == Err(FileError::NotFound), removed);
    // Removing what it has listed, across more than one reply.
    let made = docs.create_directory("many", soon());
    let long = "x".repeat(200);
    let wrote = made.and_then(|_| (0..600).try_for_each(|i| write_all(docs, &format!("many/{i}-{long}"), b"")));
    let scanned = wrote.and_then(|_| {
        let mut many = docs.open_directory("many", true, soon())?;
        let (mut seen, mut replies, mut cursor) = (0, 0, 0);
        loop {
            let (entries, next) = many.list(cursor, soon())?;
            replies += 1;
            for entry in entries {
                many.remove(&entry.name, soon())?;
                seen += 1;
            }
            if next == 0 {
                return Ok((seen, replies));
            }
            cursor = next;
        }
    });
    let emptied = scanned.as_ref().is_ok_and(|&(seen, replies)| seen == 600 && replies > 1);
    t.check("lists while removing", emptied && docs.remove("many", soon()).is_ok(), scanned);
    let listed = names(docs).unwrap_or_default();
    let has = |name: &str| listed.iter().any(|n| n == name);
    t.check("lists", has("hello.txt") && has("sub") && has("made") && !has("gone.txt") && !has("."), listed.clone());
    let synced = docs.sync(soon());
    t.check("syncs", synced.is_ok(), synced);
}

fn verify(t: &mut Checks, docs: &mut Directory) {
    let got = read_all(docs, "large.bin");
    t.check("the large file lasted", got.as_deref() == Ok(pattern(LARGE).as_slice()), got.map(|bytes| bytes.len()));
    let got = read_all(docs, "made/second.txt");
    t.check("the truncated file lasted", got.as_deref() == Ok(b"repl".as_slice()), got);
    let info = docs.info("made/script", soon());
    t.check("the permissions lasted", info.is_ok_and(|info| info.mode == 0o100755), info);
    t.check("the removed file stayed removed", docs.info("gone.txt", soon()) == Err(FileError::NotFound), "");
}

/// Waits for a Linux program's file: linux/rwfs/native-writes-test.py.
fn wait_for(docs: &mut Directory, name: &str) -> bool {
    let timer = sys::notify_create().expect("timer");
    for _ in 0..3000 {
        if docs.info(name, soon()).is_ok() {
            return true;
        }
        let _ = sys::notify_wait(timer, sys::after_ms(10));
    }
    false
}

/// The native half of linux/rwfs/nativewrites.c: writes to files it has open and changes names, on its signals.
fn writer(t: &mut Checks, docs: &mut Directory) {
    t.check("the other program is ready", wait_for(docs, "go"), ());
    for name in ["along", "about"] {
        let mut file = docs.open(name, READ | WRITE, soon()).expect("open");
        t.check("overwrites", file.write_all(100, b"bbbbbbbb", soon()).is_ok(), ());
        t.check("appends", file.write_all(64 * 4096, b"bbbbb", soon()).is_ok(), ());
    }
    let wrote = write_all(docs, "new", b"new");
    t.check("makes a file", wrote.is_ok(), wrote);
    let wrote = write_all(docs, "removed-by-writer", b"x");
    t.check("makes another", wrote.is_ok(), wrote);
    let removed = docs.remove("removed-by-writer", soon());
    t.check("removes it", removed.is_ok(), removed);
    let removed = docs.remove("old-name", soon());
    t.check("removes what it didn't make", removed.is_ok(), removed);
    let moved = docs.rename("to-move", "moved", soon());
    t.check("moves another", moved.is_ok(), moved);
    let wrote = write_all(docs, "done", b"");
    t.check("says so", wrote.is_ok(), wrote);
    t.check("the other program looked", wait_for(docs, "go2"), ());
    let mut file = docs.open("along", READ | WRITE, soon()).expect("open");
    let cut = file.truncate(4096, soon());
    t.check("shrinks", cut.is_ok(), cut);
    let wrote = write_all(docs, "done2", b"");
    t.check("says so again", wrote.is_ok(), wrote);
}

dross_rt::main!(main);
/// Reads and writes for linux/usb-hotplug-test.py, which pulls the disk and puts it back, reporting each change of
/// outcome. A read is of a new place each time in a file larger than fsd's cache, so it reaches the disk.
fn hotplug(docs: &mut Directory) -> i32 {
    const STEP: u64 = 256 << 10;
    const LENGTH: u64 = 4096;
    let mut big = docs.open("big.bin", READ, soon()).expect("big.bin");
    let size = big.info(soon()).expect("big.bin size").size;
    let pause = sys::notify_create().unwrap();
    let mut offset = 0;
    let mut round = 0u32;
    let mut last = None;
    let mut reopen = false;
    loop {
        // Open files don't survive the disk leaving; paths do.
        if reopen {
            match docs.open("big.bin", READ, soon()) {
                Ok(file) => {big = file;reopen = false;}
                Err(error) => println!("hotplug: open {error:?}"),
            }
        }
        let start = sys::clock();
        let read = big.read(offset, LENGTH as usize, soon()).map(|bytes| {
            bytes.iter().enumerate().all(|(i, b)| {
                let at = offset as usize + i;
                *b == (at ^ (at >> 8) ^ (at >> 16)) as u8
            })
        });
        let read_ms = (sys::clock() - start) / 1_000_000;
        reopen = read.is_err();
        offset = (offset + STEP) % (size - LENGTH);
        let start = sys::clock();
        let wrote = write_all(docs, &format!("hotplug-{}", round % 4), &[round as u8; 4096]);
        let write_ms = (sys::clock() - start) / 1_000_000;
        round = round.wrapping_add(1);
        if last != Some((read, wrote)) {
            println!("hotplug: round {round} read {read:?} in {read_ms} ms, write {wrote:?} in {write_ms} ms");
            last = Some((read, wrote));
        }
        let _ = sys::notify_wait(pause, sys::after_ms(50));
    }
}

fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("bootstrap");
    let _ = sys::close(bootstrap);
    let mut docs = Directory::from_bootstrap(&b, "files").expect("files capability");
    if b.value("phase") == Some("hotplug") {
        return hotplug(&mut docs);
    }
    let mut t = Checks { failed: 0 };
    if b.value("phase") == Some("writer") {
        writer(&mut t, &mut docs);
        println!("filetest: {} failed", t.failed);
        return i32::from(t.failed != 0);
    }
    confinement(&mut t, &mut docs);
    narrowing(&mut t, &mut docs);
    match b.value("phase") {
        Some("verify") => verify(&mut t, &mut docs),
        _ => writing(&mut t, &mut docs),
    }
    println!("filetest: {} failed", t.failed);
    i32::from(t.failed != 0)
}
