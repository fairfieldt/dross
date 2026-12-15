//! boot-update's apply mode end to end, against a FAT partition in memory and a staging folder in a map: what
//! ship.py --boot stages, what boot-update installs, and how the next starts settle a trial.
use super::tests::{contents, formatted, image, sha};
use super::update::{OTHER_REQUEST, PENDING, RESULT, SLOTS, STAGED, Staging, Start, apply};
use super::*;
use std::collections::BTreeMap;
use std::string::String as StdString;
use std::vec::Vec as StdVec;

#[derive(Default)]
struct Folder {
    files: BTreeMap<StdString, StdVec<u8>>,
}

impl Folder {
    /// What ship_boot.py does: the image, then the pending line.
    fn stage(&mut self, image: &[u8], trial: bool) {
        self.files.insert(STAGED.into(), image.to_vec());
        let line = format!("{}{}\n", hex(&sha(image)), if trial { " trial" } else { "" });
        self.files.insert(PENDING.into(), line.into_bytes());
    }
    fn result(&self) -> StdString {
        StdString::from_utf8(self.files.get(RESULT).cloned().unwrap_or_default()).unwrap()
    }
}

impl Staging for Folder {
    fn read_small(&mut self, path: &str, limit: usize) -> Outcome<Option<Vec<u8>>> {
        Ok(self.files.get(path).map(|data| data[..data.len().min(limit)].to_vec()))
    }
    fn size(&mut self, path: &str) -> Outcome<u64> {
        self.files.get(path).map(|data| data.len() as u64).ok_or_else(|| format!("{path}: NotFound"))
    }
    fn read_at(&mut self, path: &str, at: u64, buf: &mut [u8]) -> Outcome<usize> {
        let data = self.files.get(path).ok_or_else(|| format!("{path}: NotFound"))?;
        let at = (at as usize).min(data.len());
        // Short reads, as fsd gives them, so the copy loop is exercised.
        let n = buf.len().min(data.len() - at).min(100_000);
        buf[..n].copy_from_slice(&data[at..at + n]);
        Ok(n)
    }
    fn write(&mut self, path: &str, text: &str) -> Outcome<()> {
        self.files.insert(path.into(), text.as_bytes().to_vec());
        Ok(())
    }
    fn remove(&mut self, path: &str) {
        self.files.remove(path);
    }
    fn sync(&mut self) {}
}

struct Boot {
    slot: Option<&'static str>,
    booted: bool,
    confirmed: bool,
    lines: StdVec<StdString>,
}

impl Boot {
    fn new(slot: Option<&'static str>, booted: bool) -> Boot {
        Boot { slot, booted, confirmed: false, lines: StdVec::new() }
    }
}

impl Start for Boot {
    fn slot(&self) -> Option<&str> {
        self.slot
    }
    fn booted(&mut self) -> bool {
        self.booted
    }
    fn confirmed(&mut self) {
        self.confirmed = true;
    }
    fn log(&mut self, line: &str) {
        self.lines.push(line.into());
    }
}

fn run(fs: &FileSystem<Disk<super::tests::Ram>>, boot: &mut Boot, folder: &mut Folder) -> Outcome<Status> {
    apply(fs, boot, Ok(folder))
}

#[test]
fn a_staged_image_installs_and_the_staging_is_cleared() {
    let fs = open(formatted(70000)).unwrap();
    let mut folder = Folder::default();
    let first = image(2_000_000, 1);
    folder.stage(&first, false);
    let status = run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
    assert_eq!((status.boot, status.trial), (Some(first.len() as u64), false));
    assert_eq!(contents(&fs, BOOT), first);
    assert!(folder.result().starts_with("installed "), "{}", folder.result());
    assert!(!folder.files.contains_key(PENDING) && !folder.files.contains_key(STAGED));
    // The next start has nothing pending and writes nothing to the slots.
    let mut boot = Boot::new(Some("boot"), true);
    assert_eq!(run(&fs, &mut boot, &mut folder).unwrap().boot, Some(first.len() as u64));
    assert!(boot.lines.iter().any(|line| line.contains("nothing pending")));
}

#[test]
fn a_trial_is_confirmed_on_booted_ok_and_the_watchdog_told() {
    let fs = open(formatted(70000)).unwrap();
    let mut folder = Folder::default();
    let (old, new) = (image(2_000_000, 2), image(2_400_000, 3));
    folder.stage(&old, false);
    run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
    folder.stage(&new, true);
    assert!(run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap().trial);
    // Stage 1 loads the trial; init reports booted OK.
    let mut boot = Boot::new(Some("trial"), true);
    let status = run(&fs, &mut boot, &mut folder).unwrap();
    assert!(!status.trial && boot.confirmed);
    assert_eq!(contents(&fs, BOOT), new);
    assert_eq!(contents(&fs, PREVIOUS), old);
    assert!(folder.result().starts_with("confirmed"), "{}", folder.result());
    // The line names the image now current, for a controller checking which one it is.
    assert!(folder.result().contains(&format!("(sha256 {})", hex(&sha(&new)))), "{}", folder.result());
}

#[test]
fn a_trial_without_booted_ok_is_left_for_the_watchdog_then_put_back() {
    let fs = open(formatted(70000)).unwrap();
    let mut folder = Folder::default();
    let (old, bad) = (image(2_000_000, 4), image(1_800_000, 5));
    folder.stage(&old, false);
    run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
    folder.stage(&bad, true);
    run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
    // The trial start never reports booted OK: nothing is confirmed, the watchdog is not told.
    let mut boot = Boot::new(Some("trial"), false);
    assert!(run(&fs, &mut boot, &mut folder).unwrap().trial);
    assert!(!boot.confirmed);
    assert!(folder.result().starts_with("trial not confirmed"), "{}", folder.result());
    // The watchdog resets; stage 1 sees the trial marker and loads previous.bin: the slots go back.
    let status = run(&fs, &mut Boot::new(Some("previous"), true), &mut folder).unwrap();
    assert_eq!((status.trial, status.boot), (false, Some(old.len() as u64)));
    assert_eq!(contents(&fs, BOOT), old);
    assert_eq!(contents(&fs, FAILED), bad);
    assert!(folder.result().starts_with("trial failed"), "{}", folder.result());
}

#[test]
fn without_staging_files_a_trial_still_settles() {
    let fs = open(formatted(70000)).unwrap();
    let mut folder = Folder::default();
    let (old, new) = (image(2_000_000, 6), image(2_100_000, 7));
    folder.stage(&old, false);
    run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
    folder.stage(&new, true);
    run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
    // The staging disk is gone on the trial start (the Cruzer in #259): the trial is confirmed anyway.
    let mut boot = Boot::new(Some("trial"), true);
    let status = apply(&fs, &mut boot, Err(String::from("files service: NotFound"))).unwrap();
    assert!(!status.trial && boot.confirmed);
    assert_eq!(contents(&fs, BOOT), new);
    assert!(boot.lines.iter().any(|line| line.contains("no staging files")));
}

#[test]
fn a_staged_image_that_doesnt_match_its_hash_changes_nothing() {
    let fs = open(formatted(70000)).unwrap();
    let mut folder = Folder::default();
    let good = image(2_000_000, 8);
    folder.stage(&good, false);
    run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
    let other = image(2_000_000, 9);
    folder.stage(&other, false);
    // Damaged in transit: the pending line names the image ship.py meant, the bytes are different.
    folder.files.get_mut(STAGED).unwrap()[12345] ^= 1;
    assert!(run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).is_err());
    assert_eq!(contents(&fs, BOOT), good);
    assert!(folder.result().starts_with("failed "), "{}", folder.result());
    // The request was taken, so it isn't retried at every start.
    assert!(!folder.files.contains_key(PENDING) && !folder.files.contains_key(STAGED));
}

#[test]
fn a_pending_line_without_a_hash_is_refused() {
    let fs = open(formatted(70000)).unwrap();
    let mut folder = Folder::default();
    folder.files.insert(PENDING.into(), b"not-a-hash\n".to_vec());
    assert!(run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).is_err());
    assert_eq!(status(&fs).boot, None);
}

#[test]
fn every_start_reports_what_the_next_one_loads() {
    let fs = open(formatted(70000)).unwrap();
    let mut folder = Folder::default();
    let report = |folder: &Folder| StdString::from_utf8(folder.files[SLOTS].clone()).unwrap();
    // Nothing installed yet: a start still says so.
    run(&fs, &mut Boot::new(None, true), &mut folder).unwrap();
    assert_eq!(report(&folder), "slot none\nboot none\nprevious none\ntrial none\nrollback no\n");
    let (old, new) = (image(2_000_000, 4), image(2_100_000, 5));
    folder.stage(&old, false);
    run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
    assert_eq!(report(&folder), format!("slot boot\nboot 2000000 {}\nprevious none\ntrial none\nrollback no\n", hex(&sha(&old))));
    // A trial install: the report written after it names the trial, the start before it and both images.
    folder.stage(&new, true);
    run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
    assert_eq!(
        report(&folder),
        format!(
            "slot boot\nboot 2100000 {}\nprevious 2000000 {}\ntrial {}-2\nrollback no\n",
            hex(&sha(&new)),
            hex(&sha(&old)),
            hex(&sha(&new))
        )
    );
    // Its start never reports booted OK, so the watchdog ends it, and stage 1 loads the previous image: put back.
    run(&fs, &mut Boot::new(Some("trial"), false), &mut folder).unwrap();
    assert!(report(&folder).contains(&format!("trial {}-2\n", hex(&sha(&new)))));
    run(&fs, &mut Boot::new(Some("previous"), true), &mut folder).unwrap();
    assert!(folder.result().starts_with("trial failed"), "{}", folder.result());
    assert!(report(&folder).starts_with(&format!("slot previous\nboot 2000000 {}\n", hex(&sha(&old)))), "{}", report(&folder));
    assert!(report(&folder).ends_with("trial none\nrollback no\n"), "{}", report(&folder));
}

#[test]
fn a_request_for_the_other_system_marks_one_start_each_time() {
    let fs = open(formatted(70000)).unwrap();
    let mut folder = Folder::default();
    folder.stage(&image(2_000_000, 6), false);
    run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
    let marker = |fs: &FileSystem<Disk<super::tests::Ram>>| StdString::from_utf8(contents(fs, OTHER_ONCE)).unwrap();
    for number in 1..=2 {
        folder.files.insert(OTHER_REQUEST.into(), b"xp\n".to_vec());
        let status = run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
        // The request is taken, the marker is a GRUB environment block with the next number, and the slots stay.
        assert!(!folder.files.contains_key(OTHER_REQUEST));
        assert_eq!(folder.result(), format!("other once: the next start is the other system's (request {number})\n"));
        let text = marker(&fs);
        assert_eq!(text.len(), TRIAL_BYTES);
        assert!(text.starts_with("# GRUB Environment Block\n"), "{text}");
        assert!(text.contains(&format!("\ndross_other={number}\n")), "{text}");
        assert_eq!((status.boot, status.trial), (Some(2_000_000), false));
    }
}

/// boot-image serves the running image's pages from previous.bin once this start has installed one: a second install
/// would remove it, so it is refused with what to do, and the slots stay as they were.
#[test]
fn a_second_install_in_one_start_is_refused_while_boot_image_serves() {
    struct Serving(Boot, Option<u64>);
    impl Start for Serving {
        fn slot(&self) -> Option<&str> { self.0.slot() }
        fn booted(&mut self) -> bool { self.0.booted() }
        fn confirmed(&mut self) { self.0.confirmed() }
        fn log(&mut self, line: &str) { self.0.log(line) }
        fn serving(&mut self) -> Option<u64> { self.1 }
    }
    let fs = open(formatted(70000)).unwrap();
    let mut folder = Folder::default();
    let (first, second, third) = (image(300_000, 1), image(300_000, 2), image(300_000, 3));
    folder.stage(&first, false);
    run(&fs, &mut Boot::new(Some("boot"), true), &mut folder).unwrap();
    // The start that boots `first` from boot.bin, where boot-image reads it.
    let running = crate::place(&fs, BOOT);
    assert!(running.is_some());
    folder.stage(&second, true);
    apply(&fs, &mut Serving(Boot::new(Some("boot"), true), running), Ok(&mut folder)).unwrap();
    assert_eq!(crate::place(&fs, PREVIOUS), running);
    folder.stage(&third, true);
    assert!(apply(&fs, &mut Serving(Boot::new(Some("boot"), true), running), Ok(&mut folder)).is_err());
    assert!(folder.result().contains(update::SECOND_INSTALL), "{}", folder.result());
    assert!(folder.result().contains("cargo xtask run vaio"));
    assert_eq!(contents(&fs, BOOT), second);
    assert_eq!(contents(&fs, PREVIOUS), first);
    // Without boot-image, nothing depends on the old image's clusters.
    folder.stage(&third, true);
    apply(&fs, &mut Boot::new(Some("boot"), true), Ok(&mut folder)).unwrap();
    assert_eq!(contents(&fs, BOOT), third);
}

#[test]
fn vaio_service_does_not_inherit_legacy_timed_confirmation() {
    let names = ["block", "files", "booted", "watchdog", "restart", "boot-image"];
    assert!(update::apply_routes(true, names.into_iter()));
    assert!(update::apply_routes(false, ["block"].into_iter()));
    for missing in names {
        assert!(!update::apply_routes(true, names.into_iter().filter(|name| *name != missing)));
        assert!(!update::apply_routes(true, names.into_iter().chain([missing])));
    }
    assert!(update::booted_ok(b"ok", Some((2, 0)), true));
    for bad in [None, Some((0, 0)), Some((1, 0)), Some((2, 1)), Some((3, 0)), Some((usize::MAX, 0))] {
        assert!(!update::booted_ok(b"ok\0", bad, true));
    }
    assert!(!update::booted_ok(b"no", Some((2, 0)), true));
    assert!(!update::booted_ok(b"", Some((2, 0)), true));
    assert!(!update::booted_ok(b"ok", Some((2, 0)), false));
}
