//! What the desktop remembers between sessions: a small text file in the user's files, a setting to a line, as
//! `timezone America/Los_Angeles`. Lines this version doesn't know are kept as they are, for the one that does.
use alloc::{format, string::String, vec::Vec};

/// Where it is, in the user's files.
pub const DIRECTORY: &str = ".oscar";
pub const PATH: &str = ".oscar/settings";
/// More than this isn't a settings file.
pub const MAX_BYTES: usize = 16 << 10;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// The clock's time zone, by its IANA name. None is the machine's default.
    pub timezone: Option<String>,
    other: Vec<String>,
}
impl Settings {
    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            match line.split_once(' ') {
                // A name that isn't a zone, as from a newer tzdata, is as good as none.
                Some(("timezone", name)) => {
                    settings.timezone = oscar_desktop::timezone::zone(name.trim()).map(|_| String::from(name.trim()));
                }
                _ => settings.other.push(String::from(line)),
            }
        }
        settings
    }
    pub fn text(&self) -> String {
        let mut text = String::new();
        if let Some(name) = &self.timezone {
            text.push_str(&format!("timezone {name}\n"));
        }
        for line in &self.other {
            text.push_str(line);
            text.push('\n');
        }
        text
    }
}
