//! Writes each PNG under a fresh name in Pictures. Readers only see the final name after the file is complete.
use alloc::{format, string::String};
use dross_rt::{deadline::{Deadline, Duration}, protocol::filesystem::{Directory, FileError, open_flags}};

pub fn picture(dir: &mut Directory, prefix: &str, width: u32, height: u32, pixels: &[u32]) -> Result<String, FileError> {
    let png = super::encode_png(width, height, pixels).ok_or(FileError::TooLarge)?;
    let deadline = || Deadline::from_now(Duration::from_secs(10));
    let temporary = format!(".{prefix}-{}.saving", dross_rt::sys::clock());
    let mut file = dir.open(&temporary, open_flags::CREATE | open_flags::EXCLUSIVE | open_flags::WRITE, deadline())?;
    let result = (|| {
        file.write_all(0, &png, deadline())?;
        file.sync(deadline())?;
        drop(file);
        for n in 1..=100_000 {
            let name = format!("{prefix} {n}.png");
            match dir.rename_new(&temporary, &name, deadline()) {
                Ok(()) => { dir.sync(deadline())?; return Ok(name); }
                Err(FileError::Exists) => continue,
                Err(error) => return Err(error),
            }
        }
        Err(FileError::Limit)
    })();
    if result.is_err() { let _ = dir.remove(&temporary, deadline()); }
    result
}
