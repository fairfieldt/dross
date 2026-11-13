// Find in Thread (1.9): a field above the reading pane, Enter for the next match,
// Shift-Enter for the previous, and a match inside a collapsed comment opening it.

use alloc::{string::String, vec::Vec};
use oscar_intl::Intl;
use oscar_ui::widgets::Section;

/// Where a match is: the section to show, and the comment whose words it is in when it
/// isn't the post's own. Opening that comment, and every comment it is inside of, is what
/// makes a match visible (1.9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub section: String,
    pub comment: Option<String>,
}

/// Every match, in the order the page reads them (1.9). Case makes no difference: both
/// sides are compared as the language lowercases them.
///
/// `sections` are what the reading pane is built from. A hidden comment has no words of
/// its own among them, so what a search is asked of is a thread with every comment open;
/// the window then opens the comments the match it goes to is inside of.
pub fn in_sections(sections: &[Section], intl: &Intl, words: &str) -> Vec<Found> {
    let needle = intl.lowercase(words);
    if needle.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for section in sections {
        // The author line is the thing that collapses a comment, so it is how a block
        // says which comment its words belong to (1.6).
        let mut under = None;
        for block in &section.blocks {
            if let Some(row) = &block.row
                && row.open.is_some()
            {
                under = Some(row.key.clone());
            }
            if intl.lowercase(&block.text).contains(needle.as_str()) {
                found.push(Found {
                    section: section.key.clone(),
                    comment: under.clone(),
                });
            }
        }
    }
    found
}
