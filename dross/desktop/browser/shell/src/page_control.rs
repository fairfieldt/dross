//! The page's controls that the browser shows for it: a `<select>`'s list, a colour, a script's `alert`, `confirm`
//! and `prompt`, and a context menu. Each is a window of the toolkit's, modal over the browser's, built from the
//! description the engine sends (Prompt), and gives back what the user chose (Answer). What a page writes is shown
//! as its words, never the browser's, and a dialog's title names the page that asks.

/// One choice of a `<select>`, with the group it is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: usize,
    pub label: String,
    pub group: Option<String>,
    pub disabled: bool,
}

/// What to show for a page's control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prompt {
    Select { choices: Vec<Choice>, selected: Vec<usize>, multiple: bool },
    Color { current: Option<[u8; 3]> },
    /// A file input: the system picker (oscar_file_chooser) shows the user's files, not a window of the browser's.
    /// `extensions` are the input's `accept` ones, in lower case; none takes any file.
    Files { multiple: bool, extensions: Vec<String> },
    Alert { message: String },
    Confirm { message: String },
    Prompt { message: String, value: String },
    /// A context menu: each item's label and whether it can be chosen; None is a separator.
    Menu { items: Vec<Option<(String, bool)>> },
}

/// What the user chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The ids of the chosen `<select>` options.
    Select(Vec<usize>),
    Color([u8; 3]),
    /// OK on an alert or confirm; for a prompt, with its text.
    Confirm(Option<String>),
    /// Cancel, Escape or closing the window: the page gets what it would without an answer.
    Dismiss,
    /// The index of the chosen context menu item.
    Menu(usize),
    /// The paths of the files the picker gave (dross_host's `/picked/N/NAME`).
    Files(Vec<String>),
}

/// `#rrggbb` (or `rrggbb`) as a colour.
pub fn parse_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim().strip_prefix('#').unwrap_or(text.trim());
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let part = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

pub fn format_color([red, green, blue]: [u8; 3]) -> String {
    format!("#{red:02x}{green:02x}{blue:02x}")
}

pub use shown::{Shown, size};
#[cfg(target_os = "dross")]
pub use shown::PageControl;

mod shown {
    use std::sync::Arc;

    use oscar_desktop::protocol::Key;
    use oscar_intl::Intl;
    use oscar_text::TextSystem;
    use oscar_ui::widgets::{Button, Checkbox, Column, Label, List, ListRow, Row, Scroll, TextArea};
    use oscar_ui::{Backend, BackendError, Event, Id, Scale, Ui, UiOptions};

    use super::{Answer, Prompt, format_color, parse_color};
    use crate::chrome::m;

    enum Kind {
        /// One choice: a list, chosen with a click or Enter. The rows' option ids, None for a group's heading.
        One { list: Id<List>, ids: Vec<Option<usize>> },
        /// Several: a box for each, and OK.
        Several { boxes: Vec<(Id<Checkbox>, usize)>, ok: Id<Button> },
        Color { field: Id<TextArea>, ok: Id<Button> },
        Dialog { field: Option<Id<TextArea>>, ok: Id<Button>, cancel: Option<Id<Button>> },
        /// The rows' item indexes, None for a separator or an item that can't be chosen.
        Menu { list: Id<List>, items: Vec<Option<usize>> },
    }

    /// A page's control in a window of the toolkit's, on any backend (tests use the headless one).
    pub struct Shown<B: Backend> {
        pub ui: Ui<B>,
        kind: Kind,
        cancel: Option<Id<Button>>,
    }

    /// A page's control, in its window over the browser's.
    #[cfg(target_os = "dross")]
    pub struct PageControl(Shown<oscar_ui_native::WindowBackend>);

    #[cfg(target_os = "dross")]
    impl PageControl {
        /// Opens the window for `prompt` on `channel`, a connection for a modal child of the browser's window, with
        /// text from `fonts`. `origin` is the page that asks, and titles the window.
        pub fn open(channel: dross_rt::Handle, origin: &str, prompt: &Prompt, fonts: &[Arc<[u8]>]) -> Result<Self, BackendError> {
            let (width, height) = size(prompt);
            let backend = oscar_ui_native::WindowBackend::open(channel, width, height, origin)
                .map_err(|_| BackendError::Disconnected)?;
            Shown::new(backend, origin, prompt, fonts).map(Self)
        }

        pub fn pump(&mut self) -> Result<Option<Answer>, BackendError> {
            self.0.pump()
        }

        pub fn set_prompt_text(&mut self, text: &str) -> bool {
            self.0.set_prompt_text(text)
        }

        pub fn accept_dialog(&self) -> Option<Answer> {
            self.0.accept_dialog()
        }

        /// Read only after the user activates an action in this focused menu.
        /// Keep its window alive until the one-shot native clipboard reply is
        /// received; closing it first would correctly revoke paste permission.
        pub fn selected_action_clipboard(&mut self) -> Result<Option<String>, BackendError> {
            use oscar_ui::BackendEvent;
            let backend = self.0.ui.backend_mut();
            backend.request_clipboard()?;
            let until = backend.now().saturating_add(3_000_000_000);
            loop {
                match backend.poll()? {
                    Some(BackendEvent::Clipboard) => return Ok(Some(backend.take_clipboard())),
                    Some(BackendEvent::CloseRequested | BackendEvent::Focus(false)) => return Ok(None),
                    // This action already closed interaction with the menu.
                    // Its trailing key release and frame replies stay here.
                    Some(_) => {},
                    None => {
                        if backend.now() >= until { return Ok(None); }
                        backend.wait(until)?;
                    },
                }
                if backend.now() >= until { return Ok(None); }
            }
        }
    }

    impl<B: Backend> Shown<B> {
        /// Builds the window for `prompt` on `backend`, with text from `fonts`. `origin` is the page that asks.
        pub fn new(backend: B, origin: &str, prompt: &Prompt, fonts: &[Arc<[u8]>]) -> Result<Self, BackendError> {
            let (width, height) = size(prompt);
            let mut text = TextSystem::new(1 << 20);
            for font in fonts {
                text.register_owned(font.clone());
            }
            let mut ui = Ui::open(backend, UiOptions { width, height, scale: Scale::ONE, text, intl: Intl::new(&["en"]) })?;
            let root = ui.root();
            let body = ui.add(root, Column::new().gap(8).padding(12));
            ui.set_flex(body, 1);
            let mut cancel = None;
            let kind = match prompt {
                Prompt::Select { choices, selected, multiple: false } => {
                    let list = ui.add(body, List::new());
                    ui.set_flex(list, 1);
                    let mut rows = Vec::new();
                    let mut ids = Vec::new();
                    let mut group = None;
                    for (at, choice) in choices.iter().enumerate() {
                        if choice.group != group {
                            if let Some(label) = &choice.group {
                                rows.push(ListRow::heading(format!("group-{at}"), label.clone()));
                                ids.push(None);
                            }
                            group = choice.group.clone();
                        }
                        rows.push(if choice.disabled {
                            ListRow::message(format!("{at}"), choice.label.clone())
                        } else {
                            ListRow::item(format!("{at}"), choice.label.clone())
                        });
                        ids.push((!choice.disabled).then_some(choice.id));
                    }
                    // The choice the page has now, selected and in view.
                    let current = selected
                        .first()
                        .and_then(|id| choices.iter().position(|choice| choice.id == *id))
                        .map(|at| format!("{at}"));
                    ui.update(list, |list, cx| {
                        list.set_rows(cx, rows);
                        if let Some(key) = &current {
                            list.select_key(key);
                            list.ensure_visible(cx, key);
                        }
                    });
                    ui.focus(list);
                    Kind::One { list, ids }
                }
                Prompt::Select { choices, selected, multiple: true } => {
                    let scroll = ui.add(body, Scroll::new());
                    ui.set_flex(scroll, 1);
                    let column = ui.add(scroll, Column::new().gap(4));
                    let mut boxes = Vec::new();
                    for choice in choices.iter() {
                        let label = match &choice.group {
                            Some(group) => format!("{group}: {}", choice.label),
                            None => choice.label.clone(),
                        };
                        let check = ui.add(column, Checkbox::new(label).checked(selected.contains(&choice.id)));
                        ui.set_enabled(check, !choice.disabled);
                        boxes.push((check, choice.id));
                    }
                    let (ok, no) = buttons(&mut ui, body, true);
                    cancel = no;
                    Kind::Several { boxes, ok }
                }
                Prompt::Color { current } => {
                    let field = ui.add(body, TextArea::field().label(m::color()).submit_on_enter());
                    ui.update(field, |field, cx| field.set_text(cx, &format_color(current.unwrap_or([0, 0, 0]))));
                    ui.focus(field);
                    let (ok, no) = buttons(&mut ui, body, true);
                    cancel = no;
                    Kind::Color { field, ok }
                }
                Prompt::Alert { message } | Prompt::Confirm { message } | Prompt::Prompt { message, .. } => {
                    ui.add(body, Label::new(m::page_says(origin.to_string())));
                    let scroll = ui.add(body, Scroll::new());
                    ui.set_flex(scroll, 1);
                    ui.add(scroll, Label::plain(message.clone()));
                    let field = match prompt {
                        Prompt::Prompt { value, .. } => {
                            let field = ui.add(body, TextArea::field().submit_on_enter());
                            ui.update(field, |field, cx| field.set_text(cx, value));
                            ui.focus(field);
                            Some(field)
                        }
                        _ => None,
                    };
                    let (ok, no) = buttons(&mut ui, body, !matches!(prompt, Prompt::Alert { .. }));
                    if field.is_none() {
                        ui.focus(ok);
                    }
                    cancel = no;
                    Kind::Dialog { field, ok, cancel: no }
                }
                Prompt::Menu { items } => {
                    let list = ui.add(body, List::new());
                    ui.set_flex(list, 1);
                    let mut rows = Vec::new();
                    let mut indexes = Vec::new();
                    for (index, item) in items.iter().enumerate() {
                        match item {
                            Some((label, true)) => {
                                rows.push(ListRow::action(format!("{index}"), label.clone()));
                                indexes.push(Some(index));
                            }
                            Some((label, false)) => {
                                rows.push(ListRow::message(format!("{index}"), label.clone()));
                                indexes.push(None);
                            }
                            // A separator is the gap between two groups of rows.
                            None => {}
                        }
                    }
                    ui.update(list, |list, cx| list.set_rows(cx, rows));
                    ui.focus(list);
                    Kind::Menu { list, items: indexes }
                }
                // The engine answers a file picker itself.
                Prompt::Files { .. } => return Err(BackendError::Protocol),
            };
            Ok(Self { ui, kind, cancel })
        }

        /// Replaces the editable value of a script prompt, preserving the pending dialog.
        pub fn set_prompt_text(&mut self, text: &str) -> bool {
            let Kind::Dialog { field: Some(field), .. } = &self.kind else { return false; };
            self.ui.update(*field, |field, cx| field.set_text(cx, text));
            true
        }

        /// Script and WebDriver acceptance uses the current field, including edits already made by the user.
        pub fn accept_dialog(&self) -> Option<Answer> {
            let Kind::Dialog { field, .. } = &self.kind else { return None; };
            Some(Answer::Confirm(field.and_then(|field| self.ui.get(field)).map(|field| field.text())))
        }

        /// Runs what has come for the window, without waiting: the answer, once the user gives one. Closing the
        /// window, Escape or Cancel dismisses it.
        pub fn pump(&mut self) -> Result<Option<Answer>, BackendError> {
            loop {
                let now = self.ui.backend().now();
                let event = self.ui.wait(now)?;
                if let Some(answer) = self.answer(&event) {
                    return Ok(Some(answer));
                }
                if matches!(event, Event::Timeout) {
                    return Ok(None);
                }
            }
        }

        fn answer(&self, event: &Event) -> Option<Answer> {
            match event {
                Event::CloseRequested | Event::UnhandledKey { key: Key::Escape, .. } => return Some(Answer::Dismiss),
                Event::Activated(id) if self.cancel.is_some_and(|cancel| *id == cancel) => {
                    return Some(Answer::Dismiss);
                }
                _ => {}
            }
            match (&self.kind, event) {
                (Kind::One { list, ids }, Event::RowChosen(id, row) | Event::RowActivated(id, row))
                    if *id == *list =>
                {
                    ids.get(*row).copied().flatten().map(|chosen| Answer::Select(vec![chosen]))
                }
                (Kind::Several { boxes, ok }, Event::Activated(id)) if *id == *ok => Some(Answer::Select(
                    boxes
                        .iter()
                        .filter(|(check, _)| self.ui.get(*check).is_some_and(|check| check.is_checked()))
                        .map(|(_, id)| *id)
                        .collect(),
                )),
                (Kind::Color { field, ok }, Event::Activated(id) | Event::Submitted(id))
                    if *id == *ok || *id == *field =>
                {
                    let text = self.ui.get(*field).map(|field| field.text()).unwrap_or_default();
                    parse_color(&text).map(Answer::Color)
                }
                (Kind::Dialog { field, ok, .. }, Event::Activated(id) | Event::Submitted(id))
                    if *id == *ok || field.is_some_and(|field| *id == field) =>
                {
                    Some(Answer::Confirm(field.and_then(|field| self.ui.get(field)).map(|field| field.text())))
                }
                (Kind::Menu { list, items }, Event::RowActivated(id, row)) if *id == *list => {
                    items.get(*row).copied().flatten().map(Answer::Menu)
                }
                _ => None,
            }
        }
    }

    /// OK, and Cancel with `cancel`, at the end of `body`.
    fn buttons<B: Backend>(ui: &mut Ui<B>, body: Id<Column>, cancel: bool) -> (Id<Button>, Option<Id<Button>>) {
        let row = ui.add(body, Row::new().gap(8));
        let no = cancel.then(|| ui.add(row, Button::new(m::cancel())));
        let ok = ui.add(row, Button::new(m::ok()));
        (ok, no)
    }

    /// The window's size, in physical pixels: as much as the prompt needs, within limits.
    pub fn size(prompt: &Prompt) -> (u32, u32) {
        let rows = |count: usize| (count.clamp(1, 12) as u32) * 28 + 40;
        match prompt {
            Prompt::Select { choices, multiple, .. } => (360, rows(choices.len()) + if *multiple { 48 } else { 0 }),
            Prompt::Menu { items } => (280, rows(items.len())),
            Prompt::Color { .. } => (320, 140),
            Prompt::Prompt { .. } => (440, 240),
            _ => (440, 200),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscar_ui::Headless;
    use std::sync::Arc;

    fn shown(prompt: &Prompt) -> Shown<Headless> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts/NotoSans-Regular.ttf");
        let fonts: Vec<Arc<[u8]>> = vec![Arc::from(std::fs::read(path).unwrap())];
        Shown::new(Headless::default(), "https://a.test", prompt, &fonts).unwrap()
    }

    fn prompts() -> Vec<Prompt> {
        let choice = |id: usize, label: &str, group: Option<&str>| Choice {
            id,
            label: label.into(),
            group: group.map(Into::into),
            disabled: false,
        };
        let choices = vec![choice(0, "A", None), choice(1, "B", None), choice(2, "C", Some("More"))];
        vec![
            Prompt::Select { choices: choices.clone(), selected: vec![0], multiple: false },
            Prompt::Select { choices, selected: vec![0], multiple: true },
            Prompt::Color { current: Some([1, 2, 3]) },
            Prompt::Alert { message: "one".into() },
            Prompt::Confirm { message: "two".into() },
            Prompt::Prompt { message: "three".into(), value: "x".into() },
            Prompt::Menu { items: vec![Some(("Back".into(), true)), None, Some(("Reload".into(), false))] },
        ]
    }

    #[test]
    fn every_control_draws_its_window_and_waits() {
        for prompt in prompts() {
            let mut shown = shown(&prompt);
            assert_eq!(shown.pump().unwrap(), None, "{prompt:?} answered by itself");
            assert!(shown.ui.backend().frames > 0, "{prompt:?} drew nothing");
        }
    }

    #[test]
    fn colors_read_as_the_field_shows_them() {
        assert_eq!(parse_color("#1a2B3c"), Some([0x1a, 0x2b, 0x3c]));
        assert_eq!(parse_color(" 00ff00 "), Some([0, 255, 0]));
        assert_eq!(format_color([0x1a, 0x2b, 0x3c]), "#1a2b3c");
        for wrong in ["", "#12345", "#1234567", "#gg0000", "red"] {
            assert_eq!(parse_color(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn prompt_replacement_is_submitted_by_the_user() {
        use oscar_desktop::protocol::{Input, Key, Mods};
        use oscar_ui::BackendEvent;
        let mut control = shown(&Prompt::Prompt { message: "Name".into(), value: "first".into() });
        assert!(control.set_prompt_text("second"));
        assert_eq!(control.accept_dialog(), Some(Answer::Confirm(Some("second".into()))));
        assert_eq!(control.pump().unwrap(), None);
        control.ui.backend_mut().pending.push_back(BackendEvent::Input(Input::press(Key::Enter, Mods::default())));
        assert_eq!(control.pump().unwrap(), Some(Answer::Confirm(Some("second".into()))));
        let mut alert = shown(&Prompt::Alert { message: "Message".into() });
        assert!(!alert.set_prompt_text("unused"));
        assert_eq!(alert.pump().unwrap(), None);
    }
}
