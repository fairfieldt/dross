use crate::io::{self, Read, Write};
use crate::sys::pal;
pub struct Stdin;
pub struct Stdout;
pub type Stderr = Stdout;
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
impl Read for Stdin {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
impl Write for Stdout {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = unsafe { pal::dross_host_write(bytes.as_ptr(), bytes.len()) };
        if n == -2 {
            Err(io::ErrorKind::WouldBlock.into())
        } else if n < 0 {
            Err(io::ErrorKind::BrokenPipe.into())
        } else {
            Ok(n as usize)
        }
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
    Some(Stdout)
}
