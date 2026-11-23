use oscar_desktop::{
    canvas::Canvas,
    input::{EditCommand, EnterAction, InputOptions, Purpose},
};
use oscar_keyboard::{Action, Keyboard, Output};

#[test]
fn phone_cells_fill_each_thumb_area_and_edges_type() {
    for (w, h) in [(360, 760), (360, 780), (760, 360), (780, 360)] {
        let mut k = Keyboard::new(w, h);
        let portrait = w < h;
        assert_eq!(k.height, if portrait { 184 } else { 140 });
        assert_eq!(k.class().strip(true), 24);
        assert!(!k.keys.iter().any(|c| c.action == Action::Hide));
        let mut coverage = vec![0u8; (w * k.height) as usize];
        for key in &k.keys {
            assert_eq!(key.cell.intersect(key.rect), key.rect);
            for y in key.cell.y..key.cell.y + key.cell.h as i32 {
                for x in key.cell.x..key.cell.x + key.cell.w as i32 {
                    coverage[y as usize * w as usize + x as usize] += 1;
                }
            }
        }
        for (i, n) in coverage.into_iter().enumerate() {
            let x = i as u32 % w;
            assert_eq!(n, u8::from(portrait || x < 200 || x >= w - 200), "{x}");
        }
        if portrait {
            for (x, y, c) in [(0, 0, 'q'), (1, 54, 'a'), (359, 54, 'l')] {
                k.down(1, x, y, 0);
                assert_eq!(
                    k.up(1, x, y, 1),
                    [Output::Edit(EditCommand::Commit(c.to_string()))]
                );
            }
        }
        for purpose in [
            Purpose::Number,
            Purpose::Phone,
            Purpose::Terminal,
            Purpose::Code,
            Purpose::Url,
            Purpose::Email,
        ] {
            k.context(InputOptions {
                purpose,
                ..Default::default()
            });
            assert_eq!(
                k.height,
                if portrait { 184 } else { 140 }
                    + if matches!(purpose, Purpose::Terminal | Purpose::Code) {
                        34
                    } else {
                        0
                    }
            );
            if matches!(purpose, Purpose::Number | Purpose::Phone) {
                for digit in '0'..='9' {
                    assert!(
                        k.keys
                            .iter()
                            .any(|key| key.action == Action::Character(digit))
                    );
                }
                assert!(
                    !k.keys
                        .iter()
                        .any(|key| key.action == Action::Character('q'))
                );
            } else {
                let extra = match purpose {
                    Purpose::Url => '/',
                    Purpose::Email => '@',
                    _ => '\'',
                };
                for c in [',', extra] {
                    assert!(k.keys.iter().any(|key| key.action == Action::Character(c)));
                }
            }
        }
    }
}

#[test]
fn phone_faces_and_labels_render() {
    for (w, h) in [(360, 780), (780, 360)] {
        let mut k = Keyboard::new(w, h);
        let mut signatures = Vec::new();
        for (name, purpose, shift, symbols, action) in [
            ("text", Purpose::Text, false, false, EnterAction::Newline),
            ("shift", Purpose::Text, true, false, EnterAction::Newline),
            ("symbols", Purpose::Text, false, true, EnterAction::Newline),
            ("number", Purpose::Phone, false, false, EnterAction::Done),
            (
                "terminal",
                Purpose::Terminal,
                false,
                false,
                EnterAction::Newline,
            ),
            ("search", Purpose::Text, false, false, EnterAction::Search),
        ] {
            k.context(InputOptions {
                purpose,
                action,
                ..Default::default()
            });
            k.caps = shift;
            k.symbols = symbols;
            k.layout();
            let mut c = Canvas::new(w, k.height).unwrap();
            k.paint(&mut c);
            let mut sig = 0xcbf29ce484222325u64;
            for &pixel in c.pixels() {
                for b in pixel.to_le_bytes() {
                    sig = (sig ^ u64::from(b)).wrapping_mul(0x100000001b3);
                }
            }
            signatures.push(sig);
            if let Ok(dir) = std::env::var("OSCAR_KEYBOARD_PICTURES") {
                let mut image = Vec::new();
                for &p in c.pixels() {
                    image.extend([(p >> 16) as u8, (p >> 8) as u8, p as u8]);
                }
                let file = std::fs::File::create(format!("{dir}/{w}-{name}.png")).unwrap();
                let mut encoder = png::Encoder::new(file, w, k.height);
                encoder.set_color(png::ColorType::Rgb);
                encoder.set_depth(png::BitDepth::Eight);
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(&image)
                    .unwrap();
            }
        }
        let expected = if w == 360 {
            [
                0x662ffdc5dbb4e45,
                0x42096c9c0711d1f7,
                0x82a1c6adf34d109d,
                0x9b270f919df4bd12,
                0x6ebef65aaca7d74,
                0x96e63cacd09a1d3f,
            ]
        } else {
            [
                0x61e2b76dd9404eb,
                0x9dbfb279484cec61,
                0xef72c535285b592a,
                0x9343ad2b2aebabb8,
                0xb52907e0845f9ca2,
                0xeeaa5c00b02d91f9,
            ]
        };
        assert_eq!(signatures, expected);
    }
}
