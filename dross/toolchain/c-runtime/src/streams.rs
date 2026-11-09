use std::{
    ffi::{CStr, c_char, c_int, c_void},
    fs::{File, OpenOptions},
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

enum Data {
    File(File),
    Memory {
        bytes: Cursor<Vec<u8>>,
        export: Option<Export>,
    },
}
// The caller owns these locations until fclose, as required by open_memstream.
struct Export {
    pointer: usize,
    length: usize,
    allocation: usize,
}
impl Data {
    fn publish(&mut self) -> io::Result<()> {
        if let Self::Memory {
            bytes,
            export: Some(export),
        } = self
        {
            let position =
                usize::try_from(bytes.position()).map_err(|_| io::ErrorKind::InvalidInput)?;
            if position > bytes.get_ref().len() {
                let additional = position - bytes.get_ref().len();
                bytes
                    .get_mut()
                    .try_reserve(additional)
                    .map_err(|_| io::ErrorKind::OutOfMemory)?;
                bytes.get_mut().resize(position, 0);
            }
            let content = bytes.get_ref();
            let n = content.len();
            let size = n.checked_add(1).ok_or(io::ErrorKind::OutOfMemory)?;
            unsafe {
                let p = crate::realloc(export.allocation as *mut c_void, size).cast::<u8>();
                if p.is_null() {
                    return Err(io::ErrorKind::OutOfMemory.into());
                }
                std::ptr::copy_nonoverlapping(content.as_ptr(), p, n);
                *p.add(n) = 0;
                export.allocation = p as usize;
                *(export.pointer as *mut *mut c_char) = p.cast();
                *(export.length as *mut usize) = position;
            }
        }
        Ok(())
    }
}
impl Read for Data {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(f) => f.read(out),
            Self::Memory { bytes, .. } => bytes.read(out),
        }
    }
}
impl Write for Data {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        match self {
            Self::File(f) => f.write(input),
            Self::Memory { bytes, .. } => bytes.write(input),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.publish()
    }
}
impl Seek for Data {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            Self::File(f) => f.seek(to),
            Self::Memory { bytes, .. } => bytes.seek(to),
        }
    }
}
struct Stream {
    data: Mutex<Data>,
    eof: AtomicBool,
    error: AtomicBool,
}
fn stream(data: Data) -> *mut c_void {
    Box::into_raw(Box::new(Stream {
        data: Mutex::new(data),
        eof: AtomicBool::new(false),
        error: AtomicBool::new(false),
    }))
    .cast()
}
#[unsafe(no_mangle)]
pub static mut stdin: *mut c_void = 1 as *mut c_void;
#[unsafe(no_mangle)]
pub static mut stdout: *mut c_void = 2 as *mut c_void;
#[unsafe(no_mangle)]
pub static mut stderr: *mut c_void = 3 as *mut c_void;
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fopen(path: *const c_char, mode: *const c_char) -> *mut c_void {
    let path = std::ffi::OsStr::from_encoded_bytes_unchecked(CStr::from_ptr(path).to_bytes());
    let mode = CStr::from_ptr(mode).to_bytes();
    let plus = mode.contains(&b'+');
    let mut options = OpenOptions::new();
    match mode.first() {
        Some(b'r') => {
            options.read(true).write(plus);
        }
        Some(b'w') => {
            options.write(true).read(plus).create(true).truncate(true);
        }
        Some(b'a') => {
            options.append(true).read(plus).create(true);
        }
        _ => {
            *crate::__errno_location() = crate::EINVAL;
            return std::ptr::null_mut();
        }
    }
    match options.open(std::path::Path::new(path)) {
        Ok(file) => stream(Data::File(file)),
        Err(e) => {
            crate::error(e);
            std::ptr::null_mut()
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn open_memstream(
    pointer: *mut *mut c_char,
    length: *mut usize,
) -> *mut c_void {
    if pointer.is_null() || length.is_null() {
        *crate::__errno_location() = crate::EINVAL;
        return std::ptr::null_mut();
    }
    let mut data = Data::Memory {
        bytes: Cursor::new(Vec::new()),
        export: Some(Export {
            pointer: pointer as usize,
            length: length as usize,
            allocation: 0,
        }),
    };
    if let Err(e) = data.publish() {
        crate::error(e);
        return std::ptr::null_mut();
    }
    stream(data)
}
// Private temporary streams require no filesystem namespace and disappear on close.
#[unsafe(no_mangle)]
pub extern "C" fn tmpfile() -> *mut c_void {
    stream(Data::Memory {
        bytes: Cursor::new(Vec::new()),
        export: None,
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fclose(p: *mut c_void) -> c_int {
    if (p as usize) <= 3 {
        return 0;
    }
    let result = fflush(p);
    drop(Box::from_raw(p.cast::<Stream>()));
    result
}
fn read_items(reader: &mut dyn Read, bytes: &mut [u8]) -> (usize, Option<io::Error>) {
    let mut at = 0;
    while at < bytes.len() {
        match reader.read(&mut bytes[at..]) {
            Ok(0) => return (at, None),
            Ok(n) => at += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return (at, Some(e)),
        }
    }
    (at, None)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fread(
    out: *mut c_void,
    size: usize,
    count: usize,
    p: *mut c_void,
) -> usize {
    let Some(n) = size.checked_mul(count) else {
        *crate::__errno_location() = crate::EINVAL;
        return 0;
    };
    if n == 0 {
        return 0;
    }
    let bytes = std::slice::from_raw_parts_mut(out.cast::<u8>(), n);
    let (at, error) = match p as usize {
        1 => read_items(&mut io::stdin().lock(), bytes),
        n if n > 3 => read_items(&mut *(&*p.cast::<Stream>()).data.lock().unwrap(), bytes),
        _ => (0, Some(io::ErrorKind::PermissionDenied.into())),
    };
    if let Some(e) = error {
        crate::error(e);
        if p as usize > 3 {
            (&*p.cast::<Stream>()).error.store(true, Ordering::Relaxed);
        }
    } else if at < n && p as usize > 3 {
        (&*p.cast::<Stream>()).eof.store(true, Ordering::Relaxed);
    }
    at / size
}
fn write_items(writer: &mut dyn Write, bytes: &[u8]) -> (usize, Option<io::Error>) {
    let mut at = 0;
    while at < bytes.len() {
        match writer.write(&bytes[at..]) {
            Ok(0) => return (at, Some(io::ErrorKind::WriteZero.into())),
            Ok(n) => at += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return (at, Some(e)),
        }
    }
    (at, None)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fwrite(
    input: *const c_void,
    size: usize,
    count: usize,
    p: *mut c_void,
) -> usize {
    let Some(n) = size.checked_mul(count) else {
        *crate::__errno_location() = crate::EINVAL;
        return 0;
    };
    if n == 0 {
        return 0;
    }
    let bytes = std::slice::from_raw_parts(input.cast::<u8>(), n);
    let (at, error) = match p as usize {
        2 => write_items(&mut io::stdout().lock(), bytes),
        3 => write_items(&mut io::stderr().lock(), bytes),
        n if n > 3 => write_items(&mut *(&*p.cast::<Stream>()).data.lock().unwrap(), bytes),
        _ => (0, Some(io::ErrorKind::PermissionDenied.into())),
    };
    if let Some(e) = error {
        crate::error(e);
        if p as usize > 3 {
            (&*p.cast::<Stream>()).error.store(true, Ordering::Relaxed);
        }
    }
    at / size
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fflush(p: *mut c_void) -> c_int {
    let result = match p as usize {
        0 => io::stdout().flush().and_then(|_| io::stderr().flush()),
        2 => io::stdout().flush(),
        3 => io::stderr().flush(),
        n if n > 3 => (&*p.cast::<Stream>()).data.lock().unwrap().flush(),
        _ => Ok(()),
    };
    if let Err(e) = result {
        crate::error(e);
        -1
    } else {
        0
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fseek(p: *mut c_void, offset: i64, kind: c_int) -> c_int {
    if p as usize <= 3 {
        *crate::__errno_location() = 29;
        return -1;
    }
    let to = match kind {
        0 if offset >= 0 => SeekFrom::Start(offset as u64),
        1 => SeekFrom::Current(offset),
        2 => SeekFrom::End(offset),
        _ => {
            *crate::__errno_location() = crate::EINVAL;
            return -1;
        }
    };
    let s = &*p.cast::<Stream>();
    match s.data.lock().unwrap().seek(to) {
        Ok(_) => {
            s.eof.store(false, Ordering::Relaxed);
            0
        }
        Err(e) => {
            crate::error(e);
            -1
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftell(p: *mut c_void) -> i64 {
    if p as usize <= 3 {
        *crate::__errno_location() = 29;
        return -1;
    }
    match (&*p.cast::<Stream>())
        .data
        .lock()
        .unwrap()
        .stream_position()
    {
        Ok(n) => n as i64,
        Err(e) => {
            crate::error(e);
            -1
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn feof(p: *mut c_void) -> c_int {
    if p as usize <= 3 {
        0
    } else {
        (&*p.cast::<Stream>()).eof.load(Ordering::Relaxed) as c_int
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ferror(p: *mut c_void) -> c_int {
    if p as usize <= 3 {
        0
    } else {
        (&*p.cast::<Stream>()).error.load(Ordering::Relaxed) as c_int
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn clearerr(p: *mut c_void) {
    if p as usize > 3 {
        let s = &*p.cast::<Stream>();
        s.eof.store(false, Ordering::Relaxed);
        s.error.store(false, Ordering::Relaxed);
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fseeko(p: *mut c_void, offset: i64, kind: c_int) -> c_int {
    fseek(p, offset, kind)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftello(p: *mut c_void) -> i64 {
    ftell(p)
}
