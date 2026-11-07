//! Six's window in each language, compared by hash with what was accepted after looking at it. To accept a change:
//! `UPDATE_GOLDENS=1 cargo test -p oscar-six --test golden`. Each run writes what it drew to `target/six-actual`, where a failure
//! can be compared with `golden`. `en-XA` shows what's hardcoded or cut off, and `ar-XB` what doesn't mirror: a code view doesn't,
//! as code runs left to right whatever the language around it.
mod common;
use common::World;
use oscar_ui::Mods;
use std::{env, fs, path::Path};

const RUST: &str = "//! A module.\n\n/// Adds them.\nfn add(a: i32, b: i32) -> i32 {\n    let text = \"sum\";\n    println!(\"{text}: {}\", a + b); // says it\n    a + b /* and returns it */\n}\n\n#[derive(Debug)]\nstruct Point<'a> {\n    name: &'a str,\n    x: f64,\n}\n";
const UNICODE: &str = "// مرحبا x = 1\nlet han = \"日本語\"; // Japanese\nlet thai = \"ภาษาไทย\";\ne\u{301}tude \u{1F600} ok\n\tsafe\u{202E}evil\u{202C}code();\nend\u{7}bell\ncrlf\r\n";

type Scene = fn(&mut World);

fn code(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys("jjjwl");
}
fn insert(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys("jjjjoA new line");
}
fn visual_char(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys("3jwvj$");
}
fn visual_line(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys("3jVjj");
}
fn visual_block(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys("3jw<C-v>jjll");
}
fn unicode(world: &mut World) {
    world.open("unicode.rs", UNICODE);
    world.keys("jfl");
}
fn visual_unicode(world: &mut World) {
    world.open("unicode.rs", UNICODE);
    world.keys("v2jll");
}
fn tabs(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys(":tabnew b.c<CR>iint main(void) { return 0; }<Esc>");
}
fn splits(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys(":vs<CR>:sp<CR>");
}
fn search(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys(":set hls<CR>/a<CR>");
}
fn command(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys(":%s/add/plus/");
}
fn message(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys("/nothing here<CR>");
}
fn long_line(world: &mut World) {
    let line = "word ".repeat(100);
    world.open("long.txt", &format!("{line}\nshort\n"));
    world.keys("$");
}
fn composing(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys("ji");
    let preedit = oscar_ui::Preedit { utf8: String::from("かな"), cursor: Some(6), segments: vec![oscar_ui::PreeditSegment { len: 6, emphasis: false }] };
    world.ui.preedit(&preedit);
    world.settle();
}
fn asking(world: &mut World) {
    world.open("add.rs", RUST);
    world.keys("x");
    world.ui.input(oscar_ui::Input::press(oscar_ui::Key::Character('w'), Mods(Mods::SUPER)));
    world.settle();
}

const SCENES: &[(&str, Scene)] = &[
    ("code", code),
    ("insert", insert),
    ("visual-char", visual_char),
    ("visual-line", visual_line),
    ("visual-block", visual_block),
    ("unicode", unicode),
    ("visual-unicode", visual_unicode),
    ("tabs", tabs),
    ("splits", splits),
    ("search", search),
    ("command", command),
    ("message", message),
    ("long-line", long_line),
    ("composing", composing),
    ("asking", asking),
];
const LOCALES: &[&str] = &["en", "en-XA", "ar-XB"];

fn hash(pixels: &[u32]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for pixel in pixels {
        hash = (hash ^ u64::from(*pixel)).wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn write_png(path: &Path, width: u32, height: u32, pixels: &[u32]) {
    let file = fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    writer.write_image_data(&bytes).unwrap();
}

#[test]
fn window_matches_goldens() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let golden = root.join("golden");
    let actual = root.parent().unwrap().join("target/six-actual");
    fs::create_dir_all(&actual).unwrap();
    let update = env::var_os("UPDATE_GOLDENS").is_some();
    let expected = fs::read_to_string(golden.join("manifest.txt")).unwrap_or_default();
    let mut manifest = String::new();
    let mut failures = Vec::new();
    for (name, scene) in SCENES {
        for locale in LOCALES {
            let mut world = World::sized(640, 320, locale);
            scene(&mut world);
            world.ui.frame().unwrap();
            let canvas = world.ui.canvas();
            let (width, height) = (canvas.width(), canvas.height());
            // What reached the backend through damage is what a full paint would show.
            assert_eq!(world.ui.backend().pixels, canvas.pixels(), "{name} in {locale}: stale pixels");
            let line = format!("{name}-{locale} {width} {height} {:016x}\n", hash(canvas.pixels()));
            write_png(&actual.join(format!("{name}-{locale}.png")), width, height, canvas.pixels());
            // Pictures of the first language are kept. The manifest covers them all.
            if update && *locale == LOCALES[0] {
                write_png(&golden.join(format!("{name}-{locale}.png")), width, height, canvas.pixels());
            } else if !update && !expected.lines().any(|l| l == line.trim_end()) {
                failures.push(format!("{name}-{locale}"));
            }
            manifest.push_str(&line);
        }
    }
    if update {
        fs::write(golden.join("manifest.txt"), manifest).unwrap();
    }
    assert!(failures.is_empty(), "changed: {failures:?}; compare target/six-actual with six/golden");
}
