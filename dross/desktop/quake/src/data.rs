//! The engine's arguments, and what of its messages to show.

/// The engine's arguments, given this program's and the window's size. Its base directory is `/`: the folder the
/// launcher grants as `files` (folder:Quake), which holds id1/. `sound`: the program has an audio stream; otherwise the
/// engine runs with `-nosound`.
pub fn engine_arguments(argv: &[String], width: u32, height: u32, sound: bool) -> Vec<String> {
    let mut arguments = vec![argv.first().cloned().unwrap_or_else(|| "oscar-quake".to_string())];
    arguments.extend(argv.iter().skip(1).cloned());
    let size = [width.to_string(), height.to_string()];
    let [width, height] = size;
    arguments.extend(["-basedir", "/", "-width", &width, "-height", &height, "-window", "-noudp"].map(str::to_string));
    if !sound {
        arguments.push(String::from("-nosound"));
    }
    arguments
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
    fn the_engine_reads_the_granted_folder_and_other_arguments_pass_through() {
        assert_eq!(
            engine_arguments(&arguments(&["quake", "+map", "start"]), 960, 600, false),
            arguments(&["quake", "+map", "start", "-basedir", "/", "-width", "960", "-height", "600", "-window", "-noudp", "-nosound"])
        );
        assert_eq!(engine_arguments(&arguments(&["quake"]), 640, 400, true).last().unwrap(), "-noudp");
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
