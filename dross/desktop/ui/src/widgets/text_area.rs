use crate::{
    Action, ContentType, Cursor, Cx, Event, Handled, InputEvent, Key, Mods, Msg, PaintCx, Preedit,
    PreeditSegment, Proposal, Rect, Role, Semantics, Size, TextInput, Widget,
};
use alloc::{string::String, vec::Vec};
use core::{cell::Cell, ops::Range};
use oscar_text::{EditOp, Editor, TextLayout, clean};

#[path = "text_area_input.rs"]
mod input;
const PAD: u32 = 4;
const BLINK: u64 = 530_000_000;
/// How many times it turns on or off before staying on, about ten seconds with nothing happening, as
/// on other desktops. A window left alone with a caret in it then does no work.
const BLINKS: u32 = 19;
const DEFAULT_MAX_BYTES: usize = 64 * 1024;
// Latin, Arabic, Devanagari and Han reach different heights. Only registered fonts count.
const STRUT: &str = "Mgمन日";
// Undo keeps whole copies of the text, so both the count and the bytes are bounded.
const UNDO_STEPS: usize = 128;
const UNDO_BYTES: usize = 4 << 20;
const MIN_THUMB: u32 = 16;
/// What each grapheme of a secret shows as.
const MASK: &str = "•";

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
    painted_text: Cell<Option<Rect>>,
    input_options: Option<oscar_desktop::input::InputOptions>,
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
    /// How many more times it turns on or off.
    blinks: u32,
    selecting: bool,
    /// Height and baseline of one line tall enough for every script, in physical pixels, so
    /// that the control and its text don't jump when a taller script is typed.
    line_height: u32,
    strut_baseline: i32,
    /// The height of a line in the plain font, which is what lines past the first are counted in.
    plain_line: u32,
    /// Horizontal scroll of a single line, in physical pixels.
    scroll_x: i32,
    /// Physical width available to a single line.
    field_width: u32,
    /// What its lines wrap at, as it was last placed. Measuring asks about other widths, and doesn't change what's drawn.
    placed_wrap: Option<Option<u32>>,
    /// Takes all the height offered, with a scrollbar, as a document does.
    fill: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    run: Run,
    rtl: bool,
    bar_width: u32,
    /// While dragging the scrollbar: where in the thumb the pointer took hold.
    drag: Option<i32>,
    /// The pointer is over the scrollbar, not the text.
    over_bar: bool,
    content_type: ContentType,
    composing: Option<Composing>,
    scale: u32,
    /// Shows while there's no text.
    placeholder: Option<Msg>,
    placeholder_layout: Option<TextLayout>,
    /// The text of a secret field. The editor only ever has its masks, so the text isn't shaped.
    secret: Option<String>,
    /// Whether it reads as the window does, whatever's in it.
    as_window: bool,
    read_only: bool,
    paste_to_program: bool,
    /// What was pasted, until the program asks for it.
    pasted: Option<String>,
}
impl TextArea {
    /// One line.
    pub fn field() -> Self {
        Self {
            painted_text: Cell::new(None),
            input_options: None,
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
            blinks: BLINKS,
            selecting: false,
            line_height: 16,
            strut_baseline: 0,
            plain_line: 16,
            scroll_x: 0,
            field_width: 0,
            placed_wrap: None,
            fill: false,
            undo: Vec::new(),
            redo: Vec::new(),
            run: Run::None,
            rtl: false,
            bar_width: 0,
            drag: None,
            over_bar: false,
            content_type: ContentType::Text,
            composing: None,
            scale: 1,
            placeholder: None,
            placeholder_layout: None,
            secret: None,
            as_window: false,
            read_only: false,
            paste_to_program: false,
            pasted: None,
        }
    }
    /// One line whose text doesn't show: a mask for each grapheme, with the text itself never shaped. It
    /// can't be copied or cut, and keeps no history. Clear it with `set_text`.
    pub fn secret() -> Self {
        Self {
            secret: Some(String::new()),
            content_type: ContentType::Password,
            ..Self::field()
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
    /// Enter emits `Event::Submitted`; Shift-Enter makes a new line, or on one line is left to the program.
    pub fn submit_on_enter(mut self) -> Self {
        self.submit_on_enter = true;
        self
    }
    /// Says what it's for, as a hint to the input method: a number isn't composed. `secret` says it for itself.
    pub fn content_type(mut self, content_type: ContentType) -> Self {
        self.content_type = content_type;
        self
    }
    pub fn max_bytes(mut self, bytes: usize) -> Self {
        self.max_bytes = bytes;
        self
    }
    /// Shows this, quietly, while there's no text.
    pub fn placeholder(mut self, placeholder: Msg) -> Self {
        self.placeholder = Some(placeholder);
        self
    }
    /// What's in it is the program's, in the window's language, so it reads as the window does, not as its letters do.
    pub(super) fn reads_as_window(mut self) -> Self {
        self.as_window = true;
        self
    }
    /// The text can be selected and copied, but the user can't change it.
    pub fn read_only(mut self) -> Self {
        self.read_only = true;
        self
    }
    /// Call through `Ui::update`.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }
    /// A paste raises `Event::Pasted` instead of adding to the text, and [`TextArea::take_pasted`] has
    /// what was pasted, as it was: for a program that does something else with large pastes.
    pub fn paste_to_program(mut self) -> Self {
        self.paste_to_program = true;
        self
    }
    /// What was just pasted. Call through `Ui::update` after `Event::Pasted`.
    pub fn take_pasted(&mut self) -> Option<String> {
        self.pasted.take()
    }
    /// The committed text.
    pub fn text(&self) -> String {
        if let Some(Composing { before: Some(before), .. }) = &self.composing {
            return before.text.clone();
        }
        match (&self.secret, &self.editor) {
            (Some(secret), _) => secret.clone(),
            (None, Some(editor)) => editor.text(),
            (None, None) => self.initial.clone(),
        }
    }
    /// What's selected, or where the caret is if nothing is, as bytes of the text.
    pub fn selection(&self) -> Range<usize> {
        match (&self.secret, &self.editor) {
            (Some(secret), Some(editor)) => {
                let shown = editor.selection();
                secret_byte(secret, shown.start)..secret_byte(secret, shown.end)
            }
            (None, Some(editor)) => editor.selection(),
            (Some(secret), None) => secret.len()..secret.len(),
            (None, None) => self.initial.len()..self.initial.len(),
        }
    }
    /// Replaces these bytes, snapped to where characters start, as one step to undo, and says where
    /// the new text is. The caret goes after it: `select` puts it anywhere else. Like `set_text` this
    /// raises no event. Call through `Ui::update`.
    pub fn replace(&mut self, cx: &mut Cx, range: Range<usize>, text: &str) -> Range<usize> {
        self.ensure_editor(cx);
        if self.secret.is_some() {
            let inserted = self.secret_splice(cx, range, text);
            self.edited(cx, false);
            return inserted;
        }
        let Some(editor) = &self.editor else {
            return 0..0;
        };
        let whole = editor.raw_text();
        let start = clean::snap_to_grapheme(whole, range.start);
        let end = clean::snap_to_grapheme(whole, range.end).max(start);
        let room = self.max_bytes.saturating_sub(whole.len() - (end - start));
        let text = fit(text, room, self.multi_line);
        self.remember(Run::None);
        self.run = Run::None;
        if let Some(editor) = &mut self.editor {
            editor.refresh(&mut cx.shared.text);
            editor.select_bytes(&mut cx.shared.text, start, end);
            if text.is_empty() {
                if start != end {
                    editor.apply(&mut cx.shared.text, EditOp::Delete);
                }
            } else {
                editor.apply(&mut cx.shared.text, EditOp::Insert(&text));
            }
        }
        self.edited(cx, false);
        cx.relayout();
        start..start + text.len()
    }
    /// Replaces the text. Call through `Ui::update`.
    pub fn set_text(&mut self, cx: &mut Cx, text: &str) {
        self.drop_composing(cx);
        let text = fit(text, self.max_bytes, self.multi_line);
        let masks = self.secret.is_some().then(|| masks_of(&text));
        match &mut self.editor {
            Some(editor) => {
                editor.set_text(masks.as_deref().unwrap_or(&text));
                editor.apply(cx.text_system(), EditOp::TextEnd { extend: false });
            }
            None if masks.is_some() => {}
            None => self.initial = String::from(text.as_ref()),
        }
        if self.secret.is_some() {
            self.secret = Some(String::from(text.as_ref()));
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
    /// Copies the selection. A secret refuses. Call through `Ui::update`.
    pub fn copy(&mut self, cx: &mut Cx) {
        if self.secret.is_some() {
            return;
        }
        if let Some(text) = self.editor.as_ref().and_then(|e| e.selected_text()) {
            cx.set_clipboard(text);
        }
    }
    /// Copies the selection and removes it. A secret refuses. Call through `Ui::update`.
    pub fn cut(&mut self, cx: &mut Cx) {
        if self.secret.is_none()
            && !self.read_only
            && self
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
        if self.read_only {
            return;
        }
        if let Some(text) = cx.request_paste() {
            self.pasted(cx, &text);
        }
    }
    fn pasted(&mut self, cx: &mut Cx, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.paste_to_program {
            self.pasted = Some(String::from(text));
            let id = cx.id();
            cx.emit(Event::Pasted(id));
            return;
        }
        self.remember(Run::None);
        self.insert(cx, text);
    }
    pub fn select_all(&mut self, cx: &mut Cx) {
        self.apply(cx, EditOp::SelectAll, false);
    }
    /// Selects these bytes, so that what's typed next replaces them. Call through `Ui::update`.
    pub fn select(&mut self, cx: &mut Cx, range: core::ops::Range<usize>) {
        self.ensure_editor(cx);
        self.commit_composing(cx);
        let range = match &self.secret {
            Some(secret) => shown_byte(secret, range.start)..shown_byte(secret, range.end),
            None => range,
        };
        if let Some(editor) = &mut self.editor {
            editor.refresh(&mut cx.shared.text);
            editor.select_bytes(&mut cx.shared.text, range.start, range.end);
        }
        self.run = Run::None;
        self.edited(cx, false);
    }
    /// Undoes the last edit. Call through `Ui::update`.
    pub fn undo(&mut self, cx: &mut Cx) {
        if self.read_only {
            return;
        }
        if let Some(step) = self.undo.pop() {
            if let Some(now) = self.snapshot() {
                self.redo.push(now);
            }
            self.restore(cx, step);
        }
    }
    /// Redoes what `undo` undid. Call through `Ui::update`.
    pub fn redo(&mut self, cx: &mut Cx) {
        if self.read_only {
            return;
        }
        if let Some(step) = self.redo.pop() {
            if let Some(now) = self.snapshot() {
                self.undo.push(now);
            }
            self.restore(cx, step);
        }
    }

    /// A secret keeps no history, which is why this has nothing for one.
    fn snapshot(&self) -> Option<Snapshot> {
        if self.secret.is_some() {
            return None;
        }
        let editor = self.editor.as_ref()?;
        let (start, end) = editor.selection_ends();
        Some(Snapshot {
            text: String::from(editor.raw_text()),
            start,
            end,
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

    /// Height of the document in physical pixels, with the room above its first line.
    fn content_height(&self) -> u32 {
        self.editor.as_ref().map_or(0, |e| e.height() + self.top_shift())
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
        let placeholder = self.placeholder.as_ref().map(|message| cx.format(message));
        if let Some(words) = placeholder {
            let (text, style) = cx.interface_text(size);
            self.placeholder_layout = Some(text.layout(&words, &style, None));
        }
        // What's typed keeps its own direction, whatever the interface's.
        let (text, style) = if self.as_window { cx.interface_text(size) } else { cx.content_text(size) };
        let mut editor = text.editor(&style);
        match &self.secret {
            Some(secret) => editor.set_text(&masks_of(secret)),
            None => editor.set_text(&self.initial),
        }
        editor.apply(text, EditOp::TextEnd { extend: false });
        let strut = text.layout(STRUT, &style, None);
        self.line_height = strut.height().max(1);
        self.strut_baseline = strut.baseline();
        self.plain_line = text.layout("Mg", &style, None).height().max(1);
        self.initial = String::new();
        self.editor = Some(editor);
    }

    /// Lays the lines out at this width, in physical pixels, or with no limit.
    fn wrap_at(&mut self, cx: &mut Cx, wrap: Option<u32>) {
        if let Some(placeholder) = &mut self.placeholder_layout {
            placeholder.rewrap(wrap);
        }
        if let Some(editor) = &mut self.editor {
            editor.set_width(wrap);
            editor.refresh(&mut cx.shared.text);
        }
    }

    /// How far the first line is from the strut's, in physical pixels, to keep its baseline on the strut's
    /// whatever fonts the text uses. Whole logical pixels, the way `baseline` rounds, so that it stays on a row's.
    fn to_strut(&self) -> i32 {
        self.editor.as_ref().map_or(0, |e| self.to_strut_from(e.baseline()))
    }

    fn to_strut_from(&self, baseline: i32) -> i32 {
        let scale = self.scale.max(1) as i32;
        (self.strut_baseline.div_euclid(scale) - baseline.div_euclid(scale)) * scale
    }

    /// How far the text sits below the top of its area, in physical pixels.
    fn text_shift(&self) -> i32 {
        self.to_strut() - self.scroll_y
    }

    /// The room above the first line, in physical pixels.
    fn top_shift(&self) -> u32 {
        self.to_strut().max(0) as u32
    }

    /// Scrolls so the caret is visible.
    fn reveal_caret(&mut self, view: u32) {
        let Some(caret) = self.editor.as_ref().and_then(|e| e.caret()) else {
            return;
        };
        let bottom = caret.y + caret.height as i32 + self.top_shift() as i32;
        if caret.y < self.scroll_y {
            self.scroll_y = caret.y;
        } else if bottom > self.scroll_y + view as i32 {
            self.scroll_y = bottom - view as i32;
        }
        self.scroll_y = self.scroll_y.max(0);
        if self.field_width == 0 {
            return;
        }
        let width = self.field_width as i32;
        let (empty, wide, rtl) = self.editor.as_ref().map_or((true, 0, false), |e| {
            (e.raw_text().is_empty(), e.width() as i32, e.is_rtl())
        });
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

    /// Shows the caret, and starts blinking it again.
    fn show_caret(&mut self, cx: &mut Cx) {
        self.caret_on = true;
        self.blinks = BLINKS;
        cx.set_timer(BLINK);
    }

    // Actual masks include overhangs that a line's typographic bounds need not contain.
    // Keep scrolling/overflow/composition on the full-control path.
    fn text_damage(&self, text: &mut oscar_text::TextSystem, height: u32) -> Option<Rect> {
        let editor = self.editor.as_ref()?;
        let scale = self.scale.max(1) as i32;
        if self.composing.is_some()
            || (editor.raw_text().is_empty() && self.placeholder_layout.is_some())
            || editor.height() + self.top_shift() > height.saturating_sub(PAD * 2) * scale as u32
            || editor.width() > self.field_width
            || self.scroll_x != 0 || self.scroll_y != 0
        { return None; }
        let (x, y) = (self.text_left() * scale, PAD as i32 * scale + self.text_shift().div_euclid(scale) * scale);
        let mut area = None;
        let mut add = |rect: Rect| {
            if rect.w != 0 && rect.h != 0 {
                area = Some(area.map_or(rect, |old| crate::widget::union(old, rect)));
            }
        };
        editor.paint(text, x, y, |mask| add(Rect::new(mask.x, mask.y, mask.width, mask.height)));
        for rect in editor.selection_rects().into_iter().chain(editor.caret()) {
            add(Rect::new(x + rect.x, y + rect.y, rect.width.max(scale as u32), rect.height));
        }
        area.map(|r| {
            let (left, top) = (r.x.div_euclid(scale), r.y.div_euclid(scale));
            let right = (r.x + r.w as i32 + scale - 1).div_euclid(scale);
            let bottom = (r.y + r.h as i32 + scale - 1).div_euclid(scale);
            Rect::new(left, top, (right-left) as u32, (bottom-top) as u32)
        })
    }

    fn edited(&mut self, cx: &mut Cx, changed: bool) {
        self.show_caret(cx);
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
        let height = cx.size().height;
        match (self.painted_text.get(), self.text_damage(cx.text_system(), height)) {
            (Some(old), Some(new)) => {
                cx.repaint_rect(crate::widget::union(old, new));
                if self.fill {
                    let start = if self.rtl { 0 } else { cx.size().width.saturating_sub(self.bar_width) as i32 };
                    cx.repaint_rect(Rect::new(start, 0, self.bar_width, height));
                }
            }
            _ => cx.repaint(),
        }
    }

    /// Shows what's being composed, in place of what's selected.
    fn compose(&mut self, cx: &mut Cx, preedit: &Preedit) {
        if preedit.utf8.is_empty() {
            self.cancel_composing(cx);
            return;
        }
        // A secret is typed as it is, and what can't be changed takes nothing.
        if self.secret.is_some() || self.read_only {
            return;
        }
        let before = match self.composing.take() {
            Some(composing) => composing.before,
            None => self.snapshot(),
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
            self.run = Run::None;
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

    /// Replaces bytes of a secret, showing a mask for each grapheme of what results, as they can
    /// change when characters join up. Says where the new text is, and puts the caret after it.
    fn secret_splice(&mut self, cx: &mut Cx, range: Range<usize>, text: &str) -> Range<usize> {
        let max_bytes = self.max_bytes;
        let Some(secret) = &mut self.secret else {
            return 0..0;
        };
        let start = clean::snap_to_grapheme(secret, range.start);
        let end = clean::snap_to_grapheme(secret, range.end).max(start);
        let range = start..end;
        let text = fit(text, max_bytes.saturating_sub(secret.len() - range.len()), false);
        secret.replace_range(range.clone(), &text);
        let caret = range.start + text.len();
        let (masks, at) = (masks_of(secret), shown_byte(secret, caret));
        if let Some(editor) = &mut self.editor {
            editor.set_text(&masks);
            editor.refresh(&mut cx.shared.text);
            editor.select_bytes(&mut cx.shared.text, at, at);
        }
        range.start..caret
    }

    fn insert(&mut self, cx: &mut Cx, text: &str) {
        if self.read_only {
            return;
        }
        self.commit_composing(cx);
        if self.secret.is_some() {
            let range = self.selection();
            if !self.secret_splice(cx, range, text).is_empty() {
                self.edited(cx, true);
            }
            return;
        }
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
        if changes_text && self.read_only {
            return;
        }
        if changes_text && let Some(secret) = &self.secret {
            let range = self.selection();
            let at = range.start;
            // The word it's in is all of it, since telling where words are would say something.
            let gone = match op {
                _ if !range.is_empty() => range,
                EditOp::Backspace => clean::snap_to_grapheme(secret, at.saturating_sub(1))..at,
                EditOp::Delete => at..clean::next_grapheme(secret, at),
                EditOp::BackspaceWord => 0..at,
                _ => at..secret.len(),
            };
            if !gone.is_empty() {
                self.secret_splice(cx, gone, "");
                self.edited(cx, true);
            }
            return;
        }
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
                    // On one line, that's not a new line, and it's the program's.
                    if extend {
                        return Handled::No;
                    }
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
            // With Ctrl it's the program's, as going between tabs is.
            Key::PageUp if self.fill && !word => self.page(cx, false, extend),
            Key::PageDown if self.fill && !word => self.page(cx, true, extend),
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

/// A mask for each grapheme.
fn masks_of(text: &str) -> String {
    MASK.repeat(graphemes_before(text, text.len()))
}

fn graphemes_before(text: &str, end: usize) -> usize {
    let (mut at, mut count) = (0, 0);
    while at < end {
        at = clean::next_grapheme(text, at);
        count += 1;
    }
    count
}

/// Where a byte of a secret is among its masks.
fn shown_byte(secret: &str, byte: usize) -> usize {
    graphemes_before(secret, clean::snap_to_grapheme(secret, byte)) * MASK.len()
}

/// Which byte of a secret is at this byte among its masks.
fn secret_byte(secret: &str, shown: usize) -> usize {
    let mut at = 0;
    for _ in 0..shown / MASK.len() {
        at = clean::next_grapheme(secret, at);
    }
    at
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
    fn edit_text_input(
        &mut self,
        cx: &mut Cx,
        command: &oscar_desktop::input::EditCommand,
    ) -> Handled {
        self.input_command(cx, command)
    }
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
        self.wrap_at(cx, wrap);
        let editor = self.editor.as_ref().unwrap();
        let height = editor.height();
        let most = editor.height_of(self.max_lines as usize);
        let line = self.line_height;
        let top_shift = self.top_shift();
        // A line grows for text taller than the strut rather than clipping it. Only the first holds the strut, so that
        // the first letter of a taller script moves nothing: lines are counted as they are, not as the tallest could be.
        let shown = if self.multi_line {
            (most + top_shift).max(line + self.plain_line * (self.min_lines - 1))
        } else {
            (height + top_shift).max(line)
        };
        // Fields take what's offered; asked for a natural size, they hold about 20 characters.
        let width = proposal.width.unwrap_or(cx.theme().text_size * 12 + edge);
        let height = match proposal.height.filter(|_| self.fill) {
            Some(height) => height,
            None => cx.to_logical(shown) + edge,
        };
        if let Some(placed) = self.placed_wrap.filter(|placed| *placed != wrap) {
            self.wrap_at(cx, placed);
        }
        Size { width, height }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        let view = cx.to_physical(size.height.saturating_sub(PAD * 2));
        self.field_width = cx.to_physical(size.width.saturating_sub(PAD * 2 + self.bar_width));
        // Its measure at this width may be one kept from before, which leaves the lines as they were.
        let wrap = self.multi_line.then_some(self.field_width);
        self.placed_wrap = Some(wrap);
        self.wrap_at(cx, wrap);
        self.reveal_caret(view);
        if self.fill {
            self.clamp_scroll(view);
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        self.painted_text.set(self.text_damage(cx.text, h));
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
        if let (Some(placeholder), true) = (&self.placeholder_layout, editor.raw_text().is_empty()) {
            let quiet = cx.theme().disabled_ink;
            let area = Rect::new(PAD as i32, PAD as i32, w.saturating_sub(PAD * 2), h.saturating_sub(PAD * 2));
            // A wrapped one sits in its width as its own direction says.
            let wide = placeholder.width().div_ceil(cx.scale()) as i32;
            let start = if self.rtl && !self.multi_line { w as i32 - PAD as i32 - wide } else { self.text_left() };
            // On the same line as what's typed there will be, which sits on the strut.
            let line = PAD as i32 + self.to_strut_from(placeholder.baseline()) / scale;
            cx.text_clipped(placeholder, start, line, quiet, area);
        }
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
    fn cursor(&self) -> Cursor {
        if self.selecting || (self.drag.is_none() && !self.over_bar) {
            Cursor::IBeam
        } else {
            Cursor::Arrow
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        self.ensure_editor(cx);
        if let InputEvent::PointerMove { x, .. } = *event {
            self.over_bar = self.on_bar(cx, x);
        }
        match *event {
            InputEvent::TextEdit(command) => self.input_command(cx, command),
            // Not for this to take, since it does nothing with them.
            InputEvent::Text(_) | InputEvent::Key { key: Key::Enter, .. } if self.read_only => Handled::No,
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
            InputEvent::PointerUp { .. } | InputEvent::PointerCancel if self.drag.is_some() => {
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
            InputEvent::PointerUp { .. } | InputEvent::PointerCancel => {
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
                self.show_caret(cx);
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
    fn text_snapshot(&self) -> Option<oscar_desktop::input::TextState> {
        self.input_snapshot()
    }
    fn text_input(&self) -> Option<TextInput> {
        if self.read_only {
            return None;
        }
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
    fn baseline(&self, scale: u32) -> Option<i32> {
        self.editor
            .as_ref()
            .map(|_| self.strut_baseline.div_euclid(scale as i32) + PAD as i32)
    }
    fn timer(&mut self, cx: &mut Cx) {
        if cx.is_focused() && cx.window_focused() {
            self.blinks = self.blinks.saturating_sub(1);
            self.caret_on = self.blinks == 0 || !self.caret_on;
            if self.blinks != 0 {
                cx.set_timer(BLINK);
            }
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
            value: self.secret.as_deref().map_or_else(|| self.text(), masks_of),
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
