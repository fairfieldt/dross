use super::*;
use oscar_desktop::input::{EditCommand, EnterAction, InputOptions, Privacy, Purpose, TextState};
impl TextArea {
    pub fn input_options(mut self, options: InputOptions) -> Self {
        if options.privacy == Privacy::Secret {
            self.secret = Some(String::new());
            self.content_type = ContentType::Password;
        }
        self.input_options = Some(options);
        self
    }
    fn options(&self) -> InputOptions {
        let mut options = self.input_options.unwrap_or(InputOptions {
            multiline: self.multi_line,
            action: if self.multi_line && !self.submit_on_enter {
                EnterAction::Newline
            } else {
                EnterAction::Done
            },
            ..Default::default()
        });
        if self.secret.is_some() {
            options.privacy = Privacy::Secret;
        }
        if self.content_type == ContentType::Number {
            options.purpose = Purpose::Number;
        }
        options
    }
    pub(super) fn input_snapshot(&self) -> Option<TextState> {
        let hint = self.text_input()?;
        let editor = self.editor.as_ref()?;
        let options = self.options();
        let mut context = self.text();
        let (mut anchor, mut focus) = self
            .composing
            .as_ref()
            .and_then(|c| c.before.as_ref())
            .map_or_else(|| editor.selection_ends(), |s| (s.start, s.end));
        let complete = context.len() <= oscar_desktop::protocol::MAX_TEXT
            && options.privacy != Privacy::Secret;
        if !complete {
            context.clear();
            anchor = 0;
            focus = 0;
        }
        Some(TextState {
            widget: 0,
            revision: 0,
            options,
            context,
            anchor: anchor as u32,
            focus: focus as u32,
            caret: hint.caret,
            complete,
        })
    }
    pub(super) fn input_command(&mut self, cx: &mut Cx, command: &EditCommand) -> Handled {
        if self.read_only {
            return Handled::No;
        }
        match command {
            EditCommand::Commit(text) => {
                let original = self.text();
                let range = self
                    .composing
                    .as_ref()
                    .and_then(|c| c.before.as_ref())
                    .map_or_else(
                        || self.selection(),
                        |s| s.start.min(s.end)..s.start.max(s.end),
                    );
                if original
                    .len()
                    .saturating_sub(range.len())
                    .saturating_add(text.len())
                    > self.max_bytes
                    || (!self.multi_line && text.contains(['\n', '\r']))
                {
                    return Handled::No;
                }
                self.cancel_composing(cx);
                if text.is_empty() {
                    if self.secret.is_some() {
                        self.secret_splice(cx, range, "");
                        self.edited(cx, true)
                    } else if !range.is_empty() {
                        self.apply(cx, EditOp::Delete, true)
                    }
                } else {
                    self.insert(cx, text)
                }
            }
            EditCommand::Preedit { text, cursor } => {
                if self.secret.is_some()
                    || !text.is_char_boundary(*cursor as usize)
                    || (!self.multi_line && text.contains(['\n', '\r']))
                {
                    return Handled::No;
                }
                let original = self.text();
                let range = self
                    .composing
                    .as_ref()
                    .and_then(|c| c.before.as_ref())
                    .map_or_else(
                        || self.selection(),
                        |s| s.start.min(s.end)..s.start.max(s.end),
                    );
                if original
                    .len()
                    .saturating_sub(range.len())
                    .saturating_add(text.len())
                    > self.max_bytes
                {
                    return Handled::No;
                }
                self.compose(
                    cx,
                    &Preedit {
                        utf8: text.clone(),
                        cursor: Some(*cursor),
                        segments: if text.is_empty() {
                            Vec::new()
                        } else {
                            alloc::vec![PreeditSegment {
                                len: text.len() as u32,
                                emphasis: true
                            }]
                        },
                    },
                );
            }
            EditCommand::Finish => self.commit_composing(cx),
            EditCommand::Cancel => self.cancel_composing(cx),
            EditCommand::Replace { start, end, text } => {
                let original = self.text();
                if self.secret.is_some()
                    || original.len() > oscar_desktop::protocol::MAX_TEXT
                    || start > end
                    || !original.is_char_boundary(*start as usize)
                    || !original.is_char_boundary(*end as usize)
                    || (!self.multi_line && text.contains(['\n', '\r']))
                    || original
                        .len()
                        .saturating_sub((*end - *start) as usize)
                        .saturating_add(text.len())
                        > self.max_bytes
                {
                    return Handled::No;
                }
                self.cancel_composing(cx);
                self.select(cx, *start as usize..*end as usize);
                if text.is_empty() {
                    self.apply(cx, EditOp::Delete, true)
                } else {
                    self.insert(cx, text)
                }
            }
            EditCommand::Select { anchor, focus } => {
                let original = self.text();
                if self.secret.is_some()
                    || original.len() > oscar_desktop::protocol::MAX_TEXT
                    || !original.is_char_boundary(*anchor as usize)
                    || !original.is_char_boundary(*focus as usize)
                {
                    return Handled::No;
                }
                self.cancel_composing(cx);
                if let Some(editor) = &mut self.editor {
                    editor.select_bytes(cx.text_system(), *anchor as usize, *focus as usize);
                }
                self.edited(cx, false);
            }
            EditCommand::Key { key, mods } => return self.key(cx, *key, *mods),
            EditCommand::Action => {
                let options = self.options();
                if !options.action_enabled {
                    return Handled::No;
                }
                self.commit_composing(cx);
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
