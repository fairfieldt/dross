//! Where the game's data is: the player's own files, which nothing here ships.
use std::path::Path;

/// Where the data is if nothing says otherwise.
pub const DEFAULT_DIRECTORY: &str = "/root/quake";

/// The engine's arguments, given this program's and the window's size, and the data directory.
/// `sound`: the program has an audio stream; otherwise the engine runs with `-nosound`.
pub fn engine_arguments(argv: &[String], width: u32, height: u32, sound: bool) -> (Vec<String>, String) {
    let mut directory = DEFAULT_DIRECTORY.to_string();
    let mut arguments = vec![argv.first().cloned().unwrap_or_else(|| "oscar-quake".to_string())];
    let mut rest = argv.iter().skip(1);
    while let Some(argument) = rest.next() {
        if argument == "-basedir" {
            if let Some(path) = rest.next() {
                directory = path.clone();
            }
        } else {
            arguments.push(argument.clone());
        }
    }
    let size = [width.to_string(), height.to_string()];
    let [width, height] = size;
    arguments.extend(
        ["-basedir", &directory, "-width", &width, "-height", &height, "-window", "-noudp"].map(str::to_string),
    );
    if !sound {
        arguments.push(String::from("-nosound"));
    }
    (arguments, directory)
}

/// What to tell the player if the data isn't in `directory`.
pub fn missing(directory: &str) -> Option<String> {
    let pak = Path::new(directory).join("id1/pak0.pak");
    (!pak.is_file()).then(|| format!("Quake data not found. Copy pak0.pak to {directory}/id1."))
}

/// What of the engine's last words to show: not the stack trace it adds, which is empty here.
pub fn engine_message(text: &str) -> &str {
    text.split("\nSTACK TRACE:").next().unwrap_or(text)
}

/// `text` in lines of at most `columns` characters, broken at spaces where it can be.
pub fn wrap(text: &str, columns: usize) -> Vec<String> {
    let columns = columns.max(1);
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let mut word: Vec<char> = word.chars().collect();
            while word.len() > columns {
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                lines.push(word.drain(..columns).collect());
            }
            if !line.is_empty() && line.chars().count() + 1 + word.len() > columns {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.extend(word);
        }
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn data_directory_comes_from_the_arguments() {
        let (engine, directory) = engine_arguments(&arguments(&["quake", "-basedir", "/disk/q"]), 960, 600, false);
        assert_eq!(directory, "/disk/q");
        assert_eq!(
            engine,
            arguments(&["quake", "-basedir", "/disk/q", "-width", "960", "-height", "600", "-window", "-noudp", "-nosound"])
        );
    }

    #[test]
    fn data_directory_has_a_default_and_other_arguments_pass_through() {
        let (engine, directory) = engine_arguments(&arguments(&["quake", "+map", "start"]), 640, 400, true);
        assert_eq!(directory, DEFAULT_DIRECTORY);
        assert_eq!(&engine[..3], &arguments(&["quake", "+map", "start"])[..]);
        assert_eq!(engine[3..5], arguments(&["-basedir", DEFAULT_DIRECTORY])[..]);
    }

    #[test]
    fn missing_data_names_where_it_goes() {
        let root = std::env::temp_dir().join(format!("oscar-quake-test-{}", std::process::id()));
        let id1 = root.join("id1");
        std::fs::create_dir_all(&id1).unwrap();
        let root_text = root.to_str().unwrap();
        assert_eq!(
            missing(root_text),
            Some(format!("Quake data not found. Copy pak0.pak to {root_text}/id1."))
        );
        std::fs::write(id1.join("pak0.pak"), b"").unwrap();
        assert_eq!(missing(root_text), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_directory_named_like_the_pak_is_not_the_pak() {
        let root = std::env::temp_dir().join(format!("oscar-quake-test-dir-{}", std::process::id()));
        std::fs::create_dir_all(root.join("id1/pak0.pak")).unwrap();
        assert!(missing(root.to_str().unwrap()).is_some());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_stack_trace_is_left_out() {
        assert_eq!(engine_message("Bad thing\nSTACK TRACE:\n(null)"), "Bad thing");
        assert_eq!(engine_message("Bad thing"), "Bad thing");
    }

    #[test]
    fn wrapping_breaks_at_spaces_and_splits_long_words() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("a\nb", 10), ["a", "b"]);
    }
}
