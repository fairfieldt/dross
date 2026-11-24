//! A launcher-selected local URL names exactly one pinned read-only file.
use dross_rt::{Handle, deadline::{Deadline, Duration}, owned::OwnedHandle, protocol::filesystem::{File, FileError}};
use std::sync::Mutex;

struct Selected { path: String, file: File }
static SELECTED: Mutex<Option<Selected>> = Mutex::new(None);

fn deadline() -> Deadline { Deadline::from_now(Duration::from_secs(5)) }
fn errno(error: FileError) -> i32 {
    match error { FileError::Denied => 13, FileError::NotFound => 2, FileError::Invalid => 22,
        FileError::IsDirectory => 21, FileError::TimedOut => 110, FileError::Busy => 16, _ => 5 }
}
unsafe fn path<'a>(bytes: *const u8, length: usize) -> Result<&'a str, i32> {
    if bytes.is_null() || length == 0 || length > 65536 { return Err(22); }
    let value = std::str::from_utf8(unsafe { std::slice::from_raw_parts(bytes, length) }).map_err(|_| 84)?;
    if !value.starts_with('/') || value.contains('\0') { return Err(22); }
    Ok(value)
}

/// Consumes the capability on every path. The C++ URL parser supplies the same
/// canonical decoded path used for navigation and renderer file requests.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_local_file_install(raw: u32, bytes: *const u8, length: usize) -> i32 {
    let owned = unsafe { OwnedHandle::from_raw(Handle(raw)) };
    (|| {
        let path = unsafe { path(bytes, length)? }.to_owned();
        let mut file = File::new(owned).map_err(errno)?;
        if file.info(deadline()).map_err(errno)?.is_directory() { return Err(21); }
        let mut selected = SELECTED.lock().unwrap();
        if selected.is_some() { return Err(16); }
        *selected = Some(Selected { path, file });
        Ok(0)
    })().unwrap_or_else(|error| -error)
}

/// A fresh cursor and independent RPC conversation for every load; parallel
/// resource loads and reloads never share a file offset or response reader.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ladybird_open_selected_file(bytes: *const u8, length: usize) -> i64 {
    (|| {
        let path = unsafe { path(bytes, length)? };
        let mut selected = SELECTED.lock().unwrap();
        let selected = selected.as_mut().filter(|selected| selected.path == path).ok_or(13)?;
        let stream = selected.file.open_stream(1, 0, false, deadline()).map_err(errno)?;
        let endpoint = stream.duplicate_endpoint().map_err(errno)?;
        // Only the returned endpoint survives; no second RPC reader exists.
        drop(stream);
        Ok(i64::from(endpoint.into_raw().0))
    })().unwrap_or_else(|error: i32| -i64::from(error))
}

pub fn clear() { *SELECTED.lock().unwrap() = None; }
