//! Runs keys through Six that real Vim has already answered, and compares the buffer, the cursor and the registers. The cases are
//! in `oracle/corpus.txt`, made by `oracle/generate.py`. No Vim is needed here. `SIX_ORACLE=file` runs another corpus, and
//! `SIX_ORACLE_SHOW=n` prints up to that many differences to look at.
use oscar_six::vim::{Key, Mode, Vim, keys};
use std::{env, fs, path::PathBuf};

#[derive(Default, Clone)]
struct Case {
    number: usize,
    settings: Vec<String>,
    text: String,
    keys: String,
    lines: Vec<String>,
    cursor: (usize, usize),
    registers: Vec<(char, String, String)>,
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap_or(0)).unwrap_or('\0'));
            }
            _ => {}
        }
    }
    out
}

fn read(path: &PathBuf) -> Vec<Case> {
    let text = fs::read_to_string(path).unwrap_or_else(|_| panic!("{} is missing", path.display()));
    let mut cases = Vec::new();
    let mut case = Case::default();
    for line in text.lines() {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match word {
            "case" => {
                case = Case { number: rest.parse().unwrap_or(0), ..Case::default() };
            }
            "set" => case.settings = rest.split(' ').map(String::from).collect(),
            "text" => case.text = unescape(rest),
            "keys" => case.keys = unescape(rest),
            "line" => case.lines.push(unescape(rest)),
            "cursor" => {
                let mut numbers = rest.split(' ').map(|n| n.parse::<usize>().unwrap_or(0));
                case.cursor = (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0));
            }
            "reg" => {
                let mut parts = rest.splitn(3, ' ');
                let name = parts.next().unwrap_or("").chars().next().unwrap_or('?');
                let kind = unescape(parts.next().unwrap_or(""));
                let value = unescape(parts.next().unwrap_or(""));
                case.registers.push((name, kind, value));
            }
            "end" => cases.push(case.clone()),
            _ => {}
        }
    }
    cases
}

/// What Six says for a case, in the form the corpus has it.
fn run(case: &Case) -> (Vec<String>, (usize, usize), Vec<(char, String, String)>) {
    let mut vim = Vim::new();
    for word in &case.settings {
        assert!(vim.set_option(word), "{word}");
    }
    vim.set_text(&case.text);
    for key in keys::parse(&case.keys) {
        vim.feed(key);
    }
    // Running out of keys ends what they were doing, as `feedkeys` does.
    if !matches!(vim.mode, Mode::Normal | Mode::Visual(_)) {
        vim.feed(Key::Esc);
    }
    vim.feed_end();
    let buffer = vim.buffer();
    let lines = (0..buffer.line_count()).map(|n| buffer.line(n).into_owned()).collect();
    let cursor = vim.cursor();
    let mut registers = Vec::new();
    for name in "\"0123456789abcz-./".chars() {
        if let Some(register) = vim.register_text(name)
            && !(register.lines.is_empty() || register.lines == [""])
        {
            registers.push((name, register.type_name(), register.lines.join("\n")));
        }
    }
    (lines, (cursor.line + 1, cursor.col + 1), registers)
}

#[test]
fn six_does_what_vim_does() {
    let default = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/oracle/corpus.txt");
    let path = env::var("SIX_ORACLE").map_or(default, PathBuf::from);
    let show: usize = env::var("SIX_ORACLE_SHOW").ok().and_then(|n| n.parse().ok()).unwrap_or(10);
    let cases = read(&path);
    assert!(!cases.is_empty());
    let mut failed = 0;
    for case in &cases {
        let (lines, cursor, registers) = run(case);
        let mut problems = Vec::new();
        if lines != case.lines {
            problems.push(format!("buffer\n   six: {lines:?}\n   vim: {:?}", case.lines));
        }
        if cursor != case.cursor {
            problems.push(format!("cursor: six {cursor:?}, vim {:?}", case.cursor));
        }
        // Six's `.` register holds what went in. Vim's holds the keys that were typed, Backspace and the like among them, so only
        // text with none of those is compared.
        let typed_keys = case.keys.replace("<Esc>", "").contains('<');
        let registers: Vec<_> = registers.into_iter().filter(|(name, _, _)| *name != '.' || !typed_keys).collect();
        let wanted: Vec<_> = case.registers.iter().filter(|(name, _, _)| *name != '.' || !typed_keys).cloned().collect();
        if registers != wanted {
            for (name, kind, value) in &wanted {
                let mine = registers.iter().find(|(other, _, _)| other == name);
                if mine.map(|(_, k, v)| (k, v)) != Some((kind, value)) {
                    problems.push(format!("register {name}: six {mine:?}, vim {kind:?} {value:?}"));
                }
            }
            for (name, kind, value) in &registers {
                if !wanted.iter().any(|(other, _, _)| other == name) {
                    problems.push(format!("register {name}: six {kind:?} {value:?}, vim nothing"));
                }
            }
        }
        if !problems.is_empty() {
            failed += 1;
            if failed <= show {
                println!("case {} set {:?} keys {:?}\n  text {:?}\n  {}", case.number, case.settings, case.keys, case.text, problems.join("\n  "));
            }
        }
    }
    println!("{} of {} cases match Vim", cases.len() - failed, cases.len());
    assert_eq!(failed, 0, "{failed} of {} cases differ from Vim", cases.len());
}
