//! Every scene must match its golden. The frames the backend received must match a full repaint,
//! so damage tracking can't leave stale pixels. To accept a change after looking at it:
//! `UPDATE_GOLDENS=1 cargo test -p oscar-ui-gallery --test golden`.
use oscar_ui::{Headless, TextSystem};
use oscar_ui_gallery::{SCENES, manifest_line, play};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const FONTS: &[&str] = &[
    "fonts/NotoSans-Regular.ttf",
    "fonts/NotoSansMono-Regular.ttf",
    "fonts/NotoSansArabic-Regular.ttf",
    "fonts/NotoSansHebrew-Regular.ttf",
    "fonts/NotoSansDevanagari-Regular.ttf",
    "fonts/NotoSansThai-Regular.ttf",
    "target/fonts/NotoSansCJKjp-Regular.otf",
];

fn desktop() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}
fn text() -> TextSystem {
    let mut system = TextSystem::new(4 << 20);
    for font in FONTS {
        let file = desktop().join(font);
        let bytes = fs::read(&file)
            .unwrap_or_else(|_| panic!("{} missing; run fonts/fetch.sh", file.display()));
        assert!(
            !system
                .register(Box::leak(bytes.into_boxed_slice()))
                .is_empty()
        );
    }
    system
}
fn write_png(path: &Path, width: u32, height: u32, pixels: &[u32]) {
    let file = fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    let bytes: Vec<u8> = pixels
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    writer.write_image_data(&bytes).unwrap();
}

#[test]
fn scenes_match_goldens() {
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("golden");
    let update = env::var_os("UPDATE_GOLDENS").is_some();
    let actual = desktop().join("target/ui-actual");
    fs::create_dir_all(&actual).unwrap();
    let expected = fs::read_to_string(golden.join("manifest.txt")).unwrap_or_default();
    let mut manifest = String::new();
    let mut failures = Vec::new();
    for scene in SCENES {
        let (ui, _) = play(Headless::default(), text(), scene).unwrap();
        let canvas = ui.canvas();
        let (width, height) = (canvas.width(), canvas.height());
        // What reached the backend through damage is what a full paint would show.
        assert_eq!(
            ui.backend().pixels,
            canvas.pixels(),
            "{}: stale pixels",
            scene.name
        );
        let line = manifest_line(scene.name, width, height, canvas.pixels());
        write_png(
            &actual.join(format!("{}.png", scene.name)),
            width,
            height,
            canvas.pixels(),
        );
        if update {
            write_png(
                &golden.join(format!("{}.png", scene.name)),
                width,
                height,
                canvas.pixels(),
            );
        } else if !expected.lines().any(|l| l == line.trim_end()) {
            failures.push(scene.name);
        }
        manifest.push_str(&line);
    }
    if update {
        fs::write(golden.join("manifest.txt"), manifest).unwrap();
    }
    assert!(
        failures.is_empty(),
        "changed: {failures:?}; compare target/ui-actual with ui-gallery/golden"
    );
}
