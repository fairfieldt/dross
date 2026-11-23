//! Bake the small set of labels into the keyboard. No shaper or font is needed in the input process.
use oscar_text::{Style, TextSystem};
use std::{env, fmt::Write, fs, path::PathBuf};
fn main() {
    let mut fonts = TextSystem::new(1 << 20);
    for font in [
        include_bytes!("../fonts/NotoSans-Regular.ttf").as_slice(),
        include_bytes!("../fonts/NotoSansSymbols2-Regular.ttf").as_slice(),
    ] {
        fonts.register(font);
    }
    let mut data = Vec::new();
    let mut table = String::new();
    for label in (33u8..=126).map(|b| char::from(b).to_string()).chain(
        [
            "⇧", "⌫", "ABC", "123", "Done", "Next", "Search", "Send", "Go", "Esc", "Tab", "Ctrl",
            "Alt", "Cmd",
        ]
        .map(String::from),
    ) {
        let style = Style {
            size: if label.chars().count() == 1 { 18 } else { 13 },
            ..Default::default()
        };
        let layout = fonts.layout(&label, &style, None);
        let (w, h) = (layout.width(), layout.height());
        let offset = data.len();
        data.resize(offset + (w * h) as usize, 0);
        fonts.paint(&layout, 0, 0, |g| {
            for y in 0..g.height {
                for x in 0..g.width {
                    let (dx, dy) = (g.x + x as i32, g.y + y as i32);
                    if (0..w as i32).contains(&dx) && (0..h as i32).contains(&dy) {
                        let px = &mut data[offset + dy as usize * w as usize + dx as usize];
                        *px = (*px).max(g.coverage[(y * g.width + x) as usize]);
                    }
                }
            }
        });
        writeln!(table, "{label:?} => Some(&({w}, {h}, {offset})),").unwrap();
    }
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(dir.join("labels.a8"), data).unwrap();
    fs::write(dir.join("labels.rs"), format!("pub const DATA: &[u8] = include_bytes!(\"labels.a8\");\npub fn lookup(label: &str) -> Option<&'static (u32,u32,usize)> {{ match label {{ {table} _ => None }} }}")).unwrap();
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../fonts/NotoSans-Regular.ttf");
    println!("cargo:rerun-if-changed=../fonts/NotoSansSymbols2-Regular.ttf");
}
