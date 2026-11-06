use alloc::vec::Vec;
use dross_rt::sys;
pub fn read_record(cursor: &mut u64) -> Option<Vec<u8>> {
    let h = crate::mem::system_handle()?;
    let mut bytes = [0; 4096];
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
    )
    .ok()?;
    Some(bytes[..n as usize].to_vec())
}
