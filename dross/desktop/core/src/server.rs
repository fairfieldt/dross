//! Single-owner compositor and window manager. A connection ID is assigned by the
//! transport, never accepted from a client packet. Surfaces belong to that ID.
use crate::{
    canvas::{Canvas, Clipped, Painter, Rect},
    protocol::{Fault, Input, Key, MAX_DIMENSION, MAX_WINDOW_PIXELS, Message, Mods, Packet},
    ui::Theme,
};
use alloc::{string::String, vec::Vec};

pub type Client = u32;
pub const TITLE_H: u32 = 24;
pub const BORDER: u32 = 3;
pub const MAX_WINDOWS: usize = 16;
pub const TOTAL_PIXELS: usize = 512 * 1024;

pub struct Delivery {
    pub client: Client,
    pub packet: Packet,
}
struct Window {
    id: u32,
    owner: Client,
    title: String,
    x: i32,
    y: i32,
    front: Canvas,
    pending: Option<Canvas>,
}
impl Window {
    fn frame(&self) -> Rect {
        Rect::new(
            self.x,
            self.y,
            self.front.width() + BORDER * 2,
            self.front.height() + TITLE_H + BORDER,
        )
    }
    fn content(&self) -> Rect {
        Rect::new(
            self.x + BORDER as i32,
            self.y + TITLE_H as i32,
            self.front.width(),
            self.front.height(),
        )
    }
    fn close(&self) -> Rect {
        Rect::new(self.x + self.frame().w as i32 - 21, self.y + 4, 16, 16)
    }
    /// Everything the window touches on screen, its shadow included.
    fn area(&self) -> Rect {
        let frame = self.frame();
        Rect::new(frame.x, frame.y, frame.w + SHADOW, frame.h + SHADOW)
    }
}

const SHADOW: u32 = 5;
const MAX_DAMAGE: usize = 8;
const POINTER_W: u32 = 12;
const POINTER_H: u32 = 19;
// An arrow with its hot spot at the top-left corner: # outline, . fill.
const POINTER: [&str; POINTER_H as usize] = [
    "#           ",
    "##          ",
    "#.#         ",
    "#..#        ",
    "#...#       ",
    "#....#      ",
    "#.....#     ",
    "#......#    ",
    "#.......#   ",
    "#........#  ",
    "#.........# ",
    "#......#####",
    "#...#..#    ",
    "#..##..#    ",
    "#.#  #..#   ",
    "##   #..#   ",
    "#     #..#  ",
    "      #..#  ",
    "       ##   ",
];

fn pointer_area((x, y): (i32, i32)) -> Rect {
    Rect::new(x, y, POINTER_W, POINTER_H)
}
fn covers(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x as i64 + inner.w as i64 <= outer.x as i64 + outer.w as i64
        && inner.y as i64 + inner.h as i64 <= outer.y as i64 + outer.h as i64
}
fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let right = (a.x as i64 + a.w as i64).max(b.x as i64 + b.w as i64);
    let bottom = (a.y as i64 + a.h as i64).max(b.y as i64 + b.h as i64);
    Rect::new(x, y, (right - x as i64) as u32, (bottom - y as i64) as u32)
}

pub struct Server {
    screen: Canvas,
    windows: Vec<Window>,
    next_id: u32,
    focus: Option<u32>,
    pointer: (i32, i32),
    down: bool,
    drag: Option<(u32, i32, i32)>,
    capture: Option<u32>,
    /// A launcher listens for its hot key.
    launcher: bool,
    launcher_wanted: bool,
    /// Clients whose windows open in the middle of the screen.
    centered: Vec<Client>,
    total_pixels: usize,
    /// What changed since the last render. Painting and scanout touch only this.
    damage: Vec<Rect>,
    /// Nothing has been painted yet, so there's something to do even with no damage.
    first_frame: bool,
    /// Whether `screen` holds the scene as of the last render. A renderer's own frame doesn't update it.
    screen_valid: bool,
    keyboard: (u8, [u8; 6]),
}
impl Server {
    pub fn new(width: u32, height: u32) -> Result<Self, Fault> {
        if width < 320 || height < 240 {
            return Err(Fault::Geometry);
        }
        Ok(Self {
            screen: Canvas::new(width, height)?,
            windows: Vec::new(),
            next_id: 1,
            focus: None,
            pointer: (0, 0),
            down: false,
            drag: None,
            capture: None,
            launcher: false,
            launcher_wanted: false,
            centered: Vec::new(),
            total_pixels: TOTAL_PIXELS,
            damage: Vec::new(),
            first_frame: true,
            screen_valid: false,
            keyboard: (0, [0; 6]),
        })
    }
    /// Allows more window pixels in total, for a server whose memory isn't the runtime's fixed heap.
    pub fn set_total_pixels(&mut self, pixels: usize) {
        self.total_pixels = pixels;
    }
    /// Says a launcher is listening, so that its hot key is taken rather than passed to a window.
    pub fn set_launcher(&mut self) {
        self.launcher = true;
    }
    /// Whether the launcher's hot key was pressed since last asked.
    pub fn take_launcher_request(&mut self) -> bool {
        core::mem::take(&mut self.launcher_wanted)
    }
    /// This client's windows open centered, as a launcher's does.
    pub fn set_centered(&mut self, client: Client) {
        self.centered.push(client);
    }
    pub fn dimensions(&self) -> (u32, u32) {
        (self.screen.width(), self.screen.height())
    }
    pub fn is_dirty(&self) -> bool {
        self.first_frame || !self.damage.is_empty()
    }
    fn add_damage(&mut self, rect: Rect) {
        let rect = rect.intersect(self.screen.bounds());
        if rect.w == 0 || rect.h == 0 || self.damage.iter().any(|d| covers(*d, rect)) {
            return;
        }
        self.damage.retain(|d| !covers(rect, *d));
        self.damage.push(rect);
        // Beyond a handful, tracking costs more than the extra repaint.
        if self.damage.len() > MAX_DAMAGE {
            let all = self.damage.iter().copied().reduce(union).unwrap_or(rect);
            self.damage.clear();
            self.damage.push(all);
        }
    }
    fn damage_window(&mut self, id: Option<u32>) {
        if let Some(area) = self
            .windows
            .iter()
            .find(|w| Some(w.id) == id)
            .map(Window::area)
        {
            self.add_damage(area);
        }
    }
    pub fn window_count(&self) -> usize {
        self.windows.len()
    }
    pub fn focused(&self) -> Option<u32> {
        self.focus
    }
    fn delivery(w: &Window, serial: u32, message: Message) -> Delivery {
        Delivery {
            client: w.owner,
            packet: Packet::new(serial, w.id, message),
        }
    }
    fn set_focus(&mut self, id: Option<u32>, out: &mut Vec<Delivery>) {
        if self.focus == id {
            return;
        }
        if let Some(w) = self.windows.iter().find(|w| Some(w.id) == self.focus) {
            out.push(Self::delivery(w, 0, Message::Focus(false)));
        }
        self.damage_window(self.focus);
        self.damage_window(id);
        self.focus = id;
        if let Some(w) = self.windows.iter().find(|w| Some(w.id) == id) {
            out.push(Self::delivery(w, 0, Message::Focus(true)));
            if self.keyboard != (0, [0; 6]) {
                out.push(Self::delivery(
                    w,
                    0,
                    Message::Input(Input::KeyboardState {
                        modifiers: self.keyboard.0,
                        keys: self.keyboard.1,
                    }),
                ));
            }
        }
    }
    pub fn request(&mut self, client: Client, packet: Packet) -> Vec<Delivery> {
        let mut out = Vec::new();
        let serial = packet.serial;
        let id = packet.window;
        if let Err(error) = self.apply(client, packet, &mut out) {
            out.push(Delivery {
                client,
                packet: Packet::new(serial, id, Message::Error(error)),
            });
        }
        out
    }
    fn apply(&mut self, client: Client, p: Packet, out: &mut Vec<Delivery>) -> Result<(), Fault> {
        let shared = matches!(p.message, Message::CreateShared { .. });
        if let Message::Create {
            width,
            height,
            title,
        }
        | Message::CreateShared {
            width,
            height,
            title,
        } = p.message
        {
            if p.window != 0
                || title.len() > crate::protocol::MAX_TITLE
                || title.chars().any(char::is_control)
            {
                return Err(Fault::Malformed);
            }
            let n = width as u64 * height as u64;
            let allocated: usize = self.windows.iter().map(|w| w.front.pixels().len()).sum();
            if width < 120
                || height < 80
                || width > MAX_DIMENSION
                || height > MAX_DIMENSION
                || width + BORDER * 2 > self.screen.width()
                || height + TITLE_H + BORDER > self.screen.height()
            {
                return Err(Fault::Geometry);
            }
            if self.windows.len() == MAX_WINDOWS
                || n > MAX_WINDOW_PIXELS as u64
                || allocated as u64 + n > self.total_pixels as u64
                || self.next_id == u32::MAX
            {
                return Err(Fault::Limit);
            }
            let front = Canvas::new(width, height)?;
            let pending = if shared {
                None
            } else {
                Some(Canvas::new(width, height)?)
            };
            let id = self.next_id;
            self.next_id += 1;
            // Beside the open windows if it fits on the screen, else cascaded over them.
            let right = self
                .windows
                .iter()
                .map(|w| w.x + (w.front.width() + BORDER * 2) as i32)
                .max();
            let frame_w = width + BORDER * 2;
            let frame_h = height + TITLE_H + BORDER;
            let centered = self.centered.contains(&client).then(|| {
                (
                    (self.screen.width().saturating_sub(frame_w) / 2) as i32,
                    (self.screen.height().saturating_sub(frame_h) / 3) as i32,
                )
            });
            let (x, y) = centered.unwrap_or_else(|| match right {
                Some(r) if r as u32 + 16 + width + BORDER * 2 <= self.screen.width() => {
                    (r + 16, 42)
                }
                _ => {
                    let step = self.windows.len() as u32 * 26;
                    (
                        (78 + step).min(self.screen.width() - width - BORDER * 2) as i32,
                        (42 + step).min(self.screen.height() - height - TITLE_H - BORDER) as i32,
                    )
                }
            });
            self.windows.push(Window {
                id,
                owner: client,
                title,
                x,
                y,
                front,
                pending,
            });
            out.push(Self::delivery(
                self.windows.last().unwrap(),
                p.serial,
                if shared {
                    Message::CreatedShared { width, height }
                } else {
                    Message::Created { width, height }
                },
            ));
            self.damage_window(Some(id));
            self.set_focus(Some(id), out);
            return Ok(());
        }
        let index = self
            .windows
            .iter()
            .position(|w| w.id == p.window && w.owner == client)
            .ok_or(Fault::Ownership)?;
        let w = &mut self.windows[index];
        match p.message {
            Message::Upload { offset, pixels } => {
                let start = offset as usize;
                let end = start.checked_add(pixels.len()).ok_or(Fault::Geometry)?;
                let dest = w
                    .pending
                    .as_mut()
                    .ok_or(Fault::Unknown)?
                    .pixels_mut()
                    .get_mut(start..end)
                    .ok_or(Fault::Geometry)?;
                for (d, s) in dest.iter_mut().zip(pixels) {
                    *d = s & 0xffffff;
                }
            }
            Message::Present => {
                w.front
                    .pixels_mut()
                    .copy_from_slice(w.pending.as_ref().ok_or(Fault::Unknown)?.pixels());
                out.push(Self::delivery(w, p.serial, Message::FrameDone));
                let content = w.content();
                self.add_damage(content);
            }
            Message::SetTitle(title) => {
                w.title = title;
                let area = w.area();
                self.add_damage(area);
            }
            Message::Close => {
                out.push(Self::delivery(w, p.serial, Message::Closed));
                self.remove(index, out);
            }
            _ => return Err(Fault::Unknown),
        }
        Ok(())
    }
    /// Adapter-only shared-buffer snapshot. The transport owns and validates the
    /// fixed-size mapping; client writes cannot affect memory outside its window.
    pub fn present_shared(
        &mut self,
        client: Client,
        window: u32,
        serial: u32,
        pixels: &[u32],
    ) -> Result<Delivery, Fault> {
        let w = self
            .windows
            .iter_mut()
            .find(|w| w.id == window && w.owner == client)
            .ok_or(Fault::Ownership)?;
        if w.pending.is_some() || pixels.len() != w.front.pixels().len() {
            return Err(Fault::Geometry);
        }
        for (d, s) in w.front.pixels_mut().iter_mut().zip(pixels) {
            *d = *s & 0xffffff;
        }
        let delivery = Self::delivery(w, serial, Message::FrameDone);
        let content = w.content();
        self.add_damage(content);
        Ok(delivery)
    }
    fn remove(&mut self, index: usize, out: &mut Vec<Delivery>) {
        let w = self.windows.remove(index);
        self.add_damage(w.area());
        if self.capture == Some(w.id) {
            self.capture = None;
        }
        if self.drag.is_some_and(|d| d.0 == w.id) {
            self.drag = None;
        }
        if self.focus == Some(w.id) {
            self.set_focus(self.windows.last().map(|w| w.id), out);
        }
    }
    pub fn disconnect(&mut self, client: Client) -> Vec<Delivery> {
        let mut out = Vec::new();
        while let Some(i) = self.windows.iter().position(|w| w.owner == client) {
            self.remove(i, &mut out);
        }
        out
    }
    /// Only the trusted seat backend calls this, never an application connection.
    pub fn input(&mut self, input: Input) -> Vec<Delivery> {
        let mut out = Vec::new();
        if let Input::KeyboardState { modifiers, keys } = input {
            self.keyboard = (modifiers, keys);
        }
        match input {
            Input::Key {
                key: Key::Tab,
                mods,
            } if mods.has(Mods::ALT) => {
                if self.windows.len() > 1 {
                    let w = self.windows.remove(0);
                    let id = w.id;
                    self.windows.push(w);
                    self.damage_window(Some(id));
                    self.set_focus(Some(id), &mut out);
                }
            }
            // Super-Space opens the launcher, when a launcher is listening.
            Input::Key {
                key: Key::Character(' '),
                mods,
            } if mods.has(Mods::SUPER) && self.launcher => {
                self.launcher_wanted = true;
            }
            Input::Key { .. } | Input::KeyboardState { .. } => {
                if let Some(w) = self.windows.iter().find(|w| Some(w.id) == self.focus) {
                    out.push(Self::delivery(w, 0, Message::Input(input)));
                }
            }
            Input::Pointer { x, y, down } => {
                let x = x.clamp(0, self.screen.width() as i32 - 1);
                let y = y.clamp(0, self.screen.height() as i32 - 1);
                if self.pointer != (x, y) {
                    self.add_damage(pointer_area(self.pointer));
                    self.add_damage(pointer_area((x, y)));
                }
                self.pointer = (x, y);
                let pressed = down && !self.down;
                if pressed {
                    if let Some(i) = self.windows.iter().rposition(|w| w.frame().contains(x, y)) {
                        let w = self.windows.remove(i);
                        let id = w.id;
                        self.windows.push(w);
                        self.damage_window(Some(id));
                        self.set_focus(Some(id), &mut out);
                        let w = self.windows.last().unwrap();
                        if w.close().contains(x, y) {
                            out.push(Self::delivery(w, 0, Message::CloseRequested));
                        } else if y < w.content().y {
                            self.drag = Some((id, x - w.x, y - w.y));
                        } else {
                            self.capture = Some(id);
                        }
                    } else {
                        self.set_focus(None, &mut out);
                    }
                }
                if down
                    && let Some((id, dx, dy)) = self.drag
                    && let Some(w) = self.windows.iter_mut().find(|w| w.id == id)
                {
                    let before = w.area();
                    w.x = (x - dx).clamp(0, self.screen.width() as i32 - w.frame().w as i32);
                    w.y = (y - dy).clamp(0, self.screen.height() as i32 - w.frame().h as i32);
                    let after = w.area();
                    if before != after {
                        self.add_damage(before);
                        self.add_damage(after);
                    }
                }
                let target = self.capture.or_else(|| {
                    self.windows
                        .iter()
                        .rfind(|w| w.content().contains(x, y))
                        .map(|w| w.id)
                });
                if self.drag.is_none()
                    && let Some(w) = self.windows.iter().find(|w| Some(w.id) == target)
                {
                    out.push(Self::delivery(
                        w,
                        0,
                        Message::Input(Input::Pointer {
                            x: x - w.content().x,
                            y: y - w.content().y,
                            down,
                        }),
                    ));
                }
                if !down {
                    self.drag = None;
                    self.capture = None;
                }
                self.down = down;
            }
        }
        out
    }
    /// Paints the whole scene into `target` without disturbing this server's state.
    pub fn paint_reference(&self, target: &mut Canvas) {
        Self::paint_scene(&self.windows, self.focus, self.pointer, target);
    }
    pub fn render(&mut self) -> &Canvas {
        self.render_damage();
        &self.screen
    }
    /// Repaints what changed. Returns the screen and the rectangles that now differ.
    pub fn render_damage(&mut self) -> (&Canvas, Vec<Rect>) {
        if !self.screen_valid {
            self.damage.clear();
            self.damage.push(self.screen.bounds());
            self.screen_valid = true;
        }
        self.first_frame = false;
        let damage = core::mem::take(&mut self.damage);
        for rect in &damage {
            let mut clipped = Clipped {
                canvas: &mut self.screen,
                clip: *rect,
            };
            Self::paint_scene(&self.windows, self.focus, self.pointer, &mut clipped);
        }
        (&self.screen, damage)
    }

    /// Paints the same scene through a renderer without exposing window ownership.
    /// Completion here means commands were recorded, not that scanout has occurred.
    pub fn paint(&mut self, painter: &mut impl Painter) -> Result<(), Fault> {
        if painter.bounds() != self.screen.bounds() {
            return Err(Fault::Geometry);
        }
        Self::paint_scene(&self.windows, self.focus, self.pointer, painter);
        self.first_frame = false;
        self.screen_valid = false;
        self.damage.clear();
        Ok(())
    }

    fn paint_scene(
        windows: &[Window],
        focus: Option<u32>,
        pointer: (i32, i32),
        c: &mut impl Painter,
    ) {
        c.desktop(Theme::DESKTOP);
        for w in windows {
            c.fill(
                Rect::new(
                    w.x + SHADOW as i32,
                    w.y + SHADOW as i32,
                    w.frame().w,
                    w.frame().h,
                ),
                0x24282a,
            );
            crate::ui::bevel(c, w.frame(), Theme::FACE, false);
            let active = Some(w.id) == focus;
            let title = Rect::new(w.x + 3, w.y + 3, w.frame().w - 6, TITLE_H - 5);
            c.fill(title, if active { Theme::TITLE } else { 0x686a6b });
            // A compact BeOS tab sits within the dominant NeXT charcoal title bar.
            let tab = Rect::new(
                title.x,
                title.y,
                (w.title.chars().count() as u32 * crate::canvas::char_w() as u32 + 24)
                    .min(title.w / 2),
                title.h,
            );
            crate::ui::bevel(
                c,
                tab,
                if active { Theme::TAB } else { Theme::SHADOW },
                false,
            );
            c.text(
                tab.x + 10,
                tab.y + 1,
                &w.title,
                if active { Theme::INK } else { Theme::PAPER },
                tab,
            );
            crate::ui::bevel(c, w.close(), Theme::FACE, false);
            c.text(w.close().x + 4, w.close().y - 1, "x", Theme::INK, w.close());
            c.blit(&w.front, w.content().x, w.content().y);
        }
        // The pointer is drawn by the compositor, never by clients. Runs keep a renderer's draws few.
        let (x, y) = pointer;
        for (dy, row) in POINTER.iter().enumerate() {
            let row = row.as_bytes();
            let mut dx = 0;
            while dx < row.len() {
                let start = dx;
                while dx < row.len() && row[dx] == row[start] {
                    dx += 1;
                }
                let color = match row[start] {
                    b'#' => 0x101010,
                    b'.' => 0xffffff,
                    _ => continue,
                };
                c.fill(
                    Rect::new(x + start as i32, y + dy as i32, (dx - start) as u32, 1),
                    color,
                );
            }
        }
    }
}
