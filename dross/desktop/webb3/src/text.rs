//! Making transcript text readable without a browser: light formatting and the removal of what
//! harnesses add. Formatting here only removes marks; it never changes what the words say.

/// Tags Claude Code and Codex wrap around what they add to a user's turn (`web/src/tags.ts`).
const HARNESS_TAGS: &[&str] = &[
    "system-reminder",
    "task-notification",
    "cross-session-message",
    "agent-message",
    "side-sessions-event",
    "command-name",
    "command-message",
    "command-args",
    "local-command-stdout",
    "local-command-stderr",
    "local-command-caveat",
    "bash-input",
    "bash-stdout",
    "bash-stderr",
    "user-prompt-submit-hook",
    "ide_opened_file",
    "ide_selection",
    "heartbeat",
    "in-app-browser-context",
];

/// Removes those tags and what's in them. An unclosed tag stays as text: it may be the user's.
pub fn strip_harness_tags(text: &str) -> String {
    let mut out = text.to_string();
    for tag in HARNESS_TAGS {
        let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
        while let Some(start) = out.find(&open) {
            let Some(end) = out[start..].find(&close) else {
                break;
            };
            out.replace_range(start..start + end + close.len(), "");
        }
    }
    out.trim().to_string()
}

/// Removes terminal escape sequences, which tool and shell output carries.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                let mut previous = ' ';
                for c in chars.by_ref() {
                    if c == '\u{7}' || (previous == '\u{1b}' && c == '\\') {
                        break;
                    }
                    previous = c;
                }
            }
            _ => {
                chars.next();
            }
        }
    }
    out
}

/// A run of transcript text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Prose(String),
    Code(String),
}

/// Splits Markdown into prose and code blocks, and removes the marks that would just be noise.
pub fn blocks(text: &str) -> Vec<Block> {
    let text = strip_ansi(text);
    let mut out = Vec::new();
    let mut prose = String::new();
    let mut code: Option<String> = None;
    for line in text.split('\n') {
        if line.trim_start().starts_with("```") {
            match code.take() {
                Some(body) => out.push(Block::Code(body.trim_end().to_string())),
                None => {
                    if !prose.trim().is_empty() {
                        out.push(Block::Prose(prose.trim().to_string()));
                    }
                    prose.clear();
                    code = Some(String::new());
                }
            }
            continue;
        }
        if let Some(body) = &mut code {
            body.push_str(line);
            body.push('\n');
        } else {
            prose.push_str(&plain_line(line));
            prose.push('\n');
        }
    }
    // An unclosed fence is still code.
    if let Some(body) = code {
        out.push(Block::Code(body.trim_end().to_string()));
    }
    if !prose.trim().is_empty() {
        out.push(Block::Prose(prose.trim().to_string()));
    }
    out
}

fn plain_line(line: &str) -> String {
    let trimmed = line.trim_start();
    let line = match trimmed.strip_prefix('#') {
        Some(_) => trimmed.trim_start_matches('#').trim_start(),
        None => line,
    };
    // Bold and inline code markers. Single * and _ stay: they're often in file names and math.
    line.replace("**", "").replace('`', "")
}
