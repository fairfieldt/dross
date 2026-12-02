//! Render the actual application through the toolkit's headless backend.
use oscar_ui::{Headless, Scale, Ui, UiOptions};
use std::io::Write;
fn main() {
    let mut text = oscar_text::TextSystem::new(4 << 20);
    text.register(include_bytes!("../../fonts/NotoSans-Regular.ttf"));
    text.register(include_bytes!("../../fonts/texgyretermes-regular.otf"));
    let mut ui = Ui::open(
        Headless::default(),
        UiOptions {
            width: 720,
            height: 800,
            scale: Scale::ONE,
            text,
            intl: oscar_intl::Intl::new(&["en"]),
        },
    )
    .unwrap();
    let app = oscar_lichess::App::build(&mut ui);
    if std::env::args().any(|arg| arg == "--flipped") {
        ui.update(app.board, |board, _| board.set_rotated(true));
    }
    ui.frame().unwrap();
    let mut file =
        std::fs::File::create(std::env::args().nth(1).expect("output PPM path")).unwrap();
    write!(file, "P6\n720 800\n255\n").unwrap();
    for p in ui.canvas().pixels() {
        file.write_all(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8])
            .unwrap();
    }
}
