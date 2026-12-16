//! Single-owner compositor and window manager. A connection ID is assigned by the
//! transport, never accepted from a client packet. Surfaces belong to that ID.
#[path = "server_input.rs"]
mod text_input;
#[path = "server_desktop.rs"]
mod desktop;
#[path = "server_home.rs"]
mod home;
#[path = "server_power.rs"]
mod power;
pub use power::{HOLD_NS, LOCK_FACE_NS, PowerKey};
pub use desktop::{AppIcon, CLOCK_PRESS};
pub use home::{HomeApp, HomeLayout, MAX_HOME_APPS, TOUCH, Target, home_apps, label_lines};
use crate::{
    canvas::{Canvas, Painter, Rect, Screen},
    composer::{Composed, TestComposer},
    pixels::{self, Engine, Format},
    keyboard::Keyboard,
    protocol::{
        self, Adjustment, ContentType, Fault, Input, Key, KeyState, MAX_DIMENSION, MAX_PRESENT_DAMAGE, Message, Mods, Packet,
        Preedit, TextState,
    },
    theme::{Theme, bevel},
};
use alloc::{string::String, vec, vec::Vec};

pub type Client = u32;
pub const TITLE_H: u32 = 24;
pub const BORDER: u32 = 3;
pub const MAX_WINDOWS: usize = 16;
/// The smallest window there can be.
pub const MIN_WIDTH: u32 = 120;
pub const MIN_HEIGHT: u32 = 80;
/// All windows' pixels together, the same for every renderer, so that a program runs the same on each.
pub const TOTAL_PIXELS: usize = 8 * 1024 * 1024;
/// The Steam button's bit in `Input::Gamepad`.
const GAMEPAD_STEAM: u32 = 1 << 8;
/// How far outside the frame a press still takes a window's edge.
const GRAB: i32 = 4;
/// How far along an edge from a corner a press takes the corner.
const CORNER: i32 = 16;
/// However big a popup asks to be, this much of the screen across and down stays clear, to press on to close it.
pub const POPUP_MARGIN: u32 = 16;

/// Which sides of a window a resize moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Edges {
    left: bool,
    right: bool,
    bottom: bool,
}
#[derive(Clone, Copy)]
struct Resize {
    id: u32,
    edges: Edges,
    pointer: (i32, i32),
    size: (u32, u32),
}

pub struct Delivery {
    pub client: Client,
    pub packet: Packet,
}
/// A title the client drew: `width * height` bytes of coverage.
struct TitleMask {
    width: u32,
    height: u32,
    coverage: Vec<u8>,
}
/// What a client's windows are to a window of the client that connected them.
#[derive(Clone, Copy)]
struct Children {
    client: Client,
    parent: u32,
    modal: bool,
    over: bool,
}
struct Window {
    id: u32,
    owner: Client,
    title: String,
    /// Blitted instead of drawing `title`, for a client that sends one.
    title_mask: Option<TitleMask>,
    /// The title tab and close box are mirrored.
    rtl: bool,
    /// What the pointer looks like over the content.
    cursor: protocol::Cursor,
    /// A popup on its parent, which has no decoration and never has focus.
    popup: bool,
    x: i32,
    y: i32,
    front: Canvas,
    /// Its client has given it a frame. Until then `front` isn't anything the client wrote, so the first is read whole.
    presented: bool,
    pending: Option<Canvas>,
    /// The smallest size the user may choose, for a window that can be resized.
    min_size: Option<(u32, u32)>,
    generation: u32,
    /// The size last offered and not yet presented: generation, width, height.
    offered: Option<(u32, u32, u32)>,
    /// The size to offer once the client has caught up.
    wanted: Option<(u32, u32)>,
    /// Where the frame's right edge stays while its left edge is dragged.
    right_edge: Option<i32>,
    /// What its focused control wants from the keyboard.
    text: TextState,
    /// The window this stays above and closes with. Set once, to an older window, so there can be no cycle.
    parent: Option<u32>,
    /// Its parent takes no input while this is open.
    modal: bool,
    /// A tray panel in the touch shell: shown over whatever is shown, Home included (`window_visible`).
    tray: bool,
    /// The system's (server_power): above everything, and everything else takes no input while it's open.
    system: bool,
}
/// A client's frame, as the window server reads it: a run of pixels at a time, numbered across its rows. Any
/// `FnMut(at, pixels)` that copies the run is one (`Reads`); a client's surface in memory the server maps can convert
/// where it lies for a 16-bit window (`read16`).
pub trait Frame {
    /// Copies into `pixels` what the client's surface holds from the pixel numbered `at`.
    fn read(&mut self, at: usize, pixels: &mut [u32]);
    /// The same run as RGB565, dithered from (x, y).
    fn read16(&mut self, at: usize, pixels: &mut [u16], x: usize, y: usize);
}
/// Callback-backed frames preserve the existing one-read-per-row contract. Reuse the
/// temporary row across all damage; a directly mapped surface needs no such row.
struct Reads<F>(F, Vec<u32>);
impl<F: FnMut(usize, &mut [u32])> Frame for Reads<F> {
    fn read(&mut self, at: usize, pixels: &mut [u32]) {
        (self.0)(at, pixels)
    }
    fn read16(&mut self, at: usize, pixels: &mut [u16], x: usize, y: usize) {
        self.1.resize(pixels.len(), 0);
        (self.0)(at, &mut self.1);
        // SAFETY: both rows hold exactly `pixels.len()` pixels.
        unsafe { pixels::convert::<pixels::Memory>(Engine::best(), self.1.as_ptr(), pixels.as_mut_ptr(), pixels.len(), x, y) };
    }
}

impl Window {
    /// Takes these rectangles of a client's frame into this window's pixels. They're inside the window, with something
    /// in each.
    fn read_frame(&mut self, rects: impl Iterator<Item = Rect>, frame: &mut impl Frame) {
        let width = self.front.width() as usize;
        let rects: Vec<Rect> = rects.collect();
        // A 16-bit window (`Server::set_format`) dithers each row as the window's own places say, so it moves with its
        // pattern.
        if let Some(front) = self.front.pixels16_mut_in(&rects) {
            for rect in rects {
                for y in rect.y as usize..rect.y as usize + rect.h as usize {
                    let at = y * width + rect.x as usize;
                    frame.read16(at, &mut front[at..at + rect.w as usize], rect.x as usize, y);
                }
            }
            return;
        }
        let front = self.front.pixels_mut_in(&rects);
        for rect in rects {
            // A rectangle as wide as the window is one run of pixels, so a whole frame is one read.
            let (runs, length) = if rect.w as usize == width {
                (1, width * rect.h as usize)
            } else {
                (rect.h as usize, rect.w as usize)
            };
            for run in 0..runs {
                let at = (rect.y as usize + run) * width + rect.x as usize;
                let pixels = &mut front[at..at + length];
                frame.read(at, pixels);
            }
        }
    }
    /// The pixels this window may hold, counting a surface it's been offered.
    fn charged(&self) -> u64 {
        let offered = self.offered.map_or(0, |(_, w, h)| w as u64 * h as u64);
        (self.front.width() as u64 * self.front.height() as u64).max(offered)
    }
    /// The edges a press here would resize.
    fn edges_at(&self, x: i32, y: i32) -> Option<Edges> {
        self.min_size?;
        let frame = self.frame();
        let (right, bottom) = (frame.x + frame.w as i32, frame.y + frame.h as i32);
        let border = BORDER as i32;
        if y < frame.y + TITLE_H as i32
            || y >= bottom + GRAB
            || x < frame.x - GRAB
            || x >= right + GRAB
        {
            return None;
        }
        let at_left = x < frame.x + border;
        let at_right = x >= right - border;
        let at_bottom = y >= bottom - border;
        (at_left || at_right || at_bottom).then_some(Edges {
            left: at_left || (at_bottom && x < frame.x + CORNER),
            right: at_right || (at_bottom && x >= right - CORNER),
            bottom: at_bottom || y >= bottom - CORNER,
        })
    }
    /// Offers this size, or remembers it if the client hasn't answered the last offer.
    fn request_size(&mut self, size: (u32, u32), out: &mut Vec<Delivery>) {
        if let Some((_, width, height)) = self.offered {
            self.wanted = (size != (width, height)).then_some(size);
            return;
        }
        self.wanted = None;
        if size != (self.front.width(), self.front.height()) {
            self.generation += 1;
            self.offered = Some((self.generation, size.0, size.1));
            out.push(Server::delivery(
                self,
                0,
                Message::Configure {
                    generation: self.generation,
                    width: size.0,
                    height: size.1,
                },
            ));
        }
    }
    fn frame(&self) -> Rect {
        if self.popup {
            return self.content();
        }
        Rect::new(
            self.x,
            self.y,
            self.front.width() + BORDER * 2,
            self.front.height() + TITLE_H + BORDER,
        )
    }
    fn content(&self) -> Rect {
        let (x, y) = if self.popup {
            (self.x, self.y)
        } else {
            (self.x + BORDER as i32, self.y + TITLE_H as i32)
        };
        Rect::new(x, y, self.front.width(), self.front.height())
    }
    /// What this window's own pixels fully cover.
    fn opaque(&self) -> Rect {
        if self.popup {
            Rect::new(self.x, self.y, self.front.width(), self.front.height())
        } else {
            self.content()
        }
    }
    fn close(&self) -> Rect {
        if self.popup {
            return Rect::new(self.x, self.y, 0, 0);
        }
        let inset = if self.rtl { 5 } else { self.frame().w as i32 - 21 };
        Rect::new(self.x + inset, self.y + 4, 16, 16)
    }
    /// Everything the window touches on screen, its shadow included.
    fn area(&self) -> Rect {
        let frame = self.frame();
        if self.popup {
            return frame;
        }
        Rect::new(frame.x, frame.y, frame.w + SHADOW, frame.h + SHADOW)
    }
}

const SHADOW: u32 = 5;
const MAX_DAMAGE: usize = 8;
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

// Resize arrows, with their hot spots in the middle.
const SIZE_EW: (i32, i32, &[&str]) = (
    7,
    3,
    &[
        "   #       #   ",
        "  ##       ##  ",
        " #.#########.# ",
        "#.............#",
        " #.#########.# ",
        "  ##       ##  ",
        "   #       #   ",
    ],
);
const SIZE_NS: (i32, i32, &[&str]) = (
    3,
    7,
    &[
        "   #   ",
        "  #.#  ",
        " #...# ",
        "##...##",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "##...##",
        " #...# ",
        "  #.#  ",
        "   #   ",
    ],
);
// Mirrored for the other diagonal.
const SIZE_DIAGONAL: (i32, i32, &[&str]) = (
    5,
    5,
    &[
        "######     ",
        "#...#      ",
        "#..#       ",
        "#.#.#      ",
        "## #.#     ",
        "    #.#    ",
        "     #.# ##",
        "      #.#.#",
        "       #..#",
        "      #...#",
        "     ######",
    ],
);
// With its hot spot in the middle.
const IBEAM: (i32, i32, &[&str]) = (
    3,
    8,
    &[
        "### ###",
        "#..#..#",
        "###.###",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "  #.#  ",
        "###.###",
        "#..#..#",
        "### ###",
    ],
);
// With its hot spot at the fingertip.
const HAND: (i32, i32, &[&str]) = (
    5,
    0,
    &[
        "     ##         ",
        "    #..#        ",
        "    #..#        ",
        "    #..#        ",
        "    #..###      ",
        "    #..#..###   ",
        "    #..#..#..## ",
        " ## #..#..#..#.#",
        "#..##..........#",
        "#...#..........#",
        " #..#..........#",
        "  #............#",
        "  #............#",
        "   #..........# ",
        "   #..........# ",
        "    #........#  ",
        "    #........#  ",
        "    ##########  ",
    ],
);

/// The pointer's shape, which only the compositor draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cursor {
    Arrow,
    EastWest,
    NorthSouth,
    /// Top-left to bottom-right.
    Falling,
    /// Bottom-left to top-right.
    Rising,
    IBeam,
    Hand,
    /// A clear image, for a hardware cursor that always shows one.
    Hidden,
}
impl Cursor {
    const ALL: [Self; 8] = [
        Self::Arrow, Self::EastWest, Self::NorthSouth, Self::Falling, Self::Rising, Self::IBeam, Self::Hand, Self::Hidden,
    ];
    /// The hot spot, the rows, and whether they're mirrored.
    fn shape(self) -> (i32, i32, &'static [&'static str], bool) {
        match self {
            Self::Arrow => (0, 0, &POINTER, false),
            Self::EastWest => (SIZE_EW.0, SIZE_EW.1, SIZE_EW.2, false),
            Self::NorthSouth => (SIZE_NS.0, SIZE_NS.1, SIZE_NS.2, false),
            Self::Falling => (SIZE_DIAGONAL.0, SIZE_DIAGONAL.1, SIZE_DIAGONAL.2, false),
            Self::Rising => (SIZE_DIAGONAL.0, SIZE_DIAGONAL.1, SIZE_DIAGONAL.2, true),
            Self::IBeam => (IBEAM.0, IBEAM.1, IBEAM.2, false),
            Self::Hand => (HAND.0, HAND.1, HAND.2, false),
            Self::Hidden => (0, 0, &[" "], false),
        }
    }
    fn named(cursor: protocol::Cursor) -> Self {
        match cursor {
            protocol::Cursor::Arrow => Self::Arrow,
            protocol::Cursor::IBeam => Self::IBeam,
            protocol::Cursor::Hand => Self::Hand,
            protocol::Cursor::ResizeHorizontal => Self::EastWest,
            protocol::Cursor::ResizeVertical => Self::NorthSouth,
            protocol::Cursor::Hidden => Self::Hidden,
        }
    }
    fn of(edges: Edges) -> Self {
        match (edges.left, edges.right, edges.bottom) {
            (true, _, true) => Self::Rising,
            (_, true, true) => Self::Falling,
            (_, _, true) => Self::NorthSouth,
            _ => Self::EastWest,
        }
    }
}

/// Whether a control with this state takes composition. A password or a number is typed as it is.
fn composes(state: TextState) -> bool {
    state.enabled && state.content_type == ContentType::Text
}

/// Hardware cursor shapes are numbered below this.
pub const CURSOR_SHAPES: u32 = Cursor::ALL.len() as u32;
/// Writes shape `index` as opaque-or-clear ARGB into a `side`-square image and
/// returns its hot spot. Pixels match what the compositor would have drawn.
pub fn cursor_image(index: u32, side: usize, image: &mut [u32]) -> (i32, i32) {
    let (hot_x, hot_y, rows, mirrored) = Cursor::ALL[index as usize].shape();
    image[..side * side].fill(0);
    for (dy, row) in rows.iter().enumerate() {
        let row = row.as_bytes();
        for at in 0..row.len() {
            let pixel = if mirrored { row[row.len() - 1 - at] } else { row[at] };
            image[dy * side + at] = match pixel {
                b'#' => 0xff10_1010,
                b'.' => 0xffff_ffff,
                _ => 0,
            };
        }
    }
    (hot_x, hot_y)
}

/// What this pointer shape touches at this position.
fn pointer_area((x, y): (i32, i32), cursor: Cursor) -> Rect {
    let (hot_x, hot_y, rows, _) = cursor.shape();
    Rect::new(
        x - hot_x,
        y - hot_y,
        rows[0].len() as u32,
        rows.len() as u32,
    )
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

/// Where a popup goes on the screen: against `anchor`, which is relative to `parent` and kept inside `within`, its window
/// and any popup this one replaces, so that a popup only appears beside what it's part of. Under the anchor if it fits, else above, else on the side with more room. It
/// starts at the anchor's start edge, or its end edge if that fits and the start doesn't, mirrored for right-to-left. It
/// never leaves the screen, and if it's too big it's cut down, leaving `POPUP_MARGIN` to press on. What's cut, it scrolls.
pub fn place_popup(
    parent: Rect,
    within: Rect,
    anchor: Rect,
    width: u32,
    height: u32,
    rtl: bool,
    screen: (u32, u32),
) -> Rect {
    let width = width.min(screen.0.saturating_sub(POPUP_MARGIN)).max(1) as i64;
    let height = height.min(screen.1.saturating_sub(POPUP_MARGIN)).max(1) as i64;
    let (screen_w, screen_h) = (screen.0 as i64, screen.1 as i64);
    let (x, y) = (parent.x as i64 + anchor.x as i64, parent.y as i64 + anchor.y as i64);
    let (left, top_limit) = (within.x as i64, within.y as i64);
    let (right, bottom) = (left + within.w as i64, top_limit + within.h as i64);
    let start = x.clamp(left, right);
    let end = (x + anchor.w as i64).clamp(left, right);
    let top = y.clamp(top_limit, bottom);
    let under = (y + anchor.h as i64).clamp(top_limit, bottom);
    let wanted_y = if under + height <= screen_h || (top - height < 0 && screen_h - under >= top) {
        under
    } else {
        top - height
    };
    let (first, second) = if rtl { (end - width, start) } else { (start, end - width) };
    let fits = |at: i64| at >= 0 && at + width <= screen_w;
    let wanted_x = if !fits(first) && fits(second) { second } else { first };
    Rect::new(
        wanted_x.clamp(0, (screen_w - width).max(0)) as i32,
        wanted_y.clamp(0, (screen_h - height).max(0)) as i32,
        width as u32,
        height as u32,
    )
}

pub struct Server {
    desktop: desktop::Desktop,
    text_seat: text_input::TextSeat,
    screen: Canvas,
    windows: Vec<Window>,
    next_id: u32,
    focus: Option<u32>,
    pointer: (i32, i32),
    down: bool,
    drag: Option<(u32, i32, i32)>,
    resize: Option<Resize>,
    cursor: Cursor,
    hardware_cursor: bool,
    capture: Option<u32>,
    /// The window that hears of the other button's release, while it's held.
    secondary: Option<u32>,
    /// A launcher listens for its hot key.
    launcher: bool,
    launcher_wanted: bool,
    /// The launcher is shutting down. New app windows must hear the close request too.
    closing_apps: bool,
    /// Clients whose windows open in the middle of the screen.
    centered: Vec<Client>,
    /// Clients whose windows are the system's (server_power).
    system: Vec<Client>,
    /// The power key and the lock screen (server_power).
    power: power::Power,
    /// Clients that read `Adjusted` (`Understands`).
    adjustable: Vec<Client>,
    /// Clients that read `SecondaryRelease` (`Understands`).
    secondary_readers: Vec<Client>,
    /// Clients whose windows open over this window of the client that connected them.
    over: Vec<(Client, u32)>,
    /// Clients whose windows are children of a window of the client that connected them.
    children: Vec<Children>,
    /// A press refused because of a modal child, or one that only closed a popup, which nothing hears the rest of.
    refused_press: bool,
    /// What the user last copied.
    clipboard: Vec<u8>,
    /// The focused window has had a key or a press since it last pasted.
    may_paste: bool,
    /// The focused window has had a key or a press since it last opened a popup.
    may_popup: bool,
    total_pixels: usize,
    /// How the screen and the windows' copies keep their pixels (`set_format`).
    format: Format,
    /// What changed since the last render. Painting and scanout touch only this.
    damage: Vec<Rect>,
    /// Nothing has been painted yet, so there's something to do even with no damage.
    first_frame: bool,
    /// Whether `screen` holds the scene as of the last render. A renderer's own frame doesn't update it.
    screen_valid: bool,
    keyboard: (u8, [u8; 6]),
    gamepad: Option<Input>,
    layout: Keyboard,
    composer: TestComposer,
    /// Keys held whose press this server took, so that their releases aren't heard either.
    taken: Vec<u8>,
}
impl Server {
    pub fn new(width: u32, height: u32) -> Result<Self, Fault> {
        if width < 320 || height < 240 {
            return Err(Fault::Geometry);
        }
        Ok(Self {
            desktop: desktop::Desktop::default(),
            text_seat: text_input::TextSeat::default(),
            screen: Canvas::new(width, height)?,
            windows: Vec::new(),
            next_id: 1,
            focus: None,
            pointer: (0, 0),
            down: false,
            drag: None,
            resize: None,
            cursor: Cursor::Arrow,
            hardware_cursor: false,
            capture: None,
            secondary: None,
            launcher: false,
            launcher_wanted: false,
            closing_apps: false,
            centered: Vec::new(),
            system: Vec::new(),
            power: power::Power::default(),
            adjustable: Vec::new(),
            secondary_readers: Vec::new(),
            over: Vec::new(),
            children: Vec::new(),
            refused_press: false,
            clipboard: Vec::new(),
            may_paste: false,
            may_popup: false,
            total_pixels: TOTAL_PIXELS,
            format: Format::Xrgb8888,
            damage: Vec::new(),
            first_frame: true,
            screen_valid: false,
            keyboard: (0, [0; 6]),
            gamepad: None,
            layout: Keyboard::default(),
            composer: TestComposer::default(),
            taken: Vec::new(),
        })
    }
    /// Keeps the screen and the windows' copies of their clients' frames in `format` from now on: RGB565 for a display
    /// that shows no more than 16 bits (crate::pixels), which halves this server's memory for them and what it copies.
    /// Clients' surfaces stay 32-bit; each frame is converted as it is read. The screen is painted again whole.
    pub fn set_format(&mut self, format: Format) -> Result<(), Fault> {
        let (width, height) = self.dimensions();
        self.screen = Canvas::new_in(format, width, height)?;
        self.screen_valid = false;
        for w in &mut self.windows {
            if w.front.format() != format {
                let mut front = Canvas::new_in(format, w.front.width(), w.front.height())?;
                front.set_from(&w.front)?;
                w.front = front;
            }
        }
        self.format = format;
        Ok(())
    }
    pub fn format(&self) -> Format {
        self.format
    }
    /// Uses these keyboard layouts, named and separated by commas. Super-Shift-Space goes from one to the next.
    pub fn set_layouts(&mut self, names: &str) {
        self.layout.set_layouts(names);
    }
    /// What a window's focused control last said it wants from the keyboard.
    pub fn text_state(&self, id: u32) -> Option<TextState> {
        self.windows.iter().find(|w| w.id == id).map(|w| w.text)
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
        // Not while the system asks something: the launcher is showing that.
        core::mem::take(&mut self.launcher_wanted) && self.system_window().is_none()
    }
    /// Asks launcher-owned applications to close normally, keeping their windows and presentation alive.
    pub fn request_close_apps(&mut self) -> Vec<Delivery> {
        self.closing_apps = true;
        self.windows.iter().filter(|w| self.launcher_owns(w.owner) && !w.popup)
            .map(|w| Self::delivery(w, 0, Message::CloseRequested)).collect()
    }
    /// Asks one app's windows to close, as their close buttons do (a shell's `close NAME`). None if it has no window.
    pub fn close_app(&mut self, name: &str) -> Option<Vec<Delivery>> {
        let clients: Vec<Client> = self.text_seat.apps.iter().filter(|(_, n)| n == name).map(|(client, _)| *client).collect();
        let out: Vec<Delivery> = self.windows.iter().filter(|w| clients.contains(&w.owner) && !w.popup)
            .map(|w| Self::delivery(w, 0, Message::CloseRequested)).collect();
        (!out.is_empty()).then_some(out)
    }
    /// The launcher is starting apps again (a new run, after a stop closed its apps): their windows stay open.
    pub fn resume_apps(&mut self) {
        self.closing_apps = false;
    }
    fn launcher_owns(&self, client: Client) -> bool {
        self.text_seat.apps.iter().any(|(owner, _)| *owner == client)
    }
    /// `client`'s windows open over this window, if it's `owner`'s.
    pub fn open_over(&mut self, owner: Client, window: u32, client: Client) {
        if self.windows.iter().any(|w| w.id == window && w.owner == owner) {
            self.over.push((client, window));
        }
    }
    /// Whether this window is `owner`'s.
    pub fn owns(&self, owner: Client, window: u32) -> bool {
        self.windows.iter().any(|w| w.id == window && w.owner == owner)
    }
    /// `client`'s windows are children of this window, if it's `owner`'s. Having asked this is what lets a window be
    /// related to another: no message names a window to be related to. Says whether it's so.
    pub fn open_child(&mut self, owner: Client, window: u32, client: Client, modal: bool, over: bool) -> bool {
        let owned = self.owns(owner, window);
        if owned {
            self.children.push(Children { client, parent: window, modal, over });
        }
        owned
    }
    /// The windows from bottom to top.
    pub fn stacking(&self) -> Vec<u32> {
        self.windows.iter().map(|w| w.id).collect()
    }
    /// Where a window's frame is, and how big.
    pub fn window_rect(&self, id: u32) -> Option<(i32, i32, u32, u32)> {
        let frame = self.windows.iter().find(|w| w.id == id)?.frame();
        Some((frame.x, frame.y, frame.w, frame.h))
    }
    /// What a window says it's called, for window lists and tests.
    pub fn window_title(&self, id: u32) -> Option<&str> {
        Some(self.windows.iter().find(|w| w.id == id)?.title.as_str())
    }
    /// The popup open now. There's at most one: only a focused window can open one, and it closes when focus moves.
    pub fn popup(&self) -> Option<u32> {
        self.popup_index().map(|index| self.windows[index].id)
    }
    /// This client's windows open centered, as a launcher's does.
    pub fn set_centered(&mut self, client: Client) {
        self.centered.push(client);
    }
    pub fn dimensions(&self) -> (u32, u32) {
        (self.screen.width(), self.screen.height())
    }
    /// Everything is drawn again in the next frame: for a compositor that lost what it had drawn.
    pub fn damage_everything(&mut self) {
        self.add_damage(self.screen.bounds());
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
    /// A window that moved a little is one nearly identical rectangle twice: paint their union once.
    fn add_moved_damage(&mut self, before: Rect, after: Rect) {
        let joined = union(before, after);
        let area = |r: Rect| r.w as u64 * r.h as u64;
        if area(joined) <= area(before) + area(after) {
            self.add_damage(joined);
        } else {
            self.add_damage(before);
            self.add_damage(after);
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
    fn parent_of(&self, id: u32) -> Option<u32> {
        self.windows.iter().find(|w| w.id == id).and_then(|w| w.parent)
    }
    /// The window at the bottom of this one's family. A parent is always older, so this ends.
    fn root_of(&self, mut id: u32) -> u32 {
        while let Some(parent) = self.parent_of(id) {
            id = parent;
        }
        id
    }
    /// Whether this is `above`, or a child of it, or of one of its children, and so on.
    fn descends_from(&self, mut id: u32, above: u32) -> bool {
        loop {
            if id == above {
                return true;
            }
            match self.parent_of(id) {
                Some(parent) => id = parent,
                None => return false,
            }
        }
    }
    /// Where input for this window goes: to it, or if a modal child is in the way, the one on top.
    fn input_window(&self, mut id: u32) -> u32 {
        while let Some(child) = self.windows.iter().rfind(|w| w.parent == Some(id) && w.modal) {
            id = child.id;
        }
        id
    }
    /// Puts a window's family on top, then in the family this window and what's above it, keeping the
    /// order they were in. So a child stays above its parent, and a family stays together.
    fn raise(&mut self, id: u32) {
        let root = self.root_of(id);
        let ranks: Vec<(u32, u8)> = self
            .windows
            .iter()
            .map(|w| {
                let rank = match (self.descends_from(w.id, id), self.root_of(w.id) == root) {
                    (true, _) => 2,
                    (_, true) => 1,
                    _ => 0,
                };
                (w.id, rank)
            })
            .collect();
        let rank_of = |id: u32| {
            ranks
                .iter()
                .find(|(w, _)| *w == id)
                .map_or(0, |(_, rank)| *rank)
        };
        self.windows.sort_by_key(|w| rank_of(w.id));
        // The system's windows stay above everything.
        self.windows.sort_by_key(|w| w.system);
        for (window, rank) in &ranks {
            if *rank != 0 {
                self.damage_window(Some(*window));
            }
        }
        // What's under the pointer may have changed, as when a window opens there.
        self.update_cursor();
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
    fn popup_index(&self) -> Option<usize> {
        self.windows.iter().position(|w| w.popup)
    }
    /// Closes the popup, if any, and tells its owner. What closed it allows no new one, so that a program can't hold one
    /// up against the user.
    fn dismiss_popup(&mut self, out: &mut Vec<Delivery>) {
        if let Some(index) = self.popup_index() {
            out.push(Self::delivery(&self.windows[index], 0, Message::Closed));
            self.remove(index, out);
            self.may_popup = false;
        }
    }
    /// Opens a popup on `parent`. A program can't put one up by itself, or from the background: the window must have
    /// focus and have heard from the user since it last opened one, though it may replace the one it has. A popup takes
    /// no focus, so it can't take the keyboard from anything, and it lasts only while its parent keeps focus.
    fn open_popup(
        &mut self,
        client: Client,
        parent: u32,
        serial: u32,
        anchor: Rect,
        size: (u32, u32),
        out: &mut Vec<Delivery>,
    ) -> Result<(), Fault> {
        let owner = self
            .windows
            .iter()
            .find(|w| w.id == parent && w.owner == client && !w.popup)
            .ok_or(Fault::Ownership)?;
        let (content, rtl) = (owner.content(), owner.rtl);
        if self.focus != Some(parent) || !(self.may_popup || self.popup_index().is_some()) {
            return Err(Fault::Ownership);
        }
        if size.0 == 0 || size.1 == 0 || size.0 > MAX_DIMENSION || size.1 > MAX_DIMENSION {
            return Err(Fault::Geometry);
        }
        // Above the taskbar, as windows are: a press there is the taskbar's, so a menu line under it couldn't be used.
        let screen = (self.dimensions().0, self.desktop_bottom());
        let old = self.popup_index().map(|index| &self.windows[index]);
        let within = old.map_or(content, |old| union(content, old.frame()));
        let placed = place_popup(content, within, anchor, size.0, size.1, rtl, screen);
        let others = self.windows.iter().filter(|w| !w.popup);
        let allocated: u64 = others.clone().map(Window::charged).sum();
        let front = if others.count() == MAX_WINDOWS
            || allocated + placed.w as u64 * placed.h as u64 > self.total_pixels as u64
            || self.next_id == u32::MAX
        {
            Err(Fault::Limit)
        } else {
            // Until its first frame it shows what it replaces, where that overlaps, so that a menu opening another
            // doesn't blink.
            Canvas::new_in(self.format, placed.w, placed.h).map(|mut front| {
                front.fill(front.bounds(), Theme::FACE);
                if let Some(old) = old {
                    front.blit(&old.front, old.x - placed.x, old.y - placed.y);
                }
                front
            })
        };
        // There's one at most, so the old one goes whatever the answer.
        self.dismiss_popup(out);
        let front = front?;
        self.may_popup = false;
        let id = self.next_id;
        self.next_id += 1;
        self.windows.push(Window {
            id,
            owner: client,
            title: String::new(),
            title_mask: None,
            rtl,
            cursor: protocol::Cursor::Arrow,
            popup: true,
            parent: Some(parent),
            modal: false,
            tray: false,
            system: false,
            text: TextState::default(),
            x: placed.x,
            y: placed.y,
            front,
            presented: false,
            pending: None,
            min_size: None,
            generation: 0,
            offered: None,
            wanted: None,
            right_edge: None,
        });
        out.push(Delivery {
            client,
            packet: Packet::new(
                serial,
                id,
                Message::PopupPlaced {
                    x: placed.x - content.x,
                    y: placed.y - content.y,
                    width: placed.w,
                    height: placed.h,
                    room_x: -content.x,
                    room_y: -content.y,
                    room_width: screen.0.saturating_sub(POPUP_MARGIN),
                    room_height: screen.1.saturating_sub(POPUP_MARGIN),
                },
            ),
        });
        self.add_damage(placed);
        self.update_cursor();
        Ok(())
    }
    fn set_focus(&mut self, id: Option<u32>, out: &mut Vec<Delivery>) {
        let id = self.focus_allowed(id);
        if self.focus == id {
            return;
        }
        self.dismiss_popup(out);
        self.may_paste = false;
        self.may_popup = false;
        self.layout.forget_dead();
        // What's being composed goes to the window it was for, if that's still there.
        let composed = self.composer.finish();
        if let Some(w) = self.windows.iter().find(|w| Some(w.id) == self.focus) {
            if let Some(text) = composed {
                out.push(Self::delivery(w, 0, Message::Text(text)));
            }
            out.push(Self::delivery(w, 0, Message::Focus(false)));
        }
        self.damage_window(self.focus);
        self.damage_window(id);
        self.focus = id;
        self.damage_desktop();
        // A tray panel opened on Home drops down over it: Home stays.
        let tray = self.windows.iter().any(|w| Some(w.id) == id && w.tray);
        if id.is_some() && !tray {
            self.text_seat.home = false;
        } else if id.is_none() && self.text_seat.mobile {
            // Nothing is open, so there is nowhere else to be.
            self.text_seat.home = true;
        }
        self.text_focus_changed(out);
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
            if let Some(state)=self.gamepad { out.push(Self::delivery(w,0,Message::Input(state))); }
        }
    }
    pub fn request(&mut self, client: Client, packet: Packet) -> Vec<Delivery> {
        let mut out = Vec::new();
        let chrome_change = matches!(packet.message, Message::SetTitle(_) | Message::SetTitleMask { .. });
        let serial = packet.serial;
        let id = packet.window;
        if let Err(error) = self.apply(client, packet, &mut out) {
            out.push(Delivery {
                client,
                packet: Packet::new(serial, id, Message::Error(error)),
            });
        }
        if chrome_change { self.damage_desktop(); }
        out
    }
    fn apply(&mut self, client: Client, p: Packet, out: &mut Vec<Delivery>) -> Result<(), Fault> {
        if self.text_seat.client == Some(client) {
            return self.panel_request(client, p, out);
        }
        if self.text_request(client, &p, out)? {
            return Ok(());
        }
        if let Message::Understands { features } = p.message {
            if p.window != 0 {
                return Err(Fault::Malformed);
            }
            if features & protocol::UNDERSTANDS_ADJUSTED != 0 && !self.adjustable.contains(&client) {
                self.adjustable.push(client);
            }
            if features & protocol::UNDERSTANDS_SECONDARY != 0 && !self.secondary_readers.contains(&client) {
                self.secondary_readers.push(client);
            }
            return Ok(());
        }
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
            let requested = (width, height);
            let child = self.children.iter().find(|c| c.client == client).copied();
            // In the touch shell a tray panel keeps its size and drops down from the status bar, over the app it was
            // opened on, in that app's family so that both are shown.
            let tray_panel = self.text_seat.mobile && child.is_none() && self.tray_client(client);
            // A system window keeps its size and opens in the middle, in the touch shell too.
            let system = child.is_none() && self.system.contains(&client);
            let (width, height) = if tray_panel || system {
                let size = self.work_size();
                (width.min(size.0), height.min(size.1))
            } else if self.text_seat.mobile && shared {
                let size = self.work_size();
                if child.is_none() {
                    size
                } else {
                    (width.min(size.0), height.min(size.1))
                }
            } else {
                (width, height)
            };
            // Its parent has gone, so it would go too.
            if child.is_some_and(|c| !self.windows.iter().any(|w| w.id == c.parent)) {
                return Err(Fault::Ownership);
            }
            // A child can't choose how large the screen is: it's made to fit, and scrolls if it has to.
            let (width, height) = match child {
                Some(_) => (
                    width.min(self.screen.width().saturating_sub(BORDER * 2)),
                    height.min(self.screen.height().saturating_sub(TITLE_H + BORDER)),
                ),
                None => (width, height),
            };
            let (width, height) = if shared && !self.text_seat.mobile {
                let size = self.work_size();
                (width.min(size.0), height.min(size.1))
            } else { (width, height) };
            // What doesn't fit is made to fit, and the client told (`Adjusted`): only a screen too small for any window
            // refuses one.
            let most = (
                self.screen.width().saturating_sub(BORDER * 2).min(MAX_DIMENSION),
                self.screen.height().saturating_sub(TITLE_H + BORDER).min(MAX_DIMENSION),
            );
            if most.0 < MIN_WIDTH || most.1 < MIN_HEIGHT {
                return Err(Fault::Geometry);
            }
            let (width, height) = (width.clamp(MIN_WIDTH, most.0), height.clamp(MIN_HEIGHT, most.1));
            let n = width as u64 * height as u64;
            // It'll take focus, and a popup doesn't hold up a window.
            self.dismiss_popup(out);
            let allocated: u64 = self.windows.iter().map(Window::charged).sum();
            if self.windows.len() == MAX_WINDOWS
                || allocated + n > self.total_pixels as u64
                || self.next_id == u32::MAX
            {
                return Err(Fault::Limit);
            }
            let mut front = Canvas::new_in(self.format, width, height)?;
            // A dialog opens over something the user is looking at: no black, before its first frame comes.
            if child.is_some() {
                front.fill(front.bounds(), Theme::FACE);
            }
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
            let (screen_w, screen_h) = (self.screen.width() as i32, self.desktop_bottom() as i32);
            // A tray panel opens just above the tray.
            let centered = if self.tray_client(client) {
                Some((self.tray_panel_x(frame_w), (screen_h - frame_h as i32 - 4).max(0)))
            } else {
                centered
            };
            let over = self.over.iter().find(|(c, _)| *c == client).and_then(|(_, parent)| self.window_rect(*parent));
            let over = over.map(|(x, y, w, h)| {
                (
                    (x + (w as i32 - frame_w as i32) / 2).clamp(0, (screen_w - frame_w as i32).max(0)),
                    (y + (h as i32 - frame_h as i32) / 3).clamp(0, (screen_h - frame_h as i32).max(0)),
                )
            });
            let over_parent = child
                .filter(|c| c.over)
                .and_then(|c| self.window_rect(c.parent))
                .map(|(x, y, w, h)| {
                    (
                        (x + (w as i32 - frame_w as i32) / 2)
                            .clamp(0, (screen_w - frame_w as i32).max(0)),
                        (y + (h as i32 - frame_h as i32) / 2)
                            .clamp(0, (screen_h - frame_h as i32).max(0)),
                    )
                });
            let (x, y) = over_parent
                .or(over)
                .or(centered)
                .unwrap_or_else(|| match right {
                    Some(r) if r as u32 + 16 + width + BORDER * 2 <= self.screen.width() => {
                        (r + 16, 42)
                    }
                    _ => {
                        let step = self.windows.len() as u32 * 26;
                        (
                            (78 + step).min(self.screen.width() - width - BORDER * 2) as i32,
                            (42 + step).min(self.desktop_bottom().saturating_sub(height + TITLE_H + BORDER))
                                as i32,
                        )
                    }
                });
            // The app shown now, which the panel opens over; none over Home.
            let tray_parent = self.focus.filter(|_| tray_panel && !self.text_seat.home).map(|mut root| {
                while let Some(parent) = self.windows.iter().find(|w| w.id == root).and_then(|w| w.parent) {
                    root = parent;
                }
                root
            });
            self.damage_desktop();
            self.windows.push(Window {
                id,
                owner: client,
                title,
                title_mask: None,
                rtl: false,
                cursor: protocol::Cursor::Arrow,
                popup: false,
                x: if tray_panel {
                    self.tray_panel_x(width + BORDER * 2)
                } else if self.text_seat.mobile && child.is_none() && !system {
                    0
                } else {
                    x
                },
                y: if self.text_seat.mobile && child.is_none() && !system {
                    self.status_height() as i32
                } else {
                    y
                },
                front,
                presented: false,
                pending,
                min_size: None,
                generation: 0,
                offered: None,
                wanted: None,
                right_edge: None,
                text: TextState::default(),
                parent: child.map(|c| c.parent).or(tray_parent),
                modal: child.is_some_and(|c| c.modal),
                tray: tray_panel,
                system,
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
            if (width, height) != requested && self.adjustable.contains(&client) {
                out.push(Self::delivery(
                    self.windows.last().unwrap(),
                    p.serial,
                    Message::Adjusted { what: Adjustment::Size, width, height },
                ));
            }
            self.raise(id);
            self.set_focus(Some(id), out);
            if self.closing_apps && self.launcher_owns(client) {
                let window = self.windows.iter().find(|w| w.id == id).unwrap();
                out.push(Self::delivery(window, 0, Message::CloseRequested));
            }
            return Ok(());
        }
        if let Message::CreatePopup {
            anchor_x,
            anchor_y,
            anchor_width,
            anchor_height,
            width,
            height,
        } = p.message
        {
            let anchor = Rect::new(anchor_x, anchor_y, anchor_width, anchor_height);
            return self.open_popup(client, p.window, p.serial, anchor, (width, height), out);
        }
        let index = self
            .windows
            .iter()
            .position(|w| w.id == p.window && w.owner == client)
            .ok_or(Fault::Ownership)?;
        let mobile = self.text_seat.mobile;
        let w = &mut self.windows[index];
        // A popup has no title bar or edges.
        if w.popup
            && matches!(
                p.message,
                Message::SetTitle(_)
                    | Message::SetTitleMask { .. }
                    | Message::SetDirection { .. }
                    | Message::SetResizable { .. }
            )
        {
            return Err(Fault::Unknown);
        }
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
                dest.copy_from_slice(&pixels);
            }
            Message::Present => {
                w.front.set_from(w.pending.as_ref().ok_or(Fault::Unknown)?)?;
                out.push(Self::delivery(w, p.serial, Message::FrameDone));
                let content = w.content();
                self.add_damage(content);
            }
            Message::SetTitle(title) => {
                w.title = title;
                w.title_mask = None;
                let area = w.area();
                self.add_damage(area);
            }
            Message::SetTitleMask {
                title,
                width,
                height,
                mask,
            } => {
                if !protocol::title_mask_valid(width, height, mask.len()) {
                    return Err(Fault::Malformed);
                }
                w.title = title;
                w.title_mask = Some(TitleMask {
                    width,
                    height,
                    coverage: mask,
                });
                let area = w.area();
                self.add_damage(area);
            }
            Message::SetDirection { rtl } => {
                w.rtl = rtl;
                let area = w.area();
                self.add_damage(area);
            }
            Message::SetCursor(cursor) => {
                w.cursor = cursor;
                self.update_cursor();
            }
            Message::SetResizable {
                min_width,
                min_height,
            } => {
                if w.pending.is_some() {
                    return Err(Fault::Unknown);
                }
                // A minimum below a window's smallest is raised to it, and one larger than the window lowered to the
                // window's size, which the client is told.
                let (mut width, mut height) = (min_width.max(MIN_WIDTH), min_height.max(MIN_HEIGHT));
                if !mobile {
                    width = width.min(w.front.width().max(MIN_WIDTH));
                    height = height.min(w.front.height().max(MIN_HEIGHT));
                }
                if (width, height) != (min_width, min_height) && self.adjustable.contains(&client) {
                    out.push(Self::delivery(w, p.serial, Message::Adjusted { what: Adjustment::Minimum, width, height }));
                }
                w.min_size = Some((width, height));
                let area = w.area();
                self.add_damage(area);
            }
            Message::TextState(state) => {
                w.text = state;
                // Anything on its way when the control stopped wanting it is taken back.
                let composing = self.focus == Some(w.id) && self.composer.is_composing();
                if composing && !composes(state) {
                    self.composer.finish();
                    out.push(Self::delivery(w, 0, Message::Preedit(Preedit::default())));
                }
            }
            Message::Close => {
                out.push(Self::delivery(w, p.serial, Message::Closed));
                self.remove(index, out);
            }
            _ => return Err(Fault::Unknown),
        }
        Ok(())
    }
    fn owns_focus(&self, client: Client, window: u32) -> bool {
        self.focus == Some(window)
            && self.windows.iter().any(|w| w.id == window && w.owner == client)
    }
    /// Replaces what's copied, for the focused window's client only. Must be UTF-8.
    pub fn set_clipboard(&mut self, client: Client, window: u32, text: Vec<u8>) -> Result<(), Fault> {
        if !self.owns_focus(client, window) {
            return Err(Fault::Ownership);
        }
        if text.len() > crate::protocol::MAX_CLIPBOARD {
            return Err(Fault::Limit);
        }
        if core::str::from_utf8(&text).is_err() {
            return Err(Fault::Malformed);
        }
        self.clipboard = text;
        Ok(())
    }
    /// What's copied, for the focused window's client, once for each input from the user, so
    /// that a program can't watch the clipboard. Nothing otherwise.
    pub fn paste(&mut self, client: Client, window: u32) -> &[u8] {
        if self.owns_focus(client, window) && core::mem::take(&mut self.may_paste) {
            &self.clipboard
        } else {
            &[]
        }
    }
    /// Adapter-only shared-buffer snapshot of a whole frame: `read` copies the client's surface into the window.
    /// The transport owns and validates the fixed-size mapping; client writes cannot affect memory
    /// outside its window.
    pub fn present_shared(
        &mut self,
        client: Client,
        window: u32,
        serial: u32,
        mut read: impl FnMut(&mut [u32]),
    ) -> Result<Delivery, Fault> {
        let size = self
            .windows
            .iter()
            .find(|w| w.id == window && w.owner == client && w.front.format() == Format::Rgb565)
            .map_or(0, |w| w.front.width() as usize * w.front.height() as usize);
        if size == 0 {
            return self.present_damage(client, window, serial, &[], |_, pixels| read(pixels));
        }
        // A 16-bit window reads row by row: the frame goes through 32-bit memory of its size once.
        let mut frame = Vec::new();
        frame.try_reserve_exact(size).map_err(|_| Fault::Limit)?;
        frame.resize(size, 0);
        read(&mut frame);
        self.present_damage(client, window, serial, &[], |at, pixels| {
            pixels.copy_from_slice(&frame[at..at + pixels.len()])
        })
    }
    /// Like `present_shared` for a frame that differs from the last only in `damage`: `read(at, pixels)` copies into
    /// `pixels` what the client's surface holds from the pixel numbered `at`, counting across its rows, one row of a
    /// rectangle at a time. The rectangles are the client's, in its window's coordinates, so each is clipped to the
    /// window, and nothing past the window is read or drawn. A client that writes outside them only goes on showing
    /// what its window showed. Its first frame is read whole, as is a list that's empty, too long, or names as many
    /// pixels as the window has, however they overlap, so that a present never reads more than a whole frame.
    pub fn present_damage(
        &mut self,
        client: Client,
        window: u32,
        serial: u32,
        damage: &[Rect],
        read: impl FnMut(usize, &mut [u32]),
    ) -> Result<Delivery, Fault> {
        self.present_damage_from(client, window, serial, damage, Reads(read, Vec::new()))
    }
    /// `present_damage` from a `Frame`.
    pub fn present_damage_from(
        &mut self,
        client: Client,
        window: u32,
        serial: u32,
        damage: &[Rect],
        mut frame: impl Frame,
    ) -> Result<Delivery, Fault> {
        if self.text_seat.client == Some(client) {
            return self.panel_present(window, serial, |at, pixels| frame.read(at, pixels));
        }
        let w = self
            .windows
            .iter_mut()
            .find(|w| w.id == window && w.owner == client)
            .ok_or(Fault::Ownership)?;
        if w.pending.is_some() {
            return Err(Fault::Geometry);
        }
        let bounds = w.front.bounds();
        let named: u64 = damage
            .iter()
            .map(|rect| rect.intersect(bounds))
            .map(|rect| rect.w as u64 * rect.h as u64)
            .sum();
        let whole = !w.presented
            || damage.is_empty()
            || damage.len() > MAX_PRESENT_DAMAGE
            || named >= w.front.width() as u64 * w.front.height() as u64;
        w.presented = true;
        let everything = [bounds];
        let rects = if whole { &everything[..] } else { damage };
        // Clipped, a rectangle with nothing in it can still have any position, so it goes no further.
        let clipped = rects
            .iter()
            .map(|rect| rect.intersect(bounds))
            .filter(|rect| rect.w != 0 && rect.h != 0);
        w.read_frame(clipped.clone(), &mut frame);
        let delivery = Self::delivery(w, serial, Message::FrameDone);
        let content = w.content();
        for rect in clipped {
            self.add_damage(Rect::new(content.x + rect.x, content.y + rect.y, rect.w, rect.h));
        }
        Ok(delivery)
    }
    /// Like `present_shared` for a client's first frame of an offered size, which the window takes
    /// now. Also makes the next offer if the user has moved on.
    pub fn present_configured(
        &mut self,
        client: Client,
        window: u32,
        serial: u32,
        generation: u32,
        read: impl FnOnce(&mut [u32]),
    ) -> Result<Vec<Delivery>, Fault> {
        if self.format == Format::Xrgb8888 {
            let mut read = Some(read);
            return self.present_configured_at(client, window, serial, generation, |_, pixels| {
                if let Some(read) = read.take() {
                    read(pixels)
                }
            });
        }
        // A 16-bit server reads row by row: the frame goes through 32-bit memory of its size once.
        let size = self
            .windows
            .iter()
            .find(|w| w.id == window && w.owner == client)
            .and_then(|w| w.offered)
            .filter(|offer| offer.0 == generation)
            .map_or(0, |(_, width, height)| width as usize * height as usize);
        let mut frame = Vec::new();
        frame.try_reserve_exact(size).map_err(|_| Fault::Limit)?;
        frame.resize(size, 0);
        read(&mut frame);
        self.present_configured_at(client, window, serial, generation, |at, pixels| {
            pixels.copy_from_slice(&frame[at..at + pixels.len()])
        })
    }
    /// As `present_configured`, with `read(at, pixels)` as `present_damage`'s: what the client's surface holds from
    /// the pixel numbered `at`. A 32-bit window reads its frame in one run.
    pub fn present_configured_at(
        &mut self,
        client: Client,
        window: u32,
        serial: u32,
        generation: u32,
        read: impl FnMut(usize, &mut [u32]),
    ) -> Result<Vec<Delivery>, Fault> {
        self.present_configured_from(client, window, serial, generation, Reads(read, Vec::new()))
    }
    /// `present_configured_at` from a `Frame`.
    pub fn present_configured_from(
        &mut self,
        client: Client,
        window: u32,
        serial: u32,
        generation: u32,
        mut frame: impl Frame,
    ) -> Result<Vec<Delivery>, Fault> {
        let format = self.format;
        let w = self
            .windows
            .iter_mut()
            .find(|w| w.id == window && w.owner == client)
            .ok_or(Fault::Ownership)?;
        let (_, width, height) = w
            .offered
            .filter(|offer| offer.0 == generation)
            .ok_or(Fault::Unknown)?;
        let mut front = Canvas::new_in(format, width, height)?;
        if format == Format::Xrgb8888 {
            frame.read(0, front.pixels_mut());
        } else {
            let old = core::mem::replace(&mut w.front, front);
            w.read_frame([Rect::new(0, 0, width, height)].into_iter(), &mut frame);
            front = core::mem::replace(&mut w.front, old);
        }
        let before = w.area();
        w.front = front;
        w.presented = true;
        w.offered = None;
        if let Some(edge) = w.right_edge {
            w.x = edge - w.frame().w as i32;
        }
        let after = w.area();
        let mut out = vec![Self::delivery(w, serial, Message::FrameDone)];
        if let Some(size) = w.wanted.take() {
            w.request_size(size, &mut out);
        }
        self.add_moved_damage(before, after);
        Ok(out)
    }
    /// Follows the pointer during a resize. A size over the budget keeps the last one that fit.
    fn apply_resize(&mut self, resize: Resize, x: i32, y: i32, out: &mut Vec<Delivery>) {
        let Some(index) = self.windows.iter().position(|w| w.id == resize.id) else {
            return;
        };
        let others: u64 = self
            .windows
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != index)
            .map(|(_, w)| w.charged())
            .sum();
        let (screen_w, _) = self.dimensions();
        let screen_h = self.desktop_bottom();
        let w = &mut self.windows[index];
        let Some((min_w, min_h)) = w.min_size else {
            return;
        };
        let (dx, dy) = (x - resize.pointer.0, y - resize.pointer.1);
        let border = BORDER as i32;
        let (width, room_w) = match (resize.edges.left, resize.edges.right, w.right_edge) {
            (true, _, Some(edge)) => (resize.size.0 as i32 - dx, edge - border * 2),
            (_, true, _) => (
                resize.size.0 as i32 + dx,
                screen_w as i32 - w.x - border * 2,
            ),
            _ => (resize.size.0 as i32, resize.size.0 as i32),
        };
        let (height, room_h) = if resize.edges.bottom {
            (
                resize.size.1 as i32 + dy,
                screen_h as i32 - w.y - TITLE_H as i32 - border,
            )
        } else {
            (resize.size.1 as i32, resize.size.1 as i32)
        };
        let fit = |wanted: i32, room: i32, least: u32| {
            wanted.min(room).min(MAX_DIMENSION as i32).max(least as i32) as u32
        };
        let size = (fit(width, room_w, min_w), fit(height, room_h, min_h));
        if others + size.0 as u64 * size.1 as u64 <= self.total_pixels as u64 {
            w.request_size(size, out);
        }
    }
    fn remove(&mut self, index: usize, out: &mut Vec<Delivery>) {
        let w = self.windows.remove(index);
        let selected = self.desktop.switcher.get(self.desktop.selected).copied();
        if let Some(replacement) = self.windows.iter()
            .find(|other| other.owner == w.owner && other.parent.is_none() && !other.popup)
            .map(|other| other.id)
        {
            for id in &mut self.desktop.switcher { if *id == w.id { *id = replacement; } }
        } else {
            self.desktop.switcher.retain(|id| *id != w.id);
        }
        self.desktop.selected = selected.and_then(|id| self.desktop.switcher.iter().position(|w| *w == id))
            .unwrap_or(self.desktop.selected.min(self.desktop.switcher.len().saturating_sub(1)));
        self.add_damage(self.screen.bounds());
        self.text_seat.states.retain(|(id, _)| *id != w.id);
        self.text_seat.hidden.retain(|(id, _)| *id != w.id);
        self.add_damage(w.area());
        if self.capture == Some(w.id) {
            self.capture = None;
        }
        if self.secondary == Some(w.id) {
            self.secondary = None;
        }
        if self.drag.is_some_and(|d| d.0 == w.id) {
            self.drag = None;
        }
        if self.resize.is_some_and(|r| r.id == w.id) {
            self.resize = None;
        }
        // Its children go with it, each younger than it, so this ends.
        while let Some(i) = self.windows.iter().position(|c| c.parent == Some(w.id)) {
            out.push(Self::delivery(&self.windows[i], 0, Message::Closed));
            self.remove(i, out);
        }
        // The top window never has a modal child, which would be above it.
        if self.focus == Some(w.id) {
            self.set_focus(self.windows.last().map(|w| w.id), out);
        }
        self.update_cursor();
    }
    /// What the pointer should look like now: a window's edges and title bar are the server's, and its content its own.
    fn pointer_cursor(&self) -> Cursor {
        let (x, y) = self.pointer;
        if let Some(resize) = self.resize {
            return Cursor::of(resize.edges);
        }
        if self.drag.is_some() {
            return Cursor::Arrow;
        }
        if let Some(w) = self.windows.iter().find(|w| Some(w.id) == self.capture) {
            return match Cursor::named(w.cursor) {
                Cursor::Hidden if !w.content().contains(x, y) => Cursor::Arrow,
                cursor => cursor,
            };
        }
        if !self.text_seat.mobile && y >= self.desktop_bottom() as i32 {
            return Cursor::Arrow;
        }
        // A window under a modal child offers nothing.
        let Some(w) = self
            .windows
            .iter()
            .rfind(|w| w.frame().contains(x, y) || w.edges_at(x, y).is_some())
            .filter(|w| self.input_window(w.id) == w.id)
        else {
            return Cursor::Arrow;
        };
        if let Some(edges) = w.edges_at(x, y) {
            Cursor::of(edges)
        } else if w.content().contains(x, y) {
            Cursor::named(w.cursor)
        } else {
            Cursor::Arrow
        }
    }
    fn update_cursor(&mut self) {
        let cursor = self.pointer_cursor();
        if cursor != self.cursor {
            self.add_damage(pointer_area(self.pointer, self.cursor));
            self.add_damage(pointer_area(self.pointer, cursor));
            self.cursor = cursor;
        }
    }
    pub fn disconnect(&mut self, client: Client) -> Vec<Delivery> {
        let mut input_out = Vec::new();
        self.text_disconnect(client, &mut input_out);
        self.desktop.icons.retain(|(c, _)| *c != client);
        self.desktop.tray_clients.retain(|c| *c != client);
        self.over.retain(|(c, _)| *c != client);
        self.adjustable.retain(|c| *c != client);
        self.secondary_readers.retain(|c| *c != client);
        self.children.retain(|c| c.client != client);
        let mut out = input_out;
        while let Some(i) = self.windows.iter().position(|w| w.owner == client) {
            self.remove(i, &mut out);
        }
        out
    }
    /// Keys the window server keeps for itself: true if this was one.
    fn window_key(&mut self, key: Key, state: KeyState, mods: Mods, out: &mut Vec<Delivery>) -> bool {
        // While the system asks something, every key is for its window.
        if self.system_window().is_some() {
            return false;
        }
        match key {
            Key::Tab if mods.has(Mods::SUPER) => {
                self.cycle_apps(mods.has(Mods::SHIFT), Mods::SUPER, out);
            }
            Key::Tab if mods.has(Mods::ALT) => {
                self.dismiss_popup(out);
                let next = self.windows.iter()
                    .find(|w| Some(w.id) != self.focus && self.input_window(w.id) == w.id)
                    .map(|w| w.id);
                if let Some(id) = next {
                    self.raise(id);
                    self.set_focus(Some(id), out);
                }
            }
            Key::Escape if !self.desktop.switcher.is_empty() => {
                self.finish_switch(false, out);
            }
            // Super-Shift-Space goes on to the next keyboard layout.
            Key::Character(' ') if mods.has(Mods::SUPER) && mods.has(Mods::SHIFT) => {
                if state == KeyState::Press {
                    if let Some(text) = self.composer.finish()
                        && let Some(w) = self.windows.iter().find(|w| Some(w.id) == self.focus)
                    {
                        out.push(Self::delivery(w, 0, Message::Text(text)));
                    }
                    self.layout.next_layout();
                }
            }
            // Super-Space opens the launcher, when a launcher is listening.
            Key::Character(' ') if mods.has(Mods::SUPER) && self.launcher => {
                self.launcher_wanted |= state == KeyState::Press;
            }
            _ => return false,
        }
        true
    }
    /// Whether the test composer takes this key from the focused window's control.
    fn composing_key(&mut self, usage: u8, key: Key, state: KeyState, mods: Mods, out: &mut Vec<Delivery>) -> bool {
        let Some(w) = self.windows.iter().find(|w| Some(w.id) == self.focus) else {
            return false;
        };
        if !self.layout.layout().composes || !composes(w.text) {
            return false;
        }
        // A held key the composer took has nothing more to do once the composition is over.
        if state == KeyState::Repeat && self.taken.contains(&usage) && !self.composer.is_composing() {
            return true;
        }
        match self.composer.key(key, mods) {
            Composed::Pass => false,
            Composed::Update(preedit) => {
                out.push(Self::delivery(w, 0, Message::Preedit(preedit)));
                true
            }
            Composed::Commit(text) => {
                out.push(Self::delivery(w, 0, Message::Text(text)));
                true
            }
            Composed::CommitAndPass(text) => {
                out.push(Self::delivery(w, 0, Message::Text(text)));
                false
            }
        }
    }
    /// A key, as the layout makes it out: the window server's own, the composer's, or the focused window's.
    fn key(&mut self, usage: u8, key: Key, state: KeyState, mods: Mods, text: Option<String>, out: &mut Vec<Delivery>) {
        // The power key is the launcher's power dialog, or the lock screen (server_power). The focused window still
        // hears it, unless the screen is locked.
        if key == Key::Power && self.launcher {
            self.power_key(state);
            if self.desktop.lock.is_some() {
                return;
            }
        }
        if !self.desktop.switcher.is_empty() && !mods.has(self.desktop.modifier) {
            self.finish_switch(true, out);
        }
        if state == KeyState::Press {
            self.taken.retain(|held| *held != usage);
        }
        if state == KeyState::Release {
            if self.taken.contains(&usage) {
                self.taken.retain(|held| *held != usage);
                return;
            }
        } else if self.window_key(key, state, mods, out)
            || self.composing_key(usage, key, state, mods, out)
            || (state == KeyState::Repeat && key == Key::Tab && self.taken.contains(&usage))
        {
            if state == KeyState::Press {
                self.taken.push(usage);
            }
            return;
        }
        if let Some(w) = self.windows.iter().find(|w| Some(w.id) == self.focus) {
            out.push(Self::delivery(
                w,
                0,
                Message::Input(Input::Key {
                    usage,
                    logical: key,
                    state,
                    mods,
                }),
            ));
            if let Some(text) = text {
                out.push(Self::delivery(w, 0, Message::Text(text)));
            }
            // A release is the same user action as its press.
            self.may_paste |= state != KeyState::Release;
            self.may_popup |= state != KeyState::Release;
        }
    }
    /// Tells the window the other button was pressed on, if it's still held there.
    fn release_secondary(&mut self, out: &mut Vec<Delivery>) {
        let held = self.secondary.take();
        if let Some(w) = self.windows.iter().find(|w| Some(w.id) == held) {
            let content = w.content();
            let (x, y) = (self.pointer.0 - content.x, self.pointer.1 - content.y);
            out.push(Self::delivery(w, 0, Message::Input(Input::SecondaryRelease { x, y })));
        }
    }
    /// Only the trusted seat backend calls this, never an application connection.
    pub fn input(&mut self, input: Input) -> Vec<Delivery> {
        let mut out = Vec::new();
        if self.power_guard(&input, &mut out) {
            return out;
        }
        if self.touch_frame(input, &mut out) {
            return out;
        }
        if matches!(input, Input::Pointer { .. }) && self.text_seat.pointer_hidden != self.text_seat.in_touch {
            self.text_seat.pointer_hidden = self.text_seat.in_touch;
            self.add_damage(self.screen.bounds());
        }
        if self.panel_input(input, &mut out) {
            return out;
        }
        if let Some(events) = self.touch_pointer(input) {
            return events;
        }
        if let Input::KeyboardState { modifiers, keys } = input {
            self.keyboard = (modifiers, keys);
            let held = if self.desktop.modifier == Mods::SUPER { modifiers & 0x88 != 0 } else { modifiers & 0x44 != 0 };
            if !held { self.finish_switch(true, &mut out); }

        }
        if let Input::Gamepad { buttons, .. } = input {
            // The gamepad's Steam button opens the launcher, for a machine with no keyboard.
            let before = match self.gamepad {
                Some(Input::Gamepad { buttons, .. }) => buttons,
                _ => 0,
            };
            if self.launcher && buttons & GAMEPAD_STEAM != 0 && before & GAMEPAD_STEAM == 0 {
                self.launcher_wanted = true;
            }
            self.gamepad = Some(input);
        }
        match input {
            Input::SeatKey {
                usage,
                state,
                modifiers,
            } => {
                let typed = self.layout.key(usage, state, modifiers);
                self.key(usage, typed.key, state, typed.mods, typed.text, &mut out);
            }
            Input::Key {
                usage,
                logical,
                state,
                mods,
            } => self.key(usage, logical, state, mods, None, &mut out),
            Input::Touch { .. } | Input::TouchFrame { .. } => {}
            Input::KeyboardState { .. } | Input::Gamepad { .. } => {
                if let Some(w) = self.windows.iter().find(|w| Some(w.id) == self.focus) {
                    out.push(Self::delivery(w, 0, Message::Input(input)));
                }
            }
            // To whatever the pointer is over, focused or not.
            Input::Wheel { delta, .. } => {
                let (x, y) = self.pointer;
                if !self.text_seat.mobile && y >= self.desktop_bottom() as i32 { return out; }
                let over = self.windows.iter().rfind(|w| {
                    text_input::window_visible(&self.text_seat, &self.windows, self.focus, w)
                        && w.content().contains(x, y)
                });
                if let Some(w) = over.filter(|w| self.input_window(w.id) == w.id) {
                    let content = w.content();
                    out.push(Self::delivery(
                        w,
                        0,
                        Message::Input(Input::Wheel {
                            x: x - content.x,
                            y: y - content.y,
                            delta,
                        }),
                    ));
                }
            }
            // Raises what the pointer is over, as a press does. The title and edges do nothing with it.
            Input::SecondaryPress { x: held, .. } => {
                self.release_secondary(&mut out);
                let (x, y) = self.pointer;
                if !self.text_seat.mobile && y >= self.desktop_bottom() as i32 { return out; }
                // It closes a popup. On the popup or its window, that's all it does.
                if let Some(index) = self.popup_index() {
                    let parent = self.windows[index].parent;
                    let on_it = self
                        .windows
                        .iter()
                        .rfind(|w| {
                            text_input::window_visible(
                                &self.text_seat,
                                &self.windows,
                                self.focus,
                                w,
                            ) && w.content().contains(x, y)
                        })
                        .is_some_and(|w| w.popup || Some(w.id) == parent);
                    self.dismiss_popup(&mut out);
                    if on_it {
                        return out;
                    }
                }
                if let Some(i) = self.windows.iter().rposition(|w| {
                    text_input::window_visible(&self.text_seat, &self.windows, self.focus, w)
                        && w.content().contains(x, y)
                }) {
                    let pressed_on = self.windows[i].id;
                    let id = self.input_window(pressed_on);
                    self.raise(id);
                    self.set_focus(Some(id), &mut out);
                    if id == pressed_on
                        && let Some(w) = self.windows.iter().find(|w| w.id == id)
                    {
                        self.may_popup = true;
                        let content = w.content();
                        out.push(Self::delivery(
                            w,
                            0,
                            Message::Input(Input::SecondaryPress {
                                x: x - content.x,
                                y: y - content.y,
                            }),
                        ));
                        if self.secondary_readers.contains(&w.owner) {
                            self.secondary = Some(id);
                        }
                        // A driver that doesn't say when the button is let go: it was a click.
                        if held != protocol::SECONDARY_HELD {
                            self.release_secondary(&mut out);
                        }
                    }
                }
            }
            Input::SecondaryRelease { .. } => self.release_secondary(&mut out),
            Input::Pointer { x, y, down } => {
                let x = x.clamp(0, self.screen.width() as i32 - 1);
                let y = y.clamp(0, self.screen.height() as i32 - 1);
                if self.pointer != (x, y) && !self.hardware_cursor {
                    self.add_damage(pointer_area(self.pointer, self.cursor));
                    self.add_damage(pointer_area((x, y), self.cursor));
                }
                self.pointer = (x, y);
                if self.desktop_pointer(x, y, down, &mut out) { self.update_cursor(); return out; }
                let mut pressed = down && !self.down;
                if pressed { self.finish_switch(false, &mut out); }
                if pressed && let Some(index) = self.popup_index() {
                    let popup = &self.windows[index];
                    if popup.frame().contains(x, y) {
                        // For the popup. Focus stays with its window, which has the keyboard.
                        self.capture = Some(popup.id);
                        self.may_paste = true;
                        self.may_popup = true;
                        pressed = false;
                    } else {
                        // A press outside closes the popup, and on its window goes no further, nor does its
                        // release. Anywhere else it also does what it would have.
                        let parent = popup.parent;
                        let on_parent = self
                            .windows
                            .iter()
                            .rfind(|w| w.frame().contains(x, y) || w.edges_at(x, y).is_some())
                            .is_some_and(|w| Some(w.id) == parent && w.content().contains(x, y));
                        self.dismiss_popup(&mut out);
                        self.refused_press = on_parent;
                        pressed = !on_parent;
                    }
                }
                if pressed {
                    if let Some(i) = self.windows.iter().rposition(|w| {
                        text_input::window_visible(&self.text_seat, &self.windows, self.focus, w)
                            && (w.frame().contains(x, y) || w.edges_at(x, y).is_some())
                    }) {
                        let pressed_on = self.windows[i].id;
                        let id = self.input_window(pressed_on);
                        self.raise(id);
                        self.set_focus(Some(id), &mut out);
                        if id != pressed_on {
                            // A modal child comes forward instead, and the window under it hears nothing.
                            self.refused_press = true;
                        } else {
                            self.may_paste = true;
                            if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
                                if w.close().contains(x, y) {
                                    out.push(Self::delivery(w, 0, Message::CloseRequested));
                                } else if let Some(edges) =
                                    w.edges_at(x, y).filter(|_| !self.text_seat.mobile)
                                {
                                    let frame = w.frame();
                                    w.right_edge = edges.left.then_some(frame.x + frame.w as i32);
                                    self.resize = Some(Resize {
                                        id,
                                        edges,
                                        pointer: (x, y),
                                        size: (w.front.width(), w.front.height()),
                                    });
                                } else if y < w.content().y && !self.text_seat.mobile {
                                    w.right_edge = None;
                                    self.drag = Some((id, x - w.x, y - w.y));
                                } else if w.content().contains(x, y) {
                                    self.capture = Some(id);
                                    self.may_popup = true;
                                }
                            }
                        }
                    } else {
                        self.set_focus(None, &mut out);
                    }
                }
                let desktop_bottom = self.desktop_bottom();
                if down
                    && let Some((id, dx, dy)) = self.drag
                    && let Some(w) = self.windows.iter_mut().find(|w| w.id == id)
                {
                    let before = w.area();
                    w.x = (x - dx).clamp(0, self.screen.width() as i32 - w.frame().w as i32);
                    w.y = (y - dy).clamp(0, (desktop_bottom as i32 - w.frame().h as i32).max(0));
                    let after = w.area();
                    if before != after {
                        self.add_moved_damage(before, after);
                    }
                }
                if down && let Some(resize) = self.resize {
                    self.apply_resize(resize, x, y, &mut out);
                }
                // A press already under way finishes where it started, even if a modal child has opened since.
                let target = self.capture.or(self.secondary).or_else(|| {
                    self.windows
                        .iter()
                        .rfind(|w| {
                            text_input::window_visible(
                                &self.text_seat,
                                &self.windows,
                                self.focus,
                                w,
                            ) && w.content().contains(x, y)
                        })
                        .map(|w| w.id)
                        .filter(|id| self.input_window(*id) == *id)
                });
                if self.drag.is_none()
                    && self.resize.is_none()
                    && !self.refused_press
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
                    self.resize = None;
                    self.capture = None;
                    self.refused_press = false;
                }
                self.down = down;
                self.update_cursor();
            }
        }
        out
    }
    fn painted_cursor(&self) -> Option<Cursor> {
        (!self.hardware_cursor && !self.text_seat.pointer_hidden).then_some(self.cursor)
    }
    /// Stop painting the pointer: the display shows `cursor_state` instead.
    pub fn use_hardware_cursor(&mut self) {
        self.hardware_cursor = true;
        self.screen_valid = false;
    }
    /// The shape number and hot-spot position for a hardware cursor.
    pub fn cursor_state(&self) -> (u32, i32, i32) {
        let index = Cursor::ALL.iter().position(|c| *c == self.cursor).unwrap() as u32;
        (index, self.pointer.0, self.pointer.1)
    }
    /// Paints the whole scene into `target` without disturbing this server's state.
    pub fn paint_reference(&self, target: &mut Canvas) {
        Self::paint_scene(
            &self.windows,
            self.focus,
            self.pointer,
            self.painted_cursor(),
            &self.text_seat,
            &self.desktop,
            target,
        );
    }
    pub fn render(&mut self) -> &Canvas {
        self.render_damage();
        &self.screen
    }
    /// Composes directly in `pixels` from now on, instead of in memory of its own that would then be copied there.
    /// # Safety
    /// As `Canvas::in_memory`, for the screen's size.
    pub unsafe fn compose_in(&mut self, pixels: *mut u32) {
        // SAFETY: as the caller promises.
        self.screen = unsafe { Canvas::in_memory(self.screen.width(), self.screen.height(), pixels) };
        self.screen_valid = false;
    }
    /// Repaints what changed. Returns the screen and the rectangles that now differ.
    pub fn render_damage(&mut self) -> (&Canvas, Vec<Rect>) {
        let damage = self.take_damage();
        let cursor = self.painted_cursor();
        for rect in &damage {
            Self::paint_visible(
                &self.windows,
                self.focus,
                self.pointer,
                cursor,
                &self.text_seat,
                &self.desktop,
                (&mut self.screen,*rect),
                3,
            );
        }
        (&self.screen, damage)
    }
    /// As `render_damage`, through a display's 2D engine (`accel`), which puts it on the screen. The screen canvas then
    /// holds only what the CPU drew; the damage comes back for the frame's accounting. On the engine's failure the
    /// screen is unknown: the caller draws everything again, without it.
    pub fn render_damage_accelerated<E: crate::accel::Engine>(
        &mut self,
        accel: &mut crate::accel::Accel,
        engine: &mut E,
    ) -> (Result<crate::accel::Counts, crate::accel::Counts>, Vec<Rect>) {
        let damage = self.take_damage();
        let cursor = self.painted_cursor();
        let mut frame = accel.frame(engine, &mut self.screen);
        for rect in &damage {
            Self::paint_visible(
                &self.windows,
                self.focus,
                self.pointer,
                cursor,
                &self.text_seat,
                &self.desktop,
                (&mut frame, *rect),
                3,
            );
        }
        (frame.finish(), damage)
    }
    /// What the next frame repaints: all of the screen, if it isn't what was last drawn.
    fn take_damage(&mut self) -> Vec<Rect> {
        if !self.screen_valid {
            self.damage.clear();
            self.damage.push(self.screen.bounds());
            self.screen_valid = true;
        }
        self.first_frame = false;
        core::mem::take(&mut self.damage)
    }

    /// Windows are opaque: what lies under the topmost one showing in part of `rect` can't show there. That part
    /// starts at that window; the rest of `rect`, up to four rectangles, goes around again, `depth` more times.
    fn paint_visible(
        windows: &[Window],
        focus: Option<u32>,
        pointer: (i32, i32),
        cursor: Option<Cursor>,
        seat: &text_input::TextSeat,
        desktop: &desktop::Desktop,
        target: (&mut impl Screen,Rect),
        depth: u32,
    ) {
        let(screen,rect)=target;
        let band = screen.bounds().h as i32 - desktop::TASKBAR_H as i32;
        if seat.mobile || seat.visible || !desktop.switcher.is_empty() || rect.y >= band {
            Self::paint_scene(windows, focus, pointer, cursor, seat, desktop, &mut screen.clipped(rect));
            return;
        }
        // The taskbar's band is painted whole, and what lies above it as any other part of the screen: a window that
        // reaches into the band is still only itself above it.
        let bottom = rect.y + rect.h as i32;
        if bottom > band {
            let strip = Rect::new(rect.x, band, rect.w, (bottom - band) as u32);
            Self::paint_scene(windows, focus, pointer, cursor, seat, desktop, &mut screen.clipped(strip));
            let above = Rect::new(rect.x, rect.y, rect.w, (band - rect.y) as u32);
            Self::paint_visible(windows, focus, pointer, cursor, seat, desktop, (screen, above), depth);
            return;
        }
        let top = windows.iter().rposition(|w| {
            let part = w.opaque().intersect(rect);
            part.w != 0 && part.h != 0
        });
        let Some(top) = top.filter(|_| depth != 0) else {
            Self::paint_scene(windows, focus, pointer, cursor, seat, desktop, &mut screen.clipped(rect));
            return;
        };
        let inside = windows[top].opaque().intersect(rect);
        Self::paint_windows(&windows[top..], focus, pointer, cursor, seat, desktop, &mut screen.clipped(inside));
        let (right, bottom) = (rect.x + rect.w as i32, rect.y + rect.h as i32);
        let (in_right, in_bottom) = (inside.x + inside.w as i32, inside.y + inside.h as i32);
        for rest in [
            Rect::new(rect.x, rect.y, rect.w, (inside.y - rect.y) as u32),
            Rect::new(rect.x, in_bottom, rect.w, (bottom - in_bottom) as u32),
            Rect::new(rect.x, inside.y, (inside.x - rect.x) as u32, inside.h),
            Rect::new(in_right, inside.y, (right - in_right) as u32, inside.h),
        ] {
            if rest.w != 0 && rest.h != 0 {
                Self::paint_visible(
                    windows,
                    focus,
                    pointer,
                    cursor,
                    seat,
                    desktop,
                    (screen,rest),
                    depth - 1,
                );
            }
        }
    }

    /// Paints the same scene through a renderer without exposing window ownership.
    /// Completion here means commands were recorded, not that scanout has occurred.
    pub fn paint(&mut self, painter: &mut impl Painter) -> Result<(), Fault> {
        if painter.bounds() != self.screen.bounds() {
            return Err(Fault::Geometry);
        }
        Self::paint_scene(
            &self.windows,
            self.focus,
            self.pointer,
            self.painted_cursor(),
            &self.text_seat,
            &self.desktop,
            painter,
        );
        self.first_frame = false;
        self.screen_valid = false;
        self.damage.clear();
        Ok(())
    }

    fn paint_scene(
        windows: &[Window],
        focus: Option<u32>,
        pointer: (i32, i32),
        cursor: Option<Cursor>,
        seat: &text_input::TextSeat,
        desktop: &desktop::Desktop,
        c: &mut impl Painter,
    ) {
        c.desktop(Theme::DESKTOP);
        Self::paint_windows(windows, focus, pointer, cursor, seat, desktop, c);
    }

    fn paint_window(windows: &[Window], w: &Window, focus: Option<u32>, seat: &text_input::TextSeat, c: &mut impl Painter) {
        if !text_input::window_visible(seat, windows, focus, w) {
            return;
        }
        if w.popup {
            c.blit(&w.front, w.x, w.y);
            return;
        }
        c.fill(
            Rect::new(
                w.x + SHADOW as i32,
                w.y + SHADOW as i32,
                w.frame().w,
                w.frame().h,
            ),
            0x24282a,
        );
        bevel(c, w.frame(), Theme::FACE, false);
        let active = Some(w.id) == focus;
        let title = Rect::new(w.x + 3, w.y + 3, w.frame().w - 6, TITLE_H - 5);
        c.fill(title, if active { Theme::TITLE } else { 0x686a6b });
        // A compact BeOS tab sits within the dominant NeXT charcoal title bar.
        let text_w = match &w.title_mask {
            Some(mask) => mask.width,
            None => w.title.chars().count() as u32 * crate::canvas::char_w() as u32,
        };
        let tab_w = (text_w + 24).min(title.w / 2);
        let tab_x = if w.rtl { title.x + (title.w - tab_w) as i32 } else { title.x };
        let tab = Rect::new(tab_x, title.y, tab_w, title.h);
        bevel(
            c,
            tab,
            if active { Theme::TAB } else { Theme::SHADOW },
            false,
        );
        let ink = if active { Theme::INK } else { Theme::PAPER };
        match &w.title_mask {
            Some(mask) => c.mask(
                tab.x + 10,
                tab.y + (tab.h as i32 - mask.height as i32) / 2,
                mask.width,
                mask.height,
                &mask.coverage,
                ink,
                tab,
            ),
            None => c.text(tab.x + 10, tab.y + 1, &w.title, ink, tab),
        }
        // Notches in the border mark where the corners of a resizable window begin.
        if w.min_size.is_some() && !seat.mobile {
            let frame = w.frame();
            let (right, bottom) = (frame.x + frame.w as i32, frame.y + frame.h as i32);
            for notch in [
                Rect::new(frame.x + CORNER, bottom - BORDER as i32, 1, BORDER),
                Rect::new(right - CORNER, bottom - BORDER as i32, 1, BORDER),
                Rect::new(frame.x, bottom - CORNER, BORDER, 1),
                Rect::new(right - BORDER as i32, bottom - CORNER, BORDER, 1),
            ] {
                c.fill(notch, 0x24282a);
            }
        }
        bevel(c, w.close(), Theme::FACE, false);
        c.text(w.close().x + 4, w.close().y - 1, "x", Theme::INK, w.close());
        c.blit(&w.front, w.content().x, w.content().y);
    }

    fn paint_windows(
        windows: &[Window],
        focus: Option<u32>,
        pointer: (i32, i32),
        cursor: Option<Cursor>,
        seat: &text_input::TextSeat,
        desktop: &desktop::Desktop,
        c: &mut impl Painter,
    ) {
        // A tray panel opened on Home is drawn after Home, which the touch shell draws over the windows.
        let over_home = |w: &Window| seat.mobile && seat.home && w.tray && w.parent.is_none();
        for w in windows.iter().filter(|w| !over_home(w) && !w.system) {
            Self::paint_window(windows, w, focus, seat, c);
        }
        text_input::paint_shell(seat, windows, &desktop.tray, desktop.minute, c);
        for w in windows.iter().filter(|w| over_home(w) && !w.system) {
            Self::paint_window(windows, w, focus, seat, c);
        }
        desktop::paint(windows, focus, seat, desktop, c);
        // The lock screen covers everything but the system's windows, which go over it and the taskbar alike.
        if let Some(lock) = &desktop.lock {
            power::paint_lock(lock, c);
        }
        for w in windows.iter().filter(|w| w.system) {
            Self::paint_window(windows, w, focus, seat, c);
        }
        // A locked screen shows no pointer, unless the system is asking something over it.
        if desktop.lock.is_some() && !windows.iter().any(|w| w.system) {
            return;
        }
        // The pointer is drawn by the compositor, never by clients. Runs keep a renderer's draws few.
        let Some(cursor) = cursor else { return };
        let (hot_x, hot_y, rows, mirrored) = cursor.shape();
        let (x, y) = (pointer.0 - hot_x, pointer.1 - hot_y);
        for (dy, row) in rows.iter().enumerate() {
            let row = row.as_bytes();
            let pixel = |at: usize| {
                if mirrored {
                    row[row.len() - 1 - at]
                } else {
                    row[at]
                }
            };
            let mut dx = 0;
            while dx < row.len() {
                let start = dx;
                while dx < row.len() && pixel(dx) == pixel(start) {
                    dx += 1;
                }
                let color = match pixel(start) {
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
