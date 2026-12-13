//! Classic bonds: the link keys of the BR/EDR devices this machine has paired with.
//!
//! One file, `links`, in the Bluetooth owner's private directory (fsd's `bluetooth` service, hidden
//! from every Files service), beside the LE `bonds`. It holds at most [`MAX_LINKS`] records; this
//! phone pairs with one headset, and a second is refused rather than quietly kept.
//!
//! ```text
//! "DTBLINK1", version u8 (1), count u8, 6 zero bytes,
//! count x { address[6] (as the controller carries it, least significant byte first),
//!           key_type u8, link key[16], 1 zero byte }
//! ```
//!
//! A link key is a credential. It is never printed, never logged, never in a command line or an
//! init file, and never crosses a broker channel: this file, read and written through fsd's private
//! store, is the only copy outside the controller. Every buffer this module fills with one is zeroed
//! once it is written, a damaged file is refused whole, and [`Link`]'s `Debug` redacts the key.

use alloc::{format, string::String, vec::Vec};

use bt_host::addr::Address;
use dross_rt::{
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::{
        directory::{self, Client},
        filesystem::{self, Directory, open_flags},
        schema::PROTOCOL_FILES,
    },
};

use crate::{Error, Result};

/// The broker service: fsd's private Bluetooth directory.
pub const SERVICE: &str = "bluetooth";
pub const FILE: &str = "links";
const MAGIC: &[u8; 8] = b"DTBLINK1";
const VERSION: u8 = 1;
const HEADER: usize = 16;
const RECORD: usize = 6 + 1 + 16 + 1;
/// At most: this phone pairs with one, and a small bound is a small attack surface.
pub const MAX_LINKS: usize = 4;
pub const MAX_BYTES: usize = HEADER + MAX_LINKS * RECORD;

/// One classic bond.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Link {
    /// The peer's address as the controller carries it: least significant byte first.
    pub address: Address,
    /// The link key. Never printed.
    pub key: [u8; 16],
    /// Link_Key_Notification's key type (0x00 combination, 0x05 unauthenticated combination, …).
    pub key_type: u8,
}

impl core::fmt::Debug for Link {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // The key is a credential: what a log may show is that there is one.
        f.debug_struct("Link").field("address", &"<redacted>").field("key", &"<redacted>").field("key_type", &self.key_type).finish()
    }
}

/// The file's bytes for these links.
pub fn encode(links: &[Link]) -> Result<Vec<u8>> {
    if links.len() > MAX_LINKS {
        return Err(Error::Limit);
    }
    let mut out = Vec::with_capacity(HEADER + links.len() * RECORD);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(links.len() as u8);
    out.extend_from_slice(&[0; 6]);
    for link in links {
        out.extend_from_slice(&link.address.0);
        out.push(link.key_type);
        out.extend_from_slice(&link.key);
        out.push(0);
    }
    Ok(out)
}

/// The links in a file's bytes. Anything not exactly as [`encode`] writes it is Malformed: a
/// damaged file is set aside whole, never read in part.
pub fn decode(bytes: &[u8]) -> Result<Vec<Link>> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    if bytes.len() < HEADER || &bytes[..8] != MAGIC || bytes[8] != VERSION || bytes[10..16] != [0; 6] {
        return Err(Error::Malformed);
    }
    let count = bytes[9] as usize;
    if count > MAX_LINKS || bytes.len() != HEADER + count * RECORD {
        return Err(Error::Malformed);
    }
    let mut links = Vec::with_capacity(count);
    for r in bytes[HEADER..].chunks_exact(RECORD) {
        let link = Link {
            address: Address(r[..6].try_into().map_err(|_| Error::Malformed)?),
            key_type: r[6],
            key: r[7..23].try_into().map_err(|_| Error::Malformed)?,
        };
        if r[23] != 0 || links.iter().any(|l: &Link| l.address == link.address) {
            return Err(Error::Malformed);
        }
        // A key of all zeros is not a key.
        if link.key == [0; 16] {
            return Err(Error::Malformed);
        }
        links.push(link);
    }
    Ok(links)
}

/// The file through the broker's `bluetooth` service (a Files directory fsd keeps private), as the
/// Bluetooth owner reads and writes it. A save replaces the file whole: a new file, synced, with
/// permissions for its owner only, then renamed over.
pub struct Files {
    broker: Option<Client>,
}

impl Files {
    /// `view`: the owner's broker view holding the rule `bluetooth:files`. `resumed`: a later run of
    /// the owner on the same view, whose request IDs continue.
    pub fn new(view: Option<OwnedHandle>, resumed: bool) -> Self {
        Self { broker: view.map(if resumed { Client::resumed } else { Client::new }) }
    }

    fn directory(&mut self) -> core::result::Result<Directory, String> {
        let broker = self.broker.as_mut().ok_or("no store")?;
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let client = broker
            .connect(SERVICE, PROTOCOL_FILES, directory::ENDPOINT_RIGHTS, deadline)
            .map_err(|e| format!("broker {e:?}"))?;
        Directory::new(client.endpoint).map_err(|e| format!("directory {e:?}"))
    }

    /// The stored links; an empty list if there is no file yet.
    pub fn load(&mut self) -> core::result::Result<Vec<Link>, String> {
        let Some(mut bytes) = self.read_private(FILE, MAX_BYTES)? else { return Ok(Vec::new()) };
        let links = decode(&bytes).map_err(|e| format!("decode {e:?}"));
        bytes.fill(0);
        links
    }

    pub(crate) fn read_private(&mut self, name:&str, limit:usize) -> core::result::Result<Option<Vec<u8>>, String> {
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let mut d = self.directory()?;
        let mut f = match d.open(name, open_flags::READ, deadline) {
            Ok(f) => f,
            Err(filesystem::FileError::NotFound) => return Ok(None),
            Err(e) => return Err(format!("open {e:?}")),
        };
        f.read_to_end(limit, deadline).map(Some).map_err(|e| format!("read {e:?}"))
    }

    pub(crate) fn replace_private(&mut self, name:&str, pending:&str, bytes:&mut [u8]) -> core::result::Result<(),String> {
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let mut directory = self.directory()?;
        let mut stage = DirectoryStage { directory: &mut directory, deadline, file: None };
        replace_into(&mut stage,name,pending,bytes)
    }

    /// Writes the links whole through a staged file: a new file with its own permissions, synced,
    /// then renamed over. The buffer is zeroed once it is written, and the staged file is removed
    /// when any step fails, so no half-written secret is left behind.
    pub fn save(&mut self, links: &[Link]) -> core::result::Result<(), String> {
        let deadline = Deadline::from_now(Duration::from_secs(10));
        let mut directory = self.directory()?;
        let mut stage = DirectoryStage { directory: &mut directory, deadline, file: None };
        save_into(&mut stage, links)
    }
}

/// Somewhere a replacement file can be staged. The broker's directory in a run, a fake in tests:
/// the failures that matter here are the ones a disk can produce, and they are the whole point of
/// the sequence.
pub trait Stage {
    /// Removes `name`. A file that is not there is not a failure.
    fn remove(&mut self, name: &str) -> core::result::Result<(), String>;
    /// Creates `name` for its owner only (0600), or fails: a secret in a file anyone can read is
    /// not stored.
    fn create(&mut self, name: &str) -> core::result::Result<(), String>;
    fn write(&mut self, bytes: &[u8]) -> core::result::Result<(), String>;
    fn sync_file(&mut self) -> core::result::Result<(), String>;
    fn rename(&mut self, from: &str, to: &str) -> core::result::Result<(), String>;
    fn sync_directory(&mut self) -> core::result::Result<(), String>;
}

/// The store's own directory, through fsd.
struct DirectoryStage<'a> {
    directory: &'a mut Directory,
    deadline: Deadline,
    file: Option<filesystem::File>,
}

impl Stage for DirectoryStage<'_> {
    fn remove(&mut self, name: &str) -> core::result::Result<(), String> {
        match self.directory.remove(name, self.deadline) {
            Ok(()) | Err(filesystem::FileError::NotFound) => Ok(()),
            Err(e) => Err(format!("remove {e:?}")),
        }
    }
    fn create(&mut self, name: &str) -> core::result::Result<(), String> {
        let mut file = self
            .directory
            .open(name, open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE, self.deadline)
            .map_err(|e| format!("create {e:?}"))?;
        // Owner-only, and a mode that did not take is a failure: the file must not be written at
        // all rather than stand open to every process on the machine.
        if file.set_permissions(0o600, self.deadline).is_err() {
            let _ = self.directory.remove(name, self.deadline);
            return Err(String::from("permissions"));
        }
        self.file = Some(file);
        Ok(())
    }
    fn write(&mut self, bytes: &[u8]) -> core::result::Result<(), String> {
        let Some(file) = self.file.as_mut() else { return Err(String::from("no file")) };
        file.write_all(0, bytes, self.deadline).map_err(|e| format!("write {e:?}"))
    }
    fn sync_file(&mut self) -> core::result::Result<(), String> {
        let Some(file) = self.file.as_mut() else { return Err(String::from("no file")) };
        file.sync(self.deadline).map_err(|e| format!("sync {e:?}"))
    }
    fn rename(&mut self, from: &str, to: &str) -> core::result::Result<(), String> {
        self.directory.rename(from, to, self.deadline).map_err(|e| format!("rename {e:?}"))
    }
    fn sync_directory(&mut self) -> core::result::Result<(), String> {
        self.directory.sync(self.deadline).map_err(|e| format!("sync {e:?}"))
    }
}

const PENDING: &str = "links.pending";

/// The staged write itself, over any [`Stage`].
pub fn save_into<S: Stage>(stage: &mut S, links: &[Link]) -> core::result::Result<(), String> {
    let mut bytes = encode(links).map_err(|e| format!("encode {e:?}"))?;
    replace_into(stage, FILE, PENDING, &mut bytes)
}

fn replace_into<S:Stage>(stage:&mut S,name:&str,pending:&str,bytes:&mut [u8]) -> core::result::Result<(),String> {
    let result = (|| {
        // A leftover from an interrupted save is a half-written secret: gone before anything else.
        stage.remove(pending)?;
        stage.create(pending)?;
        stage.write(bytes)?;
        stage.sync_file()?;
        // Only a synced file is renamed over the old one: a rename of unsynced bytes could leave
        // neither the old key nor the new one.
        stage.rename(pending, name)?;
        stage.sync_directory()
    })();
    // Whatever failed, the staged file does not stay behind.
    if result.is_err() {
        let _ = stage.remove(pending);
    }
    bytes.fill(0);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn link(byte: u8, key: u8) -> Link {
        Link { address: Address([byte; 6]), key: [key; 16], key_type: 0x05 }
    }

    #[test]
    fn links_round_trip() {
        let links = vec![link(0xC1, 0x5A), link(0x11, 0xA5)];
        let bytes = encode(&links).expect("encode");
        assert_eq!(&bytes[..8], MAGIC);
        assert_eq!(bytes[9], 2);
        assert_eq!(decode(&bytes).expect("decode"), links);
        // The controller's order: least significant byte first, as it was given.
        assert_eq!(&bytes[HEADER..HEADER + 6], &[0xC1; 6]);
        assert_eq!(&bytes[HEADER + 7..HEADER + 23], &[0x5A; 16]);
    }

    #[test]
    fn one_link_and_no_links_are_both_fine() {
        for links in [vec![], vec![link(1, 2)]] {
            let bytes = encode(&links).unwrap();
            assert_eq!(decode(&bytes).unwrap(), links);
        }
    }

    #[test]
    fn a_damaged_file_is_refused_whole() {
        let good = encode(&[link(1, 2)]).unwrap();
        // A truncated record.
        assert_eq!(decode(&good[..good.len() - 1]), Err(Error::Malformed));
        // One byte changed in the header.
        let mut bad = good.clone();
        bad[8] = 2;
        assert_eq!(decode(&bad), Err(Error::Malformed));
        // A count that does not match the records.
        let mut bad = good.clone();
        bad[9] = 2;
        assert_eq!(decode(&bad), Err(Error::Malformed));
        // A key of zeros is not a key.
        let mut bad = good.clone();
        bad[HEADER + 7..HEADER + 23].fill(0);
        assert_eq!(decode(&bad), Err(Error::Malformed));
        // A reserved byte that is not zero.
        let mut bad = good.clone();
        bad[HEADER + 23] = 1;
        assert_eq!(decode(&bad), Err(Error::Malformed));
        // The same device twice.
        let twice = encode(&[link(9, 1), link(9, 2)]).unwrap();
        assert_eq!(decode(&twice), Err(Error::Malformed));
    }

    #[test]
    fn the_number_of_links_is_bounded() {
        let links: Vec<Link> = (0..=MAX_LINKS as u8).map(|i| link(i + 1, i + 1)).collect();
        assert_eq!(encode(&links), Err(Error::Limit));
    }

    /// A stage that records what happened and can fail at one step, as a disk does.
    #[derive(Default)]
    struct Fake {
        fail_at: Option<&'static str>,
        created: Option<(String, bool)>,
        written: usize,
        renamed: Option<(String, String)>,
        removed: Vec<String>,
        synced: bool,
        pending: bool,
    }

    impl Fake {
        fn failing(step: &'static str) -> Self {
            Fake { fail_at: Some(step), ..Fake::default() }
        }
        fn step(&self, name: &'static str) -> core::result::Result<(), String> {
            if self.fail_at == Some(name) { Err(name.into()) } else { Ok(()) }
        }
    }

    impl Stage for Fake {
        fn remove(&mut self, name: &str) -> core::result::Result<(), String> {
            self.removed.push(name.into());
            if name == PENDING {
                self.pending = false;
            }
            self.step("remove")
        }
        fn create(&mut self, name: &str) -> core::result::Result<(), String> {
            self.step("create")?;
            // A mode that did not take fails here, before anything is written.
            self.step("permissions")?;
            self.created = Some((name.into(), true));
            self.pending = true;
            Ok(())
        }
        fn write(&mut self, bytes: &[u8]) -> core::result::Result<(), String> {
            self.step("write")?;
            self.written = bytes.len();
            Ok(())
        }
        fn sync_file(&mut self) -> core::result::Result<(), String> {
            self.step("sync")?;
            self.synced = true;
            Ok(())
        }
        fn rename(&mut self, from: &str, to: &str) -> core::result::Result<(), String> {
            self.step("rename")?;
            self.renamed = Some((from.into(), to.into()));
            self.pending = false;
            Ok(())
        }
        fn sync_directory(&mut self) -> core::result::Result<(), String> {
            self.step("directory")
        }
    }

    #[test]
    fn a_save_stages_owner_only_then_renames_after_the_sync() {
        let mut stage = Fake::default();
        let links = vec![link(0xC1, 0x5A)];
        save_into(&mut stage, &links).expect("a save");
        assert_eq!(stage.created.as_ref().map(|(name, owner)| (name.as_str(), *owner)), Some((PENDING, true)));
        assert!(stage.synced, "the file is synced before the rename");
        assert_eq!(stage.renamed.as_ref().map(|(a, b)| (a.as_str(), b.as_str())), Some((PENDING, FILE)));
        assert_eq!(stage.written, encode(&links).unwrap().len());
    }

    #[test]
    fn every_failed_step_fails_the_save_and_leaves_no_pending_secret() {
        for step in ["create", "permissions", "write", "sync", "rename", "directory"] {
            let mut stage = Fake::failing(step);
            assert_eq!(save_into(&mut stage, &[link(1, 2)]).is_err(), true, "{step} must fail the save");
            assert!(!stage.pending, "no staged file is left after a failed {step}");
            // Up to and including the rename, the old key is untouched. A directory sync after the
            // rename has already replaced it — the save still reports the failure.
            if step != "directory" {
                assert!(stage.renamed.is_none(), "nothing was renamed over the old key at {step}");
            }
        }
        // A leftover from an earlier run is removed before the new one is staged; if that removal
        // fails, the save does not go ahead at all.
        let mut stage = Fake::failing("remove");
        assert!(save_into(&mut stage, &[link(1, 2)]).is_err());
        assert!(stage.created.is_none(), "nothing is created when the leftover cannot be removed");
    }

    #[test]
    fn a_link_key_never_appears_in_debug_output() {
        let text = alloc::format!("{:?}", link(0xC1, 0x5A));
        assert!(!text.contains("5a") && !text.contains("5A"), "{text}");
        assert!(!text.contains("c1") && !text.contains("C1"), "{text}");
        assert!(text.contains("redacted"), "{text}");
    }
}
