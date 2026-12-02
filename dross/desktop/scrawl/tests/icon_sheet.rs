//! Pictures of Scrawl's toolbars at 125%, 150% and 175% with each way of drawing icons at a fractional scale, for
//! choosing one. Not a check: `cargo test -p oscar-scrawl --test icon_sheet -- --ignored` writes them to
//! `target/icon-sheet`. Its own test binary, as the way icons are drawn is set for the whole process.
use oscar_intl::Intl;
use oscar_scrawl::{HEIGHT, Scrawl, WIDTH, spell::Dictionary};
use oscar_text::TextSystem;
use oscar_ui::{
    Event, Headless, Role, Scale, Ui, UiOptions,
    widgets::{IconArt, compare_icon_art},
};
use std::{fs, path::Path};

fn desktop() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
}

fn leak(path: &Path) -> &'static [u8] {
    Box::leak(fs::read(path).unwrap().into_boxed_slice())
}

#[test]
#[ignore = "writes pictures to look at"]
fn icon_options_sheet() {
    let out = desktop().join("target/icon-sheet");
    fs::create_dir_all(&out).unwrap();
    for (art, name) in [(IconArt::Whole, "a"), (IconArt::Nearest, "b"), (IconArt::Coverage, "c"), (IconArt::Snapped, "d"), (IconArt::SnappedJoined, "e")] {
        compare_icon_art(art);
        for (n, percent) in [(150, 125), (180, 150), (210, 175)] {
            let scale = Scale::from_120ths(n);
            let mut text = TextSystem::new(4 << 20);
            for font in ["NotoSans-Regular.ttf", "texgyretermes-regular.otf"] {
                text.register(leak(&desktop().join("fonts").join(font)));
            }
            let options = UiOptions {
                width: scale.size(WIDTH),
                height: scale.size(HEIGHT),
                scale,
                text,
                intl: Intl::new(&["en"]),
            };
            let mut ui = Ui::open(Headless::default(), options).unwrap();
            let words = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/en-words.txt");
            let mut app = Scrawl::build(&mut ui, Dictionary::new(leak(&words)));
            app.started(&mut ui, None);
            loop {
                let now = ui.backend().clock;
                match ui.wait(now).unwrap() {
                    Event::Timeout => break,
                    event => {
                        app.handle(&mut ui, event);
                    }
                }
            }
            ui.frame().unwrap();
            // From the top of the first toolbar to the bottom of the second.
            let described = ui.describe();
            let buttons: Vec<_> = described.iter().filter(|i| i.role == Role::Button && i.rect.y > 10).collect();
            let top = buttons.iter().map(|i| i.rect.y).min().unwrap() - 2;
            let bottom = buttons.iter().filter(|i| i.rect.y < top + 60).map(|i| i.rect.y + i.rect.h as i32).max().unwrap() + 2;
            let (y0, y1) = (scale.position(top), scale.position(bottom));
            let canvas = ui.canvas();
            let width = canvas.width();
            let rows = &canvas.pixels()[y0 as usize * width as usize..y1 as usize * width as usize];
            let bytes: Vec<u8> = rows.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
            let file = fs::File::create(out.join(format!("{name}-{percent}.png"))).unwrap();
            let mut encoder = png::Encoder::new(file, width, (y1 - y0) as u32);
            encoder.set_color(png::ColorType::Rgb);
            encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
        }
    }
    compare_icon_art(IconArt::Whole);
}
