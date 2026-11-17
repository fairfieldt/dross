//! The user's sign-in lives in writable Files, never in the immutable image.
use alloc::string::String;
use dross_rt::{
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    protocol::filesystem::{Directory, FileError, open_flags},
};
const TOKEN: &str = ".lichess-token";
const PENDING: &str = ".lichess-token.pending";
fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(5))
}
pub fn directory(b: &Bootstrap) -> Option<Directory> {
    // Bootstrap transfers this endpoint to the app; Bootstrap itself does not close it.
    Directory::new(unsafe { OwnedHandle::from_raw(b.handle("files")?) }).ok()
}
pub fn load(files: &mut Option<Directory>) -> Option<String> {
    let mut file = files.as_mut()?.open(TOKEN, open_flags::READ, soon()).ok()?;
    let bytes = file.read_to_end(4096, soon()).ok()?;
    let text = core::str::from_utf8(&bytes).ok()?.trim();
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .then(|| String::from(text))
}
pub fn save(files: &mut Option<Directory>, token: &str) -> Result<(), FileError> {
    let files = files.as_mut().ok_or(FileError::Denied)?;
    // A stopped write must not prevent a later sign-in from being saved.
    let _ = files.remove(PENDING, soon());
    let mut file = files.open(
        PENDING,
        open_flags::WRITE | open_flags::CREATE | open_flags::EXCLUSIVE,
        soon(),
    )?;
    // Restrict the empty file before putting the credential in it.
    file.set_permissions(0o600, soon())?;
    file.write_all(0, token.as_bytes(), soon())?;
    file.sync(soon())?;
    drop(file);
    files.rename(PENDING, TOKEN, soon())?;
    files.sync(soon())
}
pub fn clear(files: &mut Option<Directory>) {
    if let Some(files) = files {
        let _ = files.remove(TOKEN, soon());
        let _ = files.remove(PENDING, soon());
        let _ = files.sync(soon());
    }
}
