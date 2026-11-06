use crate::object::Cap;
use alloc::sync::Arc;
use dross_abi::Error;
use dross_rt::{Handle, sys};
use crate::compat::lock::Mutex;
static SYSTEM: Mutex<Option<Arc<Cap>>> = Mutex::new(None);
pub fn initialize(handle: Handle) -> Result<(), Error> {
    *SYSTEM.lock() = Some(Cap::adopt(handle)?);
    Ok(())
}
pub fn system_handle() -> Option<Handle> {
    SYSTEM.lock().as_ref().and_then(|c| c.handle().ok())
}
pub fn info() -> [u64; 4] {
    let mut words = [0; 4];
    if let Some(h) = system_handle() {
        let _ = sys::raw(91, [h.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0]);
    }
    words
}
pub fn total_bytes() -> u64 {
    info()[0]
}
pub fn free_bytes() -> u64 {
    info()[1]
}
