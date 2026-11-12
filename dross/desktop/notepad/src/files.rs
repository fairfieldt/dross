//! Production filesystem-service adapter shared by the app and its private acceptance check.
extern crate alloc;
use alloc::{format, string::String};
use dross_rt::{
    deadline::{Deadline, Duration},
    protocol::filesystem::{Directory, FileError, open_flags},
};
use oscar_intl::Intl;
use oscar_notepad::{Failure, MAX_FILE, m};

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(60))
}

fn failure(intl: &Intl, error: FileError) -> Failure {
    Failure::Other(match error {
        FileError::NotFound => intl.format(&m::not_found()),
        FileError::Denied => intl.format(&m::not_allowed()),
        FileError::IsDirectory | FileError::NotDirectory | FileError::Invalid => {
            intl.format(&m::bad_name())
        }
        FileError::NoSpace => intl.format(&m::disk_full()),
        FileError::TooLarge => return Failure::TooLarge,
        error => format!("{error:?}"),
    })
}

fn relative(path: &str) -> &str {
    path.trim_start_matches('/')
}

pub fn read(files: &mut Option<Directory>, path: &str, intl: &Intl) -> Result<String, Failure> {
    let files = files
        .as_mut()
        .ok_or_else(|| failure(intl, FileError::Denied))?;
    let mut file = files
        .open(relative(path), open_flags::READ, soon())
        .map_err(|e| failure(intl, e))?;
    let bytes = file
        .read_to_end(MAX_FILE, soon())
        .map_err(|e| failure(intl, e))?;
    String::from_utf8(bytes).map_err(|_| Failure::NotText)
}

/// Replaces the file only once the new text is on the disk, so that a crash leaves one or the other.
pub fn write(
    files: &mut Option<Directory>,
    path: &str,
    content: &str,
    intl: &Intl,
) -> Result<(), Failure> {
    let files = files
        .as_mut()
        .ok_or_else(|| failure(intl, FileError::Denied))?;
    let path = relative(path);
    let saving = match path.rsplit_once('/') {
        Some((above, name)) => format!("{above}/.{name}.saving"),
        None => format!(".{path}.saving"),
    };
    let saved = (|| {
        let flags = open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE;
        let mut file = files.open(&saving, flags, soon())?;
        file.write_all(0, content.as_bytes(), soon())?;
        file.sync(soon())?;
        drop(file);
        files.rename(&saving, path, soon())?;
        files.sync(soon())
    })();
    saved.map_err(|e| {
        let _ = files.remove(&saving, soon());
        failure(intl, e)
    })
}
