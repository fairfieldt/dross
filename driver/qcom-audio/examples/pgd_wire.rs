//! Dump the off-check frames for comparison against the pinned Linux NGD driver.
use qcom_audio::enchilada_slim::{Pgd, check};
use std::io::{Write, stdout};
struct Trace {
    page: u8,
    tid: u8,
}
impl Pgd for Trace {
    type Fault = std::io::Error;
    fn change_page(&mut self, frame: [u8; 6]) -> Result<(), Self::Fault> {
        stdout().write_all(&frame)?;
        self.page = frame[5];
        Ok(())
    }
    fn request(&mut self, make: impl FnOnce(u8) -> [u8; 6]) -> Result<u8, Self::Fault> {
        self.tid += 1;
        let f = make(self.tid);
        stdout().write_all(&f)?;
        Ok(if f[4..] == [8, 128] { self.page } else { 0 })
    }
}
fn main() {
    check(&mut Trace { page: 0, tid: 0 }, 0x19).unwrap();
}
