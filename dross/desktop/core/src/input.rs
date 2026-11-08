//! Focused text input. Byte offsets refer to this bounded snapshot, never to another revision.
use crate::{
    canvas::Rect,
    protocol::{Fault, Key, MAX_TEXT, Mods},
};
use alloc::{string::String, vec::Vec};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Purpose {
    #[default]
    Text,
    Email,
    Url,
    Number,
    Phone,
    Code,
    Terminal,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum EnterAction {
    #[default]
    Newline,
    Done,
    Next,
    Search,
    Send,
    Go,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Privacy {
    #[default]
    Normal,
    Private,
    Secret,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputOptions {
    pub purpose: Purpose,
    pub action: EnterAction,
    pub privacy: Privacy,
    pub multiline: bool,
    pub literal: bool,
    pub action_enabled: bool,
}
impl Default for InputOptions {
    fn default() -> Self {
        Self {
            purpose: Purpose::Text,
            action: EnterAction::Done,
            privacy: Privacy::Normal,
            multiline: false,
            literal: false,
            action_enabled: true,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextState {
    pub widget: u64,
    pub revision: u64,
    pub options: InputOptions,
    pub context: String,
    pub anchor: u32,
    pub focus: u32,
    pub caret: Rect,
    /// Whether context contains the whole editable document. False also denotes a context-free stream.
    pub complete: bool,
}
impl TextState {
    pub fn valid(&self) -> bool {
        self.context.len() <= MAX_TEXT
            && self.context.is_char_boundary(self.anchor as usize)
            && self.context.is_char_boundary(self.focus as usize)
            && (self.options.privacy != Privacy::Secret
                || (self.context.is_empty() && !self.complete))
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditCommand {
    Commit(String),
    Replace { start: u32, end: u32, text: String },
    Preedit { text: String, cursor: u32 },
    Finish,
    Cancel,
    Select { anchor: u32, focus: u32 },
    Key { key: Key, mods: Mods },
    Action,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub session: u64,
    pub sequence: u32,
    pub widget: u64,
    pub revision: u64,
    pub command: EditCommand,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextReply {
    pub session: u64,
    pub sequence: u32,
    pub accepted: bool,
    pub state: Option<TextState>,
}

pub(crate) fn u64_at(p: &[u8], at: usize) -> Result<u64, Fault> {
    Ok(u64::from_le_bytes(
        p.get(at..at + 8)
            .ok_or(Fault::Malformed)?
            .try_into()
            .unwrap(),
    ))
}
fn word(p: &[u8], at: usize) -> Result<u32, Fault> {
    Ok(u32::from_le_bytes(
        p.get(at..at + 4)
            .ok_or(Fault::Malformed)?
            .try_into()
            .unwrap(),
    ))
}
fn put(p: &mut Vec<u8>, n: u32) {
    p.extend_from_slice(&n.to_le_bytes());
}
fn string(p: &[u8]) -> Result<String, Fault> {
    if p.len() > MAX_TEXT {
        return Err(Fault::Limit);
    }
    Ok(String::from(
        core::str::from_utf8(p).map_err(|_| Fault::Malformed)?,
    ))
}
pub(crate) fn put_state(p: &mut Vec<u8>, state: &Option<TextState>) -> Result<(), Fault> {
    let Some(s) = state else {
        p.push(0);
        return Ok(());
    };
    if !s.valid() {
        return Err(Fault::Malformed);
    }
    p.push(1);
    p.extend_from_slice(&s.widget.to_le_bytes());
    p.extend_from_slice(&s.revision.to_le_bytes());
    p.extend_from_slice(&[
        s.options.purpose as u8,
        s.options.action as u8,
        s.options.privacy as u8,
        u8::from(s.options.multiline)
            | (u8::from(s.options.literal) << 1)
            | (u8::from(s.options.action_enabled) << 2)
            | (u8::from(s.complete) << 3),
    ]);
    for n in [
        s.anchor,
        s.focus,
        s.caret.x as u32,
        s.caret.y as u32,
        s.caret.w,
        s.caret.h,
    ] {
        put(p, n)
    }
    p.extend_from_slice(s.context.as_bytes());
    Ok(())
}
pub(crate) fn read_state(p: &[u8]) -> Result<Option<TextState>, Fault> {
    if p == [0] {
        return Ok(None);
    }
    if p.len() < 45 || p[0] != 1 || p[20] & !15 != 0 {
        return Err(Fault::Malformed);
    }
    let purpose = match p[17] {
        0 => Purpose::Text,
        1 => Purpose::Email,
        2 => Purpose::Url,
        3 => Purpose::Number,
        4 => Purpose::Phone,
        5 => Purpose::Code,
        6 => Purpose::Terminal,
        _ => return Err(Fault::Malformed),
    };
    let action = match p[18] {
        0 => EnterAction::Newline,
        1 => EnterAction::Done,
        2 => EnterAction::Next,
        3 => EnterAction::Search,
        4 => EnterAction::Send,
        5 => EnterAction::Go,
        _ => return Err(Fault::Malformed),
    };
    let privacy = match p[19] {
        0 => Privacy::Normal,
        1 => Privacy::Private,
        2 => Privacy::Secret,
        _ => return Err(Fault::Malformed),
    };
    let s = TextState {
        widget: u64_at(p, 1)?,
        revision: u64_at(p, 9)?,
        options: InputOptions {
            purpose,
            action,
            privacy,
            multiline: p[20] & 1 != 0,
            literal: p[20] & 2 != 0,
            action_enabled: p[20] & 4 != 0,
        },
        anchor: word(p, 21)?,
        focus: word(p, 25)?,
        caret: Rect::new(
            word(p, 29)? as i32,
            word(p, 33)? as i32,
            word(p, 37)?,
            word(p, 41)?,
        ),
        context: string(&p[45..])?,
        complete: p[20] & 8 != 0,
    };
    if !s.valid() {
        return Err(Fault::Malformed);
    }
    Ok(Some(s))
}
pub(crate) fn put_edit(p: &mut Vec<u8>, e: &TextEdit) -> Result<(), Fault> {
    p.extend_from_slice(&e.session.to_le_bytes());
    put(p, e.sequence);
    p.extend_from_slice(&e.widget.to_le_bytes());
    p.extend_from_slice(&e.revision.to_le_bytes());
    match &e.command {
        EditCommand::Commit(s) => {
            p.push(0);
            p.extend_from_slice(s.as_bytes())
        }
        EditCommand::Replace { start, end, text } => {
            p.push(1);
            put(p, *start);
            put(p, *end);
            p.extend_from_slice(text.as_bytes())
        }
        EditCommand::Preedit { text, cursor } => {
            p.push(2);
            put(p, *cursor);
            p.extend_from_slice(text.as_bytes())
        }
        EditCommand::Finish => p.push(3),
        EditCommand::Cancel => p.push(4),
        EditCommand::Select { anchor, focus } => {
            p.push(5);
            put(p, *anchor);
            put(p, *focus)
        }
        EditCommand::Key { key, mods } => {
            p.push(6);
            put(p, crate::protocol::key_code(*key));
            p.push(mods.0)
        }
        EditCommand::Action => p.push(7),
    }
    read_edit(p).map(|_| ())
}
pub(crate) fn read_edit(p: &[u8]) -> Result<TextEdit, Fault> {
    if p.len() < 29 {
        return Err(Fault::Malformed);
    }
    let c = &p[29..];
    let command = match (p[28], c.len()) {
        (0, _) => EditCommand::Commit(string(c)?),
        (1, n) if n >= 8 => EditCommand::Replace {
            start: word(c, 0)?,
            end: word(c, 4)?,
            text: string(&c[8..])?,
        },
        (2, n) if n >= 4 => {
            let text = string(&c[4..])?;
            let cursor = word(c, 0)?;
            if !text.is_char_boundary(cursor as usize) {
                return Err(Fault::Malformed);
            }
            EditCommand::Preedit { text, cursor }
        }
        (3, 0) => EditCommand::Finish,
        (4, 0) => EditCommand::Cancel,
        (5, 8) => EditCommand::Select {
            anchor: word(c, 0)?,
            focus: word(c, 4)?,
        },
        (6, 5)
            if c[4] & !(Mods::SHIFT | Mods::CTRL | Mods::ALT | Mods::SUPER | Mods::CAPS) == 0 =>
        {
            EditCommand::Key {
                key: crate::protocol::decode_key(word(c, 0)?)?,
                mods: Mods(c[4]),
            }
        }
        (7, 0) => EditCommand::Action,
        _ => return Err(Fault::Malformed),
    };
    Ok(TextEdit {
        session: u64_at(p, 0)?,
        sequence: word(p, 8)?,
        widget: u64_at(p, 12)?,
        revision: u64_at(p, 20)?,
        command,
    })
}
