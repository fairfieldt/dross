//! boot-update's `apply` mode: settle a trial, then install an image ship.py --boot staged. Here rather than in the
//! program so the host tests run the whole path against a FAT image in memory (update_tests.rs).
//!
//! Settling needs only the boot partition. The staging files (on hallow, the internal dross-data partition's fsd)
//! are needed only for a staged image and the result line, so a machine whose staging disk is missing still
//! confirms or puts back a trial.
use crate::{Outcome, Status, confirm, install, other_once, revert, status};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use fatfs::{FileSystem, ReadWriteSeek};

pub const PENDING: &str = ".dross-boot/update/pending";
pub const STAGED: &str = ".dross-boot/update/boot.bin";
pub const RESULT: &str = ".dross-boot/update/result";
/// A request for one start of the machine's other system (other_once): any content.
pub const OTHER_REQUEST: &str = ".dross-boot/update/other-once";
/// The slots as each start (and each install) leaves them (`report`): what a controller checks before restarting the
/// machine into them (tools/platform.py), since only boot-update reads the boot partition.
pub const SLOTS: &str = ".dross-boot/slots";

/// Where ship.py --boot stages an image and reads the result.
pub trait Staging {
    /// The whole of a small file, or None if it isn't there.
    fn read_small(&mut self, path: &str, limit: usize) -> Outcome<Option<Vec<u8>>>;
    fn size(&mut self, path: &str) -> Outcome<u64>;
    /// Bytes from `at` into `buf`; how many (0 at the end).
    fn read_at(&mut self, path: &str, at: u64, buf: &mut [u8]) -> Outcome<usize>;
    fn write(&mut self, path: &str, text: &str) -> Outcome<()>;
    fn remove(&mut self, path: &str);
    fn sync(&mut self);
}

/// A serviced VAIO apply must never fall through to an older kit's timed
/// confirmation when init failed to duplicate a grant for a restarted run.
pub fn apply_routes<'a>(vaio_service: bool, names: impl Iterator<Item = &'a str> + Clone) -> bool {
    !vaio_service || ["block", "files", "booted", "watchdog", "restart", "boot-image"].iter()
        .all(|required| names.clone().filter(|name| name == required).count() == 1)
}

/// One exact handle-free word from init, followed by sender closure. Neither
/// an empty successful read, a prefix, nor a queued duplicate confirms a boot
/// trial.
pub fn booted_ok(buf: &[u8], read: Option<(usize, usize)>, peer_closed: bool) -> bool {
    peer_closed && read == Some((2, 0)) && buf.get(..2) == Some(b"ok")
}

/// How the program learns this start booted OK.
pub trait Start {
    /// The slot stage 1 loaded (`trial`, `boot` or `previous`), if it said.
    fn slot(&self) -> Option<&str>;
    /// Waits for init's booted-OK word (or, without that channel, a fixed time). False if it never came.
    fn booted(&mut self) -> bool;
    /// Tells apple-watchdog the trial is confirmed, so it stops stage 1's recovery timer.
    fn confirmed(&mut self);
    fn log(&mut self, line: &str);
    /// Where on the volume the image boot-image serves pages from starts, in bytes (dross_rt::protocol::boot_image
    /// INFO), if it serves one: that file's clusters must stay as they are until the next start.
    fn serving(&mut self) -> Option<u64> {
        None
    }
}

/// Why an install is refused while boot-image serves pages from previous.bin (`running_image_kept`).
pub const SECOND_INSTALL: &str = "not installed: this start already installed an image, and another install would \
remove the running one from the slots. Run the installed trial first: cargo xtask run vaio";

/// An install removes previous.bin: refused when that is the file boot-image reads the running image's pages from,
/// which it is once this start has installed an image (its boot.bin became previous.bin).
pub fn running_image_kept<IO: ReadWriteSeek>(fs: &FileSystem<IO>, start: &mut dyn Start) -> Outcome<()> {
    match start.serving() {
        Some(at) if at != 0 && crate::place(fs, crate::PREVIOUS) == Some(at) => Err(String::from(SECOND_INSTALL)),
        _ => Ok(()),
    }
}

/// RESULT's line for a trial start init never reported booted OK: the program may then restart the machine, so that
/// stage 1, finding the trial tried, loads the previous image (the watchdog does it otherwise).
pub const NOT_CONFIRMED: &str =
    "trial not confirmed: init never reported booted OK; the next start goes back to the previous image\n";

/// Whether settle's line says this start was a trial that never booted OK.
pub fn not_confirmed(settled: Option<&str>) -> bool {
    settled == Some(NOT_CONFIRMED)
}

/// Confirms or puts back a trial, by what stage 1 loaded. Returns the line for RESULT, if anything happened.
pub fn settle<IO: ReadWriteSeek>(fs: &FileSystem<IO>, start: &mut dyn Start) -> Outcome<Option<String>> {
    if !status(fs).trial {
        return Ok(None);
    }
    match start.slot() {
        Some("trial") => {
            start.log("boot-update: a trial start; confirming when init reports booted OK");
            if !start.booted() {
                start.log("boot-update: no booted OK from init; leaving the trial for the watchdog");
                return Ok(Some(String::from(NOT_CONFIRMED)));
            }
            let after = confirm(fs)?;
            start.confirmed();
            start.log("boot-update: trial confirmed");
            Ok(Some(format!("confirmed: the trial image booted OK and is now the current one (sha256 {})\n",
                after.boot_sha256.as_deref().unwrap_or("unrecorded"))))
        }
        Some("previous") => {
            let after = revert(fs)?;
            start.log("boot-update: the trial failed; previous image restored as current");
            Ok(Some(format!(
                "trial failed: stage 1 went back to the previous image, which is current again; the failed image is \
                 dross/failed.bin. {after:?}\n"
            )))
        }
        other => {
            start.log(&format!("boot-update: trial marker set, slot {other:?}: leaving it"));
            Ok(None)
        }
    }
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

/// Copies `path` from the staging files into the slots, checked against `sha256`.
pub fn install_from<IO: ReadWriteSeek>(
    fs: &FileSystem<IO>,
    staging: &mut dyn Staging,
    path: &str,
    sha256: [u8; 32],
    trial: bool,
) -> Outcome<Status> {
    let size = staging.size(path)?;
    let mut at = 0u64;
    let mut source = |buf: &mut [u8]| -> Outcome<usize> {
        let mut filled = 0;
        while filled < buf.len() {
            let n = staging.read_at(path, at, &mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
            at += n as u64;
        }
        Ok(filled)
    };
    install(fs, size, sha256, &mut source, trial)
}

/// The whole apply mode: settle, then install a pending image, if the staging files are there.
pub fn apply<IO: ReadWriteSeek>(
    fs: &FileSystem<IO>,
    start: &mut dyn Start,
    staging: Outcome<&mut dyn Staging>,
) -> Outcome<Status> {
    let settled = settle(fs, start)?;
    apply_settled(fs, start, settled, staging)
}

/// SLOTS' text: one `name value...` line each for the slot this start loaded (`none` if stage 1 didn't say), boot.bin
/// and previous.bin (bytes and SHA-256, or `none`), the trial marker's id (or `none`) and the rollback marker. The
/// next start loads boot.bin unless rollback says `yes` (stage 1 then loads previous.bin), and with a trial id it is
/// that trial's one start.
pub fn report(status: &Status, slot: Option<&str>) -> String {
    let image = |bytes: Option<u64>, sha256: &Option<String>| match bytes {
        Some(bytes) => format!("{bytes} {}", sha256.as_deref().unwrap_or("unrecorded")),
        None => String::from("none"),
    };
    format!(
        "slot {}\nboot {}\nprevious {}\ntrial {}\nrollback {}\n",
        slot.unwrap_or("none"),
        image(status.boot, &status.boot_sha256),
        image(status.previous, &status.previous_sha256),
        if status.trial { status.trial_id.as_deref().unwrap_or("unnamed") } else { "none" },
        if status.rollback { "yes" } else { "no" },
    )
}

/// The rest of apply once `settle` has run: the program settles first, then waits for the staging files. Writes
/// SLOTS at the end, whatever happened.
pub fn apply_settled<IO: ReadWriteSeek>(
    fs: &FileSystem<IO>,
    start: &mut dyn Start,
    settled: Option<String>,
    staging: Outcome<&mut dyn Staging>,
) -> Outcome<Status> {
    let staging = match staging {
        Ok(staging) => staging,
        Err(error) => {
            start.log(&format!("boot-update: no staging files ({error}); nothing can be pending"));
            return Ok(status(fs));
        }
    };
    let outcome = settled_then_pending(fs, start, settled, staging);
    let text = report(&status(fs), start.slot());
    if staging.write(SLOTS, &text).is_err() {
        start.log("boot-update: could not write the slots' report");
    }
    staging.sync();
    outcome
}

fn settled_then_pending<IO: ReadWriteSeek>(
    fs: &FileSystem<IO>,
    start: &mut dyn Start,
    settled: Option<String>,
    staging: &mut dyn Staging,
) -> Outcome<Status> {
    if let Some(text) = settled {
        let _ = staging.write(RESULT, &text);
        staging.sync();
    }
    if staging.read_small(OTHER_REQUEST, 64)?.is_some() {
        // Taken first, as a pending image is: a failure isn't retried at every start.
        staging.remove(OTHER_REQUEST);
        let text = match other_once(fs) {
            Ok(number) => format!("other once: the next start is the other system's (request {number})\n"),
            Err(error) => format!("failed other once: {error}\n"),
        };
        start.log(&format!("boot-update: {}", text.trim()));
        let _ = staging.write(RESULT, &text);
        staging.sync();
    }
    let pending = match staging.read_small(PENDING, 256)? {
        Some(bytes) => String::from_utf8(bytes).map_err(|_| String::from("pending is not text"))?,
        None => {
            start.log("boot-update: nothing pending");
            return Ok(status(fs));
        }
    };
    let mut words = pending.split_whitespace();
    let sha256 = words.next().and_then(sha256_of).ok_or("pending: no SHA-256")?;
    let trial = words.next() == Some("trial");
    // Take the request first, so a failure isn't retried at every start.
    staging.remove(PENDING);
    let outcome = running_image_kept(fs, start).and_then(|()| install_from(fs, staging, STAGED, sha256, trial));
    let text = match &outcome {
        Ok(status) => format!("installed {}: {status:?}\n", pending.trim()),
        Err(error) => format!("failed {}: {error}\n", pending.trim()),
    };
    let _ = staging.write(RESULT, &text);
    staging.remove(STAGED);
    staging.sync();
    outcome
}
