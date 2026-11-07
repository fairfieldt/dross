//! What a key costs in Six on this machine: `cargo run --release -p oscar-six --example six_cost`. See `six::cost`. For the native
//! build, which is what matters, `ui-native/test-qemu.py --six-cost` runs the same code under dross.
use oscar_text::TextSystem;
use std::{fs, path::Path, sync::OnceLock, time::Instant};

fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

fn main() {
    let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fonts");
    let mut text = TextSystem::new(4 << 20);
    for font in ["NotoSans-Regular.ttf", "NotoSansMono-Regular.ttf"] {
        let bytes = fs::read(fonts.join(font)).unwrap();
        text.register(Box::leak(bytes.into_boxed_slice()));
    }
    oscar_six::cost::run(text, now, &mut |line| print!("{line}"));
}
