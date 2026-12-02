//! A field for a whole number, in the user's own digits.
use super::TextArea;
use crate::{
    Action, ContentType, Cx, Event, Handled, InputEvent, Key, Msg, PaintCx, Proposal, Role, Scale, Semantics, Size, TextInput,
    Widget
};
use alloc::{format, string::String};

/// The zero of each run of decimal digits a keyboard might type, Latin first. Each run goes up in order.
const ZEROS: [u32; 20] = [
    0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66, 0xe50, 0xed0, 0xf20,
    0x1040, 0x17e0, 0x1810, 0xff10,
];

fn digit_of(c: char) -> Option<i64> {
    let code = c as u32;
    ZEROS.iter().find(|zero| (**zero..**zero + 10).contains(&code)).map(|zero| (code - zero) as i64)
}
fn is_sign(c: char) -> bool {
    matches!(c, '-' | '\u{2212}')
}
/// Marks that a formatted number may carry and that say nothing about its value.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{61c}' | '\u{2068}' | '\u{2069}')
}

/// One line that holds a number, not a string. It accepts the locale's digits and the separators it
/// groups them with, and shows the number its locale's way once focus leaves. Up and Down step it.
/// Each edit emits `Event::Changed`. While what's there isn't a number, there's no value.
pub struct NumberField {
    field: TextArea,
    min: i64,
    max: i64,
    step: i64,
    value: Option<i64>,
    /// The value when it last was one, for when focus leaves something else.
    last: Option<i64>,
    /// What this locale groups digits with, once known.
    groups: String,
    ready: bool,
}
impl NumberField {
    /// `label` names it for tests and assistive technology.
    pub fn new(label: Msg) -> Self {
        Self {
            field: TextArea::field().label(label).content_type(ContentType::Number).reads_as_window(),
            min: i64::MIN,
            max: i64::MAX,
            step: 1,
            value: None,
            last: None,
            groups: String::new(),
            ready: false,
        }
    }
    /// The least and most it can be. Something else typed comes back inside when focus leaves.
    pub fn range(mut self, min: i64, max: i64) -> Self {
        self.min = min;
        self.max = max.max(min);
        self
    }
    /// How far Up and Down go.
    pub fn step(mut self, step: i64) -> Self {
        self.step = step.max(1);
        self
    }
    pub fn with_value(mut self, value: i64) -> Self {
        self.value = Some(value.clamp(self.min, self.max));
        self.last = self.value;
        self
    }
    /// The number, if what's there is one. It's within the range, whatever's been typed so far.
    pub fn value(&self) -> Option<i64> {
        self.value
    }
    /// What it's showing, in the locale's digits.
    pub fn text(&self) -> String {
        self.field.text()
    }
    /// Shows this number. Call through `Ui::update`. No event follows.
    pub fn set_value(&mut self, cx: &mut Cx, value: i64) {
        self.prepare(cx);
        self.show(cx, value);
    }
    fn show(&mut self, cx: &mut Cx, value: i64) {
        let value = value.clamp(self.min, self.max);
        self.value = Some(value);
        self.last = self.value;
        let text = cx.intl().number(value);
        self.field.set_text(cx, &text);
    }
    fn prepare(&mut self, cx: &mut Cx) {
        if !self.ready {
            self.ready = true;
            // Whatever isn't a digit in a large number is what this locale groups them with.
            self.groups = cx.intl().number(1_000_000).replace(|c| digit_of(c).is_some(), "");
            if let Some(value) = self.value {
                self.show(cx, value);
            }
        }
    }
    /// The number in this text, if it's one.
    #[allow(clippy::disallowed_methods)] // A digit, a sign and a separator are each one scalar.
    fn parse(&self, text: &str) -> Option<i64> {
        let (mut value, mut negative, mut seen) = (0i64, false, false);
        for c in text.chars() {
            if let Some(digit) = digit_of(c) {
                value = value.checked_mul(10)?.checked_add(digit)?;
                seen = true;
            } else if is_sign(c) && !seen && !negative {
                negative = true;
            } else if !is_mark(c) && !(seen && self.groups.contains(c)) {
                return None;
            }
        }
        seen.then_some(if negative { -value } else { value })
    }
    /// Whether this could be part of a number, so that typing anything else does nothing.
    #[allow(clippy::disallowed_methods)] // As in `parse`.
    fn accepts(&self, text: &str) -> bool {
        text.chars().all(|c| digit_of(c).is_some() || is_sign(c) || is_mark(c) || self.groups.contains(c))
    }
    fn read(&mut self) {
        self.value = self.parse(&self.field.text()).map(|value| value.clamp(self.min, self.max));
        if self.value.is_some() {
            self.last = self.value;
        }
    }
    fn stepped(&mut self, cx: &mut Cx, up: bool) {
        let from = self.value.or(self.last).unwrap_or(0);
        let value = if up { from.saturating_add(self.step) } else { from.saturating_sub(self.step) };
        let before = self.value;
        self.show(cx, value);
        if self.value != before {
            let id = cx.id();
            cx.emit(Event::Changed(id));
        }
    }
    /// Focus left: what's there becomes the number's proper form, or what it last was. An empty field stays so.
    fn settle(&mut self, cx: &mut Cx) {
        let text = self.field.text();
        match self.value.or(self.last.filter(|_| !text.is_empty())) {
            Some(value) => {
                let before = self.parse(&text);
                self.show(cx, value);
                if before != self.value {
                    let id = cx.id();
                    cx.emit(Event::Changed(id));
                }
            }
            None => self.field.set_text(cx, ""),
        }
    }
}
impl Widget for NumberField {
    fn rescale(&mut self, cx: &mut Cx) {
        self.field.rescale(cx);
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        self.prepare(cx);
        self.field.measure(cx, proposal)
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        self.field.arrange(cx, size);
    }
    fn paint(&self, cx: &mut PaintCx) {
        self.field.paint(cx);
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        self.prepare(cx);
        match *event {
            InputEvent::Text(text) if !self.accepts(text) => Handled::Yes,
            InputEvent::Key { key: Key::Up, .. } => {
                self.stepped(cx, true);
                Handled::Yes
            }
            InputEvent::Key { key: Key::Down, .. } => {
                self.stepped(cx, false);
                Handled::Yes
            }
            InputEvent::FocusOut => {
                let handled = self.field.event(cx, event);
                self.settle(cx);
                cx.repaint();
                handled
            }
            _ => {
                let handled = self.field.event(cx, event);
                self.read();
                handled
            }
        }
    }
    fn text_input(&self) -> Option<TextInput> {
        self.field.text_input()
    }
    fn focusable(&self) -> bool {
        true
    }
    fn baseline(&self, scale: Scale) -> Option<i32> {
        self.field.baseline(scale)
    }
    fn timer(&mut self, cx: &mut Cx) {
        self.field.timer(cx);
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::NumberField,
            value: self.value.map_or(String::new(), |value| format!("{value}")),
            ..self.field.semantics()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        self.prepare(cx);
        if let Action::SetValue(text) = action
            && let Some(value) = self.parse(text)
        {
            self.show(cx, value);
            let id = cx.id();
            cx.emit(Event::Changed(id));
        }
    }
}
