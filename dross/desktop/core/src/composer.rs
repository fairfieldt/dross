//! A test input method, to prove the path from keys to a text control's composition. It's no use for real typing:
//! it turns a few romaji syllables into kana, which is enough for several segments, a cursor, a commit and a cancel.
//! A real input method takes its place without changing applications.
use crate::protocol::{Key, MAX_PREEDIT_SEGMENTS, Mods, Preedit, PreeditSegment};
use alloc::{string::String, vec::Vec};

const SYLLABLES: [(&str, &str); 21] = [
    ("nn", "ん"),
    ("ka", "か"),
    ("ki", "き"),
    ("ku", "く"),
    ("ke", "け"),
    ("ko", "こ"),
    ("na", "な"),
    ("ni", "に"),
    ("nu", "ぬ"),
    ("ne", "ね"),
    ("no", "の"),
    ("ha", "は"),
    ("hi", "ひ"),
    ("hu", "ふ"),
    ("he", "へ"),
    ("ho", "ほ"),
    ("a", "あ"),
    ("i", "い"),
    ("u", "う"),
    ("e", "え"),
    ("o", "お"),
];

/// The most scalars a composition holds, which keeps it within what a `Preedit` may carry.
const MOST: usize = MAX_PREEDIT_SEGMENTS - 1;

/// What to do about a key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Composed {
    /// Nothing to do with composing: deliver it.
    Pass,
    /// The composition changes to this. Empty if the user cancelled it.
    Update(Preedit),
    /// The composition ends, as this text, and the key goes no further.
    Commit(String),
    /// The composition ends, as this text, and the key goes on.
    CommitAndPass(String),
}

#[derive(Default)]
pub struct TestComposer {
    text: String,
    /// A byte offset in `text`.
    cursor: usize,
}
impl TestComposer {
    pub fn is_composing(&self) -> bool {
        !self.text.is_empty()
    }
    /// The composition as it stands: kana and letters still waiting are separate segments, and those letters stand out.
    fn preedit(&self) -> Preedit {
        if self.text.is_empty() {
            return Preedit::default();
        }
        let mut segments: Vec<PreeditSegment> = Vec::new();
        for scalar in self.text.chars() {
            let (len, emphasis) = (scalar.len_utf8() as u32, scalar.is_ascii());
            match segments.last_mut() {
                Some(last) if last.emphasis == emphasis => last.len += len,
                _ => segments.push(PreeditSegment { len, emphasis }),
            }
        }
        Preedit {
            utf8: self.text.clone(),
            cursor: Some(self.cursor as u32),
            segments,
        }
    }
    fn insert(&mut self, letter: char) {
        if self.text.chars().count() >= MOST {
            return;
        }
        self.text.insert(self.cursor, letter);
        self.cursor += letter.len_utf8();
        for (latin, kana) in SYLLABLES {
            if self.text[..self.cursor].ends_with(latin) {
                let start = self.cursor - latin.len();
                self.text.replace_range(start..self.cursor, kana);
                self.cursor = start + kana.len();
                break;
            }
        }
    }
    fn previous(&self) -> usize {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(at, _)| at)
    }
    fn next(&self) -> usize {
        self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |scalar| self.cursor + scalar.len_utf8())
    }
    /// Ends the composition: what it had come to, if there was one. An `n` waiting for a vowel is ん by now.
    pub fn finish(&mut self) -> Option<String> {
        self.cursor = 0;
        let text = core::mem::take(&mut self.text);
        (!text.is_empty()).then(|| text.replace('n', "ん"))
    }
    /// A key, while a text control that takes composition has focus.
    pub fn key(&mut self, key: Key, mods: Mods) -> Composed {
        let plain = !mods.shortcut() && !mods.has(Mods::ALT);
        match key {
            Key::Character(letter) if plain && letter.is_ascii_lowercase() => {
                self.insert(letter);
                Composed::Update(self.preedit())
            }
            _ if !self.is_composing() => Composed::Pass,
            Key::Shift | Key::Control | Key::Alt | Key::Super | Key::CapsLock | Key::NumLock => Composed::Pass,
            Key::Backspace => {
                let start = self.previous();
                self.text.replace_range(start..self.cursor, "");
                self.cursor = start;
                Composed::Update(self.preedit())
            }
            Key::Left => {
                self.cursor = self.previous();
                Composed::Update(self.preedit())
            }
            Key::Right => {
                self.cursor = self.next();
                Composed::Update(self.preedit())
            }
            Key::Escape => {
                self.finish();
                Composed::Update(Preedit::default())
            }
            Key::Enter => Composed::Commit(self.finish().unwrap_or_default()),
            Key::Character(' ') if plain => Composed::Commit(self.finish().unwrap_or_default()),
            _ => Composed::CommitAndPass(self.finish().unwrap_or_default()),
        }
    }
}
