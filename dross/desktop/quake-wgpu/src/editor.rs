//! The Quake console is a context-free command stream, not an editable view of
//! scrollback. Revisioned OSCR3 replies prevent stale keyboard edits reaching it.
use crate::input::NativeInput;
use oscar_desktop::{
    canvas::Rect,
    input::{EditCommand, EnterAction, InputOptions, Purpose, TextEdit, TextReply, TextState},
};
use richter::client::input::Input;
#[derive(Default)]
pub struct Editor {
    pub focused: bool,
    revision: u64,
    preedit: String,
}
impl Editor {
    pub fn focus(&mut self, focused: bool) {
        if self.focused != focused {
            self.focused = focused;
            self.changed();
            self.preedit.clear();
        }
    }
    pub fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
    pub fn state(&self) -> Option<TextState> {
        self.focused.then(|| TextState {
            widget: 1,
            revision: self.revision,
            options: InputOptions {
                purpose: Purpose::Terminal,
                action: EnterAction::Send,
                literal: true,
                ..Default::default()
            },
            context: String::new(),
            anchor: 0,
            focus: 0,
            caret: Rect::new(8, 8, 8, 16),
            complete: false,
        })
    }
    pub fn edit(
        &mut self,
        input: &mut Input,
        native: &mut NativeInput,
        edit: TextEdit,
    ) -> anyhow::Result<TextReply> {
        let mut accepted = self.focused && edit.widget == 1 && edit.revision == self.revision;
        if accepted {
            match edit.command {
                EditCommand::Commit(text) => {
                    self.preedit.clear();
                    native.text(input, &text)?;
                }
                EditCommand::Preedit { text, .. } => self.preedit = text,
                EditCommand::Finish => {
                    native.text(input, &core::mem::take(&mut self.preedit))?;
                }
                EditCommand::Cancel => self.preedit.clear(),
                EditCommand::Action => native.text(input, "\r")?,
                EditCommand::Key { key, mods } => {
                    accepted = native.console_key(input, key, mods)?
                }
                EditCommand::Replace { .. } | EditCommand::Select { .. } => accepted = false,
            }
            if accepted {
                self.changed();
            }
        }
        Ok(TextReply {
            session: edit.session,
            sequence: edit.sequence,
            accepted,
            state: self.state(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::tests::input_with_console;
    fn edit(revision: u64, command: EditCommand) -> TextEdit {
        TextEdit {
            session: 10,
            sequence: 1,
            widget: 1,
            revision,
            command,
        }
    }
    #[test]
    fn composition_commits_once_and_stale_or_revoked_target_rejects() {
        let (mut input, console) = input_with_console();
        input.set_focus(richter::client::input::InputFocus::Console);
        let mut native = NativeInput::default();
        let mut e = Editor::default();
        e.focus(true);
        assert!(
            e.edit(
                &mut input,
                &mut native,
                edit(
                    1,
                    EditCommand::Preedit {
                        text: "é".into(),
                        cursor: 2
                    }
                )
            )
            .unwrap()
            .accepted
        );
        assert_eq!(console.borrow().get_string(), "");
        assert!(
            e.edit(&mut input, &mut native, edit(2, EditCommand::Finish))
                .unwrap()
                .accepted
        );
        assert_eq!(console.borrow().get_string(), "é");
        assert!(
            !e.edit(
                &mut input,
                &mut native,
                edit(2, EditCommand::Commit("duplicate".into()))
            )
            .unwrap()
            .accepted
        );
        e.focus(false);
        assert!(
            !e.edit(
                &mut input,
                &mut native,
                edit(4, EditCommand::Commit("hidden".into()))
            )
            .unwrap()
            .accepted
        );
        assert_eq!(console.borrow().get_string(), "é");
    }
    #[test]
    fn stream_rejects_positional_edits_without_changing_console() {
        let (mut input, console) = input_with_console();
        let mut native = NativeInput::default();
        let mut e = Editor::default();
        e.focus(true);
        assert!(
            !e.edit(
                &mut input,
                &mut native,
                edit(
                    1,
                    EditCommand::Replace {
                        start: 0,
                        end: 0,
                        text: "x".into()
                    }
                )
            )
            .unwrap()
            .accepted
        );
        assert_eq!(console.borrow().get_string(), "");
        assert_eq!(e.state().unwrap().revision, 1);
    }
}
