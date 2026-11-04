use crate::{
    Action, Cx, Event, Handled, InputEvent, Key, Mods, Msg, PaintCx, Proposal, Rect, Role,
    Semantics, Size, Widget,
};
use alloc::string::String;
use oscar_text::{Direction, EditOp, Editor};

const PAD: u32 = 4;
const BLINK: u64 = 530_000_000;
const DEFAULT_MAX_BYTES: usize = 64 * 1024;
// Latin, Arabic, Devanagari and Han reach different heights. Only registered fonts count.
const STRUT: &str = "Mgمन日";

/// Editable text. Single-line unless given `lines`.
pub struct TextArea {
    label: Option<Msg>,
    name: String,
    initial: String,
    editor: Option<Editor>,
    multi_line: bool,
    min_lines: u32,
    max_lines: u32,
    submit_on_enter: bool,
    max_bytes: usize,
    /// Scroll position of the text inside the control, in physical pixels.
    scroll_y: i32,
    caret_on: bool,
    selecting: bool,
    /// Height and baseline of one line tall enough for every script, in physical pixels, so
    /// that the control and its text don't jump when a taller script is typed.
    line_height: u32,
    strut_baseline: i32,
}
impl TextArea {
    /// One line.
    pub fn field() -> Self {
        Self {
            label: None,
            name: String::new(),
            initial: String::new(),
            editor: None,
            multi_line: false,
            min_lines: 1,
            max_lines: 1,
            submit_on_enter: false,
            max_bytes: DEFAULT_MAX_BYTES,
            scroll_y: 0,
            caret_on: true,
            selecting: false,
            line_height: 16,
            strut_baseline: 0,
        }
    }
    /// Several lines, showing between `min` and `max` before scrolling.
    pub fn lines(min: u32, max: u32) -> Self {
        Self {
            multi_line: true,
            min_lines: min.max(1),
            max_lines: max.max(min).max(1),
            ..Self::field()
        }
    }
    /// What the control is for, for tests and assistive technology.
    pub fn label(mut self, label: Msg) -> Self {
        self.label = Some(label);
        self
    }
    /// Enter emits `Event::Submitted`; Shift-Enter makes a new line.
    pub fn submit_on_enter(mut self) -> Self {
        self.submit_on_enter = true;
        self
    }
    pub fn max_bytes(mut self, bytes: usize) -> Self {
        self.max_bytes = bytes;
        self
    }
    /// The committed text.
    pub fn text(&self) -> String {
        match &self.editor {
            Some(editor) => editor.text(),
            None => self.initial.clone(),
        }
    }
    /// Replaces the text. Call through `Ui::update`.
    pub fn set_text(&mut self, cx: &mut Cx, text: &str) {
        let text = fit(text, self.max_bytes, self.multi_line);
        match &mut self.editor {
            Some(editor) => {
                editor.set_text(&text);
                editor.apply(cx.text_system(), EditOp::TextEnd { extend: false });
            }
            None => self.initial = String::from(text.as_ref()),
        }
        self.scroll_y = 0;
    }

    fn ensure_editor(&mut self, cx: &mut Cx) {
        if self.editor.is_some() {
            return;
        }
        if let Some(label) = &self.label {
            self.name = cx.format(label);
        }
        let size = cx.theme().text_size;
        let language = alloc::string::ToString::to_string(cx.intl().language());
        // What's typed keeps its own direction, whatever the interface's.
        let style = oscar_text::Style {
            locale: Some(&language),
            direction: Direction::Auto,
            ..cx.content_style(size)
        };
        let mut editor = cx.text_system().editor(&style);
        editor.set_text(&self.initial);
        editor.apply(cx.text_system(), EditOp::TextEnd { extend: false });
        let strut = cx.layout_text(STRUT, &style, None);
        self.line_height = strut.height().max(1);
        self.strut_baseline = strut.baseline();
        self.initial = String::new();
        self.editor = Some(editor);
    }

    /// How far the text sits below the top of its area, in physical pixels, to keep the first
    /// baseline on the strut's whatever fonts the text uses.
    fn text_shift(&self) -> i32 {
        self.editor
            .as_ref()
            .map_or(0, |e| self.strut_baseline - e.baseline())
            - self.scroll_y
    }

    /// Scrolls so the caret is visible.
    fn reveal_caret(&mut self, view: u32) {
        let Some(caret) = self.editor.as_ref().and_then(|e| e.caret()) else {
            return;
        };
        if caret.y < self.scroll_y {
            self.scroll_y = caret.y;
        } else if caret.y + caret.height as i32 > self.scroll_y + view as i32 {
            self.scroll_y = caret.y + caret.height as i32 - view as i32;
        }
        self.scroll_y = self.scroll_y.max(0);
    }

    fn edited(&mut self, cx: &mut Cx, changed: bool) {
        self.caret_on = true;
        cx.set_timer(BLINK);
        if let Some(editor) = &mut self.editor {
            editor.refresh(cx.text_system());
        }
        let view = cx.to_physical(cx.size().height.saturating_sub(PAD * 2));
        self.reveal_caret(view);
        if changed {
            let id = cx.id();
            cx.emit(Event::Changed(id));
            cx.relayout();
        }
        cx.repaint();
    }

    fn insert(&mut self, cx: &mut Cx, text: &str) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        let selected = editor.selection().len();
        let used = editor.raw_text().len().saturating_sub(selected);
        let room = self.max_bytes.saturating_sub(used);
        let text = fit(text, room, self.multi_line);
        if text.is_empty() {
            return;
        }
        editor.apply(cx.text_system(), EditOp::Insert(&text));
        self.edited(cx, true);
    }

    fn apply(&mut self, cx: &mut Cx, op: EditOp, changes_text: bool) {
        if let Some(editor) = &mut self.editor {
            editor.apply(cx.text_system(), op);
        }
        self.edited(cx, changes_text);
    }

    fn key(&mut self, cx: &mut Cx, key: Key, mods: Mods) -> Handled {
        let extend = mods.has(Mods::SHIFT);
        let word = mods.has(Mods::CTRL) || mods.has(Mods::ALT);
        match key {
            Key::Enter => {
                if self.multi_line && (!self.submit_on_enter || extend) {
                    self.insert(cx, "\n");
                    return Handled::Yes;
                }
                if self.submit_on_enter {
                    let id = cx.id();
                    cx.emit(Event::Submitted(id));
                    return Handled::Yes;
                }
                return Handled::No;
            }
            Key::Backspace => {
                let op = if word {
                    EditOp::BackspaceWord
                } else {
                    EditOp::Backspace
                };
                self.apply(cx, op, true);
            }
            Key::Delete => {
                let op = if word {
                    EditOp::DeleteWord
                } else {
                    EditOp::Delete
                };
                self.apply(cx, op, true);
            }
            Key::Left => {
                let op = if word {
                    EditOp::WordLeft { extend }
                } else {
                    EditOp::Left { extend }
                };
                self.apply(cx, op, false);
            }
            Key::Right => {
                let op = if word {
                    EditOp::WordRight { extend }
                } else {
                    EditOp::Right { extend }
                };
                self.apply(cx, op, false);
            }
            Key::Up if self.multi_line => self.apply(cx, EditOp::Up { extend }, false),
            Key::Down if self.multi_line => self.apply(cx, EditOp::Down { extend }, false),
            Key::Home => {
                let op = if word {
                    EditOp::TextStart { extend }
                } else {
                    EditOp::LineStart { extend }
                };
                self.apply(cx, op, false);
            }
            Key::End => {
                let op = if word {
                    EditOp::TextEnd { extend }
                } else {
                    EditOp::LineEnd { extend }
                };
                self.apply(cx, op, false);
            }
            Key::Character('a') | Key::Character('A') if mods.has(Mods::CTRL) => {
                self.apply(cx, EditOp::SelectAll, false);
            }
            _ => return Handled::No,
        }
        Handled::Yes
    }

    /// A point in the control, as a point in the text's physical coordinates.
    fn to_text(&self, cx: &Cx, x: i32, y: i32) -> (f32, f32) {
        let scale = cx.scale() as i32;
        (
            ((x - PAD as i32) * scale) as f32,
            ((y - PAD as i32) * scale - self.text_shift()) as f32,
        )
    }
}

/// `text` limited to `room` bytes at a character boundary, on one line unless `multi_line`.
fn fit(text: &str, room: usize, multi_line: bool) -> alloc::borrow::Cow<'_, str> {
    let mut end = text.len().min(room);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let cut = oscar_text::clean::snap_to_grapheme(text, end);
    let text = if end == text.len() {
        text
    } else {
        &text[..cut]
    };
    let breaks = |c: char| matches!(c, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}');
    if !multi_line && text.chars().any(breaks) {
        return alloc::borrow::Cow::Owned(
            text.chars()
                .map(|c| if breaks(c) { ' ' } else { c })
                .collect(),
        );
    }
    if multi_line && text.contains('\r') {
        return alloc::borrow::Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"));
    }
    alloc::borrow::Cow::Borrowed(text)
}

impl Widget for TextArea {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.ensure_editor(cx);
        let edge = PAD * 2;
        let inner = proposal.width.map(|w| w.saturating_sub(edge));
        let wrap = if self.multi_line {
            inner.map(|w| cx.to_physical(w))
        } else {
            None
        };
        let height = {
            let system = &mut cx.shared.text;
            let editor = self.editor.as_mut().unwrap();
            editor.set_width(wrap);
            editor.refresh(system);
            editor.height()
        };
        let line = self.line_height;
        // A single line grows for text taller than the strut rather than clipping it.
        let top_shift = self
            .editor
            .as_ref()
            .map_or(0, |e| self.strut_baseline - e.baseline())
            .max(0) as u32;
        let shown = if self.multi_line {
            (height + top_shift).clamp(line * self.min_lines, line * self.max_lines)
        } else {
            (height + top_shift).max(line)
        };
        // Fields take what's offered; asked for a natural size, they hold about 20 characters.
        let width = proposal.width.unwrap_or(cx.theme().text_size * 12 + edge);
        Size {
            width,
            height: cx.to_logical(shown) + edge,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        let view = cx.to_physical(size.height.saturating_sub(PAD * 2));
        self.reveal_caret(view);
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let paper = cx.theme().paper;
        cx.bevel(Rect::new(0, 0, w, h), paper, true);
        let Some(editor) = &self.editor else {
            return;
        };
        // Text geometry is physical; shift by whole logical pixels plus the physical remainder.
        let scale = cx.scale() as i32;
        let (x, y) = (PAD as i32, PAD as i32 + self.text_shift().div_euclid(scale));
        if cx.focused() || !editor.selection().is_empty() {
            let selection = if cx.focused() {
                cx.theme().selection
            } else {
                cx.theme().shadow
            };
            for rect in editor.selection_rects() {
                cx.fill_physical(x, y, rect, selection);
            }
        }
        let ink = cx.ink();
        cx.editor(editor, x, y, ink);
        if cx.focused()
            && self.caret_on
            && editor.selection().is_empty()
            && let Some(caret) = editor.caret()
        {
            let color = cx.theme().caret;
            let scale = cx.scale();
            let bar = oscar_text::Bounds {
                width: scale,
                ..caret
            };
            cx.fill_physical(x, y, bar, color);
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        self.ensure_editor(cx);
        match *event {
            InputEvent::PointerDown { x, y, clicks } => {
                let (tx, ty) = self.to_text(cx, x, y);
                let op = match clicks {
                    2 => EditOp::SelectWordAt { x: tx, y: ty },
                    3 => EditOp::SelectLineAt { x: tx, y: ty },
                    _ => EditOp::PointTo {
                        x: tx,
                        y: ty,
                        extend: false,
                    },
                };
                self.selecting = clicks == 1;
                cx.capture_pointer();
                self.apply(cx, op, false);
                Handled::Yes
            }
            InputEvent::PointerMove { x, y } if self.selecting => {
                let (tx, ty) = self.to_text(cx, x, y);
                self.apply(
                    cx,
                    EditOp::PointTo {
                        x: tx,
                        y: ty,
                        extend: true,
                    },
                    false,
                );
                Handled::Yes
            }
            InputEvent::PointerUp { .. } => {
                self.selecting = false;
                cx.release_pointer();
                Handled::Yes
            }
            InputEvent::Text(text) => {
                self.insert(cx, text);
                Handled::Yes
            }
            InputEvent::Key { key, mods } => self.key(cx, key, mods),
            InputEvent::FocusIn => {
                self.caret_on = true;
                cx.set_timer(BLINK);
                cx.repaint();
                Handled::Yes
            }
            InputEvent::FocusOut => {
                cx.cancel_timer();
                cx.repaint();
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn baseline(&self) -> Option<i32> {
        self.editor
            .as_ref()
            .map(|_| self.strut_baseline + PAD as i32)
    }
    fn timer(&mut self, cx: &mut Cx) {
        if cx.is_focused() && cx.window_focused() {
            self.caret_on = !self.caret_on;
            cx.set_timer(BLINK);
            if let Some(caret) = self.editor.as_ref().and_then(|e| e.caret()) {
                let scale = cx.scale() as i32;
                let y = PAD as i32 + (caret.y + self.text_shift()) / scale;
                let x = PAD as i32 + caret.x / scale;
                let height = caret.height.div_ceil(cx.scale()) + 1;
                cx.repaint_rect(Rect::new(x - 1, y, 3, height));
            }
        }
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::TextField,
            name: self.name.clone(),
            value: self.text(),
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if let Action::SetValue(value) = action {
            self.ensure_editor(cx);
            self.set_text(cx, value);
            self.edited(cx, true);
        }
    }
}
