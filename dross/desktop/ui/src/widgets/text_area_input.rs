use super::*;
use oscar_desktop::input::{EditCommand, EnterAction, InputOptions, Privacy, TextState};
impl TextArea {
    pub fn input_options(mut self, options: InputOptions) -> Self {
        self.input_options = Some(options);
        self
    }
    pub(super) fn options(&self) -> InputOptions {
        self.input_options.unwrap_or(InputOptions {
            multiline: self.multi_line,
            action: if self.multi_line && !self.submit_on_enter {
                EnterAction::Newline
            } else {
                EnterAction::Done
            },
            ..Default::default()
        })
    }
    pub(super) fn input_snapshot(&self) -> Option<TextState> {
        let editor = self.editor.as_ref()?;
        let options = self.options();
        let mut context = self.text();
        let (mut anchor, mut focus) = self
            .compose_saved
            .as_ref()
            .map_or_else(|| editor.selection_ends(), |s| (s.start, s.end));
        let complete = context.len() <= oscar_desktop::protocol::MAX_TEXT
            && options.privacy != Privacy::Secret;
        if !complete {
            context.clear();
            anchor = 0;
            focus = 0;
        }
        let scale = self.input_scale.max(1);
        let caret = editor.caret().map_or(Rect::new(4, 4, 1, 16), |c| {
            Rect::new(
                self.text_left() + (c.x - self.scroll_x) / scale as i32,
                PAD as i32 + (c.y + self.text_shift() - self.scroll_y) / scale as i32,
                1,
                c.height.div_ceil(scale),
            )
        });
        Some(TextState {
            widget: 0,
            revision: 0,
            options,
            context,
            anchor: anchor as u32,
            focus: focus as u32,
            caret,
            complete,
        })
    }
    pub(super) fn paint_secret(&self, cx: &mut PaintCx) {
        let text = self.text();
        let mut at = 0;
        let mut count = 0;
        while at < text.len() {
            at = oscar_text::clean::next_grapheme(&text, at);
            count += 1;
        }
        let visible = (cx.width().saturating_sub(PAD * 2) / 10) as usize;
        let count = count.min(visible);
        let ink = cx.ink();
        for i in 0..count {
            cx.fill(
                Rect::new(PAD as i32 + i as i32 * 10, PAD as i32 + 5, 5, 5),
                ink,
            );
        }
        if cx.focused() && self.caret_on {
            cx.fill(
                Rect::new(PAD as i32 + count as i32 * 10, PAD as i32, 1, 16),
                ink,
            );
        }
    }
    pub(super) fn finish_preedit(&mut self, cx: &mut Cx) {
        if let Some(saved) = self.compose_saved.take() {
            if let Some(editor) = &mut self.editor {
                editor.apply(cx.text_system(), EditOp::FinishCompose)
            }
            self.undo.push(saved);
            self.redo.clear();
            self.run = Run::None;
            let mut bytes: usize = self.undo.iter().map(|s| s.text.len()).sum();
            while self.undo.len() > UNDO_STEPS || (bytes > UNDO_BYTES && self.undo.len() > 1) {
                bytes -= self.undo.remove(0).text.len();
            }
            self.edited(cx, true);
        }
    }
    pub(super) fn input_command(&mut self, cx: &mut Cx, command: &EditCommand) -> Handled {
        match command {
            EditCommand::Commit(text) => {
                let Some(editor) = &self.editor else {
                    return Handled::No;
                };
                let used = self.compose_saved.as_ref().map_or_else(
                    || {
                        editor
                            .raw_text()
                            .len()
                            .saturating_sub(editor.selection().len())
                    },
                    |s| s.text.len().saturating_sub(s.end.abs_diff(s.start)),
                );
                if used.saturating_add(text.len()) > self.max_bytes {
                    return Handled::No;
                }
                if text.is_empty() && self.compose_saved.is_none() {
                    if !editor.selection().is_empty() {
                        self.apply(cx, EditOp::Delete, true);
                    }
                    return Handled::Yes;
                }
                if self.compose_saved.is_some() {
                    if self.input_command(
                        cx,
                        &EditCommand::Preedit {
                            text: text.clone(),
                            cursor: text.len() as u32,
                        },
                    ) == Handled::No
                    {
                        return Handled::No;
                    }
                    self.finish_preedit(cx);
                } else {
                    self.insert(cx, text)
                }
            }
            EditCommand::Preedit { text, cursor } => {
                if !text.is_char_boundary(*cursor as usize)
                    || (!self.multi_line && text.contains(['\n', '\r']))
                {
                    return Handled::No;
                }
                let Some(original) = self
                    .compose_saved
                    .as_ref()
                    .map(|s| s.text.len() - s.end.abs_diff(s.start))
                    .or_else(|| {
                        self.editor
                            .as_ref()
                            .map(|e| e.raw_text().len() - e.selection().len())
                    })
                else {
                    return Handled::No;
                };
                if original.saturating_add(text.len()) > self.max_bytes {
                    return Handled::No;
                }
                if self.compose_saved.is_none() {
                    self.compose_saved = self.snapshot();
                }
                if let Some(editor) = &mut self.editor {
                    editor.apply(
                        cx.text_system(),
                        EditOp::Compose {
                            text,
                            cursor: Some((*cursor as usize, *cursor as usize)),
                        },
                    );
                }
                self.edited(cx, false);
            }
            EditCommand::Finish => self.finish_preedit(cx),
            EditCommand::Cancel => {
                if let Some(saved) = self.compose_saved.take() {
                    if let Some(editor) = &mut self.editor {
                        editor.set_text(&saved.text);
                        editor.select_bytes(cx.text_system(), saved.start, saved.end);
                    }
                    self.edited(cx, false);
                }
            }
            EditCommand::Replace { start, end, text } => {
                let original = self.text();
                if self.options().privacy == Privacy::Secret
                    || original.len() > oscar_desktop::protocol::MAX_TEXT
                    || start > end
                    || !original.is_char_boundary(*start as usize)
                    || !original.is_char_boundary(*end as usize)
                    || original
                        .len()
                        .saturating_sub((*end - *start) as usize)
                        .saturating_add(text.len())
                        > self.max_bytes
                {
                    return Handled::No;
                }
                self.input_command(cx, &EditCommand::Cancel);
                self.select(cx, *start as usize..*end as usize);
                if text.is_empty() {
                    self.apply(cx, EditOp::Delete, true)
                } else {
                    self.insert(cx, text)
                }
            }
            EditCommand::Select { anchor, focus } => {
                let original = self.text();
                if self.options().privacy == Privacy::Secret
                    || original.len() > oscar_desktop::protocol::MAX_TEXT
                    || !original.is_char_boundary(*anchor as usize)
                    || !original.is_char_boundary(*focus as usize)
                {
                    return Handled::No;
                }
                self.input_command(cx, &EditCommand::Cancel);
                if let Some(editor) = &mut self.editor {
                    editor.select_bytes(cx.text_system(), *anchor as usize, *focus as usize);
                }
                self.edited(cx, false);
            }
            EditCommand::Key { key, mods } => {
                self.finish_preedit(cx);
                return self.key(cx, *key, *mods);
            }
            EditCommand::Action => {
                let options = self.options();
                if !options.action_enabled {
                    return Handled::No;
                }
                self.finish_preedit(cx);
                if options.action == EnterAction::Newline {
                    self.insert(cx, "\n")
                } else {
                    let id = cx.id();
                    cx.emit(Event::Submitted(id));
                }
            }
        }
        Handled::Yes
    }
}
