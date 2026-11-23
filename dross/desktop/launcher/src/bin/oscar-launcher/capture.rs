//! The launcher alone can ask windowd for a screenshot. Its reply and file service are private.
use super::{Desktop, Directory, Duration, Deadline, ENDPOINT_RIGHTS, FILES, FileError, sys};
use alloc::string::String;
use dross_rt::{abi::vm, owned::Channel};

impl Desktop<'_> {
    pub(super) fn screenshot(&mut self, hidden: u32) -> Result<String, FileError> {
        let (ours, theirs) = Channel::pair().map_err(|_| FileError::Failed)?;
        let mut request = *b"SNAP0000";
        request[4..].copy_from_slice(&hidden.to_le_bytes());
        sys::channel_write(self.windowd, &request, &[theirs.as_handle().as_raw()]).map_err(|_| FileError::Failed)?;
        theirs.into_raw();
        let mut reply = ours.receive(Deadline::from_now(Duration::from_secs(3))).map_err(|_| FileError::Failed)?;
        let data = reply.bytes();
        if data.len() != 12 || data[..4] != *b"SHOT" || reply.handle_count() != 1 { return Err(FileError::Failed); }
        let width = u32::from_le_bytes(data[4..8].try_into().unwrap());
        let height = u32::from_le_bytes(data[8..12].try_into().unwrap());
        let count = (width as usize).checked_mul(height as usize).filter(|n| *n > 0 && *n <= oscar_image::MAX_FILE / 4)
            .ok_or(FileError::TooLarge)?;
        let memory = reply.take_handle(0).ok_or(FileError::Failed)?.try_into_memory().map_err(|_| FileError::Failed)?;
        let size = memory.size().map_err(|_| FileError::Failed)?;
        if count as u64 * 4 > size { return Err(FileError::Failed); }
        let map = memory.map(0, size, vm::READ).map_err(|_| FileError::Failed)?;
        // SAFETY: windowd created the snapshot, unmapped its only writer, and transferred the backing.
        // The read mapping remains live and covers the checked count of aligned native-endian u32s.
        let pixels = unsafe { core::slice::from_raw_parts(map.as_ptr().cast::<u32>(), count) };
        let until = Deadline::from_now(Duration::from_secs(5));
        let connection = self.services.as_mut().ok_or(FileError::NotFound)?.connect(FILES.1, FILES.2, ENDPOINT_RIGHTS, until)
            .map_err(|_| FileError::Failed)?;
        let mut home = Directory::new(connection.endpoint)?;
        match home.create_directory("Pictures", until) { Ok(()) | Err(FileError::Exists) => (), Err(e) => return Err(e) }
        let mut pictures = home.open_directory("Pictures", true, until)?;
        oscar_image::save::picture(&mut pictures, "Screenshot", width, height, pixels)
    }
}
