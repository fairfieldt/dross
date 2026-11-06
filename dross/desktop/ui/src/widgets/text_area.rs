use crate::{
    Action, ContentType, Cx, Event, Handled, InputEvent, Key, Mods, Msg, PaintCx, Preedit,
    PreeditSegment, Proposal, Rect, Role, Semantics, Size, TextInput, Widget,
};
use alloc::{string::String, vec::Vec};
use oscar_text::{EditOp, Editor};

const PAD: u32 = 4;
const BLINK: u64 = 530_000_000;
const DEFAULT_MAX_BYTES: usize = 64 * 1024;
// Latin, Arabic, Devanagari and Han reach different heights. Only registered fonts count.
const STRUT: &str = "Mgمन日";
// Undo keeps whole copies of the text, so both the count and the bytes are bounded.
const UNDO_STEPS: usize = 128;
const UNDO_BYTES: usize = 4 << 20;
const MIN_THUMB: u32 = 16;

struct Snapshot {
    text: String,
    start: usize,
    end: usize,
}

/// What the last edit was, so that a run of typing undoes as one step.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    None,
    Typing,
    Deleting,
}

/// What's being composed: its pieces, and what it replaced, as a composition takes over a selection until it's
/// committed or cancelled.
struct Composing {
    segments: Vec<PreeditSegment>,
    before: Option<Snapshot>,
}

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
    /// Horizontal scroll of a single line, in physical pixels.
    scroll_x: i32,
    /// Physical width available to a single line.
    field_width: u32,
    /// Takes all the height offered, with a scrollbar, as a document does.
    fill: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    run: Run,
    rtl: bool,
    bar_width: u32,
    /// While dragging the scrollbar: where in the thumb the pointer took hold.
    drag: Option<i32>,
    content_type: ContentType,
    composing: Option<Composing>,
    scale: u32,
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
            scroll_x: 0,
            field_width: 0,
            fill: false,
            undo: Vec::new(),
            redo: Vec::new(),
            run: Run::None,
            rtl: false,
            bar_width: 0,
            drag: None,
            content_type: ContentType::Text,
            composing: None,
            scale: 1,
        }
    }
    /// Takes all the height offered and scrolls within it, as a document does.
    pub fn document() -> Self {
        Self {
            multi_line: true,
            fill: true,
            ..Self::field()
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
    /// Says what it's for, as a hint to the input method: a password or a number isn't composed.
    pub fn content_type(mut self, content_type: ContentType) -> Self {
        self.content_type = content_type;
        self
    }
    pub fn max_bytes(mut self, bytes: usize) -> Self {
        self.max_bytes = bytes;
        self
    }
    /// The committed text.
    pub fn text(&self) -> String {
        if let Some(Composing { before: Some(before), .. }) = &self.composing {
            return before.text.clone();
        }
        match &self.editor {
            Some(editor) => editor.text(),
            None => self.initial.clone(),
        }
    }
    /// Replaces the text. Call through `Ui::update`.
    pub fn set_text(&mut self, cx: &mut Cx, text: &str) {
        self.drop_composing(cx);
        let text = fit(text, self.max_bytes, self.multi_line);
        match &mut self.editor {
            Some(editor) => {
                editor.set_text(&text);
                editor.apply(cx.text_system(), EditOp::TextEnd { extend: false });
            }
            None => self.initial = String::from(text.as_ref()),
        }
        self.scroll_y = 0;
        self.scroll_x = 0;
        self.undo.clear();
        self.redo.clear();
        self.run = Run::None;
    }

    /// What's being composed, not yet part of the text.
    pub fn composing(&self) -> Option<&str> {
        let editor = self.editor.as_ref()?;
        editor.raw_text().get(editor.composition()?)
    }
    /// Whether anything can be undone.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    /// Copies the selection. Call through `Ui::update`.
    pub fn copy(&mut self, cx: &mut Cx) {
        if let Some(text) = self.editor.as_ref().and_then(|e| e.selected_text()) {
            cx.set_clipboard(text);
        }
    }
    /// Copies the selection and removes it. Call through `Ui::update`.
    pub fn cut(&mut self, cx: &mut Cx) {
        if self
            .editor
            .as_ref()
            .is_some_and(|e| !e.selection().is_empty())
        {
            self.copy(cx);
            self.remember(Run::None);
            self.apply(cx, EditOp::Delete, true);
        }
    }
    /// Replaces the selection with what was last copied. Call through `Ui::update`.
    pub fn paste(&mut self, cx: &mut Cx) {
        if let Some(text) = cx.request_paste() {
            self.pasted(cx, &text);
        }
    }
    fn pasted(&mut self, cx: &mut Cx, text: &str) {
        if !text.is_empty() {
            self.remember(Run::None);
            self.insert(cx, text);
        }
    }
    pub fn select_all(&mut self, cx: &mut Cx) {
        self.apply(cx, EditOp::SelectAll, false);
    }
    /// Selects these bytes, so that what's typed next replaces them. Call through `Ui::update`.
    pub fn select(&mut self, cx: &mut Cx, range: core::ops::Range<usize>) {
        self.ensure_editor(cx);
        self.commit_composing(cx);
        if let Some(editor) = &mut self.editor {
            editor.refresh(&mut cx.shared.text);
            editor.select_bytes(&mut cx.shared.text, range.start, range.end);
        }
        self.run = Run::None;
        self.edited(cx, false);
    }
    /// Undoes the last edit. Call through `Ui::update`.
    pub fn undo(&mut self, cx: &mut Cx) {
        if let Some(step) = self.undo.pop() {
            if let Some(now) = self.snapshot() {
                self.redo.push(now);
            }
            self.restore(cx, step);
        }
    }
    /// Redoes what `undo` undid. Call through `Ui::update`.
    pub fn redo(&mut self, cx: &mut Cx) {
        if let Some(step) = self.redo.pop() {
            if let Some(now) = self.snapshot() {
                self.undo.push(now);
            }
            self.restore(cx, step);
        }
    }

    fn snapshot(&self) -> Option<Snapshot> {
        let editor = self.editor.as_ref()?;
        let selection = editor.selection();
        Some(Snapshot {
            text: String::from(editor.raw_text()),
            start: selection.start,
            end: selection.end,
        })
    }

    /// Saves the state before an edit, unless this edit continues the same run.
    fn remember(&mut self, run: Run) {
        if run != Run::None && run == self.run {
            return;
        }
        self.run = run;
        let Some(snapshot) = self.snapshot() else {
            return;
        };
        self.undo.push(snapshot);
        self.redo.clear();
        let mut bytes: usize = self.undo.iter().map(|s| s.text.len()).sum();
        while self.undo.len() > UNDO_STEPS || (bytes > UNDO_BYTES && self.undo.len() > 1) {
            bytes -= self.undo.remove(0).text.len();
        }
    }

    fn restore(&mut self, cx: &mut Cx, step: Snapshot) {
        self.drop_composing(cx);
        self.run = Run::None;
        if let Some(editor) = &mut self.editor {
            editor.set_text(&step.text);
            editor.refresh(&mut cx.shared.text);
            editor.select_bytes(&mut cx.shared.text, step.start, step.end);
        }
        self.edited(cx, true);
    }

    /// Height of the document in physical pixels.
    fn content_height(&self) -> u32 {
        self.editor.as_ref().map_or(0, |e| e.height())
    }

    /// The scrollbar's thumb in logical pixels: its top and height.
    fn thumb(&self, scale: u32, view: u32) -> (i32, u32) {
        let content = self.content_height().div_ceil(scale).max(1);
        if content <= view || view == 0 {
            return (0, view);
        }
        let height = ((view as u64 * view as u64 / content as u64) as u32)
            .max(MIN_THUMB)
            .min(view);
        let travel = (view - height) as u64;
        let top = (self.scroll_y.max(0) as u64 / scale as u64) * travel / (content - view) as u64;
        (top as i32, height)
    }

    fn clamp_scroll(&mut self, view: u32) {
        let limit = self.content_height().saturating_sub(view) as i32;
        self.scroll_y = self.scroll_y.clamp(0, limit.max(0));
    }

    fn on_bar(&self, cx: &Cx, x: i32) -> bool {
        if !self.fill {
            return false;
        }
        let start = if self.rtl {
            0
        } else {
            cx.size().width.saturating_sub(self.bar_width) as i32
        };
        x >= start && x < start + self.bar_width as i32
    }

    /// Where the text starts across the control, in logical pixels.
    fn text_left(&self) -> i32 {
        PAD as i32
            + if self.fill && self.rtl {
                self.bar_width as i32
            } else {
                0
            }
    }

    fn ensure_editor(&mut self, cx: &mut Cx) {
        if self.editor.is_some() {
            return;
        }
        if let Some(label) = &self.label {
            self.name = cx.format(label);
        }
        let size = cx.theme().text_size;
        // What's typed keeps its own direction, whatever the interface's.
        let (text, style) = cx.content_text(size);
        let mut editor = text.editor(&style);
        editor.set_text(&self.initial);
        editor.apply(text, EditOp::TextEnd { extend: false });
        let strut = text.layout(STRUT, &style, None);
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
        if self.field_width == 0 {
            return;
        }
        let width = self.field_width as i32;
        let (empty, wide, rtl) = self.editor.as_ref().map_or((true, 0, false), |e| (e.raw_text().is_empty(), e.width() as i32, e.is_rtl()));
        // Text that fits sits at the side it reads from, and nothing typed yet at the interface's.
        let reads_rtl = if empty { self.rtl } else { rtl };
        if self.multi_line && !empty {
            self.scroll_x = 0;
        } else if wide < width {
            self.scroll_x = if reads_rtl { wide + 1 - width } else { 0 };
        } else {
            // Keep the caret in view along a single line.
            if caret.x < self.scroll_x {
                self.scroll_x = caret.x;
            } else if caret.x + 1 > self.scroll_x + width {
                self.scroll_x = caret.x + 1 - width;
            }
            self.scroll_x = self.scroll_x.max(0);
        }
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

    /// Shows what's being composed, in place of what's selected.
    fn compose(&mut self, cx: &mut Cx, preedit: &Preedit) {
        if preedit.utf8.is_empty() {
            self.cancel_composing(cx);
            return;
        }
        let before = match self.composing.take() {
            Some(composing) => composing.before,
            None => self
                .snapshot()
                .filter(|snapshot| snapshot.start != snapshot.end),
        };
        self.composing = Some(Composing {
            segments: preedit.segments.clone(),
            before,
        });
        if let Some(editor) = &mut self.editor {
            let cursor = preedit.cursor.map(|at| (at as usize, at as usize));
            let op = EditOp::Compose {
                text: &preedit.utf8,
                cursor,
            };
            editor.apply(cx.text_system(), op);
        }
        self.edited(cx, false);
        cx.relayout();
    }
    /// Puts the text back as it was before composing began.
    fn cancel_composing(&mut self, cx: &mut Cx) {
        let Some(composing) = self.composing.take() else {
            return;
        };
        if let Some(editor) = &mut self.editor {
            editor.apply(cx.text_system(), EditOp::CancelCompose);
            if let Some(before) = composing.before {
                editor.set_text(&before.text);
                editor.refresh(&mut cx.shared.text);
                editor.select_bytes(&mut cx.shared.text, before.start, before.end);
            }
        }
        self.edited(cx, false);
        cx.relayout();
    }
    /// Keeps what's being composed as typed text, when the input method hasn't said so itself.
    fn commit_composing(&mut self, cx: &mut Cx) {
        let composed = self.editor.as_ref().and_then(|editor| {
            let range = editor.composition()?;
            editor.raw_text().get(range).map(String::from)
        });
        if self.composing.is_some() {
            self.cancel_composing(cx);
            if let Some(text) = composed {
                self.insert(cx, &text);
            }
            cx.end_composition();
        }
    }
    /// Forgets what's being composed, for a change to the whole text.
    fn drop_composing(&mut self, cx: &mut Cx) {
        if self.composing.is_some() {
            self.cancel_composing(cx);
            cx.end_composition();
        }
    }

    fn insert(&mut self, cx: &mut Cx, text: &str) {
        self.commit_composing(cx);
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
        // A word typed undoes as one step; spaces and new lines end the word.
        self.remember(Run::Typing);
        if text.contains(char::is_whitespace) {
            self.run = Run::None;
        }
        if let Some(editor) = &mut self.editor {
            editor.apply(cx.text_system(), EditOp::Insert(&text));
        }
        self.edited(cx, true);
    }

    fn apply(&mut self, cx: &mut Cx, op: EditOp, changes_text: bool) {
        self.commit_composing(cx);
        if changes_text {
            self.remember(Run::Deleting);
        } else {
            self.run = Run::None;
        }
        if let Some(editor) = &mut self.editor {
            editor.apply(cx.text_system(), op);
        }
        self.edited(cx, changes_text);
    }

    fn page(&mut self, cx: &mut Cx, down: bool, extend: bool) {
        let view = cx.to_physical(cx.size().height.saturating_sub(PAD * 2));
        let lines = (view / self.line_height.max(1))
            .max(1)
            .saturating_sub(1)
            .max(1);
        for _ in 0..lines {
            let op = if down {
                EditOp::Down { extend }
            } else {
                EditOp::Up { extend }
            };
            if let Some(editor) = &mut self.editor {
                editor.apply(&mut cx.shared.text, op);
            }
        }
        self.run = Run::None;
        self.edited(cx, false);
    }

    fn key(&mut self, cx: &mut Cx, key: Key, mods: Mods) -> Handled {
        // Alt with these is the program's, as Back and Forward are in a browser. Ctrl moves by words.
        if mods.has(Mods::ALT) && matches!(key, Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End) {
            return Handled::No;
        }
        let extend = mods.has(Mods::SHIFT);
        let word = mods.has(Mods::CTRL);
        let word_delete = word || mods.has(Mods::ALT);
        match key {
            Key::Enter => {
                if self.multi_line && (!self.submit_on_enter || extend) {
                    self.insert(cx, "\n");
                    return Handled::Yes;
                }
                if self.submit_on_enter {
                    // Held down, it submits once.
                    if !cx.key_repeat() {
                        let id = cx.id();
                        cx.emit(Event::Submitted(id));
                    }
                    return Handled::Yes;
                }
                return Handled::No;
            }
            Key::Backspace => {
                let op = if word_delete {
                    EditOp::BackspaceWord
                } else {
                    EditOp::Backspace
                };
                self.apply(cx, op, true);
            }
            Key::Delete => {
                let op = if word_delete {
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
            Key::PageUp if self.fill => self.page(cx, false, extend),
            Key::PageDown if self.fill => self.page(cx, true, extend),
            Key::Character(c) if mods.shortcut() => match c.to_ascii_lowercase() {
                'a' => self.select_all(cx),
                'c' => self.copy(cx),
                'x' => self.cut(cx),
                'v' => self.paste(cx),
                'z' if extend => self.redo(cx),
                'z' => self.undo(cx),
                'y' => self.redo(cx),
                _ => return Handled::No,
            },
            _ => return Handled::No,
        }
        Handled::Yes
    }

    /// A point in the control, as a point in the text's physical coordinates.
    fn to_text(&self, cx: &Cx, x: i32, y: i32) -> (f32, f32) {
        let scale = cx.scale() as i32;
        (
            ((x - self.text_left()) * scale + self.scroll_x) as f32,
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
    if !multi_line && text.contains(breaks) {
        return alloc::borrow::Cow::Owned(text.replace(breaks, " "));
    }
    if multi_line && text.contains('\r') {
        return alloc::borrow::Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"));
    }
    alloc::borrow::Cow::Borrowed(text)
}

impl Widget for TextArea {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.ensure_editor(cx);
        self.scale = cx.scale();
        self.rtl = cx.direction() == crate::Dir::Rtl;
        self.bar_width = if self.fill { cx.theme().scrollbar } else { 0 };
        let edge = PAD * 2;
        let inner = proposal
            .width
            .map(|w| w.saturating_sub(edge + self.bar_width));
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
        let height = match proposal.height.filter(|_| self.fill) {
            Some(height) => height,
            None => cx.to_logical(shown) + edge,
        };
        Size { width, height }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        let view = cx.to_physical(size.height.saturating_sub(PAD * 2));
        self.field_width = cx.to_physical(size.width.saturating_sub(PAD * 2 + self.bar_width));
        self.reveal_caret(view);
        if self.fill {
            self.clamp_scroll(view);
        }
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
        let (x, y) = (
            self.text_left() - self.scroll_x.div_euclid(scale),
            PAD as i32 + self.text_shift().div_euclid(scale),
        );
        let ink = cx.ink();
        cx.editor(editor, x, y, ink);
        // Each piece of a composition gets a line under it, a gap from the next, and the one worked on a thicker line.
        if let (Some(composing), Some(range)) = (&self.composing, editor.composition()) {
            let mut at = range.start;
            for segment in &composing.segments {
                let end = at + segment.len as usize;
                let thick = cx.scale() * if segment.emphasis { 2 } else { 1 };
                for rect in editor.rects(at..end) {
                    let line = oscar_text::Bounds {
                        y: rect.y + rect.height as i32 - thick as i32,
                        width: rect.width.saturating_sub(cx.scale()),
                        height: thick,
                        ..rect
                    };
                    cx.fill_physical(x, y, line, ink);
                }
                at = end;
            }
        }
        if cx.focused() || !editor.selection().is_empty() {
            let selection = if cx.focused() {
                cx.theme().selection
            } else {
                cx.theme().shadow
            };
            let selected = cx.theme().selection_ink;
            // Over the text, so that none of its dark edges show around the light.
            for rect in editor.selection_rects() {
                cx.fill_physical(x, y, rect, selection);
                cx.editor_within(editor, x, y, selected, rect);
            }
        }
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
        if self.fill {
            let (face, shadow) = (cx.theme().face, cx.theme().shadow);
            let start = if self.rtl {
                0
            } else {
                w.saturating_sub(self.bar_width) as i32
            };
            cx.bevel(Rect::new(start, 0, self.bar_width, h), shadow, true);
            let (top, height) = self.thumb(cx.scale(), h);
            cx.bevel(
                Rect::new(start + 2, top, self.bar_width.saturating_sub(4), height),
                face,
                false,
            );
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        self.ensure_editor(cx);
        match *event {
            InputEvent::PointerDown { x, y, .. } if self.on_bar(cx, x) => {
                let height = cx.size().height;
                let (top, thumb) = self.thumb(cx.scale(), height);
                if y >= top && y < top + thumb as i32 {
                    self.drag = Some(y - top);
                    cx.capture_pointer();
                } else {
                    let view = cx.to_physical(height.saturating_sub(PAD * 2)) as i32;
                    self.scroll_y += if y < top { -view } else { view };
                    self.clamp_scroll(view as u32);
                    cx.repaint();
                }
                Handled::Yes
            }
            InputEvent::PointerMove { y, .. } if self.drag.is_some() => {
                let height = cx.size().height;
                let scale = cx.scale();
                let (_, thumb) = self.thumb(scale, height);
                let travel = height.saturating_sub(thumb).max(1) as i64;
                let top = (y - self.drag.unwrap_or(0)).max(0) as i64;
                let view = cx.to_physical(height.saturating_sub(PAD * 2));
                let range = self.content_height().saturating_sub(view) as i64;
                self.scroll_y = (top * range / travel) as i32;
                self.clamp_scroll(view);
                cx.repaint();
                Handled::Yes
            }
            InputEvent::PointerUp { .. } if self.drag.is_some() => {
                self.drag = None;
                cx.release_pointer();
                Handled::Yes
            }
            InputEvent::PointerDown { x, y, clicks } => {
                self.commit_composing(cx);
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
                self.cancel_composing(cx);
                self.insert(cx, text);
                Handled::Yes
            }
            InputEvent::Preedit(preedit) => {
                self.compose(cx, preedit);
                Handled::Yes
            }
            InputEvent::EndComposition => {
                self.commit_composing(cx);
                Handled::Yes
            }
            InputEvent::Paste(text) => {
                self.pasted(cx, text);
                Handled::Yes
            }
            InputEvent::Wheel { delta } => {
                let view = cx.to_physical(cx.size().height.saturating_sub(PAD * 2));
                // Nothing to scroll, it's for what's around this.
                if self.content_height() <= view {
                    return Handled::No;
                }
                let line = cx.to_physical(cx.theme().text_size) as i32 * 3 / 2;
                self.scroll_y = self.scroll_y.saturating_sub(delta.saturating_mul(line * 3));
                self.clamp_scroll(view);
                cx.repaint();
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
                self.commit_composing(cx);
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
    fn text_input(&self) -> Option<TextInput> {
        let scale = self.scale.max(1) as i32;
        let caret = self.editor.as_ref().and_then(|e| e.caret()).unwrap_or_default();
        Some(TextInput {
            content_type: self.content_type,
            caret: Rect::new(
                self.text_left() + (caret.x - self.scroll_x).div_euclid(scale),
                PAD as i32 + (caret.y + self.text_shift()).div_euclid(scale),
                caret.width.div_ceil(scale as u32).max(1),
                caret.height.div_ceil(scale as u32).max(1),
            ),
        })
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
            ..Semantics::default()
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
