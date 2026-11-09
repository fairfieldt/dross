use crate::{
    fmt,
    io::{self, BorrowedCursor, IoSlice, IoSliceMut},
};
unsafe extern "C" {
    fn dross_host_pipe_create(reader: *mut usize, writer: *mut usize) -> i32;
    fn dross_host_pipe_clone(id: usize, out: *mut usize) -> i32;
    fn dross_host_pipe_close(id: usize);
    fn dross_host_pipe_read(id: usize, bytes: *mut u8, length: usize) -> isize;
    fn dross_host_pipe_write(id: usize, bytes: *const u8, length: usize) -> isize;
}
pub struct Pipe(pub(crate) usize);
pub(crate) fn error(status: i32) -> io::Error {
    use io::ErrorKind::*;
    match status {
        -1 => Unsupported,
        -2 | -3 | -5 | -7 | -11 => InvalidInput,
        -4 => PermissionDenied,
        -6 | -15 => OutOfMemory,
        -8 => WouldBlock,
        -9 => TimedOut,
        -10 => BrokenPipe,
        -13 => InvalidData,
        -14 => NotFound,
        _ => Other,
    }
    .into()
}
pub fn pipe() -> io::Result<(Pipe, Pipe)> {
    let (mut reader, mut writer) = (0, 0);
    let status = unsafe { dross_host_pipe_create(&mut reader, &mut writer) };
    if status == 0 {
        Ok((Pipe(reader), Pipe(writer)))
    } else {
        Err(error(status))
    }
}
impl Pipe {
    pub fn try_clone(&self) -> io::Result<Self> {
        let mut id = 0;
        let status = unsafe { dross_host_pipe_clone(self.0, &mut id) };
        if status == 0 {
            Ok(Pipe(id))
        } else {
            Err(error(status))
        }
    }
    pub fn read(&self, bytes: &mut [u8]) -> io::Result<usize> {
        let n = unsafe { dross_host_pipe_read(self.0, bytes.as_mut_ptr(), bytes.len()) };
        if n >= 0 {
            Ok(n as usize)
        } else {
            Err(error(n as i32))
        }
    }
    pub fn read_buf(&self, mut cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        let n = self.read(cursor.ensure_init())?;
        cursor.advance_checked(n);
        Ok(())
    }
    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        self.read(
            bufs.iter_mut()
                .find(|b| !b.is_empty())
                .map_or(&mut [], |b| &mut **b),
        )
    }
    pub fn is_read_vectored(&self) -> bool {
        false
    }
    pub fn read_to_end(&self, bytes: &mut Vec<u8>) -> io::Result<usize> {
        let start = bytes.len();
        let mut part = [0; 8192];
        loop {
            let n = self.read(&mut part)?;
            if n == 0 {
                return Ok(bytes.len() - start);
            }
            bytes.extend_from_slice(&part[..n]);
        }
    }
    pub fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        let n = unsafe { dross_host_pipe_write(self.0, bytes.as_ptr(), bytes.len()) };
        if n >= 0 {
            Ok(n as usize)
        } else {
            Err(error(n as i32))
        }
    }
    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        self.write(bufs.iter().find(|b| !b.is_empty()).map_or(&[], |b| &**b))
    }
    pub fn is_write_vectored(&self) -> bool {
        false
    }
}
impl Drop for Pipe {
    fn drop(&mut self) {
        unsafe { dross_host_pipe_close(self.0) };
    }
}
impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pipe").finish_non_exhaustive()
    }
}
