use std::os::dross::fs::FileExt;
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    fs::{File, OpenOptions},
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicI32, Ordering},
    },
};

#[repr(C)]
pub struct NativeFileInfo {
    pub size: u64,
    pub flags: u32,
    pub reserved: u32,
}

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
    unread: AtomicI32,
    eof: AtomicBool,
    error: AtomicBool,
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_file_get_info(p: *mut c_void, output: *mut NativeFileInfo) -> c_int {
    if p.is_null() || output.is_null() {
        *crate::__errno_location() = crate::EINVAL;
        return -1;
    }
    if p as usize <= 3 {
        *crate::__errno_location() = 29; // ESPIPE: a console is not a file range.
        return -1;
    }
    let data = (&*p.cast::<Stream>()).data.lock().unwrap();
    let info = match &*data {
        Data::File(file) => match file.metadata() {
            Ok(metadata) => NativeFileInfo {
                size: metadata.len(),
                flags: if metadata.is_file() {
                    1 | 2
                } else if metadata.is_dir() {
                    4
                } else {
                    0
                },
                reserved: 0,
            },
            Err(error) => {
                crate::error(error);
                return -1;
            }
        },
        Data::Memory { bytes, .. } => NativeFileInfo {
            size: bytes.get_ref().len() as u64,
            flags: 2,
            reserved: 0,
        },
    };
    output.write(info);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_file_read_exact_at(
    p: *mut c_void,
    output: *mut c_void,
    length: usize,
    offset: u64,
) -> c_int {
    if length > isize::MAX as usize || (length != 0 && output.is_null()) {
        *crate::__errno_location() = crate::EINVAL;
        return -1;
    }
    // C output memory may be uninitialized, so operate on its raw pointer until
    // every byte is initialized. Zeroing also gives failure a precise contract.
    if length != 0 {
        std::ptr::write_bytes(output.cast::<u8>(), 0, length);
    }
    if p.is_null() {
        *crate::__errno_location() = crate::EINVAL;
        return -1;
    }
    if p as usize <= 3 {
        *crate::__errno_location() = 29;
        return -1;
    }
    if offset.checked_add(length as u64).is_none() {
        *crate::__errno_location() = crate::EINVAL;
        return -1;
    }
    if length == 0 {
        return 0;
    }
    let bytes = std::slice::from_raw_parts_mut(output.cast::<u8>(), length);
    let data = (&*p.cast::<Stream>()).data.lock().unwrap();
    let result = match &*data {
        Data::File(file) => file.read_exact_at(bytes, offset),
        Data::Memory { bytes: memory, .. } => usize::try_from(offset)
            .ok()
            .and_then(|start| start.checked_add(length).map(|end| (start, end)))
            .and_then(|(start, end)| memory.get_ref().get(start..end))
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))
            .map(|input| bytes.copy_from_slice(input)),
    };
    if let Err(error) = result {
        for byte in bytes {
            std::ptr::write_volatile(byte, 0);
        }
        crate::error(error);
        return -1;
    }
    0
}
fn stream(data: Data) -> *mut c_void {
    Box::into_raw(Box::new(Stream {
        data: Mutex::new(data),
        unread: AtomicI32::new(-1),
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
    // C11's exclusive-create modifier must not open or truncate an existing
    // file. OpenOptions forwards this as the filesystem service's EXCLUSIVE
    // request, so the check and creation happen in one operation.
    if mode.contains(&b'x') {
        if mode.first() != Some(&b'w') {
            *crate::__errno_location() = crate::EINVAL;
            return std::ptr::null_mut();
        }
        options.create_new(true);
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
pub unsafe extern "C" fn remove(path: *const c_char) -> c_int {
    let path = std::ffi::OsStr::from_encoded_bytes_unchecked(CStr::from_ptr(path).to_bytes());
    let path = std::path::Path::new(path);
    let result = match std::fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::IsADirectory => std::fs::remove_dir(path),
        result => result,
    };
    match result {
        Ok(()) => 0,
        Err(error) => {
            crate::error(error);
            -1
        }
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rename(from: *const c_char, to: *const c_char) -> c_int {
    let from = std::ffi::OsStr::from_encoded_bytes_unchecked(CStr::from_ptr(from).to_bytes());
    let to = std::ffi::OsStr::from_encoded_bytes_unchecked(CStr::from_ptr(to).to_bytes());
    match std::fs::rename(from, to) {
        Ok(()) => 0,
        Err(error) => {
            crate::error(error);
            -1
        }
    }
}
/// Reopening a stream is unsupported. As ISO C requires, the stream is
/// closed first; the call then fails with ENOTSUP and returns NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn freopen(_path: *const c_char, _mode: *const c_char, stream: *mut c_void) -> *mut c_void {
    if !stream.is_null() {
        fclose(stream);
    }
    crate::error(io::Error::from(io::ErrorKind::Unsupported));
    std::ptr::null_mut()
}

// File and memory Data perform direct I/O. Console output is explicitly flushed
// after each write below, so only unbuffered mode is accepted. stdin currently
// uses Rust's buffered reader; never report that its buffering was disabled.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setvbuf(
    p: *mut c_void,
    _buffer: *mut c_char,
    mode: c_int,
    _size: usize,
) -> c_int {
    if p.is_null() || !(0..=2).contains(&mode) {
        *crate::__errno_location() = crate::EINVAL;
        return -1;
    }
    if mode != 2 || p as usize == 1 {
        *crate::__errno_location() = 95; // ENOTSUP: never fake buffered modes.
        return -1;
    }
    fflush(p)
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
unsafe fn read_items(
    reader: &mut dyn Read,
    output: *mut u8,
    length: usize,
) -> (usize, Option<io::Error>) {
    // A C fread output may be uninitialized. Read into initialized Rust storage,
    // then copy only actual bytes; EOF must leave the remaining output alone.
    let mut scratch = [0u8; 4096];
    let mut at = 0;
    while at < length {
        let requested = (length - at).min(scratch.len());
        match reader.read(&mut scratch[..requested]) {
            Ok(0) => return (at, None),
            Ok(n) if n <= requested => {
                std::ptr::copy_nonoverlapping(scratch.as_ptr(), output.add(at), n);
                at += n;
            }
            Ok(_) => return (at, Some(io::ErrorKind::InvalidData.into())),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return (at, Some(e)),
        }
    }
    (at, None)
}
static STDIN_UNREAD: AtomicI32 = AtomicI32::new(-1);
unsafe fn read_pushed(
    reader: &mut dyn Read,
    unread: &AtomicI32,
    output: *mut u8,
    length: usize,
) -> (usize, Option<io::Error>) {
    let byte = unread.swap(-1, Ordering::Relaxed);
    let pushed = usize::from(byte >= 0);
    if pushed != 0 {
        output.write(byte as u8);
    }
    let (count, error) = read_items(reader, output.add(pushed), length - pushed);
    (count + pushed, error)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ungetc(byte: c_int, p: *mut c_void) -> c_int {
    if byte == -1 {
        return -1;
    }
    let byte = byte as u8 as c_int;
    let result = match p as usize {
        1 => {
            let _reader = io::stdin().lock();
            STDIN_UNREAD.compare_exchange(-1, byte, Ordering::Relaxed, Ordering::Relaxed)
        }
        value if value > 3 => {
            let stream = &*p.cast::<Stream>();
            let _data = stream.data.lock().unwrap();
            let result =
                stream
                    .unread
                    .compare_exchange(-1, byte, Ordering::Relaxed, Ordering::Relaxed);
            if result.is_ok() {
                stream.eof.store(false, Ordering::Relaxed);
            }
            result
        }
        _ => {
            *crate::__errno_location() = 9;
            return -1;
        }
    };
    result.map_or(-1, |_| byte)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_file_set_error(p: *mut c_void) {
    if p as usize > 3 {
        (&*p.cast::<Stream>()).error.store(true, Ordering::Relaxed);
    }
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
    if out.is_null() || n > isize::MAX as usize {
        *crate::__errno_location() = crate::EINVAL;
        return 0;
    }
    let (at, error) = match p as usize {
        1 => read_pushed(&mut io::stdin().lock(), &STDIN_UNREAD, out.cast(), n),
        value if value > 3 => read_pushed(
            &mut *(&*p.cast::<Stream>()).data.lock().unwrap(),
            &(&*p.cast::<Stream>()).unread,
            out.cast(),
            n,
        ),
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
fn write_console(writer: &mut dyn Write, bytes: &[u8]) -> (usize, Option<io::Error>) {
    let (count, error) = write_items(writer, bytes);
    if error.is_some() {
        return (count, error);
    }
    match writer.flush() {
        Ok(()) => (count, None),
        Err(error) => (0, Some(error)),
    }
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
        2 => write_console(&mut io::stdout().lock(), bytes),
        3 => write_console(&mut io::stderr().lock(), bytes),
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
    let s = &*p.cast::<Stream>();
    let mut data = s.data.lock().unwrap();
    let to = match kind {
        0 if offset >= 0 => SeekFrom::Start(offset as u64),
        1 => {
            let Some(offset) = offset.checked_sub(i64::from(s.unread.load(Ordering::Relaxed) >= 0))
            else {
                *crate::__errno_location() = crate::EINVAL;
                return -1;
            };
            SeekFrom::Current(offset)
        }
        2 => SeekFrom::End(offset),
        _ => {
            *crate::__errno_location() = crate::EINVAL;
            return -1;
        }
    };
    match data.seek(to) {
        Ok(_) => {
            s.unread.store(-1, Ordering::Relaxed);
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
    let stream = &*p.cast::<Stream>();
    let mut data = stream.data.lock().unwrap();
    match data.stream_position().and_then(|n| {
        n.checked_sub(u64::from(stream.unread.load(Ordering::Relaxed) >= 0))
            .and_then(|n| i64::try_from(n).ok())
            .ok_or_else(|| io::ErrorKind::InvalidInput.into())
    }) {
        Ok(n) => n,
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
