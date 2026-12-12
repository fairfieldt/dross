//! Shared files, as Windows's `SharedFiles.cs` has them: what a list shows, what a file may be called, and saving one. A file
//! can be far larger than memory, so its bytes go through in pieces: `net` reads them, and a thread of its own hashes and
//! writes them, so that neither the network nor the window waits for the disk. It goes to a temporary file beside the
//! target, which it replaces only once every byte has arrived and matches.
use alloc::{boxed::Box, collections::BTreeMap, format, string::{String, ToString}, vec::Vec};
use crate::api::{SharedFile, SharedFileList};
use crate::endpoints::encoded;
use crate::image;
use crate::platform::Receiver;
use ring::digest::{Context, SHA256};

/// How many bytes of a name are kept. A disk holds 255, and the temporary file's name is longer than the file's.
const MAX_NAME: usize = 200;
const MAX_EXTENSION: usize = 20;
/// How much of a text file is shown. Past this, the rest is for downloading.
pub const MAX_TEXT: usize = 256 << 10;

/// What can be shown of a file here. There's no browser, so everything else downloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preview {
    Text,
    Markdown,
    Picture,
    None,
}

fn extension(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, extension)| extension)
}

pub fn preview_of(file: &SharedFile) -> Preview {
    if file.bytes <= 0 {
        return Preview::None;
    }
    let extension = extension(&file.name).to_ascii_lowercase();
    if image::readable(&file.media_type) || matches!(extension.as_str(), "png" | "jpg" | "jpeg") {
        return if file.bytes as u64 <= image::MAX_FILE as u64 { Preview::Picture } else { Preview::None };
    }
    if file.media_type == "text/markdown" || matches!(extension.as_str(), "md" | "markdown") {
        return Preview::Markdown;
    }
    if file.kind == "text" || file.media_type.starts_with("text/") {
        return Preview::Text;
    }
    Preview::None
}

/// What a list says a file's type is: its extension if it has a short one.
pub fn type_of(file: &SharedFile) -> Option<String> {
    let extension = extension(&file.name);
    (!extension.is_empty() && extension.chars().count() <= 8).then(|| extension.to_uppercase())
}

/// How large a file is, as it's said: to a tenth under 10 of a unit, and whole above.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Bytes(u64),
    Kb(u64, Option<u8>),
    Mb(u64, Option<u8>),
    Gb(u64, Option<u8>),
    Tb(u64, Option<u8>),
}

pub fn size_of(bytes: u64) -> Size {
    if bytes < 1024 {
        return Size::Bytes(bytes);
    }
    let mut unit = 1024u128;
    let mut level = 0;
    while u128::from(bytes) >= unit * 1024 && level < 3 {
        unit *= 1024;
        level += 1;
    }
    let bytes = u128::from(bytes);
    let (whole, tenth) = if bytes < unit * 10 {
        // Rounded to a tenth.
        let tenths = (bytes * 20 + unit) / (unit * 2);
        ((tenths / 10) as u64, Some((tenths % 10) as u8))
    } else {
        (((bytes * 2 + unit) / (unit * 2)) as u64, None)
    };
    match level {
        0 => Size::Kb(whole, tenth),
        1 => Size::Mb(whole, tenth),
        2 => Size::Gb(whole, tenth),
        _ => Size::Tb(whole, tenth),
    }
}

/// A refresh reads the newest page. The older pages already loaded stay under it, unless so many files are new that the
/// two no longer meet.
pub fn merge(shown: &[SharedFile], shown_more: bool, mut fresh: SharedFileList) -> SharedFileList {
    let last = fresh.files.last().and_then(|last| shown.iter().position(|file| file.id == last.id));
    let Some(last) = last else { return fresh };
    if last + 1 < shown.len() {
        fresh.more = shown_more;
    }
    fresh.files.extend_from_slice(&shown[last + 1..]);
    fresh
}

/// Whether nothing shows this character, which can make a name look like something else: right-to-left overrides disguise
/// an extension.
fn is_format(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
}

fn floor_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// What a file may be saved as, whatever an agent called it: the last part of its path, with nothing that would hide it or
/// disguise it.
pub fn suggested_name(supplied: &str) -> String {
    let name = supplied.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = name.chars().filter(|c| !is_format(*c)).map(|c| if c.is_control() { '_' } else { c }).collect();
    let name = clean.trim().trim_matches('.').trim();
    if name.is_empty() {
        return String::from("file");
    }
    if name.len() <= MAX_NAME {
        return name.to_string();
    }
    let extension = name.rfind('.').filter(|dot| *dot > 0 && name.len() - dot <= MAX_EXTENSION).map_or("", |dot| &name[dot..]);
    let stem = &name[..name.len() - extension.len()];
    format!("{}{extension}", stem[..floor_boundary(stem, MAX_NAME - extension.len())].trim_end())
}

/// Where a file's bytes are.
pub fn content_path(id: &str) -> String {
    format!("/api/files/{}/content", encoded(id))
}

/// Where an attachment's bytes are, as a file to keep whatever it is.
pub fn attachment_path(blob: &str, name: &str) -> String {
    format!("/api/blobs/{}?name={}", encoded(blob), encoded(name))
}

/// A file to save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Download {
    /// What news of it says it's about. The window chooses these.
    pub id: u64,
    /// Where its bytes are on the server.
    pub source: String,
    /// Where it goes, under the top of the directory.
    pub target: String,
    /// How long it should be, if that's known.
    pub bytes: Option<u64>,
    /// Its hash in hexadecimal, if that's known.
    pub sha256: Option<String>,
    /// The user has agreed to replace a file of that name.
    pub replace: bool,
}

/// Why a download didn't finish, for saying so plainly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveProblem {
    NoSpace,
    /// The disk refused or failed in some other way.
    Disk,
    /// The disk won't have a file of that name.
    BadName,
    /// There's nowhere to save to at all.
    NoFolder,
    /// A file has that name, and the user wasn't asked about it.
    Exists,
    /// The file that was to be replaced isn't as it was.
    Changed,
    /// What came isn't the file it should be.
    Mismatch,
    /// The server refused.
    Refused,
    /// The server has no such file.
    Gone,
    /// The connection failed, timed out or was cut off.
    Network,
}

/// What the disk says when it can't.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskError {
    NoSpace,
    BadName,
    Failed,
}
impl From<DiskError> for SaveProblem {
    fn from(error: DiskError) -> Self {
        match error {
            DiskError::NoSpace => SaveProblem::NoSpace,
            DiskError::BadName => SaveProblem::BadName,
            DiskError::Failed => SaveProblem::Disk,
        }
    }
}

/// A file's state, for telling whether it has changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub inode: u64,
    pub size: u64,
    pub modified: u64,
}

/// A file being written.
pub trait SaveFile: Send {
    fn write(&mut self, at: u64, bytes: &[u8]) -> Result<(), DiskError>;
    /// What's been written has reached the disk.
    fn sync(&mut self) -> Result<(), DiskError>;
}

/// The directory downloads go to, which only their thread uses, so that all of this can wait for the disk. Paths are
/// relative to its top.
pub trait SaveDisk: Send {
    /// `None` if there's nothing of that name.
    fn stamp(&mut self, path: &str) -> Result<Option<Stamp>, DiskError>;
    /// An empty file, in place of whatever had that name.
    fn create(&mut self, path: &str) -> Result<Box<dyn SaveFile>, DiskError>;
    /// Replaces what `to` names.
    fn rename(&mut self, from: &str, to: &str) -> Result<(), DiskError>;
    fn remove(&mut self, path: &str);
    /// What was renamed has reached the disk.
    fn sync(&mut self) -> Result<(), DiskError>;
}

/// Beside the target, hidden, and named after it so that a crash leaves one per name, which the next save of it replaces.
pub fn temporary_path(target: &str) -> String {
    match target.rsplit_once('/') {
        Some((above, name)) => format!("{above}/.{name}.partial"),
        None => format!(".{target}.partial"),
    }
}

/// What the writing thread is given.
pub(crate) enum Write {
    Begin(Box<Download>),
    Piece(u64, Vec<u8>),
    /// All of it has come.
    Finish(u64),
    /// It's not wanted any more.
    Abort(u64),
    /// It can't be finished, for this reason, which it tells once it's cleared away.
    Fail(u64, SaveProblem),
}

/// What the writing thread says.
pub(crate) enum Wrote {
    /// This many more bytes are on their way to the disk, and the room they took is free.
    Piece { id: u64, count: u64 },
    Ended { id: u64, result: Result<(), SaveProblem> },
}

struct Writing {
    target: String,
    file: Box<dyn SaveFile>,
    hash: Context,
    at: u64,
    bytes: Option<u64>,
    sha256: Option<String>,
    /// The target as it was when this started.
    stamp: Option<Stamp>,
}

fn hexadecimal(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn begin(disk: &mut dyn SaveDisk, download: Download) -> Result<Writing, SaveProblem> {
    let stamp = disk.stamp(&download.target)?;
    if stamp.is_some() && !download.replace {
        return Err(SaveProblem::Exists);
    }
    let file = disk.create(&temporary_path(&download.target))?;
    Ok(Writing { target: download.target, file, hash: Context::new(&SHA256), at: 0, bytes: download.bytes, sha256: download.sha256, stamp })
}

/// Replaces the target if every byte came and matches, and the target is as it was.
fn finish(disk: &mut dyn SaveDisk, mut writing: Writing, temporary: &str) -> Result<(), SaveProblem> {
    if writing.bytes.is_some_and(|bytes| bytes != writing.at) {
        return Err(SaveProblem::Mismatch);
    }
    let hash = hexadecimal(writing.hash.finish().as_ref());
    if writing.sha256.as_ref().is_some_and(|wanted| !wanted.eq_ignore_ascii_case(&hash)) {
        return Err(SaveProblem::Mismatch);
    }
    writing.file.sync()?;
    drop(writing.file);
    if disk.stamp(&writing.target)? != writing.stamp {
        return Err(SaveProblem::Changed);
    }
    disk.rename(temporary, &writing.target)?;
    disk.sync()?;
    Ok(())
}

/// The writing thread. It ends when no more can come, and what's unfinished goes.
pub(crate) fn write_files(mut disk: Box<dyn SaveDisk>, wanted: Receiver<Write>, tell: impl Fn(Wrote)) {
    let mut open: BTreeMap<u64, Writing> = BTreeMap::new();
    while let Ok(write) = wanted.recv() {
        match write {
            Write::Begin(download) => {
                let (id, temporary) = (download.id, temporary_path(&download.target));
                match begin(&mut *disk, *download) {
                    Ok(writing) => {
                        open.insert(id, writing);
                    }
                    Err(problem) => {
                        disk.remove(&temporary);
                        tell(Wrote::Ended { id, result: Err(problem) });
                    }
                }
            }
            Write::Piece(id, bytes) => {
                // What was on its way to one that has ended.
                let Some(writing) = open.get_mut(&id) else { continue };
                writing.hash.update(&bytes);
                match writing.file.write(writing.at, &bytes) {
                    Ok(()) => {
                        writing.at += bytes.len() as u64;
                        tell(Wrote::Piece { id, count: bytes.len() as u64 });
                    }
                    Err(error) => {
                        clear(&mut *disk, open.remove(&id));
                        tell(Wrote::Ended { id, result: Err(error.into()) });
                    }
                }
            }
            Write::Finish(id) => {
                let Some(writing) = open.remove(&id) else { continue };
                let temporary = temporary_path(&writing.target);
                let result = finish(&mut *disk, writing, &temporary);
                if result.is_err() {
                    disk.remove(&temporary);
                }
                tell(Wrote::Ended { id, result });
            }
            Write::Abort(id) => clear(&mut *disk, open.remove(&id)),
            Write::Fail(id, problem) => {
                // If it's gone, it's already said why.
                if open.contains_key(&id) {
                    clear(&mut *disk, open.remove(&id));
                    tell(Wrote::Ended { id, result: Err(problem) });
                }
            }
        }
    }
    for (_, writing) in open {
        clear(&mut *disk, Some(writing));
    }
}

/// What's been written of a file that won't be finished goes.
fn clear(disk: &mut dyn SaveDisk, writing: Option<Writing>) {
    if let Some(writing) = writing {
        let temporary = temporary_path(&writing.target);
        drop(writing);
        disk.remove(&temporary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_is_as_it_should_be() {
        let mut hash = Context::new(&SHA256);
        hash.update(b"ab");
        hash.update(b"c");
        assert_eq!(hexadecimal(hash.finish().as_ref()), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
