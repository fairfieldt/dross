use oscar_text::TextSystem;
use std::{fs, path::Path, sync::OnceLock, time::Instant};
fn clock() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}
fn main() {
    oscar_typing_cost::run(
        || {
            let mut text = TextSystem::new(4 << 20);
            for name in ["NotoSans-Regular.ttf", "NotoSansMono-Regular.ttf"] {
                text.register(Box::leak(
                    fs::read(
                        Path::new(env!("CARGO_MANIFEST_DIR"))
                            .join("../fonts")
                            .join(name),
                    )
                    .unwrap()
                    .into_boxed_slice(),
                ));
            }
            (oscar_typing_cost::headless(), text)
        },
        clock,
        false,
        |s| println!("{s}"),
    );
}
