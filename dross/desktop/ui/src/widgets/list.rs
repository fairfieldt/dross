use crate::{
    Action, Cx, Event, Handled, InputEvent, Key, PaintCx, Proposal, Rect, Role, Semantics, Size, Widget,
};
use alloc::{string::String, vec::Vec};
use oscar_text::{TextLayout, clean};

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

/// Rows that can be chosen, usually inside a `Scroll`. Only rows in view are drawn. Each line is
/// shaped once and cut where it's drawn, so that a change of width costs no shaping.
pub struct List {
    rows: Vec<Laid>,
    ellipsis: Option<TextLayout>,
    small_ellipsis: Option<TextLayout>,
    selected: Option<usize>,
    width: u32,
    height: u32,
    line: u32,
    rtl: bool,
}
impl List {
    pub fn new() -> Self {
        Self {
            rows: Vec::new(),
            ellipsis: None,
            small_ellipsis: None,
            selected: None,
            width: 0,
            height: 0,
            line: 18,
            rtl: false,
        }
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
        let two = cx.to_physical(2);
        let scale = cx.scale();
        let (text, style) = cx.content_text(size);
        let small = oscar_text::Style { size: style.size.saturating_sub(two).max(1), ..style };
        self.ellipsis.get_or_insert_with(|| text.layout("…", &style, None));
        self.small_ellipsis.get_or_insert_with(|| text.layout("…", &small, None));
        self.width = width;
        let mut y = 0;
        for laid in &mut self.rows {
            if laid.title.is_none() {
                laid.title = Some(text.layout(&clean::display(&laid.row.title), &style, None));
                laid.detail = (!laid.row.detail.is_empty())
                    .then(|| text.layout(&clean::display(&laid.row.detail), &small, None));
            }
            let title = laid.title.as_ref().map_or(0, |l| l.height());
            let detail = laid.detail.as_ref().map_or(0, |l| l.height());
            laid.y = y;
            laid.height = (title + detail).div_ceil(scale) + PAD_Y * 2;
            y += laid.height;
        }
        self.height = y;
    }
}
/// Draws one line of a row: at the side the interface reads from, whichever way the line itself reads,
/// and cut with an ellipsis at the end its reading starts from if it's too long.
fn draw_line(cx: &mut PaintCx, line: &TextLayout, ellipsis: &TextLayout, y: i32, room: u32, color: u32, rtl: bool) {
    let scale = cx.scale();
    let left = PAD_X as i32;
    let width = line.width().div_ceil(scale);
    if width <= room {
        let x = if rtl { left + (room - width) as i32 } else { left };
        cx.text(line, x, y, color);
        return;
    }
    let cut = room.saturating_sub(ellipsis.width().div_ceil(scale));
    let height = line.height().div_ceil(scale);
    if line.is_rtl() {
        let shown = left + room as i32 - cut as i32;
        let x = left + room as i32 - width as i32;
        cx.text_clipped(line, x, y, color, Rect::new(shown, y, cut, height));
        cx.text(ellipsis, left, y, color);
    } else {
        cx.text_clipped(line, left, y, color, Rect::new(left, y, cut, height));
        cx.text(ellipsis, left + cut as i32, y, color);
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
        self.rtl = cx.direction() == crate::Dir::Rtl;
        self.lay_out(cx, width);
        Size { width, height: self.height.max(self.line) }
    }
    fn arrange(&mut self, _cx: &mut Cx, size: Size) {
        self.width = size.width;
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
        let room = width.saturating_sub(PAD_X * 2);
        let (Some(ellipsis), Some(small_ellipsis)) = (&self.ellipsis, &self.small_ellipsis) else {
            return;
        };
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
                draw_line(cx, title, ellipsis, line, room, color, self.rtl);
                line += title.height().div_ceil(scale) as i32;
            }
            if let Some(detail) = &laid.detail {
                let color = if lit { selected_ink } else { quiet };
                draw_line(cx, detail, small_ellipsis, line, room, color, self.rtl);
            }
        }
        if cx.focused() {
            cx.focus_ring(Rect::new(1, 1, width.saturating_sub(2), cx.height().saturating_sub(2)));
        }
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        let id = cx.id();
        match *event {
            InputEvent::PointerDown { y, clicks, .. } => {
                if let Some(row) = self.at(y) {
                    self.selected = Some(row);
                    cx.emit(Event::RowChosen(id, row));
                    if clicks == 2 {
                        cx.emit(Event::RowActivated(id, row));
                    }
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
            ..Semantics::default()
        }
    }
}
