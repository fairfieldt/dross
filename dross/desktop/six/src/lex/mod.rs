//! Syntax coloring a line at a time, with what carries from one line to the next kept in a number. These work on bytes, as
//! everything they look for is ASCII.
use core::ops::Range;

mod c;
mod markdown;
mod python;
mod rust;
mod shell;
mod toml;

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
    Toml,
    Markdown,
    Python,
    Shell,
}

impl Language {
    /// By what a file is called.
    pub fn of_path(path: &str) -> Self {
        let name = path.rsplit('/').next().unwrap_or(path);
        match name.rsplit_once('.').map(|(_, extension)| extension) {
            Some("rs") => Self::Rust,
            Some("c" | "h" | "cc" | "cpp" | "hpp" | "cxx") => Self::C,
            Some("toml") => Self::Toml,
            Some("md" | "markdown") => Self::Markdown,
            Some("py") => Self::Python,
            Some("sh" | "bash") => Self::Shell,
            _ => Self::Plain,
        }
    }

    /// By a file's first line, when its name doesn't say.
    pub fn of_first_line(line: &str) -> Self {
        let Some(shebang) = line.strip_prefix("#!") else { return Self::Plain };
        if shebang.contains("python") {
            Self::Python
        } else if shebang.ends_with("sh") || shebang.contains("sh ") {
            Self::Shell
        } else {
            Self::Plain
        }
    }

    /// Calls `token` with the parts of a line that have a color, in order. `state` is what came from the line before, and
    /// says what goes on to the next.
    pub fn line(self, text: &str, state: &mut u16, token: &mut dyn FnMut(Range<usize>, Kind)) {
        match self {
            Self::Plain => {}
            Self::Rust => rust::line(text.as_bytes(), state, token),
            Self::C => c::line(text.as_bytes(), state, token),
            Self::Toml => toml::line(text.as_bytes(), state, token),
            Self::Markdown => markdown::line(text.as_bytes(), state, token),
            Self::Python => python::line(text.as_bytes(), state, token),
            Self::Shell => shell::line(text.as_bytes(), state, token),
        }
    }
}
