//! Finding a row by typing the start of it.
use alloc::string::String;
use oscar_text::clean;

/// A pause this long starts a new search, in nanoseconds.
const PAUSE: u64 = 1_000_000_000;

/// What the user has typed lately.
#[derive(Default)]
pub(crate) struct TypeAhead {
    typed: String,
    at: u64,
}
impl TypeAhead {
    /// Whether a search is going, so that a space is part of it and not something else.
    pub fn searching(&self, now: u64) -> bool {
        !self.typed.is_empty() && now.saturating_sub(self.at) <= PAUSE
    }
    /// Forgets what was just typed, as it found nothing and the same key will be tried as something else.
    pub fn take_back(&mut self, text: &str) {
        let keep = self.typed.len().saturating_sub(fold(text).len());
        self.typed.truncate(keep);
    }
    /// Adds what was just typed, and finds the row it means among `count`, where `row` says what a row
    /// reads, or `None` if it can't be chosen. A letter on its own, or the same letter again, goes
    /// to the next row starting with it. More of the row's start stays on that row.
    pub fn find<'a>(
        &mut self,
        now: u64,
        text: &str,
        current: Option<usize>,
        count: usize,
        row: impl Fn(usize) -> Option<&'a str>,
    ) -> Option<usize> {
        if !self.searching(now) {
            self.typed.clear();
        }
        self.at = now;
        self.typed.push_str(&fold(text));
        if self.typed.is_empty() {
            return None;
        }
        let first = clean::next_grapheme(&self.typed, 0);
        let single = first == self.typed.len();
        let bytes = self.typed.as_bytes();
        let same = bytes.len().is_multiple_of(first) && bytes.chunks(first).all(|c| c == &bytes[..first]);
        let after = current.map_or(0, |c| c + 1);
        if !single && let Some(found) = search(&self.typed, current.unwrap_or(0), count, &row) {
            return Some(found);
        }
        if same { search(&self.typed[..first], after, count, &row) } else { None }
    }
}

/// The first row from `start` around that starts with `wanted`, which is already folded.
fn search<'a>(wanted: &str, start: usize, count: usize, row: &impl Fn(usize) -> Option<&'a str>) -> Option<usize> {
    (0..count).map(|step| (start + step) % count.max(1)).find(|at| {
        row(*at).is_some_and(|text| {
            let text = fold(text);
            // The whole of a character the user sees has to match, not part of one.
            text.starts_with(wanted) && clean::snap_to_grapheme(&text, wanted.len()) == wanted.len()
        })
    })
}

/// A copy of the text for comparing, without case or the marks that isolate values. Case mapping
/// by language belongs to `oscar-intl`, so this is the one place that changes when it has that.
#[allow(clippy::disallowed_methods)] // Case maps a scalar at a time; nothing here cuts text apart.
pub(crate) fn fold(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\u{2068}' | '\u{2069}'))
        .flat_map(char::to_lowercase)
        .collect()
}
