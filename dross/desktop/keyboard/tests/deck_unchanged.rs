//! The Deck's keyboard, pinned. This is the proof that the phone redesign in `PHONE.md` leaves
//! `Large` alone, so it is committed on its own, before any of that work, and nothing in it may
//! change afterwards: the case list, the snapshot and the hashes all describe the Deck as it is.
//!
//! The snapshot holds every key's label, action and rectangle; the hashes are of the painted panel.
//! Both cover both Deck geometries, every page (letters, latched Shift, and the two symbol pages)
//! and every purpose, plus every Enter word, since the word is drawn on the key.
//!
//! To re-record after a deliberate change to the Deck:
//! `UPDATE_DECK_GOLDEN=1 timeout 900 cargo test -p oscar-keyboard --test deck_unchanged`
//! which writes the pictures it hashed to `desktop/target/keyboard-actual/`. Look at them first.
use oscar_desktop::{
    canvas::Canvas,
    input::{EnterAction, InputOptions, Purpose},
    protocol::Mods,
};
use oscar_keyboard::Keyboard;
use std::{collections::BTreeSet, env, fs, path::Path};

/// The Deck's two geometries, landscape and portrait.
const SCREENS: [(u32, u32); 2] = [(1280, 800), (800, 1280)];
const PURPOSES: [Purpose; 7] = [
    Purpose::Text,
    Purpose::Email,
    Purpose::Url,
    Purpose::Number,
    Purpose::Phone,
    Purpose::Code,
    Purpose::Terminal,
];
const ACTIONS: [EnterAction; 6] = [
    EnterAction::Newline,
    EnterAction::Done,
    EnterAction::Next,
    EnterAction::Search,
    EnterAction::Send,
    EnterAction::Go,
];
/// name, whether the symbols page is up, whether Shift is latched.
const PAGES: [(&str, bool, bool); 4] = [
    ("letters", false, false),
    ("shift", false, true),
    ("symbols", true, false),
    ("symbols-shift", true, true),
];

fn deck(
    width: u32,
    height: u32,
    purpose: Purpose,
    action: EnterAction,
    symbols: bool,
    shift: bool,
) -> Keyboard {
    let mut k = Keyboard::new(width, height);
    k.context(InputOptions {
        purpose,
        action,
        ..Default::default()
    });
    k.symbols = symbols;
    k.mods = Mods(if shift { Mods::SHIFT } else { 0 });
    k.layout();
    k
}

/// One case is named by the screen, the field's purpose and advertised action, and the page.
fn case_id(width: u32, height: u32, purpose: Purpose, action: EnterAction, page: &str) -> String {
    format!("{width}x{height} {purpose:?} {action:?} {page}")
}

/// Every key: index, action, label and rectangle. A tab keeps the fields apart without ambiguity,
/// since no label contains one.
fn snapshot(k: &Keyboard) -> String {
    let mut out = String::new();
    for (i, key) in k.keys.iter().enumerate() {
        out.push_str(&format!(
            "{i}\t{:?}\t{}\t{},{},{},{}\n",
            key.action, key.label, key.rect.x, key.rect.y, key.rect.w, key.rect.h
        ));
    }
    out
}

fn painted(k: &Keyboard) -> Canvas {
    let mut canvas = Canvas::new(k.width, k.height).expect("a Deck panel fits a canvas");
    k.paint(&mut canvas);
    canvas
}

/// fnv1a-64 over the panel's pixels: enough to say a picture is the one that was looked at.
fn paint_hash(canvas: &Canvas) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for pixel in canvas.pixels() {
        for byte in pixel.to_le_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

fn write_png(path: &Path, width: u32, height: u32, pixels: &[u32]) {
    let file = fs::File::create(path).expect("write the actual picture");
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().expect("png header");
    let bytes: Vec<u8> = pixels
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    writer.write_image_data(&bytes).expect("png pixels");
}

/// The committed snapshot, split into one block per case.
fn blocks(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if let Some(id) = line.strip_prefix("# ") {
            out.push((id.to_string(), String::new()));
        } else if !line.starts_with('#')
            && let Some((_, block)) = out.last_mut()
        {
            block.push_str(line);
            block.push('\n');
        }
    }
    out
}

fn hashes(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            l.split_once('\t')
                .map(|(id, h)| (id.to_string(), h.to_string()))
        })
        .collect()
}

/// The first line that differs, for a failure that says what changed.
fn first_difference(id: &str, expected: &str, actual: &str) -> String {
    let (expected, actual): (Vec<_>, Vec<_>) =
        (expected.lines().collect(), actual.lines().collect());
    for n in 0..expected.len().max(actual.len()) {
        let (e, a) = (expected.get(n).copied(), actual.get(n).copied());
        if e != a {
            return format!(
                "{id}: key {n} was {e:?} and is {a:?} ({} key lines in the golden, {} in what it builds now)",
                expected.len(),
                actual.len()
            );
        }
    }
    unreachable!("{id}: the snapshots are equal")
}

#[test]
fn the_deck_keyboard_does_not_change() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let data = crate_dir.join("tests/data");
    let update = env::var_os("UPDATE_DECK_GOLDEN").is_some();
    let actual = crate_dir
        .parent()
        .unwrap()
        .join("target/keyboard-actual")
        .join("deck");
    fs::create_dir_all(&actual).expect("create the actual-picture directory");
    let read = |name: &str| fs::read_to_string(data.join(name)).unwrap_or_default();
    let expected_layout = blocks(&read("deck-layout.txt"));
    let expected_hashes = hashes(&read("deck-panel.txt"));
    let mut layout = String::from(
        "## Every key of the Deck's keyboard, per case: index, action, label, x,y,w,h.\n\
         ## A case starts at a line below that begins with '# '. Regenerate with\n\
         ## UPDATE_DECK_GOLDEN=1 and look at the pictures before committing.\n",
    );
    let mut recorded = String::from(
        "## The painted Deck panel per case, as fnv1a-64 over its pixels in memory order:\n\
         ## '# case id', then a tab, then the hash. Same regeneration as the layout.\n",
    );
    let mut failures = Vec::new();
    let mut seen = BTreeSet::new();
    for (width, height) in SCREENS {
        for purpose in PURPOSES {
            for action in ACTIONS {
                for (page, symbols, shift) in PAGES {
                    let k = deck(width, height, purpose, action, symbols, shift);
                    let id = case_id(width, height, purpose, action, page);
                    assert!(seen.insert(id.clone()), "{id}: the same case twice");
                    let keys = snapshot(&k);
                    let canvas = painted(&k);
                    let hash = format!("{:016x}", paint_hash(&canvas));
                    let picture = actual.join(format!("{}.png", id.replace(' ', "-")));
                    let wrong_keys = match expected_layout.iter().find(|(e, _)| *e == id) {
                        None if !update => Some(format!("{id}: not in the committed snapshot")),
                        None => None,
                        Some((_, e)) if *e != keys => Some(first_difference(&id, e, &keys)),
                        Some(_) => None,
                    };
                    let wrong_hash = match expected_hashes.iter().find(|(e, _)| *e == id) {
                        None if !update => Some(format!("{id}: no committed panel hash")),
                        None => None,
                        Some((_, e)) if *e != hash => Some(format!(
                            "{id}: the painted panel is {hash} and the golden says {e}"
                        )),
                        Some(_) => None,
                    };
                    if update || wrong_keys.is_some() || wrong_hash.is_some() {
                        write_png(&picture, k.width, k.height, canvas.pixels());
                    }
                    if let Some(f) = wrong_keys {
                        failures.push(f);
                    }
                    if let Some(f) = wrong_hash {
                        failures.push(f);
                    }
                    layout.push_str(&format!("# {id}\n{keys}"));
                    recorded.push_str(&format!("{id}\t{hash}\n"));
                }
            }
        }
    }
    for (id, _) in expected_layout.iter().chain(expected_hashes.iter()) {
        if !seen.contains(id) {
            failures.push(format!("{id}: in the committed snapshot, no longer built"));
        }
    }
    if update {
        fs::create_dir_all(&data).expect("the test data directory");
        fs::write(data.join("deck-layout.txt"), &layout).expect("write the layout snapshot");
        fs::write(data.join("deck-panel.txt"), &recorded).expect("write the panel hashes");
        println!("re-recorded {} cases in {}", seen.len(), data.display());
        return;
    }
    assert!(
        failures.is_empty(),
        "{} of {} Deck cases changed:\n{}",
        failures.len(),
        seen.len(),
        failures.join("\n")
    );
}
