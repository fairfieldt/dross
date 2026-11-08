use super::*;
use oscar_desktop::input::{EditCommand, EnterAction, InputOptions, TextState};
impl RichEditor {
    fn plain_input(&self) -> Option<String> {
        let mut text = String::new();
        for (i, s) in self.slots.iter().enumerate() {
            if i != 0 {
                text.push('\n')
            }
            match &s.block.content {
                RichContent::Text { text: t, .. } => text.push_str(t),
                _ => return None,
            }
            if text.len() > oscar_desktop::protocol::MAX_TEXT {
                return None;
            }
        }
        Some(text)
    }
    fn byte_at(&self, place: Place) -> u32 {
        (self
            .slots
            .iter()
            .take(place.block)
            .map(|s| s.block.content.len() + 1)
            .sum::<usize>()
            + place.byte) as u32
    }
    fn input_place_at(&self, mut byte: usize) -> Option<Place> {
        for (block, s) in self.slots.iter().enumerate() {
            let text = s.text()?;
            if byte <= text.len() {
                return text.is_char_boundary(byte).then_some(Place { block, byte });
            }
            byte -= text.len() + 1;
        }
        None
    }
    pub(super) fn input_snapshot(&self) -> TextState {
        let text = self.plain_input();
        let complete = text.is_some();
        TextState {
            widget: 0,
            revision: 0,
            options: InputOptions {
                multiline: true,
                action: EnterAction::Newline,
                ..Default::default()
            },
            context: text.unwrap_or_default(),
            anchor: if complete {
                self.byte_at(self.anchor)
            } else {
                0
            },
            focus: if complete {
                self.byte_at(self.focus)
            } else {
                0
            },
            caret: self.caret_rect().unwrap_or(Rect::new(0, 0, 1, 16)),
            complete,
        }
    }
    pub(super) fn input_command(&mut self, cx: &mut Cx, command: &EditCommand) -> Handled {
        match command {
            EditCommand::Commit(text) => {
                self.set_composing(cx, None);
                let (from, to) = self.ordered();
                self.edit(
                    cx,
                    RichEdit::Replace {
                        from,
                        to,
                        text: text.clone(),
                    },
                );
            }
            EditCommand::Preedit { text, cursor } => {
                if !text.is_char_boundary(*cursor as usize) {
                    return Handled::No;
                }
                self.set_composing(
                    cx,
                    (!text.is_empty()).then(|| Preedit {
                        utf8: text.clone(),
                        cursor: Some(*cursor),
                        segments: alloc::vec![crate::PreeditSegment {
                            len: text.len() as u32,
                            emphasis: true
                        }],
                    }),
                );
            }
            EditCommand::Finish => self.commit_composing(cx),
            EditCommand::Cancel => {
                self.set_composing(cx, None);
                cx.repaint();
            }
            EditCommand::Select { anchor, focus } => {
                if self.plain_input().is_none() {
                    return Handled::No;
                }
                let (Some(anchor), Some(focus)) = (
                    self.input_place_at(*anchor as usize),
                    self.input_place_at(*focus as usize),
                ) else {
                    return Handled::No;
                };
                self.set_composing(cx, None);
                self.set_selection(anchor, focus);
                self.moved(cx);
            }
            EditCommand::Replace { start, end, text } => {
                if start > end || self.plain_input().is_none() {
                    return Handled::No;
                }
                let (Some(from), Some(to)) = (
                    self.input_place_at(*start as usize),
                    self.input_place_at(*end as usize),
                ) else {
                    return Handled::No;
                };
                self.set_composing(cx, None);
                self.edit(
                    cx,
                    RichEdit::Replace {
                        from,
                        to,
                        text: text.clone(),
                    },
                );
            }
            EditCommand::Key { key, mods } => {
                if self.composing.is_some() {
                    self.commit_composing(cx)
                } else {
                    return self.key(cx, *key, *mods);
                }
            }
            EditCommand::Action => {
                if self.composing.is_some() {
                    self.commit_composing(cx)
                } else {
                    return self.key(cx, Key::Enter, Mods::default());
                }
            }
        }
        Handled::Yes
    }
}
