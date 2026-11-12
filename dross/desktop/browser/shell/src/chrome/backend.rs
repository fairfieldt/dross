use std::collections::VecDeque;

use oscar_ui::{Backend, BackendError, BackendEvent, Cursor, Rect, Relation, TextState};

use super::Command;

/// An owned canvas and queued native-window requests, never a window transport.
/// The runtime publishes the composed canvas and reports real clipboard outcomes.
#[derive(Default)]
pub(super) struct CanvasBackend {
    pub now: u64,
    pub pending: VecDeque<BackendEvent>,
    pub commands: Vec<Command>,
    pub changed: bool,
    pub clipboard: String,
    pub text_input: Option<oscar_ui::input::TextState>,
    pub cursor: Cursor,
}

impl Backend for CanvasBackend {
    fn poll(&mut self) -> Result<Option<BackendEvent>, BackendError> {
        Ok(self.pending.pop_front())
    }
    fn can_present(&self) -> bool {
        true
    }
    fn present(&mut self, _: &[u32], _: u32, _: &[Rect]) -> Result<(), BackendError> {
        self.changed = true;
        Ok(())
    }
    fn wait(&mut self, _: u64) -> Result<(), BackendError> {
        // Chrome only pumps Ui::wait(now). Its owner waits on real native events.
        Err(BackendError::Protocol)
    }
    fn now(&self) -> u64 {
        self.now
    }
    fn open_child(
        &self,
        _: u32,
        _: u32,
        _: &str,
        _: Relation,
    ) -> Result<(Self, u32, u32), BackendError> {
        Err(BackendError::Disconnected)
    }
    fn has_clipboard(&self) -> bool {
        true
    }
    fn set_clipboard(&mut self, text: &str) -> Result<(), BackendError> {
        self.commands.push(Command::ClipboardWrite(text.into()));
        Ok(())
    }
    fn request_clipboard(&mut self) -> Result<(), BackendError> {
        self.commands.push(Command::ClipboardRead);
        Ok(())
    }
    fn take_clipboard(&mut self) -> String {
        std::mem::take(&mut self.clipboard)
    }
    fn set_text_state(&mut self, state: TextState) -> Result<(), BackendError> {
        self.commands.push(Command::TextState(state));
        Ok(())
    }
    fn set_text_input(
        &mut self,
        state: Option<oscar_ui::input::TextState>,
    ) -> Result<(), BackendError> {
        self.text_input = state.clone();
        self.commands.push(Command::TextInput(state));
        Ok(())
    }
    fn reply_text_input(&mut self, reply: oscar_ui::input::TextReply) -> Result<(), BackendError> {
        self.commands.push(Command::TextReply(reply));
        Ok(())
    }
    fn show_input_panel(&mut self, visible: bool) -> Result<(), BackendError> {
        self.commands.push(Command::ShowInputPanel(visible));
        Ok(())
    }
    fn set_cursor(&mut self, cursor: Cursor) -> Result<(), BackendError> {
        self.cursor = cursor;
        self.commands.push(Command::Cursor(cursor));
        Ok(())
    }
}
