//! What settingsd keeps, as text: a setting to a line, `timezone America/Los_Angeles`, and the permissions a line each,
//! `shell microphone allow`. Lines this version doesn't know are kept as they are, for a version that does.
use alloc::{string::String, vec::Vec};

/// The files in settingsd's private store.
pub const SETTINGS: &str = "settings";
pub const PERMISSIONS: &str = "permissions";
/// What the tray and launcher kept in the user's files before settingsd, imported once.
pub const OLD_SETTINGS: &str = ".oscar/settings";
pub const OLD_PERMISSIONS: &str = ".oscar/permissions";
/// More than this isn't a settings file.
pub const MAX_BYTES: usize = 16 << 10;
/// The line that says the old files have been imported.
pub const IMPORTED: &str = "imported";

/// The settings file: known keys by name, and every other line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    values: Vec<(String, String)>,
    other: Vec<String>,
}
impl Settings {
    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines().map(str::trim_end).filter(|line| !line.trim().is_empty()) {
            let known = line.split_once(' ').and_then(|(name, value)| {
                let key = crate::keys::find(name)?;
                Some((key.name, key.kind.normal(value)?))
            });
            match known {
                Some((name, value)) => settings.set(name, &value),
                None => settings.other.push(String::from(line)),
            }
        }
        settings
    }
    pub fn text(&self) -> String {
        let mut text = String::new();
        for (name, value) in &self.values {
            text.push_str(name);
            text.push(' ');
            text.push_str(value);
            text.push('\n');
        }
        for line in &self.other {
            text.push_str(line);
            text.push('\n');
        }
        text
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    pub fn set(&mut self, name: &str, value: &str) {
        match self.values.iter_mut().find(|(n, _)| n == name) {
            Some((_, v)) => *v = String::from(value),
            None => self.values.push((String::from(name), String::from(value))),
        }
    }
    pub fn remove(&mut self, name: &str) -> Option<String> {
        let at = self.values.iter().position(|(n, _)| n == name)?;
        Some(self.values.remove(at).1)
    }
    pub fn clear(&mut self) {
        self.values.clear();
    }
    pub fn imported(&self) -> bool {
        self.other.iter().any(|line| line == IMPORTED)
    }
    pub fn mark_imported(&mut self) {
        if !self.imported() {
            self.other.push(String::from(IMPORTED));
        }
    }
    /// Takes the old file's settings that this one doesn't already have.
    pub fn import(&mut self, old: &Settings) {
        for (name, value) in &old.values {
            if self.get(name).is_none() {
                self.set(name, value);
            }
        }
    }
}

/// The permissions: what the user has allowed programs started from a shell to reach, a line each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Permissions {
    lines: Vec<String>,
}
impl Permissions {
    pub fn parse(text: &str) -> Self {
        let mut permissions = Self::default();
        for line in text.lines() {
            // Preserve pre-existing entries, including stores larger than one protocol reply.
            let normalized = line.split_whitespace().collect::<Vec<_>>().join(" ");
            if valid(&normalized) && !permissions.lines.contains(&normalized) { permissions.lines.push(normalized); }
        }
        permissions
    }
    pub fn text(&self) -> String {
        let mut text = String::new();
        for line in &self.lines {
            text.push_str(line);
            text.push('\n');
        }
        text
    }
    pub fn lines(&self) -> &[String] {
        &self.lines
    }
    /// Adds a line, once. False if it isn't a permission line.
    pub fn add(&mut self, line: &str) -> bool {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !valid(&line) {
            return false;
        }
        if !self.lines.contains(&line) {
            // Both the persisted file and the Settings list must always include every restriction.
            if self.lines.iter().map(|s| s.len() + 1).sum::<usize>() + line.len() + 1 > crate::wire::MAX_BODY {
                return false;
            }
            self.lines.push(line);
        }
        true
    }
    /// Removes a line. False if it wasn't there.
    pub fn remove(&mut self, line: &str) -> bool {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        let before = self.lines.len();
        self.lines.retain(|l| *l != line);
        self.lines.len() != before
    }
    pub fn import(&mut self, old: &Permissions) {
        for line in &old.lines {
            if !self.lines.contains(line) {
                self.lines.push(line.clone());
            }
        }
    }
}

/// The privacy-sensitive resources this launcher can withhold on a per-program basis.
pub const PRIVATE_INPUTS: [&str; 3] = ["camera", "microphone", "location"];

pub fn deny_line(program: &str, input: &str) -> Option<String> {
    let id_ok = !program.is_empty() && program.len() <= 128 && program.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    (id_ok && PRIVATE_INPUTS.contains(&input)).then(|| alloc::format!("app {program} {input} deny"))
}

/// Tests only direct and reconnect handles for a denied resource.
pub fn blocked_handle(denied: &str, name: &str) -> bool {
    let resource = name.strip_suffix("-view").unwrap_or(name);
    denied.split_ascii_whitespace().any(|word| word == resource)
}

/// A standing shell grant or an explicit restriction on an installed program.
fn valid(line: &str) -> bool {
    let words: Vec<&str> = line.split(' ').collect();
    if let ["app", program, resource, "deny"] = words.as_slice() { return deny_line(program, resource).is_some(); }
    matches!(words.as_slice(), ["shell", reach, "allow"]
        if !reach.is_empty() && reach.len() <= 32 && reach.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'))
}
