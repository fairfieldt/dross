use crate::{
    Action, Cx, Event, Handled, InputEvent, Key, PaintCx, Proposal, Rect, Role, Semantics, Size, Widget,
};
use alloc::{string::String, vec::Vec};
use oscar_text::{TextLayout, Truncate, clean};

const PAD_X: u32 = 8;
const PAD_Y: u32 = 3;

/// One row of a list. Its text is content, not the program's words.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListRow {
    pub title: String,
    /// A second, quieter line.
    pub detail: String,
    /// A heading between groups of rows: not selectable.
    pub heading: bool,
}
impl ListRow {
    pub fn new(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self { title: title.into(), detail: detail.into(), heading: false }
    }
    pub fn heading(title: impl Into<String>) -> Self {
        Self { title: title.into(), detail: String::new(), heading: true }
    }
}

struct Laid {
    row: ListRow,
    title: Option<TextLayout>,
    detail: Option<TextLayout>,
    y: u32,
    height: u32,
}

/// Rows that can be chosen, usually inside a `Scroll`. Only rows in view are drawn.
pub struct List {
    rows: Vec<Laid>,
    selected: Option<usize>,
    width: u32,
    height: u32,
    line: u32,
}
impl List {
    pub fn new() -> Self {
        Self { rows: Vec::new(), selected: None, width: 0, height: 0, line: 18 }
    }
    /// Replaces the rows, keeping what's already shaped for rows that didn't change. Call through
    /// `Ui::update`.
    pub fn set_rows(&mut self, rows: Vec<ListRow>) {
        let mut old = core::mem::take(&mut self.rows);
        self.rows = rows
            .into_iter()
            .map(|row| {
                let at = old.iter().position(|laid| laid.row == row);
                match at {
                    Some(at) => old.swap_remove(at),
                    None => Laid { row, title: None, detail: None, y: 0, height: 0 },
                }
            })
            .collect();
        if self.selected.is_some_and(|s| s >= self.rows.len()) {
            self.selected = None;
        }
    }
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }
    /// Highlights a row. Call through `Ui::update`.
    pub fn select(&mut self, row: Option<usize>) {
        self.selected = row.filter(|r| self.rows.get(*r).is_some_and(|l| !l.row.heading));
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    fn at(&self, y: i32) -> Option<usize> {
        let y = u32::try_from(y).ok()?;
        self.rows
            .iter()
            .position(|l| y >= l.y && y < l.y + l.height && !l.row.heading)
    }
    fn step(&mut self, forward: bool) -> Option<usize> {
        let count = self.rows.len();
        if count == 0 {
            return None;
        }
        let mut at = self.selected.unwrap_or(if forward { count - 1 } else { 0 });
        for _ in 0..count {
            at = if forward { (at + 1) % count } else { (at + count - 1) % count };
            if !self.rows[at].row.heading {
                self.selected = Some(at);
                return Some(at);
            }
        }
        None
    }
    fn lay_out(&mut self, cx: &mut Cx, width: u32) {
        let size = cx.theme().text_size;
        let language = String::from(cx.intl().language());
        let base = cx.content_style(size);
        let style = oscar_text::Style {
            size: base.size,
            family: base.family,
            direction: base.direction,
            align: base.align,
            locale: Some(&language),
        };
        let small = oscar_text::Style { size: base.size.saturating_sub(cx.to_physical(2)).max(1), ..style };
        let room = cx.to_physical(width.saturating_sub(PAD_X * 2));
        let (mut y, rewrap) = (0, self.width != width);
        self.width = width;
        for laid in &mut self.rows {
            if laid.title.is_none() || rewrap {
                let title = clean::display(&laid.row.title);
                laid.title = Some(cx.shared.text.layout_truncated(&title, &style, room, Truncate::End).0);
                laid.detail = if laid.row.detail.is_empty() {
                    None
                } else {
                    let detail = clean::display(&laid.row.detail);
                    Some(cx.shared.text.layout_truncated(&detail, &small, room, Truncate::End).0)
                };
            }
            let title = laid.title.as_ref().map_or(0, |l| l.height());
            let detail = laid.detail.as_ref().map_or(0, |l| l.height());
            laid.y = y;
            laid.height = cx.to_logical(title + detail) + PAD_Y * 2;
            y += laid.height;
        }
        self.height = y;
    }
}
impl Default for List {
    fn default() -> Self {
        Self::new()
    }
}
impl Widget for List {
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size {
        let width = proposal.width.unwrap_or(self.width.max(160));
        self.lay_out(cx, width);
        Size { width, height: self.height.max(self.line) }
    }
    fn arrange(&mut self, cx: &mut Cx, size: Size) {
        if size.width != self.width {
            self.lay_out(cx, size.width);
        }
    }
    fn paint(&self, cx: &mut PaintCx) {
        let width = cx.width();
        let (selection, selected_ink, ink, quiet, shadow) = (
            cx.theme().selection,
            cx.theme().selection_ink,
            cx.ink(),
            cx.theme().disabled_ink,
            cx.theme().shadow,
        );
        let scale = cx.scale();
        for (index, laid) in self.rows.iter().enumerate() {
            let y = laid.y as i32;
            if !cx.visible(Rect::new(0, y, width, laid.height)) {
                continue;
            }
            let lit = self.selected == Some(index);
            if lit {
                cx.fill(Rect::new(0, y, width, laid.height), selection);
            }
            let mut line = y + PAD_Y as i32;
            if let Some(title) = &laid.title {
                let color = match (lit, laid.row.heading) {
                    (true, _) => selected_ink,
                    (false, true) => shadow,
                    _ => ink,
                };
                cx.text(title, PAD_X as i32, line, color);
                line += title.height().div_ceil(scale) as i32;
            }
            if let Some(detail) = &laid.detail {
                cx.text(detail, PAD_X as i32, line, if lit { selected_ink } else { quiet });
            }
        }
        if cx.focused() {
            cx.focus_ring(Rect::new(1, 1, width.saturating_sub(2), cx.height().saturating_sub(2)));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        let id = cx.id();
        match *event {
            InputEvent::PointerDown { y, .. } => {
                if let Some(row) = self.at(y) {
                    self.selected = Some(row);
                    cx.emit(Event::RowChosen(id, row));
                    cx.repaint();
                }
                Handled::Yes
            }
            InputEvent::Key { key: key @ (Key::Up | Key::Down), .. } => {
                if let Some(row) = self.step(key == Key::Down) {
                    cx.emit(Event::RowChosen(id, row));
                    cx.repaint();
                }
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
        true
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if let Action::Choose(row) = *action
            && self.rows.get(row).is_some_and(|l| !l.row.heading)
        {
            self.selected = Some(row);
            let id = cx.id();
            cx.emit(Event::RowChosen(id, row));
            cx.repaint();
        }
    }
    fn semantics(&self) -> Semantics {
        let mut name = String::new();
        for laid in &self.rows {
            name.push_str(&laid.row.title);
            name.push('\n');
        }
        Semantics {
            role: Role::Menu,
            name: String::from(name.trim_end()),
            value: self.selected.map(|s| alloc::format!("{s}")).unwrap_or_default(),
        }
    }
}
