//! A rectangular board with square tiles, transparent images, pointer capture and keyboard navigation.
//! Indices always refer to the model, including when the view is rotated.
use crate::{
    Action, Cx, Event, Handled, InputEvent, Item, Key, PaintCx, Proposal, Rect, Role, Semantics,
    Size, State, Widget,
};
use alloc::{string::String, vec::Vec};
use oscar_text::{Family, Style, TextLayout};

const AXIS_GUTTER: u32 = 22;

#[derive(Clone, Debug, Default)]
pub struct Tile {
    pub name: String,
    pub icon: Option<super::RgbaPicture>,
    pub highlighted: bool,
}

pub struct TileBoard {
    columns: usize,
    rows: usize,
    tiles: Vec<Tile>,
    name: String,
    rotated: bool,
    selected: Option<usize>,
    cursor: usize,
    pressed: Option<usize>,
    size: Size,
    axes: Option<(Vec<String>, Vec<String>)>,
    axis_family: Family,
    column_labels: Vec<TextLayout>,
    row_labels: Vec<TextLayout>,
}
impl TileBoard {
    /// Invalid dimensions are rejected rather than allowing unbounded layout or allocation.
    pub fn new(columns: usize, rows: usize, name: impl Into<String>) -> Option<Self> {
        if columns == 0 || rows == 0 || columns > 32 || rows > 32 {
            return None;
        }
        Some(Self {
            columns,
            rows,
            tiles: alloc::vec![Tile::default(); columns * rows],
            name: name.into(),
            rotated: false,
            selected: None,
            cursor: 0,
            pressed: None,
            size: Size::default(),
            axes: None,
            axis_family: Family::Sans,
            column_labels: Vec::new(),
            row_labels: Vec::new(),
        })
    }
    pub fn set_tiles(&mut self, tiles: Vec<Tile>) {
        if tiles.len() == self.tiles.len() {
            self.tiles = tiles;
        }
    }
    /// Labels follow the model’s columns and rows when the view rotates.
    /// They are drawn once on the left and bottom edges, outside the tiles.
    pub fn set_axes(&mut self, columns: Vec<String>, rows: Vec<String>) {
        if columns.len() == self.columns && rows.len() == self.rows {
            self.axes = Some((columns, rows));
            self.column_labels.clear();
            self.row_labels.clear();
        }
    }
    pub fn axis_family(mut self, family: Family) -> Self {
        self.axis_family = family;
        self.column_labels.clear();
        self.row_labels.clear();
        self
    }
    fn gutter(&self) -> u32 {
        if self.axes.is_some() { AXIS_GUTTER } else { 0 }
    }
    pub fn set_selected(&mut self, selected: Option<usize>) {
        self.selected = selected.filter(|i| *i < self.tiles.len());
    }
    pub fn set_rotated(&mut self, rotated: bool) {
        self.rotated = rotated;
    }
    pub fn rotated(&self) -> bool {
        self.rotated
    }
    fn cell_size(&self) -> u32 {
        (self.size.width.saturating_sub(self.gutter()) / self.columns as u32)
            .min(self.size.height.saturating_sub(self.gutter()) / self.rows as u32)
    }
    fn rect(&self, index: usize) -> Rect {
        let shown = if self.rotated {
            self.tiles.len() - 1 - index
        } else {
            index
        };
        let side = self.cell_size();
        let left = (self
            .size
            .width
            .saturating_sub(side * self.columns as u32 + self.gutter()))
            / 2
            + self.gutter().min(self.size.width);
        let top = self
            .size
            .height
            .saturating_sub(side * self.rows as u32 + self.gutter())
            / 2;
        Rect::new(
            (left + shown as u32 % self.columns as u32 * side) as i32,
            (top + shown as u32 / self.columns as u32 * side) as i32,
            side,
            side,
        )
    }
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        (0..self.tiles.len()).find(|&i| {
            let r = self.rect(i);
            x >= r.x && y >= r.y && x < r.x + r.w as i32 && y < r.y + r.h as i32
        })
    }
    fn choose(&mut self, cx: &mut Cx, index: usize) {
        if index < self.tiles.len() {
            self.cursor = index;
            cx.emit(Event::RowChosen(cx.id(), index));
            cx.repaint();
        }
    }
}
impl Widget for TileBoard {
    fn rescale(&mut self, _cx: &mut Cx) {
        self.column_labels.clear();
        self.row_labels.clear();
    }
    fn measure(&mut self, cx: &mut Cx, p: Proposal) -> Size {
        if let Some((columns, rows)) = &self.axes {
            if self.column_labels.is_empty() {
                let (text, style) = cx.interface_text(14);
                let style = Style {
                    family: self.axis_family,
                    ..style
                };
                self.column_labels = columns
                    .iter()
                    .map(|s| text.layout(s, &style, None))
                    .collect();
                self.row_labels = rows.iter().map(|s| text.layout(s, &style, None)).collect();
            }
        }
        let side = (p.width.unwrap_or(480).saturating_sub(self.gutter()) / self.columns as u32)
            .min(p.height.unwrap_or(480).saturating_sub(self.gutter()) / self.rows as u32);
        Size {
            width: side * self.columns as u32 + self.gutter(),
            height: side * self.rows as u32 + self.gutter(),
        }
    }
    fn arrange(&mut self, _: &mut Cx, size: Size) {
        self.size = size;
    }
    fn paint(&self, cx: &mut PaintCx) {
        for (index, tile) in self.tiles.iter().enumerate() {
            let r = self.rect(index);
            let color = if self.selected == Some(index) {
                0xe7c354
            } else if tile.highlighted {
                0xa5bd73
            } else if (index / self.columns + index % self.columns) % 2 == 0 {
                0xe8ddc5
            } else {
                0x809477
            };
            cx.fill(r, color);
            if let Some(icon) = tile.icon.as_ref().filter(|_| r.w > 8 && r.h > 8) {
                let side = r.w.saturating_sub(8);
                let (width, height) = super::picture::fit(icon.width(), icon.height(), side, side);
                cx.rgba_image(
                    icon,
                    Rect::new(
                        r.x + (r.w - width) as i32 / 2,
                        r.y + (r.h - height) as i32 / 2,
                        width,
                        height,
                    ),
                );
            }
            if cx.focused() && self.cursor == index && r.w > 6 {
                cx.focus_ring(Rect::new(r.x + 3, r.y + 3, r.w - 6, r.h - 6));
            }
        }
        if self.cell_size() >= 16 && self.axes.is_some() {
            let top_left = self.rect(if self.rotated {
                self.tiles.len() - 1
            } else {
                0
            });
            let side = self.cell_size() as i32;
            let scale = cx.scale();
            let ink = cx.ink();
            for (index, label) in self.column_labels.iter().enumerate() {
                let shown = if self.rotated {
                    self.columns - 1 - index
                } else {
                    index
                };
                let width = scale.logical(label.width()) as i32;
                cx.text(
                    label,
                    top_left.x + shown as i32 * side + (side - width) / 2,
                    top_left.y + self.rows as i32 * side + 3,
                    ink,
                );
            }
            for (index, label) in self.row_labels.iter().enumerate() {
                let shown = if self.rotated {
                    self.rows - 1 - index
                } else {
                    index
                };
                let width = scale.logical(label.width()) as i32;
                let height = scale.logical(label.height()) as i32;
                cx.text(
                    label,
                    top_left.x - 7 - width,
                    top_left.y + shown as i32 * side + (side - height) / 2,
                    ink,
                );
            }
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
        match *event {
            InputEvent::PointerDown { x, y, .. } => {
                self.pressed = self.hit(x, y);
                cx.request_focus();
                cx.capture_pointer();
                Handled::Yes
            }
            InputEvent::PointerUp { x, y } => {
                let start = self.pressed.take();
                cx.release_pointer();
                if let Some(end) = self.hit(x, y) {
                    // A drag chooses its source then destination; a click chooses once.
                    if let Some(start) = start {
                        self.choose(cx, start);
                        if start != end {
                            self.choose(cx, end);
                        }
                    }
                }
                Handled::Yes
            }
            InputEvent::PointerCancel | InputEvent::FocusOut => {
                self.pressed = None;
                cx.release_pointer();
                cx.repaint();
                Handled::Yes
            }
            InputEvent::Key {
                key: Key::Enter, ..
            }
            | InputEvent::Text(" ") => {
                if !cx.key_repeat() {
                    self.choose(cx, self.cursor);
                }
                Handled::Yes
            }
            InputEvent::Key { key, .. } => {
                let shown = if self.rotated {
                    self.tiles.len() - 1 - self.cursor
                } else {
                    self.cursor
                };
                let (x, y) = (shown % self.columns, shown / self.columns);
                let next = match key {
                    Key::Left => y * self.columns + x.saturating_sub(1),
                    Key::Right => y * self.columns + (x + 1).min(self.columns - 1),
                    Key::Up => y.saturating_sub(1) * self.columns + x,
                    Key::Down => (y + 1).min(self.rows - 1) * self.columns + x,
                    _ => return Handled::No,
                };
                self.cursor = if self.rotated {
                    self.tiles.len() - 1 - next
                } else {
                    next
                };
                cx.repaint();
                Handled::Yes
            }
            _ => Handled::No,
        }
    }
    fn semantics(&self) -> Semantics {
        Semantics {
            role: Role::List,
            name: self.name.clone(),
            items: self
                .tiles
                .iter()
                .enumerate()
                .map(|(i, t)| Item {
                    role: Role::ListItem,
                    name: t.name.clone(),
                    state: State {
                        selected: self.selected == Some(i),
                        ..State::default()
                    },
                    enabled: true,
                    rect: self.rect(i),
                    ..Item::default()
                })
                .collect(),
            ..Semantics::default()
        }
    }
    fn action(&mut self, cx: &mut Cx, action: &Action) {
        if let Action::Choose(i) | Action::ActivateRow(i) = action {
            self.choose(cx, *i);
        }
    }
}
