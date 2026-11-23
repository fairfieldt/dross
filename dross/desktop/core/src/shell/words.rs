//! Word parsing shared by the Trash terminal and its native command mode.
use alloc::{string::String, vec::Vec};

#[derive(Debug)]
pub struct Word(Vec<Part>);

#[derive(Debug)]
enum Part {
    Text(String),
    Parameter(String),
}

impl Word {
    pub fn expand(&self, parameter: impl Fn(&str) -> String) -> String {
        let mut out = String::new();
        for part in &self.0 {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Parameter(name) => out.push_str(&parameter(name)),
            }
        }
        out
    }
}

#[derive(Debug)]
pub enum Token {
    Word(Word),
    Operator(&'static str),
}

pub fn tokenize(line: &str, command_mode: bool) -> Result<Vec<Token>, &'static str> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.peek().copied() {
        if c.is_whitespace() && !(command_mode && c == '\n') {
            chars.next();
            continue;
        }
        if command_mode && c == '#' {
            while chars.next_if(|&c| c != '\n').is_some() {}
            continue;
        }
        let mut ahead = chars.clone();
        let operator = match c {
            '\n' if command_mode => Some("\n"),
            ';' => Some(";"),
            '<' => Some("<"),
            '|' if ahead.nth(1) == Some('|') => Some("||"),
            '|' => Some("|"),
            '&' if ahead.nth(1) == Some('&') => Some("&&"),
            '&' if !command_mode => return Err("operators are not supported"),
            '&' => return Err("background execution is unsupported"),
            '>' if ahead.nth(1) == Some('>') => Some(">>"),
            '>' => Some(">"),
            '2' if command_mode && chars.clone().take(4).eq("2>&1".chars()) => Some("2>&1"),
            '2' if command_mode && chars.clone().take(3).eq("2>>".chars()) => Some("2>>"),
            '2' if command_mode && chars.clone().take(2).eq("2>".chars()) => Some("2>"),
            _ => None,
        };
        if let Some(op) = operator {
            if !command_mode {
                return Err("operators are not supported");
            }
            for _ in op.chars() {
                chars.next();
            }
            tokens.push(Token::Operator(op));
            continue;
        }

        let mut text = String::new();
        let mut parts = Vec::new();
        let mut quote = None;
        while let Some(c) = chars.peek().copied() {
            if quote.is_none() && (c.is_whitespace() || "|&;<>".contains(c)) {
                break;
            }
            chars.next();
            if c == '\\' && quote != Some('\'') {
                let escaped = chars.next().ok_or("unfinished quote or escape")?;
                if command_mode && escaped == '\n' {
                    continue;
                }
                if command_mode && quote == Some('"') && !"\\\"`$".contains(escaped) {
                    text.push('\\');
                }
                text.push(escaped);
            } else if Some(c) == quote {
                quote = None;
            } else if quote.is_none() && (c == '\'' || c == '"') {
                quote = Some(c);
            } else if command_mode && quote != Some('\'') && c == '$' {
                let mut name = String::new();
                if chars.peek() == Some(&'(') {
                    return Err("command substitution is unsupported");
                } else if chars
                    .peek()
                    .is_some_and(|c| c.is_ascii_digit() || matches!(c, '?' | '$'))
                {
                    name.push(chars.next().unwrap());
                } else {
                    let braced = chars.next_if_eq(&'{').is_some();
                    if chars
                        .peek()
                        .is_some_and(|c| c.is_ascii_alphabetic() || *c == '_')
                    {
                        while let Some(c) =
                            chars.next_if(|c| c.is_ascii_alphanumeric() || *c == '_')
                        {
                            name.push(c);
                        }
                    }
                    if braced && (name.is_empty() || chars.next() != Some('}')) {
                        return Err("unsupported parameter expansion");
                    }
                }
                if name.is_empty() {
                    text.push('$');
                } else {
                    parts.push(Part::Text(core::mem::take(&mut text)));
                    parts.push(Part::Parameter(name));
                }
            } else if command_mode && quote != Some('\'') && c == '`' {
                return Err("command substitution is unsupported");
            } else if command_mode && quote.is_none() && matches!(c, '*' | '?') {
                return Err("pathname expansion is unsupported; quote literal wildcards");
            } else if command_mode && quote.is_none() && "()".contains(c) {
                return Err("grouping is unsupported");
            } else {
                text.push(c);
            }
        }
        if quote.is_some() {
            return Err("unfinished quote or escape");
        }
        parts.push(Part::Text(text));
        tokens.push(Token::Word(Word(parts)));
    }
    Ok(tokens)
}
