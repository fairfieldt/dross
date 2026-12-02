//! Choices the user marks.
use super::label::Text;
use crate::{
    Action, Cx, Dir, Event, Handled, InputEvent, Item, Key, Msg, PaintCx, Proposal, Rect, Role, Scale, Semantics, Size,
    State, Widget,
};
use alloc::{string::String, vec, vec::Vec};
use oscar_text::{TextLayout, clean};

/// The box's size, and the room between it and its words.
const MARK: u32 = 13;
const GAP: u32 = 6;
const PAD: u32 = 2;
/// How far the dotted line around focused words stands off from them.
const RING_OFF: u32 = 3;
/// How much smaller a detail line's text is than the label's.
const SMALLER: u32 = 2;

/// Words beside a mark, wrapped to the room they have. A new width costs no shaping.
struct Words {
    source: Text,
    small: bool,
    shown: String,
    layout: Option<TextLayout>,
    width: Option<u32>,
}
impl Words {
    fn new(source: Text, small: bool) -> Self {
        Self {
            source,
            small,
            shown: String::new(),
            layout: None,
            width: None,
        }
    }
    fn lay_out(&mut self, cx: &mut Cx, width: Option<u32>) {
        let width = width.map(|w| cx.to_physical(w));
        if let Some(layout) = &mut self.layout {
            if self.width != width {
                layout.rewrap(width);
                self.width = width;
            }
            return;
        }
        let size = cx.theme().text_size - if self.small { SMALLER } else { 0 };
        let (text, style) = match &self.source {
            Text::Message(message) => {
                self.shown = cx.format(message);
                cx.interface_text(size)
            }
            Text::Plain(plain) => {
                self.shown = String::from(clean::display(plain));
                cx.content_text(size)
            }
        };
        self.layout = Some(text.layout(&self.shown, &style, width));
        self.width = width;
    }
    /// Shaped again at the next layout.
    fn forget(&mut self) {
        self.layout = None;
        self.width = None;
    }
    fn height(&self, scale: Scale) -> u32 {
        self.layout.as_ref().map_or(0, |l| scale.logical(l.height()))
    }
    fn width(&self, scale: Scale) -> u32 {
        self.layout.as_ref().map_or(0, |l| scale.logical(l.width()))
    }
    /// Draws them next to a mark, in `room` beginning at `x`. Words that read the other way from the
    /// window keep to the mark's side instead of the far end of their room.
    fn paint(&self, cx: &mut PaintCx, rtl: bool, x: i32, y: i32, room: u32, color: u32) {
        let Some(layout) = &self.layout else {
            return;
        };
        let slack = room.saturating_sub(cx.scale().logical(layout.width())) as i32;
        let at = match (layout.is_rtl(), rtl) {
            (true, false) => x - slack,
            (false, true) => x + slack,
            _ => x,
        };
        cx.text(layout, at, y, color);
    }
}

/// How far the mark sits below the top of its words, so that it stands on their first line.
fn mark_drop(words: &Words, scale: Scale) -> u32 {
    let baseline = words.layout.as_ref().map_or(0, |l| l.baseline()).max(0) as u32;
    (scale.logical(baseline) + 2).saturating_sub(MARK)
}

/// A square that can hold a check mark, or the line that says it's mixed.
fn draw_box(cx: &mut PaintCx, x: i32, y: i32, pressed: bool, check: Check) {
    let ground = match (cx.enabled(), pressed) {
        (true, false) => cx.theme().paper,
        (true, true) => cx.theme().panel,
        (false, _) => cx.theme().face,
    };
    cx.bevel(Rect::new(x, y, MARK, MARK), ground, true);
    let ink = cx.ink();
    let inside = Rect::new(x + 1, y + 1, MARK - 2, MARK - 2);
    match check {
        Check::Off => {}
        Check::Mixed => cx.fill(Rect::new(x + 3, y + 5, 7, 3), ink),
        Check::On => draw_check(cx, x + 3, y + 3, inside, ink),
    }
}

/// A check mark, seven pixels wide and six tall, kept within `room`. A check mark doesn't mirror.
pub(super) fn draw_check(cx: &mut PaintCx, x: i32, y: i32, room: Rect, color: u32) {
    let art = cx.art(x, y, 7, 6, room);
    for (at, top) in [2, 3, 4, 3, 2, 1, 0].into_iter().enumerate() {
        cx.fill_art(art, Rect::new(at as i32, top, 1, 2), color);
    }
}

/// The dot of a chosen radio button or menu item, five pixels across, kept within `room`.
pub(super) fn draw_dot(cx: &mut PaintCx, x: i32, y: i32, room: Rect, color: u32) {
    if !cx.scale().is_whole() {
        return cx.disc(Rect::new(x, y, 5, 5), color, 0, color, color);
    }
    let art = cx.art(x, y, 5, 5, room);
    for (row, inset) in [1, 0, 0, 0, 1].into_iter().enumerate() {
        cx.fill_art(art, Rect::new(inset, row as i32, 5 - inset as u32 * 2, 1), color);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    Off,
    On,
    Mixed,
}

/// A box the user checks or clears with a click or Space, with a label and perhaps a line of detail
/// beneath it, all of which take the click. Each change the user makes emits `Event::Changed`.
pub struct Checkbox {
    label: Words,
    detail: Option<Words>,
    check: Check,
    pressed: bool,
    rtl: bool,
}
impl Checkbox {
    /// The program's own words, or with a `String` someone else's.
    pub fn new(label: impl Into<Text>) -> Self {
        Self {
            label: Words::new(label.into(), false),
            detail: None,
            check: Check::Off,
            pressed: false,
            rtl: false,
        }
    }
    /// A quieter line beneath the label.
    pub fn detail(mut self, detail: impl Into<Text>) -> Self {
        self.detail = Some(Words::new(detail.into(), true));
        self
    }
    pub fn checked(mut self, checked: bool) -> Self {
        self.set_checked(checked);
        self
    }
    /// Says whether it's checked. Call through `Ui::update`. No event follows, so a program's own
    /// change can't come back to it as the user's.
    pub fn set_checked(&mut self, checked: bool) {
        self.check = if checked { Check::On } else { Check::Off };
    }
    /// Shows it as neither, as when it stands for several things and only some are on. Call through
    /// `Ui::update`. The user's next click checks it.
    pub fn set_mixed(&mut self) {
        self.check = Check::Mixed;
    }
    pub fn is_checked(&self) -> bool {
        self.check == Check::On
    }
    pub fn is_mixed(&self) -> bool {
        self.check == Check::Mixed
    }
    fn toggle(&mut self, cx: &mut Cx) {
        self.check = if self.check == Check::On { Check::Off } else { Check::On };
        let id = cx.id();
        cx.emit(Event::Changed(id));
        cx.repaint();
    }
    fn lay_out(&mut self, cx: &mut Cx, width: Option<u32>) {
        let room = width.map(|w| w.saturating_sub(MARK + GAP));
        self.label.lay_out(cx, room);
        if let Some(detail) = &mut self.detail {
            detail.lay_out(cx, room);
        }
    }
}
impl Widget for Checkbox {
    fn rescale(&mut self, _cx: &mut Cx) {
        self.label.forget();
        if let Some(detail) = &mut self.detail {
            detail.forget();
        }
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.rtl = cx.direction() == Dir::Rtl;
        self.lay_out(cx, proposal.width);
        let scale = cx.scale();
        let detail = self.detail.as_ref();
        let wide = self.label.width(scale).max(detail.map_or(0, |d| d.width(scale)));
        let words = self.label.height(scale) + detail.map_or(0, |d| d.height(scale));
        Size {
            width: MARK + GAP + wide,
            height: words.max(mark_drop(&self.label, scale) + MARK) + PAD * 2,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        // Words that read from the right need the final width to start from.
        self.lay_out(cx, Some(size.width));
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (w, h) = (cx.width(), cx.height());
        let scale = cx.scale();
        let room = w.saturating_sub(MARK + GAP);
        let (mark_x, words_x) = if self.rtl {
            (w as i32 - MARK as i32, 0)
        } else {
            (0, (MARK + GAP) as i32)
        };
        let top = PAD as i32;
        draw_box(cx, mark_x, top + mark_drop(&self.label, scale) as i32, self.pressed, self.check);
        let ink = cx.ink();
        self.label.paint(cx, self.rtl, words_x, top, room, ink);
        if let Some(detail) = &self.detail {
            let quiet = if cx.enabled() { cx.theme().detail_ink } else { cx.theme().disabled_ink };
            let below = top + self.label.height(scale) as i32;
            detail.paint(cx, self.rtl, words_x, below, room, quiet);
        }
        if cx.focused() {
            let wide = self.label.width(scale).max(self.detail.as_ref().map_or(0, |d| d.width(scale)));
            let wide = wide.min(room) + RING_OFF * 2;
            let x = if self.rtl { room as i32 + RING_OFF as i32 - wide as i32 } else { words_x - RING_OFF as i32 };
            cx.focus_ring(Rect::new(x, 0, wide, h));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        let size = cx.size();
        let within = |x: i32, y: i32| x >= 0 && y >= 0 && (x as u32) < size.width && (y as u32) < size.height;
        match *event {
            InputEvent::PointerDown { .. } => {
                self.pressed = true;
                cx.capture_pointer();
                cx.repaint();
                Handled::Yes
            }
            InputEvent::PointerMove { x, y } => {
                if cx.has_capture() && self.pressed != within(x, y) {
                    self.pressed = within(x, y);
                    cx.repaint();
                }
                Handled::Yes
            }
            InputEvent::PointerUp { x, y } => {
                let was = core::mem::replace(&mut self.pressed, false);
                cx.release_pointer();
                cx.repaint();
                if was && within(x, y) {
                    self.toggle(cx);
                }
                Handled::Yes
            }
            InputEvent::Text(" ") => {
                // Held down, it toggles once.
                if !cx.key_repeat() {
                    self.toggle(cx);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn baseline(&self, scale: Scale) -> Option<i32> {
        self.label.layout.as_ref().map(|l| scale.logical_floor(l.baseline()) + PAD as i32)
    }
    fn semantics(&self) -> Semantics {
        let items = match &self.detail {
            Some(detail) => vec![Item {
                role: Role::Label,
                name: detail.shown.clone(),
                enabled: true,
                ..Item::default()
            }],
            None => Vec::new(),
        };
        Semantics {
            role: Role::Checkbox,
            name: self.label.shown.clone(),
            value: String::from(match self.check {
                Check::Off => "off",
                Check::On => "on",
                Check::Mixed => "mixed",
            }),
            state: State {
                checked: self.check == Check::On,
                mixed: self.check == Check::Mixed,
                ..State::default()
            },
            items,
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if *action == Action::Activate {
            self.toggle(cx);
        }
    }
}

/// A ring's half width on each of its rows. It's as tall as a checkbox's box.
const RING: [i32; 13] = [2, 4, 5, 5, 6, 6, 6, 6, 6, 5, 5, 4, 2];

/// A round button that can hold a dot, its edge lit as a checkbox's is.
fn draw_radio(cx: &mut PaintCx, x: i32, y: i32, pressed: bool, on: bool) {
    let ground = match (cx.enabled(), pressed) {
        (true, false) => cx.theme().paper,
        (true, true) => cx.theme().panel,
        (false, _) => cx.theme().face,
    };
    let (shadow, light) = (cx.theme().shadow, cx.theme().light);
    let middle = x + MARK as i32 / 2;
    let dot = Rect::new(middle - 2, y + MARK as i32 / 2 - 2, 5, 5);
    if !cx.scale().is_whole() {
        // Pixel art can't be round at this size: a smooth one, lit as a checkbox's box is.
        let line = cx.scale().line();
        cx.disc(Rect::new(x, y, MARK, MARK), ground, line, shadow, light);
        if on {
            let ink = cx.ink();
            draw_dot(cx, dot.x, dot.y, dot, ink);
        }
        return;
    }
    for (row, half) in RING.into_iter().enumerate() {
        let line = y + row as i32;
        cx.fill(Rect::new(middle - half, line, half as u32 * 2 + 1, 1), ground);
        // The top and bottom rows are all edge. On the others, the edge goes as far as the row beyond.
        let beyond = if row < 6 { row.checked_sub(1) } else { Some(row + 1).filter(|r| *r < RING.len()) };
        let Some(beyond) = beyond.map(|r| RING[r]) else {
            let edge = if row == 0 { shadow } else { light };
            cx.fill(Rect::new(middle - half, line, half as u32 * 2 + 1, 1), edge);
            continue;
        };
        let run = (half - beyond).max(1);
        cx.fill(Rect::new(middle - half, line, run as u32, 1), shadow);
        cx.fill(Rect::new(middle + half - run + 1, line, run as u32, 1), light);
    }
    if on {
        let ink = cx.ink();
        draw_dot(cx, dot.x, dot.y, dot, ink);
    }
}

/// One choice among several, in a column. The group is one stop for Tab, and the arrow keys move the
/// choice within it, the way they point. Each change the user makes emits `Event::Changed`.
pub struct RadioGroup {
    label: Msg,
    name: String,
    options: Vec<Words>,
    /// A quieter line beneath each option that has one, in step with the options.
    details: Vec<Option<Words>>,
    chosen: Option<usize>,
    /// The option a press is on.
    pressed: Option<usize>,
    rtl: bool,
    scale: Scale,
    width: u32,
}
impl RadioGroup {
    /// `label` names the group for tests and assistive technology. Options can be the program's own
    /// words or someone else's.
    pub fn new<T: Into<Text>>(label: Msg, options: impl IntoIterator<Item = T>) -> Self {
        Self {
            label,
            name: String::new(),
            options: options.into_iter().map(|o| Words::new(o.into(), false)).collect(),
            details: Vec::new(),
            chosen: None,
            pressed: None,
            rtl: false,
            scale: Scale::ONE,
            width: 0,
        }
    }
    /// A quieter line beneath each option that has one, which takes its clicks, as a checkbox's does.
    pub fn details<T: Into<Text>>(mut self, details: impl IntoIterator<Item = Option<T>>) -> Self {
        self.details = details.into_iter().map(|d| d.map(|d| Words::new(d.into(), true))).collect();
        self
    }
    pub fn with_chosen(mut self, chosen: usize) -> Self {
        self.set_chosen(Some(chosen));
        self
    }
    /// Says which is chosen, if any. Call through `Ui::update`. No event follows.
    pub fn set_chosen(&mut self, chosen: Option<usize>) {
        self.chosen = chosen.filter(|c| *c < self.options.len());
    }
    pub fn chosen(&self) -> Option<usize> {
        self.chosen
    }
    fn choose(&mut self, cx: &mut Cx, index: usize) {
        if self.chosen != Some(index) && index < self.options.len() {
            self.chosen = Some(index);
            let id = cx.id();
            cx.emit(Event::Changed(id));
            cx.repaint();
        }
    }
    fn step(&mut self, cx: &mut Cx, forward: bool) {
        let count = self.options.len();
        if count == 0 {
            return;
        }
        let at = match (self.chosen, forward) {
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
            (None, true) => 0,
            (None, false) => count - 1,
        };
        self.choose(cx, at);
    }
    fn detail(&self, index: usize) -> Option<&Words> {
        self.details.get(index)?.as_ref()
    }
    /// An option's height.
    fn row(&self, index: usize, scale: Scale) -> u32 {
        let words = &self.options[index];
        let detail = self.detail(index).map_or(0, |d| d.height(scale));
        (words.height(scale) + detail).max(mark_drop(words, scale) + MARK) + PAD * 2
    }
    /// Each option's top and height.
    fn rows(&self, scale: Scale) -> Vec<(i32, u32)> {
        let mut y = 0;
        (0..self.options.len())
            .map(|index| {
                let height = self.row(index, scale);
                let at = y;
                y += height as i32;
                (at, height)
            })
            .collect()
    }
}
impl Widget for RadioGroup {
    fn rescale(&mut self, _cx: &mut Cx) {
        for words in self.options.iter_mut().chain(self.details.iter_mut().flatten()) {
            words.forget();
        }
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.rtl = cx.direction() == Dir::Rtl;
        if self.name.is_empty() {
            self.name = cx.format(&self.label);
        }
        let room = proposal.width.map(|w| w.saturating_sub(MARK + GAP));
        let scale = cx.scale();
        self.scale = scale;
        let (mut wide, mut tall) = (0, 0);
        for words in self.options.iter_mut().chain(self.details.iter_mut().flatten()) {
            words.lay_out(cx, room);
            wide = wide.max(words.width(scale));
        }
        for index in 0..self.options.len() {
            tall += self.row(index, scale);
        }
        Size {
            width: MARK + GAP + wide,
            height: tall,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        self.width = size.width;
        let room = size.width.saturating_sub(MARK + GAP);
        for words in self.options.iter_mut().chain(self.details.iter_mut().flatten()) {
            words.lay_out(cx, Some(room));
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let w = cx.width();
        let scale = cx.scale();
        let room = w.saturating_sub(MARK + GAP);
        let (mark_x, words_x) = if self.rtl {
            (w as i32 - MARK as i32, 0)
        } else {
            (0, (MARK + GAP) as i32)
        };
        let ink = cx.ink();
        // The keyboard is on the chosen one, or if there's none the first.
        let current = self.chosen.unwrap_or(0);
        for (index, (words, (y, height))) in self.options.iter().zip(self.rows(scale)).enumerate() {
            let top = y + PAD as i32;
            let mark_y = top + mark_drop(words, scale) as i32;
            draw_radio(cx, mark_x, mark_y, self.pressed == Some(index), self.chosen == Some(index));
            words.paint(cx, self.rtl, words_x, top, room, ink);
            let detail = self.detail(index);
            if let Some(detail) = detail {
                let quiet = if cx.enabled() { cx.theme().detail_ink } else { cx.theme().disabled_ink };
                detail.paint(cx, self.rtl, words_x, top + words.height(scale) as i32, room, quiet);
            }
            if cx.focused() && index == current {
                let wide = words.width(scale).max(detail.map_or(0, |d| d.width(scale))).min(room) + RING_OFF * 2;
                let x = if self.rtl { room as i32 + RING_OFF as i32 - wide as i32 } else { words_x - RING_OFF as i32 };
                cx.focus_ring(Rect::new(x, y, wide, height));
            }
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        let scale = cx.scale();
        let at_row = |this: &Self, y: i32| this.rows(scale).iter().position(|(top, height)| y >= *top && y < *top + *height as i32);
        match *event {
            InputEvent::PointerDown { y, .. } => {
                self.pressed = at_row(self, y);
                cx.capture_pointer();
                cx.repaint();
                Handled::Yes
            }
            InputEvent::PointerMove { y, .. } => {
                if cx.has_capture() && self.pressed.is_some() && self.pressed != at_row(self, y) {
                    self.pressed = None;
                    cx.repaint();
                }
                Handled::Yes
            }
            InputEvent::PointerUp { x, y } => {
                let was = self.pressed.take();
                cx.release_pointer();
                cx.repaint();
                let across = x >= 0 && (x as u32) < cx.size().width;
                if let Some(index) = was.filter(|index| across && at_row(self, y) == Some(*index)) {
                    self.choose(cx, index);
                }
                Handled::Yes
            }
            // Arrow keys move as they point, so left and right swap when the window reads from the right.
            InputEvent::Key { key: key @ (Key::Up | Key::Down | Key::Left | Key::Right), .. } => {
                let forward = match key {
                    Key::Down => true,
                    Key::Up => false,
                    Key::Right => !self.rtl,
                    _ => self.rtl,
                };
                self.step(cx, forward);
                Handled::Yes
            }
            InputEvent::Text(" ") => {
                if self.chosen.is_none() {
                    self.choose(cx, 0);
                }
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        !self.options.is_empty()
    }
    fn baseline(&self, scale: Scale) -> Option<i32> {
        let layout = self.options.first()?.layout.as_ref()?;
        Some(scale.logical_floor(layout.baseline()) + PAD as i32)
    }
    fn semantics(&self) -> Semantics {
        let rows = self.rows(self.scale);
        let items = self
            .options
            .iter()
            .zip(rows)
            .enumerate()
            .map(|(index, (words, (y, height)))| Item {
                role: Role::Radio,
                name: words.shown.clone(),
                value: self.detail(index).map_or(String::new(), |d| d.shown.clone()),
                state: State {
                    checked: self.chosen == Some(index),
                    ..State::default()
                },
                enabled: true,
                rect: Rect::new(0, y, self.width, height),
            })
            .collect();
        Semantics {
            role: Role::RadioGroup,
            name: self.name.clone(),
            value: self.chosen.and_then(|c| self.options.get(c)).map_or(String::new(), |w| w.shown.clone()),
            items,
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if let Action::Choose(index) = *action {
            self.choose(cx, index);
        }
    }
}
