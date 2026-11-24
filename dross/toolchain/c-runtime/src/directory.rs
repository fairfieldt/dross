//! Directory iteration over the native delegated filesystem service.
use std::{ffi::{c_char, c_int, c_void, CStr, CString}, fs::ReadDir, sync::Mutex};

struct Directory {
    entries: ReadDir,
    name: Option<CString>,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_directory_open(path: *const c_char) -> *mut c_void {
    if path.is_null() {
        *crate::__errno_location() = crate::EINVAL;
        return std::ptr::null_mut();
    }
    let path = match CStr::from_ptr(path).to_str() {
        Ok(path) => path,
        Err(_) => {
            *crate::__errno_location() = crate::EINVAL;
            return std::ptr::null_mut();
        }
    };
    match std::fs::read_dir(path) {
        Ok(entries) => Box::into_raw(Box::new(Mutex::new(Directory { entries, name: None }))).cast(),
        Err(error) => {
            crate::error(error);
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_directory_next(directory: *mut c_void, name: *mut *const c_char) -> c_int {
    if directory.is_null() || name.is_null() {
        *crate::__errno_location() = crate::EINVAL;
        return -1;
    }
    *name = std::ptr::null();
    let mut directory = (&*directory.cast::<Mutex<Directory>>()).lock().unwrap();
    directory.name = None;
    match directory.entries.next() {
        Some(Ok(entry)) => {
            let filename = entry.file_name();
            let Some(filename) = filename.to_str() else {
                *crate::__errno_location() = crate::EINVAL;
                return -1;
            };
            let Ok(filename) = CString::new(filename) else {
                *crate::__errno_location() = crate::EINVAL;
                return -1;
            };
            directory.name = Some(filename);
            *name = directory.name.as_ref().unwrap().as_ptr();
            1
        }
        Some(Err(error)) => {
            crate::error(error);
            -1
        }
        None => {
            *crate::__errno_location() = 0;
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_directory_close(directory: *mut c_void) {
    if !directory.is_null() {
        drop(Box::from_raw(directory.cast::<Mutex<Directory>>()));
    }
}
