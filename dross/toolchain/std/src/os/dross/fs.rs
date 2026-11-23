//! Operations on the delegated native filesystem.
use crate::path::Path;
use crate::fs::File;
use crate::io;
use crate::sys::AsInner;

/// Create a symbolic link containing the supplied target path.
#[stable(feature = "dross_os", since = "1.99.1")]
pub fn symlink<P: AsRef<Path>, Q: AsRef<Path>>(target: P, link: Q) -> io::Result<()> {
    crate::sys::fs::symlink(target.as_ref(), link.as_ref())
}

/// Read an opened native file without modifying its shared stream cursor.
#[stable(feature = "dross_os", since = "1.99.1")]
pub trait FileExt {
    /// Read up to `buf.len()` bytes at an absolute offset. Short reads and EOF
    /// follow `Read` semantics; this call never seeks the open description.
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;

    /// Fill the whole buffer at an absolute offset, or return the read error or
    /// `UnexpectedEof`. The file's shared cursor remains unchanged on failure.
    #[stable(feature = "dross_os", since = "1.99.1")]
    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        if offset.checked_add(buf.len() as u64).is_none() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        while !buf.is_empty() {
            match self.read_at(buf, offset) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(count) => {
                    offset = offset
                        .checked_add(count as u64)
                        .ok_or(io::ErrorKind::InvalidInput)?;
                    buf = &mut buf[count..];
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

#[stable(feature = "dross_os", since = "1.99.1")]
impl FileExt for File {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.as_inner().read_at(buf, offset)
    }
}
