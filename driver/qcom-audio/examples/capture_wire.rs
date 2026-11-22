//! Host-only bytes for the original R11 C definition comparison.
use qcom_audio::capture_stream::{Period, Source, open};
use std::io::{self, Write};
fn main() -> io::Result<()> {
    let mut w = io::stdout().lock();
    w.write_all(&open())?;
    for source in [Source::BuiltIn, Source::HandsFree] {
        w.write_all(&source.encoder())?;
        w.write_all(&Period::new(source, 0x10000, 7, 1).unwrap().read())?;
    }
    Ok(())
}
