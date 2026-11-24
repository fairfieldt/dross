//! File types understood by the native document handlers. The first application is
//! the default when the user has not selected an available handler.
use crate::keys::{Key, Kind, Owner};
pub const EDITORS: &[&str] = &["oscar-notepad", "oscar-scrawl"];
pub const MARKDOWN: &[&str] = &["oscar-scrawl", "oscar-notepad"];
pub const VIEWERS: &[&str] = &["automatic", "oscar-media", "oscar-files"];
pub const KEYS: [Key; 5] = [
    key("open-text", EDITORS),
    key("open-markdown", MARKDOWN),
    key("open-images", VIEWERS),
    key("open-audio", VIEWERS),
    key("open-video", VIEWERS),
];
const fn key(name: &'static str, apps: &'static [&'static str]) -> Key {
    Key {
        name,
        kind: Kind::Choice(apps),
        owner: Owner::Launcher,
        default: apps[0],
    }
}
pub fn for_path(path: &str) -> Option<&'static Key> {
    let name = path.rsplit('/').next()?;
    let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext);
    let index = match ext.to_ascii_lowercase().as_str() {
        "" | "txt" | "log" | "csv" | "json" | "toml" | "rs" | "py" | "sh" | "html" | "css"
        | "xml" | "yaml" | "yml" | "ini" | "conf" => 0,
        "md" | "markdown" => 1,
        "png" | "jpg" | "jpeg" => 2,
        "wav" | "mp3" => 3,
        "avi" | "mp4" => 4,
        _ => return None,
    };
    Some(&KEYS[index])
}
