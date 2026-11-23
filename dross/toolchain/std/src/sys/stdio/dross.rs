use crate::io::{self, Read, Write};
unsafe extern "C" {
    fn dross_host_stdio(fd: usize, bytes: *mut u8, length: usize) -> isize;
}
pub struct Stdin;
pub struct Stdout;
pub struct Stderr;
impl Stdin {
    pub const fn new() -> Self {
        Self
    }
}
impl Stdout {
    pub const fn new() -> Self {
        Self
    }
}
impl Stderr {
    pub const fn new() -> Self {
        Self
    }
}
fn result(n: isize) -> io::Result<usize> {
    if n >= 0 {
        Ok(n as usize)
    } else if n < -256 {
        Err(crate::sys::fs::error((-256 - n) as i32))
    } else {
        Err(crate::sys::pipe::error(n as i32))
    }
}
impl Read for Stdin {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        result(unsafe { dross_host_stdio(0, bytes.as_mut_ptr(), bytes.len()) })
    }
}
impl Write for Stdout {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        result(unsafe { dross_host_stdio(1, bytes.as_ptr().cast_mut(), bytes.len()) })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Write for Stderr {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        result(unsafe { dross_host_stdio(2, bytes.as_ptr().cast_mut(), bytes.len()) })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
pub const STDIN_BUF_SIZE: usize = 4096;
pub fn is_ebadf(_: &io::Error) -> bool {
    false
}
pub fn panic_output() -> Option<Stderr> {
    Some(Stderr)
}
