use alloc::vec::Vec;
use dross_rt::sys;
/// Most records fit the first buffer. A longer one (a program's line may be 8 KiB) is read again with room for the
/// whole ring: the kernel leaves the cursor at a record that does not fit, so every reader would stop there.
pub fn read_record(cursor: &mut u64) -> Option<Vec<u8>> {
    let h = crate::mem::system_handle()?;
    for size in [4096, 1 << 20] {
        let mut bytes = alloc::vec![0; size];
        let n = sys::raw(
            90,
            [
                h.0 as u64,
                cursor as *mut u64 as u64,
                bytes.as_mut_ptr() as u64,
                bytes.len() as u64,
                0,
                0,
            ],
        );
        match n {
            Ok(n) => {
                bytes.truncate(n as usize);
                return Some(bytes);
            }
            Err(dross_abi::Error::OutOfRange) => continue,
            Err(_) => return None,
        }
    }
    None
}
