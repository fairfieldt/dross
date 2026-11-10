//! A rectangular board with square tiles, mask icons, pointer capture and keyboard navigation.
//! Indices always refer to the model, including when the view is rotated.
use crate::{
    Action, Cx, Event, Handled, InputEvent, Item, Key, PaintCx, Proposal, Rect, Role, Semantics,
    Size, State, Widget,
};
use alloc::{string::String, vec::Vec};
use oscar_text::TextLayout;

/// A small monochrome silhouette, scaled with the tile. Bit zero is the leftmost pixel.
#[derive(Clone, Debug)]
pub struct TileMask {
    pub width: u8,
    pub rows: Vec<u16>,
    pub ink: u32,
    pub edge: u32,
}
#[derive(Clone, Debug, Default)]
pub struct Tile {
    pub name: String,
    pub icon: Option<TileMask>,
    /// A short coordinate or label, painted in the tile’s corner.
    pub caption: String,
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
    captions: Vec<TextLayout>,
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
            captions: Vec::new(),
        })
    }
    pub fn set_tiles(&mut self, tiles: Vec<Tile>) {
        if tiles.len() == self.tiles.len() {
            self.tiles = tiles;
            self.captions.clear();
        }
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
        (self.size.width / self.columns as u32).min(self.size.height / self.rows as u32)
    }
    fn rect(&self, index: usize) -> Rect {
        let shown = if self.rotated {
            self.tiles.len() - 1 - index
        } else {
            index
        };
        let side = self.cell_size();
        let left = (self.size.width - side * self.columns as u32) / 2;
        let top = (self.size.height - side * self.rows as u32) / 2;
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
    fn measure(&mut self, cx: &mut Cx, p: Proposal) -> Size {
        if self.captions.len() != self.tiles.len() {
            let (text, style) = cx.interface_text(10);
            self.captions = self
                .tiles
                .iter()
                .map(|t| text.layout(&t.caption, &style, None))
                .collect();
        }
        let side = (p.width.unwrap_or(480) / self.columns as u32)
            .min(p.height.unwrap_or(480) / self.rows as u32);
        Size {
            width: side * self.columns as u32,
            height: side * self.rows as u32,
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
            if let Some(icon) = &tile.icon {
                let width = u32::from(icon.width.min(16));
                let height = icon.rows.len().min(32) as u32;
                if width != 0 && height != 0 {
                    let unit =
                        (r.w.saturating_sub(14) / width).min(r.h.saturating_sub(22) / height);
                    let x = r.x + (r.w.saturating_sub(unit * width) / 2) as i32;
                    let y = r.y + ((r.h.saturating_sub(unit * height) + 10) / 2) as i32;
                    // Outline keeps either color distinct against every tile.
                    for (row, bits) in icon.rows.iter().take(height as usize).enumerate() {
                        for col in 0..width {
                            if bits & (1 << col) != 0 && unit > 0 {
                                cx.fill(
                                    Rect::new(
                                        x + (col * unit) as i32 - 1,
                                        y + row as i32 * unit as i32 - 1,
                                        unit + 2,
                                        unit + 2,
                                    ),
                                    icon.edge,
                                );
                            }
                        }
                    }
                    for (row, bits) in icon.rows.iter().take(height as usize).enumerate() {
                        for col in 0..width {
                            if bits & (1 << col) != 0 && unit > 0 {
                                cx.fill(
                                    Rect::new(
                                        x + (col * unit) as i32,
                                        y + row as i32 * unit as i32,
                                        unit,
                                        unit,
                                    ),
                                    icon.ink,
                                );
                            }
                        }
                    }
                }
            }
            if let Some(label) = self.captions.get(index) {
                if r.w >= 32 {
                    cx.text(label, r.x + 2, r.y + 1, 0x253025);
                }
            }
            if cx.focused() && self.cursor == index && r.w > 6 {
                cx.focus_ring(Rect::new(r.x + 3, r.y + 3, r.w - 6, r.h - 6));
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
