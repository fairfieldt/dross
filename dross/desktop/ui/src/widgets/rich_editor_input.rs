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
    pub(super) fn layout_preedit(&mut self, cx: &mut Cx) {
        self.preedit_layout = self.preedit.as_ref().map(|(text, _)| {
            let style = oscar_text::Style {
                size: cx.theme().text_size * cx.scale(),
                family: oscar_text::Family::Sans,
                direction: oscar_text::Direction::Auto,
                align: oscar_text::Align::Start,
                locale: None,
            };
            cx.shared_text().layout(text, &style, None)
        });
    }
    pub(super) fn paint_preedit(&self, cx: &mut PaintCx) {
        if let (Some(layout), Some(caret)) = (&self.preedit_layout, self.caret_rect()) {
            let width = layout.width().div_ceil(self.scale).max(2);
            let height = layout.height().div_ceil(self.scale).max(caret.h);
            let area = Rect::new(caret.x, caret.y, width, height);
            cx.fill(area, cx.theme().paper);
            cx.text(layout, caret.x, caret.y, cx.ink());
            cx.fill(
                Rect::new(caret.x, caret.y + height as i32 - 1, width, 1),
                cx.ink(),
            );
        }
    }
    pub(super) fn finish_preedit(&mut self, cx: &mut Cx) {
        if let Some((text, _)) = self.preedit.take() {
            let (from, to) = self.ordered();
            self.edit(cx, RichEdit::Replace { from, to, text });
            self.preedit_layout = None;
            cx.repaint();
        }
    }
    pub(super) fn input_command(&mut self, cx: &mut Cx, command: &EditCommand) -> Handled {
        match command {
            EditCommand::Commit(text) => {
                self.preedit = None;
                self.preedit_layout = None;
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
                self.preedit = Some((text.clone(), *cursor));
                self.layout_preedit(cx);
                cx.repaint();
            }
            EditCommand::Finish => self.finish_preedit(cx),
            EditCommand::Cancel => {
                self.preedit = None;
                self.preedit_layout = None;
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
                self.preedit = None;
                self.preedit_layout = None;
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
                self.preedit = None;
                self.preedit_layout = None;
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
                if self.preedit.is_some() {
                    self.finish_preedit(cx)
                } else {
                    return self.key(cx, *key, *mods);
                }
            }
            EditCommand::Action => {
                if self.preedit.is_some() {
                    self.finish_preedit(cx)
                } else {
                    return self.key(cx, Key::Enter, Mods::default());
                }
            }
        }
        Handled::Yes
    }
}
