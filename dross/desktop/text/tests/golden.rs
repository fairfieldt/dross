//! Every corpus case must match its golden hash. To accept a change after looking at it:
//! `UPDATE_GOLDENS=1 cargo test -p oscar-text --test golden`.
use oscar_text::{TextSystem, corpus};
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
fn load(path: &str) -> &'static [u8] {
    let file = desktop().join(path);
    let bytes = fs::read(&file)
        .unwrap_or_else(|_| panic!("{} missing; run fonts/fetch.sh", file.display()));
    Box::leak(bytes.into_boxed_slice())
}
fn write_png(path: &Path, image: &corpus::Image) {
    let file = fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, image.width, image.height);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header().unwrap();
    let dark: Vec<u8> = image.coverage.iter().map(|c| 255 - c).collect();
    writer.write_image_data(&dark).unwrap();
}

/// Every case in two columns, at 1:1 pixels, for review.
fn write_sheet(path: &Path, images: &[corpus::Image]) {
    const COLUMN: u32 = 480;
    let half = images.len().div_ceil(2);
    let height = images
        .chunks(half)
        .map(|c| c.iter().map(|i| i.height).sum::<u32>())
        .max()
        .unwrap();
    let mut coverage = vec![0u8; (COLUMN * 2 * height) as usize];
    for (index, column) in images.chunks(half).enumerate() {
        let mut y = 0;
        for image in column {
            for row in 0..image.height {
                for x in 0..image.width.min(COLUMN) {
                    let at = (y + row) * COLUMN * 2 + index as u32 * COLUMN + x;
                    coverage[at as usize] = image.coverage[(row * image.width + x) as usize];
                }
            }
            y += image.height;
        }
    }
    write_png(
        path,
        &corpus::Image {
            width: COLUMN * 2,
            height,
            coverage,
        },
    );
}

#[test]
fn corpus_matches_goldens() {
    let mut system = TextSystem::new(4 << 20);
    for font in FONTS {
        assert!(
            !system.register(load(font)).is_empty(),
            "{font} has no faces"
        );
    }
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("golden");
    let update = env::var_os("UPDATE_GOLDENS").is_some();
    let actual_dir = desktop().join("target/text-actual");
    fs::create_dir_all(&actual_dir).unwrap();
    let expected = fs::read_to_string(golden.join("manifest.txt")).unwrap_or_default();
    let mut manifest = String::new();
    let mut failures = Vec::new();
    let mut sheet = Vec::new();
    for case in corpus::CASES {
        let image = corpus::render(&mut system, case);
        assert!(
            image.coverage.iter().any(|c| *c != 0) || case.name == "none",
            "{} drew nothing",
            case.name
        );
        let line = corpus::manifest_line(case.name, &image);
        write_png(&actual_dir.join(format!("{}.png", case.name)), &image);
        if update {
            write_png(&golden.join(format!("{}.png", case.name)), &image);
        } else if !expected.lines().any(|l| l == line.trim_end()) {
            failures.push(case.name);
        }
        manifest.push_str(&line);
        sheet.push(image);
    }
    write_sheet(&actual_dir.join("sheet.png"), &sheet);
    if update {
        fs::write(golden.join("manifest.txt"), manifest).unwrap();
    }
    assert!(
        failures.is_empty(),
        "changed: {failures:?}; compare target/text-actual with text/golden"
    );
}
