//! Syntax coloring a line at a time, with what carries from one line to the next kept in a number. These work on bytes, as
//! everything they look for is ASCII.
use core::ops::Range;

mod c;
mod rust;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Comment,
    Doc,
    Str,
    Number,
    Keyword,
    Type,
    Macro,
    Lifetime,
    Attribute,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    Plain,
    Rust,
    C,
}

impl Language {
    /// By what a file is called.
    pub fn of_path(path: &str) -> Self {
        let name = path.rsplit('/').next().unwrap_or(path);
        match name.rsplit_once('.').map(|(_, extension)| extension) {
            Some("rs") => Self::Rust,
            Some("c" | "h" | "cc" | "cpp" | "hpp" | "cxx") => Self::C,
            _ => Self::Plain,
        }
    }

    /// Calls `token` with the parts of a line that have a color, in order. `state` is what came from the line before, and
    /// says what goes on to the next.
    pub fn line(self, text: &str, state: &mut u16, token: &mut dyn FnMut(Range<usize>, Kind)) {
        match self {
            Self::Plain => {}
            Self::Rust => rust::line(text.as_bytes(), state, token),
            Self::C => c::line(text.as_bytes(), state, token),
        }
    }
}
