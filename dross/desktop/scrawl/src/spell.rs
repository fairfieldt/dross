//! Spelling: a sorted word list searched where it lies, plus the user's own words.
use alloc::{collections::BTreeSet, string::String, vec::Vec};

/// The most suggestions offered.
const MAX_SUGGESTIONS: usize = 5;
/// A scan for words two edits away considers only words about this long.
const MAX_SCANNED: usize = 32;

/// Lowercase, one word per line, sorted by bytes.
#[derive(Default)]
pub struct Dictionary {
    words: &'static [u8],
    own: BTreeSet<String>,
    ignored: BTreeSet<String>,
}

/// The word list is in one language whatever the user's, so its case is that language's, not `Intl`'s: Turkish `ı`
/// would never be found in an English list.
fn folded(word: &str) -> String {
    word.chars()
        .map(|c| if c == '\u{2019}' { '\'' } else { c })
        .flat_map(char::to_lowercase)
        .collect()
}

impl Dictionary {
    /// A list read from a file may be padded with zeros to a whole page.
    pub fn new(words: &'static [u8]) -> Self {
        let end = words.iter().rposition(|byte| *byte != 0).map_or(0, |at| at + 1);
        Self {
            words: &words[..end],
            own: BTreeSet::new(),
            ignored: BTreeSet::new(),
        }
    }
    /// Whether there's anything to check against.
    pub fn is_loaded(&self) -> bool {
        !self.words.is_empty()
    }
    /// The user's own words, one to a line, as the file has them.
    pub fn set_own(&mut self, text: &str) {
        self.own = text.lines().map(folded).filter(|w| !w.is_empty()).collect();
    }
    /// The user's own words as a file.
    pub fn own_text(&self) -> String {
        let mut out = String::new();
        for word in &self.own {
            out.push_str(word);
            out.push('\n');
        }
        out
    }
    pub fn add(&mut self, word: &str) {
        self.own.insert(folded(word));
    }
    /// Stops marking this word until the program ends.
    pub fn ignore(&mut self, word: &str) {
        self.ignored.insert(folded(word));
    }

    /// The line of the list at or after this byte: its start and end.
    fn line_around(&self, at: usize) -> (usize, usize) {
        let start = self.words[..at].iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
        let end = self.words[at..].iter().position(|b| *b == b'\n').map_or(self.words.len(), |n| at + n);
        (start, end)
    }
    fn listed(&self, word: &[u8]) -> bool {
        let (mut low, mut high) = (0, self.words.len());
        while low < high {
            let middle = low + (high - low) / 2;
            let (start, end) = self.line_around(middle);
            match self.words[start..end].cmp(word) {
                core::cmp::Ordering::Equal => return true,
                core::cmp::Ordering::Less => low = end + 1,
                core::cmp::Ordering::Greater => high = start,
            }
        }
        false
    }
    fn known(&self, word: &str) -> bool {
        self.own.contains(word) || self.ignored.contains(word) || self.listed(word.as_bytes())
    }
    /// Whether a word is fine. Anything with no letters, a digit, or one letter passes, as does
    /// anything in capitals, which is usually a name for something.
    pub fn check(&self, word: &str) -> bool {
        if !self.is_loaded() {
            return true;
        }
        let letters = word.chars().filter(|c| c.is_alphabetic()).count();
        if letters < 2 || word.chars().any(|c| c.is_numeric()) {
            return true;
        }
        if word.chars().filter(|c| c.is_alphabetic()).all(char::is_uppercase) {
            return true;
        }
        let word = folded(word);
        if self.known(&word) {
            return true;
        }
        // A possessive of a known word.
        word.strip_suffix("'s").or_else(|| word.strip_suffix('\'')).is_some_and(|stem| self.known(stem))
    }

    /// Likely meant words, most likely first, in the same capitalization.
    pub fn suggest(&self, word: &str) -> Vec<String> {
        let lower = folded(word);
        let chars: Vec<char> = lower.chars().collect();
        let mut found: Vec<String> = Vec::new();
        let consider = |candidate: String, found: &mut Vec<String>| {
            if found.len() < MAX_SUGGESTIONS
                && candidate != lower
                && !found.contains(&candidate)
                && self.listed(candidate.as_bytes())
            {
                found.push(candidate);
            }
        };
        // Swapped letters are the commonest slip, then a wrong letter, a missing one, an extra one.
        for at in 0..chars.len().saturating_sub(1) {
            let mut swapped = chars.clone();
            swapped.swap(at, at + 1);
            consider(swapped.iter().collect(), &mut found);
        }
        for at in 0..chars.len() {
            for letter in 'a'..='z' {
                let mut changed = chars.clone();
                changed[at] = letter;
                consider(changed.iter().collect(), &mut found);
            }
        }
        for at in 0..=chars.len() {
            for letter in 'a'..='z' {
                let mut longer = chars.clone();
                longer.insert(at, letter);
                consider(longer.iter().collect(), &mut found);
            }
        }
        for at in 0..chars.len() {
            let mut shorter = chars.clone();
            shorter.remove(at);
            consider(shorter.iter().collect(), &mut found);
        }
        if found.is_empty() {
            self.scan(&chars, &mut found);
        }
        let capital = word.chars().next().is_some_and(char::is_uppercase);
        found
            .into_iter()
            .map(|candidate| {
                if !capital {
                    return candidate;
                }
                let mut letters = candidate.chars();
                match letters.next() {
                    Some(first) => first.to_uppercase().chain(letters).collect(),
                    None => candidate,
                }
            })
            .collect()
    }
    /// Words two edits away, from the whole list.
    fn scan(&self, chars: &[char], found: &mut Vec<String>) {
        if chars.len() > MAX_SCANNED {
            return;
        }
        for line in self.words.split(|b| *b == b'\n') {
            if found.len() >= MAX_SUGGESTIONS {
                return;
            }
            if line.len().abs_diff(chars.len()) > 2 {
                continue;
            }
            let Ok(text) = core::str::from_utf8(line) else {
                continue;
            };
            let candidate: Vec<char> = text.chars().collect();
            if within_two_edits(chars, &candidate) {
                found.push(String::from(text));
            }
        }
    }
}

/// Whether one word becomes another in at most two changes of a letter.
fn within_two_edits(a: &[char], b: &[char]) -> bool {
    let width = b.len() + 1;
    let mut previous: Vec<u32> = (0..width as u32).collect();
    let mut row = alloc::vec![0u32; width];
    for (i, ca) in a.iter().enumerate() {
        row[0] = i as u32 + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = u32::from(ca != cb);
            row[j + 1] = (previous[j] + cost).min(previous[j + 1] + 1).min(row[j] + 1);
        }
        if row.iter().all(|v| *v > 2) {
            return false;
        }
        core::mem::swap(&mut previous, &mut row);
    }
    previous[width - 1] <= 2
}
