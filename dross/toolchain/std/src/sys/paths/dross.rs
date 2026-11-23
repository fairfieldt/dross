use crate::{
    ffi::{OsStr, OsString},
    fmt, io,
    path::{Component, Path, PathBuf},
    sync::{LazyLock, Mutex},
};
unsafe extern "C" {
    fn dross_host_startup(kind: u32, index: usize, out: *mut u8, capacity: usize) -> isize;
}
pub(crate) fn startup(kind: u32, index: usize) -> Option<OsString> {
    let n = unsafe { dross_host_startup(kind, index, crate::ptr::null_mut(), 0) };
    if n < 0 {
        return None;
    }
    let mut bytes = vec![0; n as usize];
    if unsafe { dross_host_startup(kind, index, bytes.as_mut_ptr(), bytes.len()) } != n {
        return None;
    }
    // Native OsString is byte-based.
    Some(unsafe { OsString::from_encoded_bytes_unchecked(bytes) })
}
static CWD: LazyLock<Mutex<PathBuf>> =
    LazyLock::new(|| Mutex::new(PathBuf::from(startup(1, 0).unwrap_or_else(|| "/".into()))));
pub fn getcwd() -> io::Result<PathBuf> {
    Ok(CWD.lock().unwrap().clone())
}
pub(crate) fn resolve(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(io::ErrorKind::NotFound.into());
    }
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut out = if path.is_absolute() {
        PathBuf::from("/")
    } else {
        getcwd()?
    };
    for part in path.components() {
        match part {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(p) => out.push(p),
            _ => return Err(io::ErrorKind::PermissionDenied.into()),
        }
    }
    Ok(out)
}
pub fn chdir(path: &Path) -> io::Result<()> {
    let path = resolve(path)?;
    if !crate::fs::metadata(&path)?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    *CWD.lock().unwrap() = path;
    Ok(())
}
pub fn current_exe() -> io::Result<PathBuf> {
    startup(0, 0)
        .map(PathBuf::from)
        .ok_or_else(|| io::ErrorKind::Unsupported.into())
}
pub fn temp_dir() -> PathBuf {
    crate::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}
pub fn home_dir() -> Option<PathBuf> {
    crate::env::var_os("HOME").map(PathBuf::from)
}
pub struct SplitPaths<'a> {
    iter: crate::slice::Split<'a, u8, fn(&u8) -> bool>,
}
pub fn split_paths(value: &OsStr) -> SplitPaths<'_> {
    SplitPaths {
        iter: value.as_encoded_bytes().split(|b| *b == b':'),
    }
}
impl Iterator for SplitPaths<'_> {
    type Item = PathBuf;
    fn next(&mut self) -> Option<PathBuf> {
        self.iter
            .next()
            .map(|v| PathBuf::from(unsafe { OsStr::from_encoded_bytes_unchecked(v) }))
    }
}
#[derive(Debug)]
pub struct JoinPathsError;
impl fmt::Display for JoinPathsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("path contains ':'")
    }
}
impl crate::error::Error for JoinPathsError {}
pub fn join_paths<I, T>(paths: I) -> Result<OsString, JoinPathsError>
where
    I: Iterator<Item = T>,
    T: AsRef<OsStr>,
{
    let mut bytes = Vec::new();
    for (i, path) in paths.enumerate() {
        let p = path.as_ref().as_encoded_bytes();
        if p.contains(&b':') {
            return Err(JoinPathsError);
        }
        if i != 0 {
            bytes.push(b':');
        }
        bytes.extend_from_slice(p);
    }
    Ok(unsafe { OsString::from_encoded_bytes_unchecked(bytes) })
}
