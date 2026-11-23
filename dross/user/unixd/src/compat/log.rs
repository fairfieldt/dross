use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::{
    Error,
    log_record::{self, HEADER_BYTES, Header, kmsg},
};
use dross_rt::sys;

/// Kept for rolling back the kernel while using an updated Unixd.
static LEGACY_KERNEL: AtomicBool = AtomicBool::new(false);

pub fn read_record(cursor: &mut u64) -> Option<Vec<u8>> {
    let system = crate::mem::system_handle()?;
    for size in [4096, log_record::MAX_RECORD_BYTES] {
        let mut bytes = alloc::vec![0; size];
        if !LEGACY_KERNEL.load(Ordering::Relaxed) {
            match sys::log_read_record(system, cursor, &mut bytes) {
                Ok(record) => {
                    let header = record.header;
                    return Some(render_kmsg(bytes, header));
                }
                Err(Error::BadSyscall) => LEGACY_KERNEL.store(true, Ordering::Relaxed),
                Err(Error::OutOfRange) => continue,
                Err(_) => return None,
            }
        }
        match sys::log_read_kmsg(system, cursor, &mut bytes) {
            Ok(record) => {
                let length = record.len();
                bytes.truncate(length);
                return Some(bytes);
            }
            Err(Error::OutOfRange) => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Present one native record using the original Unix delimiters and newline.
pub(crate) fn render_kmsg(mut bytes: Vec<u8>, header: Header) -> Vec<u8> {
    let mut prefix = [0; kmsg::MAX_PREFIX];
    let prefix = kmsg::prefix(header, &mut prefix);
    let text = header.text_bytes as usize;
    let size = prefix.len() + text + 1;
    bytes.resize(size.max(HEADER_BYTES + text), 0);
    bytes.copy_within(HEADER_BYTES..HEADER_BYTES + text, prefix.len());
    bytes[..prefix.len()].copy_from_slice(prefix);
    bytes[size - 1] = b'\n';
    bytes.truncate(size);
    bytes
}
