//! Host-only oracle consumer; the channel below is an in-memory capture.
use qcom_audio::{
    Result,
    afe::{I2sConfig, Port},
    apr::{Endpoint, Transport},
};
struct Capture;
impl Transport for Capture {
    fn now_us(&self) -> u64 {
        0
    }
    fn send(&mut self, b: &[u8], _: u64) -> Result<()> {
        for x in b {
            print!("{x:02x}");
        }
        println!();
        Ok(())
    }
    fn receive(&mut self, _: &mut [u8], _: u64) -> Result<Option<usize>> {
        Ok(None)
    }
}
fn main() {
    // SAFETY: this oracle has no hardware/transport side effects or owners.
    let e = unsafe { Endpoint::from_qualified_channel(Capture, ()) };
    let mut p = Port::new(e, 0x1006).unwrap();
    p.configure(I2sConfig::oneplus6_speaker_48k16()).unwrap();
}
