//! Normal and Visual mode: reading a command from its keys, and running it.
use super::{
    Effect, Key, Layout, Mode, Redo, RedoVisual, Register, Vim, VisualKind, keys,
    motion::{Context, Motion},
    objects::Object,
    ops::{Op, OpRequest, Target},
};
use crate::{buffer::Pos, chars::next_grapheme, m};
use alloc::{string::String, vec, vec::Vec};

/// What a command does, once its keys are all in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Move(Motion),
    Operator { op: Op, force: Option<VisualKind>, target: Target },
    /// An operator on what Visual mode selected, perhaps made linewise.
    VisualOperator { op: Op, whole_lines: bool, to_end: bool, replace: Option<char> },
    /// Other keys that say the same thing: `x` is `dl`.
    Translate(&'static str),
    Insert(char),
    ReplaceChar(char),
    Swap,
    Join { spaces: bool },
    Put { before: bool, cursor_after: bool },
    Undo,
    Redo,
    UndoLine,
    UndoTime { back: bool },
    Dot,
    Record(Option<char>),
    RunMacro(char),
    SetMark(char),
    StartVisual(VisualKind),
    Reselect,
    VisualOther { same_line: bool },
    VisualBlockInsert { append: bool },
    Colon,
    SearchPrompt { backward: bool },
    RepeatSubstitute { whole: bool },
    AddNumber { negative: bool, progressive: bool },
    /// `zz`, `zt`, `zb` and the forms that also go to the first non-blank.
    ScrollAt { place: char, first_non_blank: bool },
    ScrollLines { down: bool },
    HalfPage { down: bool },
    Page { down: bool },
    Jump { older: bool },
    ChangeList { older: bool },
    FileInfo,
    Redraw,
    Tab { next: bool },
    WindowCommand(char),
    AltFile,
    GotoDefinition { global: bool },
    WriteQuit,
    QuitDiscard,
    Cancel,
}

pub(super) enum Parsed {
    Need,
    Bad,
    Command(Command),
}

#[derive(Clone, Debug)]
pub(super) struct Command {
    pub register: Option<char>,
    /// As typed, multiplied if there were two, or 0.
    pub count: usize,
    /// The command's keys with the register and counts left out.
    pub body: Vec<Key>,
    pub action: Action,
}

/// Reads a register and a count at the start of keys. Returns where it stopped, or `None` for more keys.
fn prefix(keys: &[Key], register: &mut Option<char>, count: &mut usize) -> Option<usize> {
    let mut at = 0;
    loop {
        match keys.get(at) {
            None => return None,
            Some(Key::Char('"')) => {
                match keys.get(at + 1) {
                    None => return None,
                    Some(Key::Char(c)) => *register = Some(*c),
                    Some(_) => *register = Some('\0'),
                }
                at += 2;
            }
            Some(Key::Char(c @ '1'..='9')) => {
                let mut number = c.to_digit(10).unwrap_or(0) as usize;
                at += 1;
                while let Some(Key::Char(d @ '0'..='9')) = keys.get(at) {
                    number = number.saturating_mul(10).saturating_add(d.to_digit(10).unwrap_or(0) as usize);
                    at += 1;
                }
                if keys.get(at).is_none() {
                    return None;
                }
                *count = if *count == 0 { number } else { count.saturating_mul(number) };
                *count = (*count).min(99_999_999);
            }
            Some(_) => return Some(at),
        }
    }
}

enum P<T> {
    Need,
    Bad,
    Got(T, usize),
}

/// A motion at the start of keys, and how many keys it took.
fn parse_motion(keys: &[Key]) -> P<Motion> {
    use Motion as M;
    let Some(&first) = keys.first() else { return P::Need };
    let second = keys.get(1).copied();
    let need_char = |make: &dyn Fn(char) -> Motion| match second {
        None => P::Need,
        Some(Key::Char(c)) => P::Got(make(c), 2),
        Some(Key::Tab) => P::Got(make('\t'), 2),
        Some(Key::Ctrl('v')) => match keys.get(2) {
            None => P::Need,
            Some(key) => P::Got(make(key.to_char()), 3),
        },
        Some(_) => P::Bad,
    };
    let one = |motion: Motion| P::Got(motion, 1);
    match first {
        Key::Char('h') | Key::Left => one(M::Left { wrap: false }),
        Key::Backspace => one(M::Left { wrap: true }),
        Key::Char('l') | Key::Right => one(M::Right { wrap: false }),
        Key::Char(' ') => one(M::Right { wrap: true }),
        Key::Char('j') | Key::Down | Key::Ctrl('j') | Key::Ctrl('n') => one(M::Down),
        Key::Char('k') | Key::Up | Key::Ctrl('p') => one(M::Up),
        Key::Char('+') | Key::Enter => one(M::DownFirst),
        Key::Char('-') => one(M::UpFirst),
        Key::Char('_') => one(M::LineFirst),
        Key::Char('0') | Key::Home => one(M::LineStart),
        Key::Char('^') => one(M::FirstNonBlank),
        Key::Char('$') | Key::End => one(M::LineEnd),
        Key::Char('|') => one(M::Column),
        Key::Char('w') | Key::WordRight => one(M::Word { big: false }),
        Key::Char('W') => one(M::Word { big: true }),
        Key::Char('b') | Key::WordLeft => one(M::WordBack { big: false }),
        Key::Char('B') => one(M::WordBack { big: true }),
        Key::Char('e') => one(M::WordEnd { big: false }),
        Key::Char('E') => one(M::WordEnd { big: true }),
        Key::Char(command @ ('f' | 'F' | 't' | 'T')) => need_char(&|target| M::Find { command, target }),
        Key::Char(';') => one(M::RepeatFind { reverse: false }),
        Key::Char(',') => one(M::RepeatFind { reverse: true }),
        Key::Char('G') | Key::FileEnd => one(M::GotoLine),
        Key::FileStart => one(M::GotoFirstLine),
        Key::Char('{') => one(M::ParagraphBack),
        Key::Char('}') => one(M::ParagraphForward),
        Key::Char('(') => one(M::SentenceBack),
        Key::Char(')') => one(M::SentenceForward),
        Key::Char('%') => one(M::Match),
        Key::Char('n') => one(M::SearchNext { reverse: false }),
        Key::Char('N') => one(M::SearchNext { reverse: true }),
        Key::Char('*') => one(M::SearchWord { backward: false, whole: true }),
        Key::Char('#') => one(M::SearchWord { backward: true, whole: true }),
        Key::Char('\'') => need_char(&|name| M::Mark { name, line: true }),
        Key::Char('`') => need_char(&|name| M::Mark { name, line: false }),
        Key::Char('H') => one(M::WindowTop),
        Key::Char('M') => one(M::WindowMiddle),
        Key::Char('L') => one(M::WindowBottom),
        Key::Char('[') | Key::Char(']') => {
            let forward = first == Key::Char(']');
            match second {
                None => P::Need,
                Some(Key::Char(c @ ('(' | '{'))) if !forward => P::Got(M::Unmatched(c), 2),
                Some(Key::Char(c @ (')' | '}'))) if forward => P::Got(M::Unmatched(c), 2),
                Some(Key::Char('[')) => P::Got(M::Section { forward, brace: if forward { '}' } else { '{' } }, 2),
                Some(Key::Char(']')) => P::Got(M::Section { forward, brace: if forward { '{' } else { '}' } }, 2),
                Some(_) => P::Bad,
            }
        }
        Key::Char('g') => match second {
            None => P::Need,
            Some(Key::Char('g')) => P::Got(M::GotoFirstLine, 2),
            Some(Key::Char('j')) | Some(Key::Down) => P::Got(M::Down, 2),
            Some(Key::Char('k')) | Some(Key::Up) => P::Got(M::Up, 2),
            Some(Key::Char('e')) => P::Got(M::WordEndBack { big: false }, 2),
            Some(Key::Char('E')) => P::Got(M::WordEndBack { big: true }, 2),
            Some(Key::Char('_')) => P::Got(M::LastNonBlank, 2),
            Some(Key::Char('0')) | Some(Key::Home) => P::Got(M::ScreenStart, 2),
            Some(Key::Char('^')) => P::Got(M::ScreenFirstNonBlank, 2),
            Some(Key::Char('$')) | Some(Key::End) => P::Got(M::ScreenEnd, 2),
            Some(Key::Char('m')) | Some(Key::Char('M')) => P::Got(M::ScreenMiddle, 2),
            Some(Key::Char('o')) => P::Got(M::GotoByte, 2),
            Some(Key::Char('*')) => P::Got(M::SearchWord { backward: false, whole: false }, 2),
            Some(Key::Char('#')) => P::Got(M::SearchWord { backward: true, whole: false }, 2),
            Some(Key::Char('\'')) | Some(Key::Char('`')) => {
                let line = second == Some(Key::Char('\''));
                match keys.get(2) {
                    None => P::Need,
                    Some(Key::Char(name)) => P::Got(M::Mark { name: *name, line }, 3),
                    Some(_) => P::Bad,
                }
            }
            Some(_) => P::Bad,
        },
        _ => P::Bad,
    }
}

fn parse_object(keys: &[Key]) -> P<Object> {
    let inner = match keys.first() {
        None => return P::Need,
        Some(Key::Char('i')) => true,
        Some(Key::Char('a')) => false,
        Some(_) => return P::Bad,
    };
    match keys.get(1) {
        None => P::Need,
        Some(Key::Char(c)) => match Object::from_key(*c, inner) {
            Some(object) => P::Got(object, 2),
            None => P::Bad,
        },
        Some(_) => P::Bad,
    }
}

/// An operator's keys, with how many they took.
fn parse_operator(keys: &[Key], tildeop: bool) -> P<Op> {
    match keys.first() {
        None => P::Need,
        Some(Key::Char('d')) => P::Got(Op::Delete, 1),
        Some(Key::Char('c')) => P::Got(Op::Change, 1),
        Some(Key::Char('y')) => P::Got(Op::Yank, 1),
        Some(Key::Char('<')) => P::Got(Op::ShiftLeft, 1),
        Some(Key::Char('>')) => P::Got(Op::ShiftRight, 1),
        Some(Key::Char('=')) => P::Got(Op::Indent, 1),
        Some(Key::Char('~')) if tildeop => P::Got(Op::Swap, 1),
        Some(Key::Char('g')) => match keys.get(1) {
            None => P::Need,
            Some(Key::Char('~')) => P::Got(Op::Swap, 2),
            Some(Key::Char('u')) => P::Got(Op::Lower, 2),
            Some(Key::Char('U')) => P::Got(Op::Upper, 2),
            Some(Key::Char('?')) => P::Got(Op::Rot13, 2),
            Some(Key::Char('q')) => P::Got(Op::Format { keep_cursor: false }, 2),
            Some(Key::Char('w')) => P::Got(Op::Format { keep_cursor: true }, 2),
            Some(_) => P::Bad,
        },
        Some(_) => P::Bad,
    }
}

impl Vim {
    /// One key for Normal or Visual mode.
    pub(super) fn normal_key(&mut self, key: Key) {
        self.command.push(key);
        let keys = core::mem::take(&mut self.command);
        match self.parse_command(&keys) {
            Parsed::Need => self.command = keys,
            Parsed::Bad => {
                // Escape only stops what was being typed, and is no error. Anything else that isn't a command is.
                let stopping = keys.last().is_some_and(|key| key.is_esc());
                if !stopping {
                    self.fail();
                }
            }
            Parsed::Command(command) => self.run_command(command),
        }
    }

    fn parse_command(&self, keys: &[Key]) -> Parsed {
        let mut register = None;
        let mut count = 0;
        let Some(start) = prefix(keys, &mut register, &mut count) else {
            return Parsed::Need;
        };
        let rest = &keys[start..];
        let visual = matches!(self.mode, Mode::Visual(_));
        let done = |action: Action, body: &[Key]| {
            Parsed::Command(Command { register, count, body: body.to_vec(), action })
        };
        if let Key::Esc | Key::Ctrl('c') = rest[0] {
            return done(Action::Cancel, &rest[..1]);
        }
        if visual {
            if let Some(parsed) = self.parse_visual(rest, register, count) {
                return parsed;
            }
        } else {
            match parse_operator(rest, self.options.tildeop) {
                P::Need => return Parsed::Need,
                P::Got(op, used) => {
                    return self.parse_after_operator(op, &rest[..used], &rest[used..], register, count);
                }
                P::Bad => {}
            }
        }
        match parse_motion(rest) {
            P::Need => return Parsed::Need,
            P::Got(motion, used) => return done(Action::Move(motion), &rest[..used]),
            P::Bad => {}
        }
        let first = rest[0];
        let second = rest.get(1).copied();
        let one = |action: Action| done(action, &rest[..1]);
        let two = |action: Action| done(action, &rest[..2]);
        let next_char = |make: &dyn Fn(char) -> Action| match second {
            None => Parsed::Need,
            Some(Key::Char(c)) => done(make(c), &rest[..2]),
            Some(_) => Parsed::Bad,
        };
        match first {
            Key::Char('x') | Key::Delete => one(Action::Translate("dl")),
            Key::Char('X') => one(Action::Translate("dh")),
            Key::Char('D') => one(Action::Translate("d$")),
            Key::Char('C') => one(Action::Translate("c$")),
            Key::Char('s') => one(Action::Translate("cl")),
            Key::Char('S') => one(Action::Translate("cc")),
            Key::Char('Y') => one(Action::Translate("yy")),
            Key::Char(c @ ('i' | 'a' | 'I' | 'A' | 'o' | 'O' | 'R')) => one(Action::Insert(c)),
            Key::Insert => one(Action::Insert('i')),
            Key::Char('r') => match second {
                None => Parsed::Need,
                Some(Key::Char(c)) => two(Action::ReplaceChar(c)),
                Some(Key::Tab) => two(Action::ReplaceChar('\t')),
                Some(Key::Enter) => two(Action::ReplaceChar('\r')),
                Some(Key::Ctrl('v')) => match rest.get(2) {
                    None => Parsed::Need,
                    Some(key) => done(Action::ReplaceChar(key.to_char()), &rest[..3]),
                },
                Some(Key::Esc) | Some(Key::Ctrl('c')) => two(Action::Cancel),
                Some(_) => Parsed::Bad,
            },
            Key::Char('~') => one(Action::Swap),
            Key::Char('J') => one(Action::Join { spaces: true }),
            Key::Char('p') => one(Action::Put { before: false, cursor_after: false }),
            Key::Char('P') => one(Action::Put { before: true, cursor_after: false }),
            Key::Char('u') => one(Action::Undo),
            Key::Ctrl('r') => one(Action::Redo),
            Key::Char('U') => one(Action::UndoLine),
            Key::Char('.') => one(Action::Dot),
            Key::Char('q') => match second {
                _ if self.recording.is_some() => one(Action::Record(None)),
                None => Parsed::Need,
                Some(Key::Char(c)) => two(Action::Record(Some(c))),
                Some(_) => Parsed::Bad,
            },
            Key::Char('@') => next_char(&Action::RunMacro),
            Key::Char('m') => next_char(&Action::SetMark),
            Key::Char('v') => one(Action::StartVisual(VisualKind::Char)),
            Key::Char('V') => one(Action::StartVisual(VisualKind::Line)),
            Key::Ctrl('v') | Key::Ctrl('q') => one(Action::StartVisual(VisualKind::Block)),
            Key::Char(':') => one(Action::Colon),
            Key::Char('/') => one(Action::SearchPrompt { backward: false }),
            Key::Char('?') => one(Action::SearchPrompt { backward: true }),
            Key::Char('&') => one(Action::RepeatSubstitute { whole: false }),
            Key::Ctrl('a') => one(Action::AddNumber { negative: false, progressive: false }),
            Key::Ctrl('x') => one(Action::AddNumber { negative: true, progressive: false }),
            Key::Ctrl('e') => one(Action::ScrollLines { down: true }),
            Key::Ctrl('y') => one(Action::ScrollLines { down: false }),
            Key::Ctrl('d') => one(Action::HalfPage { down: true }),
            Key::Ctrl('u') => one(Action::HalfPage { down: false }),
            Key::Ctrl('f') | Key::PageDown => one(Action::Page { down: true }),
            Key::Ctrl('b') | Key::PageUp => one(Action::Page { down: false }),
            Key::Ctrl('o') => one(Action::Jump { older: true }),
            Key::Tab => one(Action::Jump { older: false }),
            Key::Ctrl('g') => one(Action::FileInfo),
            Key::Ctrl('l') => one(Action::Redraw),
            Key::Ctrl('^') | Key::Ctrl('6') => one(Action::AltFile),
            Key::Ctrl('w') => match second {
                None => Parsed::Need,
                Some(key) => two(Action::WindowCommand(match key {
                    Key::Char(c) => c,
                    Key::Ctrl(c) => c,
                    Key::Left => 'h',
                    Key::Right => 'l',
                    Key::Up => 'k',
                    Key::Down => 'j',
                    _ => '\0',
                })),
            },
            Key::Char('Z') => match second {
                None => Parsed::Need,
                Some(Key::Char('Z')) => two(Action::WriteQuit),
                Some(Key::Char('Q')) => two(Action::QuitDiscard),
                Some(_) => Parsed::Bad,
            },
            Key::Char('z') => match second {
                None => Parsed::Need,
                Some(Key::Char('z')) => two(Action::ScrollAt { place: 'z', first_non_blank: false }),
                Some(Key::Char('t')) => two(Action::ScrollAt { place: 't', first_non_blank: false }),
                Some(Key::Char('b')) => two(Action::ScrollAt { place: 'b', first_non_blank: false }),
                Some(Key::Char('.')) => two(Action::ScrollAt { place: 'z', first_non_blank: true }),
                Some(Key::Enter) => two(Action::ScrollAt { place: 't', first_non_blank: true }),
                Some(Key::Char('-')) => two(Action::ScrollAt { place: 'b', first_non_blank: true }),
                Some(_) => Parsed::Bad,
            },
            Key::Char('g') => match second {
                None => Parsed::Need,
                Some(Key::Char('J')) => two(Action::Join { spaces: false }),
                Some(Key::Char('p')) => two(Action::Put { before: false, cursor_after: true }),
                Some(Key::Char('P')) => two(Action::Put { before: true, cursor_after: true }),
                Some(Key::Char('v')) => two(Action::Reselect),
                Some(Key::Char('t')) => two(Action::Tab { next: true }),
                Some(Key::Char('T')) => two(Action::Tab { next: false }),
                Some(Key::Char(';')) => two(Action::ChangeList { older: true }),
                Some(Key::Char(',')) => two(Action::ChangeList { older: false }),
                Some(Key::Char('-')) => two(Action::UndoTime { back: true }),
                Some(Key::Char('+')) => two(Action::UndoTime { back: false }),
                Some(Key::Char('&')) => two(Action::RepeatSubstitute { whole: true }),
                Some(Key::Char('i')) => two(Action::Insert('\u{1}')),
                Some(Key::Char('I')) => two(Action::Insert('\u{2}')),
                Some(Key::Char('d')) => two(Action::GotoDefinition { global: false }),
                Some(Key::Char('D')) => two(Action::GotoDefinition { global: true }),
                Some(_) => Parsed::Bad,
            },
            _ => Parsed::Bad,
        }
    }

    fn parse_visual(&self, rest: &[Key], register: Option<char>, count: usize) -> Option<Parsed> {
        let done = |action: Action, used: usize| {
            Some(Parsed::Command(Command { register, count, body: rest[..used].to_vec(), action }))
        };
        let op = |op: Op| done(Action::VisualOperator { op, whole_lines: false, to_end: false, replace: None }, 1);
        let is_block = self.mode == Mode::Visual(VisualKind::Block);
        // Capitals take whole lines, except in a block.
        let whole = |op: Op| done(Action::VisualOperator { op, whole_lines: !is_block, to_end: false, replace: None }, 1);
        let lines = |op: Op| done(Action::VisualOperator { op, whole_lines: true, to_end: false, replace: None }, 1);
        let first = rest[0];
        match first {
            Key::Char('d' | 'x') | Key::Delete => op(Op::Delete),
            Key::Char('y') => op(Op::Yank),
            Key::Char('c' | 's') => op(Op::Change),
            Key::Char('<') => op(Op::ShiftLeft),
            Key::Char('>') => op(Op::ShiftRight),
            Key::Char('=') => op(Op::Indent),
            Key::Char('~') => op(Op::Swap),
            Key::Char('u') => op(Op::Lower),
            Key::Char('U') => op(Op::Upper),
            Key::Char('J') => op(Op::Join { spaces: true }),
            Key::Char('X') => whole(Op::Delete),
            Key::Char('Y') => whole(Op::Yank),
            Key::Char('D') => {
                if is_block {
                    done(Action::VisualOperator { op: Op::Delete, whole_lines: false, to_end: true, replace: None }, 1)
                } else {
                    whole(Op::Delete)
                }
            }
            Key::Char('C') => {
                if is_block {
                    done(Action::VisualOperator { op: Op::Change, whole_lines: false, to_end: true, replace: None }, 1)
                } else {
                    whole(Op::Change)
                }
            }
            Key::Char('S' | 'R') => lines(Op::Change),
            Key::Char('r') => match rest.get(1) {
                None => Some(Parsed::Need),
                Some(Key::Char(c)) => done(Action::VisualOperator { op: Op::Replace, whole_lines: false, to_end: false, replace: Some(*c) }, 2),
                Some(Key::Enter) => done(Action::VisualOperator { op: Op::Replace, whole_lines: false, to_end: false, replace: Some('\r') }, 2),
                Some(Key::Tab) => done(Action::VisualOperator { op: Op::Replace, whole_lines: false, to_end: false, replace: Some('\t') }, 2),
                Some(_) => Some(Parsed::Bad),
            },
            Key::Char('o') => done(Action::VisualOther { same_line: false }, 1),
            Key::Char('O') => done(Action::VisualOther { same_line: true }, 1),
            Key::Char('I') => done(Action::VisualBlockInsert { append: false }, 1),
            Key::Char('A') => done(Action::VisualBlockInsert { append: true }, 1),
            Key::Char('i' | 'a') => match parse_object(rest) {
                P::Need => Some(Parsed::Need),
                P::Bad => Some(Parsed::Bad),
                P::Got(object, used) => done(Action::Operator { op: Op::SelectObject, force: None, target: Target::Object(object) }, used),
            },
            Key::Char('g') => match rest.get(1) {
                None => Some(Parsed::Need),
                Some(Key::Char('J')) => done(Action::VisualOperator { op: Op::Join { spaces: false }, whole_lines: false, to_end: false, replace: None }, 2),
                Some(Key::Char('~')) => done(Action::VisualOperator { op: Op::Swap, whole_lines: false, to_end: false, replace: None }, 2),
                Some(Key::Char('u')) => done(Action::VisualOperator { op: Op::Lower, whole_lines: false, to_end: false, replace: None }, 2),
                Some(Key::Char('U')) => done(Action::VisualOperator { op: Op::Upper, whole_lines: false, to_end: false, replace: None }, 2),
                Some(Key::Char('?')) => done(Action::VisualOperator { op: Op::Rot13, whole_lines: false, to_end: false, replace: None }, 2),
                Some(Key::Char('q')) => done(Action::VisualOperator { op: Op::Format { keep_cursor: false }, whole_lines: false, to_end: false, replace: None }, 2),
                Some(Key::Char('w')) => done(Action::VisualOperator { op: Op::Format { keep_cursor: true }, whole_lines: false, to_end: false, replace: None }, 2),
                Some(Key::Ctrl('a')) => done(Action::AddNumber { negative: false, progressive: true }, 2),
                Some(Key::Ctrl('x')) => done(Action::AddNumber { negative: true, progressive: true }, 2),
                _ => None,
            },
            _ => None,
        }
    }

    fn parse_after_operator(&self, op: Op, op_keys: &[Key], rest: &[Key], register: Option<char>, count: usize) -> Parsed {
        let mut register = register;
        let mut count = count;
        let mut at = 0;
        let mut force = None;
        // A second register and count, and `v`, `V` or Ctrl-V, in any order.
        loop {
            match rest.get(at) {
                None => return Parsed::Need,
                Some(Key::Char('"')) => match rest.get(at + 1) {
                    None => return Parsed::Need,
                    Some(Key::Char(c)) => {
                        register = Some(*c);
                        at += 2;
                    }
                    Some(_) => return Parsed::Bad,
                },
                Some(Key::Char(c @ '1'..='9')) => {
                    let mut number = c.to_digit(10).unwrap_or(0) as usize;
                    at += 1;
                    while let Some(Key::Char(d @ '0'..='9')) = rest.get(at) {
                        number = number.saturating_mul(10).saturating_add(d.to_digit(10).unwrap_or(0) as usize);
                        at += 1;
                    }
                    if rest.get(at).is_none() {
                        return Parsed::Need;
                    }
                    count = if count == 0 { number } else { count.saturating_mul(number) }.min(99_999_999);
                }
                Some(Key::Char('v')) => {
                    force = Some(VisualKind::Char);
                    at += 1;
                }
                Some(Key::Char('V')) => {
                    force = Some(VisualKind::Line);
                    at += 1;
                }
                Some(Key::Ctrl('v')) => {
                    force = Some(VisualKind::Block);
                    at += 1;
                }
                Some(_) => break,
            }
        }
        let tail = &rest[at..];
        let mut body = op_keys.to_vec();
        match force {
            Some(VisualKind::Char) => body.push(Key::Char('v')),
            Some(VisualKind::Line) => body.push(Key::Char('V')),
            Some(VisualKind::Block) => body.push(Key::Ctrl('v')),
            None => {}
        }
        let finish = |target: Target, used: usize, body: &mut Vec<Key>| {
            body.extend_from_slice(&tail[..used]);
            Parsed::Command(Command { register, count, body: core::mem::take(body), action: Action::Operator { op, force, target } })
        };
        if let Key::Esc | Key::Ctrl('c') = tail[0] {
            return Parsed::Command(Command { register, count, body: Vec::new(), action: Action::Cancel });
        }
        // The operator's own key again: `dd`, or `g~g~` with its `g` as well as `g~~`.
        match op_keys {
            [key] if tail[0] == *key => return finish(Target::Lines, 1, &mut body),
            [g, key] => {
                if tail[0] == *key {
                    return finish(Target::Lines, 1, &mut body);
                }
                if tail[0] == *g {
                    match tail.get(1) {
                        None => return Parsed::Need,
                        Some(k) if k == key => return finish(Target::Lines, 2, &mut body),
                        Some(_) => {}
                    }
                }
            }
            _ => {}
        }
        match parse_object(tail) {
            P::Need => return Parsed::Need,
            P::Got(object, used) => return finish(Target::Object(object), used, &mut body),
            P::Bad => {}
        }
        if tail[0] == Key::Char('/') || tail[0] == Key::Char('?') {
            let backward = tail[0] == Key::Char('?');
            return finish(Target::SearchPrompt { backward }, 1, &mut body);
        }
        match parse_motion(tail) {
            P::Need => Parsed::Need,
            P::Got(motion, used) => finish(Target::Motion(motion), used, &mut body),
            P::Bad => Parsed::Bad,
        }
    }

    fn run_command(&mut self, command: Command) {
        let Command { register, count, body, action } = command;
        let count1 = count.max(1);
        let visual = matches!(self.mode, Mode::Visual(_));
        // What it's translated to is the command that counts, for going back to Insert mode after Ctrl-O.
        let translated = matches!(action, Action::Translate(_));
        match action {
            Action::Move(motion) => {
                let cx = Context { count0: count, count1, pending: false, delete_or_change: false, change: false };
                if self.do_motion(motion, cx, None).is_none() {
                    self.fail();
                }
                self.after_move();
            }
            Action::Operator { op: Op::SelectObject, target: Target::Object(object), .. } => {
                if !self.select_object(object, count1) {
                    self.fail();
                }
            }
            Action::Operator { op, force, target } => {
                self.remember_change(op, register, count, &body);
                self.run_operator(OpRequest { op, register, count, force, target, argument: None });
            }
            Action::VisualOperator { op, whole_lines, to_end, replace } => {
                self.run_visual_operator(op, register, count, whole_lines, to_end, replace, &body);
            }
            Action::Translate(translated) => {
                let mut keys: Vec<Key> = Vec::new();
                if let Some(register) = register {
                    keys.push(Key::Char('"'));
                    keys.push(Key::Char(register));
                }
                if count > 0 {
                    let digits = alloc::format!("{count}");
                    keys.extend(digits.chars().map(Key::Char));
                }
                keys.extend(keys::parse(translated));
                for key in keys.into_iter().rev() {
                    self.queue.push_front(key);
                }
            }
            Action::Insert(kind) => {
                self.building = Some(Redo { register, count, keys: body, visual: None });
                self.start_insert(kind, count1);
            }
            Action::ReplaceChar(c) => {
                self.building = Some(Redo { register, count, keys: body, visual: None });
                self.replace_char(c, count1);
            }
            Action::Swap => {
                self.building = Some(Redo { register, count, keys: body, visual: None });
                self.swap_chars(count1);
            }
            Action::Join { spaces } => {
                self.building = Some(Redo { register, count, keys: body, visual: None });
                let lines = count1.max(2);
                let room = self.line_count() - self.cursor().line;
                // More than there are takes what there is, if there's more than one.
                if lines > room && lines <= 2 || room < 2 {
                    self.building = None;
                    self.fail();
                } else {
                    self.join_lines(lines.min(room), spaces);
                }
            }
            Action::Put { before, cursor_after } => {
                if visual {
                    self.visual_put(register, count1, before, cursor_after, &body);
                } else {
                    self.building = Some(Redo { register, count, keys: body, visual: None });
                    self.put_with_clipboard(register, before, count1, cursor_after);
                }
            }
            Action::Undo => {
                if !self.undo(count1) {
                    self.fail();
                }
            }
            Action::Redo => {
                if !self.redo(count1) {
                    self.fail();
                }
            }
            Action::UndoLine => self.undo_line(),
            Action::UndoTime { back } => {
                for _ in 0..count1 {
                    let cursor = self.cursor();
                    match self.buffer_mut().undo_in_time(back, cursor) {
                        Some(done) => self.finish_undo(done),
                        None => {
                            self.fail();
                            break;
                        }
                    }
                }
            }
            Action::Dot => self.repeat_change(count, register),
            Action::Record(register) => self.toggle_recording(register),
            Action::RunMacro(name) => self.run_macro(name, count1),
            Action::SetMark(name) => {
                if !self.set_mark(name) {
                    self.fail();
                }
            }
            Action::StartVisual(kind) => self.visual_key(kind, count),
            Action::Reselect => self.reselect(),
            Action::VisualOther { same_line } => self.visual_other(same_line),
            Action::VisualBlockInsert { append } => {
                self.building = Some(Redo { register, count, keys: body, visual: self.redo_visual_info() });
                self.block_insert_start(append, count1);
            }
            Action::Colon => self.start_colon(count),
            Action::SearchPrompt { backward } => self.start_search_prompt(backward, count, register, None),
            Action::RepeatSubstitute { whole } => self.repeat_substitute(whole),
            Action::AddNumber { negative, progressive } => {
                let delta = if negative { -(count1 as i64) } else { count1 as i64 };
                if matches!(self.mode, Mode::Visual(_)) {
                    self.visual_add_number(delta, progressive);
                } else {
                    self.building = Some(Redo { register, count, keys: body, visual: None });
                    if !self.add_number(delta) {
                        self.building = None;
                        self.fail();
                    }
                }
            }
            Action::ScrollAt { place, first_non_blank } => self.scroll_at(place, first_non_blank, count),
            Action::ScrollLines { down } => self.scroll_keep_cursor(if down { count1 as i32 } else { -(count1 as i32) }),
            Action::HalfPage { down } => self.half_page(down, count),
            Action::Page { down } => self.page(down, count1),
            Action::Jump { older } => self.jump(older, count1),
            Action::ChangeList { older } => self.change_list(older, count1),
            Action::FileInfo => self.file_info(),
            Action::Redraw => {}
            Action::Tab { next } => self.tab_key(next, count),
            Action::WindowCommand(c) => self.window_command(c, count),
            Action::AltFile => self.alt_file(),
            Action::GotoDefinition { global } => self.goto_definition(global),
            Action::WriteQuit => self.ex_line("x"),
            Action::QuitDiscard => self.ex_line("q!"),
            Action::Cancel => {
                if matches!(self.mode, Mode::Visual(_)) {
                    self.stop_visual();
                } else if body.is_empty() {
                    self.fail();
                }
            }
        }
        self.finish_redo();
        self.check_previous_mark();
        if self.pending_insert_return && !translated && matches!(self.mode, Mode::Normal) && !self.has_pending_command() {
            self.return_to_insert();
        }
    }

    fn has_pending_command(&self) -> bool {
        !self.command.is_empty()
    }

    /// A motion in Visual mode with `$` runs to the ends of lines.
    fn after_move(&mut self) {
        if let Mode::Visual(_) = self.mode {
            self.visual_to_end = self.window().curswant == usize::MAX && !self.window().set_curswant;
        }
    }

    fn remember_change(&mut self, op: Op, register: Option<char>, count: usize, body: &[Key]) {
        if !matches!(op, Op::Yank) {
            self.building = Some(Redo { register, count, keys: body.to_vec(), visual: None });
        }
    }

    /// If nothing's still being typed for it, the change just done is what `.` does.
    pub(super) fn finish_redo(&mut self) {
        if !matches!(self.mode, Mode::Insert | Mode::Replace | Mode::CmdLine)
            && let Some(redo) = self.building.take()
        {
            self.redo = redo;
        }
    }

    fn repeat_change(&mut self, count: usize, register: Option<char>) {
        if self.redo.keys.is_empty() {
            self.fail();
            return;
        }
        if count > 0 {
            self.redo.count = count;
        }
        // Putting `"1p` again takes the next numbered register, for going through old deletes.
        if let Some(digit @ '1'..='8') = self.redo.register {
            self.redo.register = char::from_digit(digit.to_digit(10).unwrap_or(0) + 1, 10);
        }
        if let Some(register) = register {
            self.redo.register = Some(register);
        }
        let redo = self.redo.clone();
        if let Some(visual) = redo.visual {
            self.select_for_repeat(visual, redo.count);
        }
        let mut keys: Vec<Key> = Vec::new();
        if let Some(register) = redo.register {
            keys.push(Key::Char('"'));
            keys.push(Key::Char(register));
        }
        if redo.count > 0 {
            let digits = alloc::format!("{}", redo.count);
            keys.extend(digits.chars().map(Key::Char));
        }
        keys.extend_from_slice(&redo.keys);
        for key in keys.into_iter().rev() {
            self.queue.push_front(key);
        }
    }

    fn toggle_recording(&mut self, register: Option<char>) {
        match (self.recording.take(), register) {
            (Some((name, mut keys)), None) => {
                // The `q` that ended it isn't part of it.
                keys.pop();
                let text = keys::to_text(&keys);
                self.regs.set_quietly(name, Register::char(&text));
            }
            (None, Some(name)) if name.is_ascii_alphanumeric() || name == '"' => {
                self.recording = Some((name, Vec::new()));
            }
            _ => self.fail(),
        }
    }

    fn run_macro(&mut self, name: char, count: usize) {
        let name = match name {
            '@' => match self.last_macro {
                Some(name) => name,
                None => {
                    self.fail();
                    return;
                }
            },
            name => name,
        };
        self.last_macro = Some(name);
        let text = match name {
            ':' => {
                let mut line = String::from(":");
                line.push_str(&self.regs.command.lines.join("\n"));
                line.push('\r');
                line
            }
            _ => match self.regs.get(name) {
                Some(register) if !register.lines.is_empty() => {
                    let mut text = register.lines.join("\n");
                    if register.kind == super::RegKind::Line {
                        text.push('\n');
                    }
                    text
                }
                _ => {
                    self.fail();
                    return;
                }
            },
        };
        let keys: Vec<Key> = text.chars().map(Key::from_char).collect();
        if keys.is_empty() {
            return;
        }
        // Past this many keys a repeat has run away: stop asking for memory.
        let count = count.min((super::MAX_KEYS_RUN / keys.len()).max(1));
        for _ in 0..count {
            for key in keys.iter().rev() {
                self.queue.push_front(*key);
            }
        }
    }

    // Visual mode.

    fn visual_key(&mut self, kind: VisualKind, count: usize) {
        if let Mode::Visual(current) = self.mode {
            if current == kind {
                self.stop_visual();
            } else {
                self.mode = Mode::Visual(kind);
            }
            return;
        }
        self.start_visual(kind);
        if count > 1 {
            let cx = Context { count0: count, count1: count - 1, pending: false, delete_or_change: false, change: false };
            let motion = if kind == VisualKind::Line { Motion::Down } else { Motion::Right { wrap: false } };
            let _ = self.do_motion(motion, cx, None);
        }
    }

    pub(super) fn start_visual(&mut self, kind: VisualKind) {
        self.mode = Mode::Visual(kind);
        self.visual_start = self.cursor();
        self.visual_to_end = false;
    }

    /// Back to Normal mode, keeping what was selected for `gv` and the marks.
    pub(super) fn stop_visual(&mut self) {
        if let Mode::Visual(kind) = self.mode {
            let cursor = self.cursor();
            let start = self.visual_start;
            self.buffer_mut().visual = Some((start, cursor, kind_number(kind)));
            self.mode = Mode::Normal;
            self.fix_cursor();
        }
    }

    fn reselect(&mut self) {
        let Some((start, end, kind)) = self.buffer().visual else {
            self.fail();
            return;
        };
        if let Mode::Visual(current) = self.mode {
            let cursor = self.cursor();
            let old = self.visual_start;
            self.buffer_mut().visual = Some((old, cursor, kind_number(current)));
        }
        self.mode = Mode::Visual(kind_of(kind));
        self.visual_start = start;
        self.set_cursor(end);
        self.want_curswant();
    }

    fn visual_other(&mut self, same_line: bool) {
        let cursor = self.cursor();
        let start = self.visual_start;
        if same_line && self.mode == Mode::Visual(VisualKind::Block) {
            // The other side of the block, on the same line.
            let tabstop = self.options.tabstop;
            let start_line = self.line(start.line);
            let cursor_line = self.line(cursor.line);
            let start_vcol = crate::chars::vcol_of(&start_line, start.col, tabstop);
            let cursor_vcol = crate::chars::vcol_of(&cursor_line, cursor.col, tabstop);
            let new_start = crate::chars::col_at_vcol(&start_line, cursor_vcol, tabstop);
            let new_cursor = crate::chars::col_at_vcol(&cursor_line, start_vcol, tabstop);
            drop(start_line);
            drop(cursor_line);
            self.visual_start = Pos::new(start.line, new_start);
            self.set_cursor(Pos::new(cursor.line, new_cursor));
        } else {
            self.visual_start = cursor;
            self.set_cursor(start);
        }
        self.want_curswant();
    }

    pub(super) fn redo_visual_info(&self) -> Option<RedoVisual> {
        let Mode::Visual(kind) = self.mode else { return None };
        let cursor = self.cursor();
        let start = self.visual_start;
        let (first, last) = if start <= cursor { (start, cursor) } else { (cursor, start) };
        let lines = last.line - first.line + 1;
        let tabstop = self.options.tabstop;
        let vcol = if self.window().curswant == usize::MAX && !self.window().set_curswant {
            usize::MAX
        } else {
            let last_line = self.line(last.line);
            let end_vcol = crate::chars::vcol_of(&last_line, last.col, tabstop);
            if lines <= 1 || kind == VisualKind::Block {
                let first_line = self.line(first.line);
                let start_vcol = crate::chars::vcol_of(&first_line, first.col, tabstop);
                end_vcol + 1 - start_vcol.min(end_vcol + 1)
            } else {
                end_vcol
            }
        };
        Some(RedoVisual { kind, lines, vcol })
    }

    /// `.` after a Visual command: the same amount of text, from the cursor.
    fn select_for_repeat(&mut self, visual: RedoVisual, _count: usize) {
        self.start_visual(visual.kind);
        let cursor = self.cursor();
        let lines = self.line_count();
        self.window_mut().cursor.line = (cursor.line + visual.lines - 1).min(lines - 1);
        if visual.vcol == usize::MAX || visual.kind == VisualKind::Char {
            let want = if visual.vcol == usize::MAX {
                usize::MAX
            } else if visual.lines <= 1 {
                self.cursor_vcol() + visual.vcol - 1
            } else {
                visual.vcol
            };
            let window = self.window_mut();
            window.curswant = want;
            window.set_curswant = false;
            self.col_advance(want);
        } else if visual.kind == VisualKind::Block {
            let want = self.cursor_vcol() + visual.vcol - 1;
            self.col_advance(want);
        }
    }

    // Moving the view.

    fn scroll_at(&mut self, place: char, first_non_blank: bool, count: usize) {
        if count > 0 {
            let lines = self.line_count();
            self.window_mut().cursor.line = (count - 1).min(lines - 1);
        }
        let cursor = self.cursor();
        let rows = self.window().rows.max(1);
        let top = match place {
            't' => cursor.line,
            'b' => (cursor.line + 1).saturating_sub(rows),
            _ => cursor.line.saturating_sub((rows - 1) / 2),
        };
        self.window_mut().top = top;
        if first_non_blank {
            self.begin_line(true, true);
        }
    }

    fn scroll_keep_cursor(&mut self, delta: i32) {
        let lines = self.line_count();
        let window = self.window_mut();
        let rows = window.rows.max(1);
        if delta > 0 {
            window.top = (window.top + delta as usize).min(lines - 1);
        } else {
            window.top = window.top.saturating_sub(delta.unsigned_abs() as usize);
        }
        let top = window.top;
        let wanted = window.cursor.line.clamp(top, (top + rows - 1).min(lines - 1));
        if wanted != window.cursor.line {
            window.cursor.line = wanted;
            self.update_curswant();
            let want = self.window().curswant;
            self.col_advance(want);
        }
    }

    fn half_page(&mut self, down: bool, count: usize) {
        let lines = self.line_count();
        let rows = self.window().rows.max(1);
        let amount = if count > 0 { count } else { (rows / 2).max(1) };
        let cursor = self.cursor();
        if (down && cursor.line + 1 >= lines) || (!down && cursor.line == 0) {
            self.fail();
            return;
        }
        self.update_curswant();
        let window = self.window_mut();
        if down {
            window.top = (window.top + amount).min(lines.saturating_sub(rows).max(window.top));
            window.cursor.line = (cursor.line + amount).min(lines - 1);
        } else {
            window.top = window.top.saturating_sub(amount);
            window.cursor.line = cursor.line.saturating_sub(amount);
        }
        self.begin_line_sol();
    }

    fn page(&mut self, down: bool, count: usize) {
        let lines = self.line_count();
        let rows = self.window().rows.max(1);
        let cursor = self.cursor();
        if (down && cursor.line + 1 >= lines) || (!down && self.window().top == 0 && cursor.line == 0) {
            self.fail();
            return;
        }
        let step = rows.saturating_sub(2).max(1) * count;
        let window = self.window_mut();
        if down {
            window.top = (window.top + step).min(lines - 1);
            window.cursor.line = window.top.max(cursor.line.min(window.top));
        } else {
            window.top = window.top.saturating_sub(step);
            let bottom = (window.top + rows - 1).min(lines - 1);
            window.cursor.line = bottom.min(cursor.line);
        }
        self.begin_line_sol();
    }

    fn jump(&mut self, older: bool, count: usize) {
        let here = (self.buffer_id(), self.cursor());
        let window = self.window_mut();
        let total = window.jumps.len();
        if older {
            if window.jump_at < count {
                self.fail();
                return;
            }
            // Coming back from the newest, this place goes on the end, to return to.
            if window.jump_at == total {
                window.jumps.retain(|(b, p)| *b != here.0 || p.line != here.1.line);
                window.jumps.push(here);
                let added = window.jumps.len();
                window.jump_at = added.saturating_sub(1);
            }
            if window.jump_at < count {
                self.fail();
                return;
            }
            window.jump_at -= count;
        } else {
            if window.jump_at + count >= total {
                self.fail();
                return;
            }
            window.jump_at += count;
        }
        let (buffer, place) = window.jumps[window.jump_at];
        if self.buffer_at(buffer).is_none() {
            self.fail();
            return;
        }
        if buffer != self.buffer_id() {
            self.switch_to_buffer(buffer);
        }
        self.window_mut().cursor = place;
        self.want_curswant();
    }

    fn change_list(&mut self, older: bool, count: usize) {
        let list_len = self.buffer().change_list.len();
        if list_len == 0 {
            self.fail();
            return;
        }
        let at = self.window().change_at.min(list_len);
        // Past either end it stops at that end, unless it's there already.
        let new = if older {
            match at.checked_sub(count) {
                Some(new) => new,
                None if at == 0 => {
                    self.fail();
                    return;
                }
                None => 0,
            }
        } else if at + count >= list_len {
            if at == list_len - 1 {
                self.fail();
                return;
            }
            list_len - 1
        } else {
            at + count
        };
        let place = self.buffer().change_list[new];
        let window = self.window_mut();
        window.change_at = new;
        window.cursor = place;
        self.want_curswant();
    }

    fn file_info(&mut self) {
        let cursor = self.cursor();
        let lines = self.line_count();
        let name = self.buffer().path.clone().unwrap_or_default();
        self.say(m::file_info(name, alloc::format!("{}", cursor.line + 1), alloc::format!("{lines}")));
    }

    fn tab_key(&mut self, next: bool, count: usize) {
        let tabs = self.tabs.len();
        let target = if next {
            if count > 0 { count - 1 } else { (self.tab + 1) % tabs }
        } else {
            (self.tab + tabs - count.max(1) % tabs) % tabs
        };
        if target >= tabs {
            self.fail();
            return;
        }
        self.go_to_tab(target);
    }

    /// Ctrl-W and what follows.
    fn window_command(&mut self, c: char, count: usize) {
        match c {
            's' | 'S' => self.split_window(false, None),
            'v' => self.split_window(true, None),
            'w' | 'W' | 'p' | 'h' | 'j' | 'k' | 'l' | 't' | 'b' => self.move_to_window(c, count),
            'q' => self.ex_line("q"),
            'c' => self.ex_line("close"),
            'o' => self.ex_line("only"),
            'n' => self.ex_line("new"),
            _ => self.fail(),
        }
    }

    pub(super) fn split_window(&mut self, side_by_side: bool, path: Option<&str>) {
        let old = self.window_id();
        let mut new = self.window().clone();
        new.changes = vec![crate::buffer::LineChange { first: 0, removed: usize::MAX, added: usize::MAX, recolored: usize::MAX }];
        self.windows.push(Some(new));
        let id = self.windows.len() - 1;
        let tab = &mut self.tabs[self.tab];
        tab.layout.split(old, id, side_by_side);
        tab.current = id;
        self.effects.push(Effect::Layout);
        if let Some(path) = path {
            self.edit_file(path, false);
        }
    }

    fn move_to_window(&mut self, c: char, count: usize) {
        let mut panes = Vec::new();
        self.tabs[self.tab].layout.panes(&mut panes);
        let current = self.window_id();
        let at = panes.iter().position(|p| *p == current).unwrap_or(0);
        let total = panes.len();
        let tab = &self.tabs[self.tab];
        let target = match c {
            'w' if count > 0 => panes[(count - 1).min(total - 1)],
            'w' => panes[(at + 1) % total],
            'W' => panes[(at + total - 1) % total],
            'p' => tab.previous.filter(|pane| panes.contains(pane)).unwrap_or(current),
            't' => panes[0],
            'b' => panes[total - 1],
            _ => {
                let (across, forward) = (matches!(c, 'h' | 'l'), matches!(c, 'j' | 'l'));
                let mut place = current;
                for _ in 0..count.max(1) {
                    match tab.layout.beside(place, across, forward) {
                        Some(next) => place = next,
                        None => break,
                    }
                }
                place
            }
        };
        if target != current {
            self.leave_modes();
            let tab = &mut self.tabs[self.tab];
            tab.previous = Some(current);
            tab.current = target;
        }
    }

    pub(super) fn new_tab_id(&mut self) -> u64 {
        self.next_tab += 1;
        self.next_tab - 1
    }

    pub(super) fn close_window_layout(&mut self, id: usize) {
        let tab = self.tab;
        let mut panes = Vec::new();
        self.tabs[tab].layout.panes(&mut panes);
        if panes.len() <= 1 {
            self.tabs.remove(tab);
            if self.tabs.is_empty() {
                self.effects.push(Effect::Quit);
                let number = self.new_tab_id();
                self.tabs.push(super::Tab { id: number, layout: Layout::Pane(id), current: id, previous: None });
                return;
            }
            self.tab = tab.min(self.tabs.len() - 1);
        } else {
            let at = panes.iter().position(|p| *p == id).unwrap_or(0);
            let next = panes[if at + 1 < panes.len() { at + 1 } else { at - 1 }];
            let tab = &mut self.tabs[tab];
            tab.layout.remove(id);
            tab.current = next;
        }
        self.windows[id] = None;
        self.effects.push(Effect::Layout);
    }

    fn goto_definition(&mut self, global: bool) {
        let Some((_, word)) = self.word_under_cursor() else {
            self.fail();
            return;
        };
        let Ok(pattern) = self.pattern_for(&alloc::format!("\\<{}\\>", super::search::escape_literal(&word))) else {
            self.fail();
            return;
        };
        // It's what `n` goes on looking for.
        self.search.text = alloc::format!("\\V\\<{}\\>", word.replace('\\', "\\\\"));
        // From the file's start for a global name, from the block's for a local one.
        let cursor = self.cursor();
        let start = if global {
            0
        } else {
            let mut line = cursor.line;
            while line > 0 {
                let text = self.line(line);
                if text.as_bytes().first() == Some(&b'{') {
                    break;
                }
                line -= 1;
            }
            line
        };
        match self.first_match_from(&pattern, Pos::new(start, 0)) {
            Some(place) => {
                self.set_previous_mark();
                self.set_cursor(place);
                self.want_curswant();
            }
            None => self.fail(),
        }
    }

    fn select_word_under_cursor(&mut self) {
        let _ = self.select_object(Object::from_key('w', true).expect("the word object exists"), 1);
    }

    pub(super) fn select_word(&mut self) {
        self.select_word_under_cursor();
    }

    /// The character after a place, for commands that end after what they're on.
    pub(super) fn after_char(&self, pos: Pos) -> Pos {
        let line = self.line(pos.line);
        Pos::new(pos.line, next_grapheme(&line, pos.col))
    }
}

pub(super) fn kind_number(kind: VisualKind) -> u8 {
    match kind {
        VisualKind::Char => 0,
        VisualKind::Line => 1,
        VisualKind::Block => 2,
    }
}

pub(super) fn kind_of(number: u8) -> VisualKind {
    match number {
        1 => VisualKind::Line,
        2 => VisualKind::Block,
        _ => VisualKind::Char,
    }
}
