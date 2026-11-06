use dross_rt::{Handle, sys};
pub struct Execution(Handle);
impl Execution {
    pub fn adopt(handle: Handle) -> Self {
        Self(handle)
    }
    pub fn handle(&self) -> Handle {
        self.0
    }
}
impl Drop for Execution {
    fn drop(&mut self) {
        let _ = sys::close(self.0);
    }
}
impl Execution {
    /// Read the immutable native FP image; mutation still requires a different
    /// execution capability, so an untrusted signal frame cannot forge state.
    pub fn read_state(&self, bytes: &mut [u8]) -> Result<(), dross_abi::Error> {
        sys::execution_read(self.0, 0, bytes)
    }
}
