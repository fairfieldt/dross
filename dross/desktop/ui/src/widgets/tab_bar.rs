use crate::{
    Action, Cx, Dir, Event, Handled, InputEvent, Item, Key, Msg, PaintCx, Proposal, Rect, Role, Semantics, Size,
    State, Widget,
};
use alloc::{string::String, vec::Vec};
use oscar_text::{TextLayout, Truncate, clean};

const PAD: u32 = 8;
const CLOSE: u32 = 14;
const NEW: u32 = 24;
const MAX_TAB: u32 = 180;
const MIN_TAB: u32 = 56;

struct Tab {
    label: String,
    layout: Option<TextLayout>,
    width: u32,
}

/// A row of labelled tabs with close boxes and a new-tab button. It only reports what's asked
/// for; the program adds and removes tabs and shows the matching page, usually in a `Stack`.
pub struct TabBar {
    tabs: Vec<Tab>,
    active: usize,
    closable: bool,
    new_label: Option<Msg>,
    rtl: bool,
    height: u32,
    /// Slots from the start edge, in reading order.
    slots: Vec<Rect>,
    new_slot: Rect,
}
impl TabBar {
    pub fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active: 0,
            closable: true,
            new_label: None,
            rtl: false,
            height: 24,
            slots: Vec::new(),
            new_slot: Rect::default(),
        }
    }
    /// With no close boxes, for pages that are always there, as a window's settings are.
    pub fn fixed(mut self) -> Self {
        self.closable = false;
        self
    }
    /// Shows a new-tab button, described by `label` for tests and assistive technology.
    pub fn with_new_button(mut self, label: Msg) -> Self {
        self.new_label = Some(label);
        self
    }
    /// Adds a tab at the end. Call through `Ui::update`. Tab labels are content, such as a
    /// file or program name. Returns its position.
    pub fn push(&mut self, label: &str) -> usize {
        self.tabs.push(Tab {
            label: String::from(clean::display(label)),
            layout: None,
            width: 0,
        });
        self.tabs.len() - 1
    }
    pub fn remove(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.tabs.remove(index);
            if self.active >= self.tabs.len() {
                self.active = self.tabs.len().saturating_sub(1);
            } else if self.active > index {
                self.active -= 1;
            }
        }
    }
    pub fn set_label(&mut self, index: usize, label: &str) {
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.label = String::from(clean::display(label));
            tab.layout = None;
        }
    }
    pub fn label(&self, index: usize) -> Option<&str> {
        self.tabs.get(index).map(|tab| tab.label.as_str())
    }
    pub fn select(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = index;
        }
    }
    pub fn selected(&self) -> usize {
        self.active
    }
    pub fn len(&self) -> usize {
        self.tabs.len()
    }
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }
    fn close_box(&self, slot: Rect) -> Rect {
        let y = slot.y + (slot.h as i32 - CLOSE as i32) / 2;
        let x = if self.rtl {
            slot.x + 3
        } else {
            slot.x + slot.w as i32 - CLOSE as i32 - 3
        };
        Rect::new(x, y, CLOSE, CLOSE)
    }
    fn lay_out(&mut self, cx: &mut Cx, width: u32) {
        self.rtl = cx.direction() == Dir::Rtl;
        let size = cx.theme().text_size;
        let reserve = if self.new_label.is_some() { NEW + 2 } else { 0 };
        let count = self.tabs.len().max(1) as u32;
        let share = (width.saturating_sub(reserve) / count).clamp(MIN_TAB, MAX_TAB);
        let label_room = share.saturating_sub(PAD * 2 + if self.closable { CLOSE + 2 } else { 0 });
        let limit = cx.to_physical(label_room);
        let (text, style) = cx.content_text(size);
        for tab in &mut self.tabs {
            if tab.layout.is_none() || tab.width != share {
                let (layout, _) = text.layout_truncated(&tab.label, &style, limit, Truncate::End);
                tab.layout = Some(layout);
                tab.width = share;
            }
        }
        self.slots.clear();
        let mut x = 0i32;
        for _ in &self.tabs {
            let at = if self.rtl {
                width as i32 - x - share as i32
            } else {
                x
            };
            self.slots.push(Rect::new(at, 0, share, self.height));
            x += share as i32;
        }
        let new_x = if self.rtl {
            width as i32 - x - NEW as i32
        } else {
            x
        };
        self.new_slot = if self.new_label.is_some() {
            Rect::new(
                new_x + if self.rtl { -2 } else { 2 },
                2,
                NEW,
                self.height.saturating_sub(4),
            )
        } else {
            Rect::default()
        };
    }
}
impl Default for TabBar {
    fn default() -> Self {
        Self::new()
    }
}
impl Widget for TabBar {
    fn rescale(&mut self, _cx: &mut Cx) {
        for tab in &mut self.tabs {
            tab.layout = None;
        }
    }
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let line = cx.theme().text_size + 11;
        self.height = line;
        let width = proposal
            .width
            .unwrap_or(MAX_TAB * self.tabs.len().max(1) as u32);
        Size {
            width,
            height: line,
        }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        self.lay_out(cx, size.width);
    }
    fn paint(&self, cx: &mut PaintCx) {
        let (shadow, face, panel, ink) = (
            cx.theme().shadow,
            cx.theme().face,
            cx.theme().panel,
            cx.ink(),
        );
        let (w, h) = (cx.width(), cx.height());
        cx.fill(Rect::new(0, h as i32 - 1, w, 1), shadow);
        let scale = cx.scale();
        for (index, (tab, slot)) in self.tabs.iter().zip(&self.slots).enumerate() {
            let active = index == self.active;
            cx.bevel(*slot, if active { face } else { panel }, false);
            if active {
                // Joins the page below.
                cx.fill(
                    Rect::new(slot.x + 1, h as i32 - 1, slot.w.saturating_sub(2), 1),
                    face,
                );
            }
            if let Some(layout) = &tab.layout {
                let text_w = scale.logical_toward_zero(layout.width() as i32);
                let x = if self.rtl {
                    slot.x + slot.w as i32 - PAD as i32 - text_w
                } else {
                    slot.x + PAD as i32
                };
                let y = (h as i32 - scale.logical_toward_zero(layout.height() as i32)) / 2;
                cx.text(layout, x, y, ink);
            }
            if self.closable {
                let close = self.close_box(*slot);
                // A cross, drawn so it needs no font.
                let art = cx.art(close.x, close.y, close.w, close.h, close);
                for step in 3..close.w as i32 - 3 {
                    cx.fill_art(art, Rect::new(step, step, 1, 1), ink);
                    cx.fill_art(art, Rect::new(close.w as i32 - 1 - step, step, 1, 1), ink);
                }
            }
        }
        if self.new_slot.w != 0 {
            cx.bevel(self.new_slot, face, false);
            let (cx0, cy0) = (
                self.new_slot.x + self.new_slot.w as i32 / 2,
                self.new_slot.y + self.new_slot.h as i32 / 2,
            );
            let art = cx.art(cx0 - 4, cy0 - 4, 9, 9, self.new_slot);
            cx.fill_art(art, Rect::new(0, 4, 9, 1), ink);
            cx.fill_art(art, Rect::new(4, 0, 1, 9), ink);
        }
        if cx.focused()
            && let Some(slot) = self.slots.get(self.active)
        {
            cx.focus_ring(Rect::new(
                slot.x + 3,
                slot.y + 3,
                slot.w.saturating_sub(6),
                slot.h.saturating_sub(6),
            ));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        let id = cx.id();
        match *event {
            InputEvent::PointerDown { x, y, .. } => {
                if self.new_slot.contains(x, y) {
                    cx.emit(Event::TabAdded(id));
                    return Handled::Yes;
                }
                let found = self.slots.iter().position(|s| s.contains(x, y));
                if let Some(index) = found {
                    if self.closable && self.close_box(self.slots[index]).contains(x, y) {
                        cx.emit(Event::TabClosed(id, index));
                    } else if index != self.active {
                        self.active = index;
                        cx.emit(Event::TabSelected(id, index));
                        cx.repaint();
                    }
                }
                Handled::Yes
            }
            InputEvent::Key { key, .. } => {
                let count = self.tabs.len();
                if count == 0 {
                    return Handled::No;
                }
                // Left and right follow what's on screen, so they swap when mirrored.
                let forward = match (key, self.rtl) {
                    (Key::Right, false) | (Key::Left, true) => true,
                    (Key::Left, false) | (Key::Right, true) => false,
                    _ => return Handled::No,
                };
                self.active = if forward {
                    (self.active + 1) % count
                } else {
                    (self.active + count - 1) % count
                };
                cx.emit(Event::TabSelected(id, self.active));
                cx.repaint();
                Handled::Yes
            }
            InputEvent::FocusIn | InputEvent::FocusOut => {
                cx.repaint();
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn focusable(&self) -> bool {
        !self.tabs.is_empty()
    }
    fn semantics(&self) -> Semantics {
        let items = self.tabs.iter().zip(&self.slots).enumerate().map(|(index, (tab, slot))| Item {
            role: Role::Tab,
            name: tab.label.clone(),
            state: State { selected: index == self.active, ..State::default() },
            enabled: true,
            rect: *slot,
            ..Item::default()
        });
        Semantics {
            role: Role::Tab,
            name: self
                .tabs
                .get(self.active)
                .map(|t| t.label.clone())
                .unwrap_or_default(),
            value: alloc::format!("{}/{}", self.active + 1, self.tabs.len()),
            items: items.collect(),
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if let Action::Choose(index) = *action
            && index < self.tabs.len()
            && index != self.active
        {
            self.active = index;
            let id = cx.id();
            cx.emit(Event::TabSelected(id, index));
            cx.repaint();
        }
    }
}
