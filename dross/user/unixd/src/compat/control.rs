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
