//! The touch shell's Home and status bar. Home shows what the launcher offers as a grid of icons, or the
//! running programs as a list; the launcher owns that list and does the starting. The status bar stays
//! above every app, clear of the panel's cutout.
use super::text_input::{NAV, TextSeat};
use super::*;
use crate::status::{Cutout, StatusLayout, StatusSource};

/// The most programs Home lists.
pub const MAX_HOME_APPS: usize = 64;
/// A finger-sized control: 132 panel pixels at the phone's scale of 3, about 8.5 mm on its panel.
pub const TOUCH: u32 = 44;
const MARGIN: u32 = 12;
const GAP: u32 = 8;
const TILE: u32 = 56;
const CELL_W: u32 = 108;
const CELL_H: u32 = 104;
const SPRITE: u32 = 16;

/// A program on Home: the launcher's command for it, and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeApp {
    pub command: String,
    pub name: String,
}

/// What the launcher sends: a line for each program, `COMMAND<tab>NAME`.
pub fn home_apps(text: &str) -> Vec<HomeApp> {
    text.lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(command, name)| !command.is_empty() && !name.is_empty())
        .take(MAX_HOME_APPS)
        .map(|(command, name)| HomeApp { command: String::from(command), name: String::from(name) })
        .collect()
}

/// Something on Home a finger can press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Search,
    /// The list of programs, or with `true` the running ones.
    Tab(bool),
    /// The page before, or with `true` the one after.
    Page(bool),
    /// A program, by its place in the launcher's list.
    App(usize),
    /// A running program, most recent first.
    Running(usize),
    CloseRunning(usize),
}

#[derive(Default)]
pub(super) struct Shell {
    pub apps: Vec<HomeApp>,
    pub order:super::home_order::Order,
    pub running: bool,
    pub running_offset: usize,
    pub page: usize,
    /// A program Home asked for, which the launcher hasn't heard of yet.
    pub open: Option<String>,
    pub cutout: Cutout,
    pub twelve_hour: bool,
    /// How many icons the status tray has (the server's `desktop.tray`).
    pub tray: u32,
    pub pressed: Option<Target>,
    /// A press that began on the status bar, which nothing hears the rest of.
    pub bar_start: Option<(i32,i32)>,
}
impl Shell {
    pub fn status(&self, width: u32) -> StatusLayout {
        StatusLayout::new(width, self.cutout, crate::canvas::char_w() as u32, self.twelve_hour, self.tray)
    }
}

/// Where Home's parts go on a screen, between the status bar and the navigation strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HomeLayout {
    pub search: Rect,
    pub tabs: [Rect; 2],
    grid: Rect,
    pub columns: usize,
    pub rows: usize,
    cell_w: u32,
    /// Back and forward, when the programs don't fit one page.
    pub pager: Option<[Rect; 2]>,
}
impl HomeLayout {
    pub fn new(bounds: Rect, top: u32, count: usize) -> Self {
        let width = bounds.w.saturating_sub(MARGIN * 2);
        let search = Rect::new(MARGIN as i32, (top + GAP) as i32, width, TOUCH);
        let tab_y = search.y + (TOUCH + GAP) as i32;
        let half = width / 2;
        let tabs = [Rect::new(MARGIN as i32, tab_y, half, TOUCH), Rect::new((MARGIN + half) as i32, tab_y, width - half, TOUCH)];
        let grid_y = tab_y + (TOUCH + GAP) as i32;
        let bottom = bounds.h.saturating_sub(NAV + GAP) as i32;
        let columns = (width / CELL_W).max(1) as usize;
        let rows_in = |height: i32| (height.max(0) as u32 / CELL_H).max(1) as usize;
        let mut rows = rows_in(bottom - grid_y);
        let mut pager = None;
        if count > columns * rows {
            let y = bottom - TOUCH as i32;
            rows = rows_in(y - GAP as i32 - grid_y);
            pager = Some([Rect::new(MARGIN as i32, y, TOUCH * 2, TOUCH), Rect::new((MARGIN + width - TOUCH * 2) as i32, y, TOUCH * 2, TOUCH)]);
        }
        Self {
            search,
            tabs,
            grid: Rect::new(MARGIN as i32, grid_y, width, (bottom - grid_y).max(0) as u32),
            columns,
            rows,
            cell_w: width / columns as u32,
            pager,
        }
    }
    pub fn per_page(&self) -> usize {
        self.columns * self.rows
    }
    pub fn pages(&self, count: usize) -> usize {
        count.div_ceil(self.per_page()).max(1)
    }
    /// The whole of a program's place on its page, all of which takes a tap.
    pub fn cell(&self, slot: usize) -> Rect {
        Rect::new(
            self.grid.x + (slot % self.columns) as i32 * self.cell_w as i32,
            self.grid.y + (slot / self.columns) as i32 * CELL_H as i32,
            self.cell_w,
            CELL_H,
        )
    }
    /// The raised tile its icon is on.
    pub fn tile(&self, slot: usize) -> Rect {
        let cell = self.cell(slot);
        Rect::new(cell.x + (cell.w as i32 - TILE as i32) / 2, cell.y + 4, TILE, TILE)
    }
    /// A running program's row.
    pub fn row(&self, row: usize) -> Rect {
        Rect::new(self.grid.x, self.grid.y + row as i32 * (TOUCH + GAP) as i32, self.grid.w, TOUCH)
    }
    fn close_button(&self, row: usize) -> Rect {
        let r = self.row(row);
        Rect::new(r.x + r.w as i32 - TOUCH as i32, r.y, TOUCH, TOUCH)
    }
    fn visible_rows(&self) -> usize {
        ((self.grid.h + GAP) / (TOUCH + GAP)).max(1) as usize
    }
    pub fn hit(&self, x: i32, y: i32, running: bool, page: usize, apps: usize, windows: usize) -> Option<Target> {
        if self.search.contains(x, y) {
            return Some(Target::Search);
        }
        if let Some(tab) = self.tabs.iter().position(|tab| tab.contains(x, y)) {
            return Some(Target::Tab(tab == 1));
        }
        if running {
            return (0..windows)
                .find(|row| self.row(*row).contains(x, y) && self.row(*row).y + TOUCH as i32 <= self.grid.y + self.grid.h as i32)
                .map(|row| if self.close_button(row).contains(x,y) { Target::CloseRunning(row) } else { Target::Running(row) });
        }
        if let Some(button) = self.pager.and_then(|pager| pager.iter().position(|button| button.contains(x, y))) {
            return Some(Target::Page(button == 1));
        }
        let first = page * self.per_page();
        (0..self.per_page())
            .find(|slot| first + slot < apps && self.cell(*slot).contains(x, y))
            .map(|slot| Target::App(first + slot))
    }
}

// Sixteen by sixteen, drawn three to a compositor unit. `.` shows the tile.
type Sprite = [&'static str; SPRITE as usize];
const WINDOW: Sprite = [
    "................",
    ".##############.",
    ".#yyyyy########.",
    ".##############.",
    ".#wwwwwwwwwwww#.",
    ".#wddddddwwwww#.",
    ".#wwwwwwwwwwww#.",
    ".#wddddddddwww#.",
    ".#wwwwwwwwwwww#.",
    ".#wdddddwwwwww#.",
    ".#wwwwwwwwwwww#.",
    ".#wwwwwwwwggg##.",
    ".#wwwwwwwwggg##.",
    ".##############.",
    "................",
    "................",
];
const TERMINAL: Sprite = [
    "................",
    ".##############.",
    ".#yyyyy########.",
    ".##############.",
    ".#tttttttttttt#.",
    ".#tetttttttttt#.",
    ".#ttettttttttt#.",
    ".#tttetttttttt#.",
    ".#ttettttttttt#.",
    ".#tettteeeettt#.",
    ".#tttttttttttt#.",
    ".#tttttttttttt#.",
    ".#tttttttttttt#.",
    ".##############.",
    "................",
    "................",
];
const PAGE: Sprite = [
    "................",
    "...########.....",
    "...#wwwwww##....",
    "...#wwwwww#w#...",
    "...#wwwwww####..",
    "...#wwwwwwwww#..",
    "...#wdddddddw#..",
    "...#wwwwwwwww#..",
    "...#wdddddwww#..",
    "...#wwwwwwwww#..",
    "...#wdddddddw#..",
    "...#wwwwwwwww#..",
    "...#wddddwwww#..",
    "...#wwwwwwwww#..",
    "...###########..",
    "................",
];
const GLOBE: Sprite = [
    "................",
    ".....######.....",
    "...##nnwwnn##...",
    "..#nnnwnnwnnn#..",
    "..#nnwnnnnwnn#..",
    ".#wwwwwwwwwwww#.",
    ".#nnwnnnnnnwnn#.",
    ".#nnwnnnnnnwnn#.",
    ".#nnwnnnnnnwnn#.",
    ".#nnwnnnnnnwnn#.",
    ".#wwwwwwwwwwww#.",
    "..#nnwnnnnwnn#..",
    "..#nnnwnnwnnn#..",
    "...##nnwwnn##...",
    ".....######.....",
    "................",
];
const CODE: Sprite = [
    "................",
    ".##############.",
    ".#yyyyy########.",
    ".##############.",
    ".#wwwwwwwwwwww#.",
    ".#wnnnwwwwwwww#.",
    ".#wwwddddddwww#.",
    ".#wwwdddwwwwww#.",
    ".#wwwwwyyyywww#.",
    ".#wwwddddwwwww#.",
    ".#wnnwwwwwwwww#.",
    ".#wwwwwwwwwwww#.",
    ".#wnnnnwwwwwww#.",
    ".##############.",
    "................",
    "................",
];
const PENCIL: Sprite = [
    "................",
    "...........##...",
    "..........#rr#..",
    ".........#yrr#..",
    "........#yyy#...",
    ".......#yyy#....",
    "......#yyy#.....",
    ".....#yyy#......",
    "....#yyy#.......",
    "...#wyy#........",
    "...#ww#.........",
    "..####..........",
    "..##............",
    "................",
    "..dddddddddddd..",
    "................",
];
const BUBBLE: Sprite = [
    "................",
    "..############..",
    ".#wwwwwwwwwwww#.",
    ".#wwwwwwwwwwww#.",
    ".#wwddddddddww#.",
    ".#wwwwwwwwwwww#.",
    ".#wwddddddwwww#.",
    ".#wwwwwwwwwwww#.",
    ".#wwwwwwwwwwww#.",
    "..####ww######..",
    ".....#ww#.......",
    ".....#w#........",
    ".....##.........",
    "................",
    "................",
    "................",
];
const PAWN: Sprite = [
    "................",
    "......####......",
    ".....#wwww#.....",
    ".....#wwww#.....",
    ".....#wwww#.....",
    "......####......",
    ".....#wwww#.....",
    "....########....",
    "......#ww#......",
    "......#ww#......",
    ".....#wwww#.....",
    "....#wwwwww#....",
    "...#wwwwwwww#...",
    "...##########...",
    "................",
    "................",
];
const JOYSTICK: Sprite = [
    "................",
    ".......##.......",
    "......#rr#......",
    "......#rr#......",
    ".......##.......",
    ".......##.......",
    ".......##.......",
    ".......##.......",
    "...##..##.......",
    "..#rr#.##.......",
    "..############..",
    ".#gggggggggggg#.",
    ".#gggggggggggg#.",
    ".##############.",
    "................",
    "................",
];
const DISH: Sprite = [
    "................",
    "..........##....",
    ".........#..#...",
    "....##....#..#..",
    "...#ww#....#.#..",
    "..#wwww#..#..#..",
    "..#wwwww##..#...",
    "..#wwwwww#.#....",
    "...#wwwwww#.....",
    "....#wwwww#.....",
    ".....#www#......",
    "......###.......",
    "......#.#.......",
    ".....#...#......",
    "....#######.....",
    "................",
];
const GEAR: Sprite = [
    "................",
    ".......##.......",
    "...##.#ww#.##...",
    "...#w#wwww#w#...",
    "....#wwwwwww#...",
    "..##ww####ww##..",
    ".#www#....#www#.",
    ".#ww#......#ww#.",
    ".#ww#......#ww#.",
    ".#www#....#www#.",
    "..##ww####ww##..",
    "....#wwwwwww#...",
    "...#w#wwww#w#...",
    "...##.#ww#.##...",
    ".......##.......",
    "................",
];
/// The picture for a launcher command. One it doesn't know gets a plain window.
fn sprite(command: &str) -> &'static Sprite {
    match command {
        "terminal" | "python" => &TERMINAL,
        "notepad" => &PAGE,
        "browser" => &GLOBE,
        "six" => &CODE,
        "scrawl" => &PENCIL,
        "gps" => &DISH,
        "settings" => &GEAR,
        "oscar-chat" | "oscar chat" => &BUBBLE,
        "lichess" => &PAWN,
        "doom" | "quake" => &JOYSTICK,
        _ => &WINDOW,
    }
}
pub(super) fn paint_command(c: &mut impl Painter, command:&str, x:i32, y:i32, scale:u32) {
    paint_sprite(c,sprite(command),x,y,scale);
}
fn paint_sprite(c: &mut impl Painter, sprite: &Sprite, x: i32, y: i32, scale: u32) {
    for (row, line) in sprite.iter().enumerate() {
        let bytes = line.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            let run = bytes[at..].iter().take_while(|b| **b == bytes[at]).count();
            let color = match bytes[at] {
                b'#' => Some(Theme::INK),
                b'w' => Some(Theme::PAPER),
                b'g' => Some(Theme::FACE),
                b'd' => Some(Theme::SHADOW),
                b'y' => Some(Theme::TAB),
                b't' => Some(Theme::TERMINAL),
                b'e' => Some(Theme::TERMINAL_TEXT),
                b'n' => Some(0x24385e),
                b'r' => Some(0xb0483a),
                _ => None,
            };
            if let Some(color) = color {
                c.fill(Rect::new(x + (at as u32 * scale) as i32, y + (row as u32 * scale) as i32, run as u32 * scale, scale), color);
            }
            at += run;
        }
    }
}

/// The touch shell has a status bar, except on a screen too short to share with the keyboard while that is up:
/// a phone on its side would leave an app 83 units.
pub(super) fn bar_shown(seat: &TextSeat, screen_height: u32) -> bool {
    seat.mobile && !(seat.visible && screen_height < 500)
}

/// A name on up to two lines of `columns` letters, broken at a space where there is one.
pub fn label_lines(name: &str, columns: usize) -> [String; 2] {
    let cut = |text: &str| text.chars().take(columns).collect::<String>();
    if name.chars().count() <= columns {
        return [String::from(name), String::new()];
    }
    let mut first = String::new();
    let mut rest = name;
    for (at, _) in name.match_indices(' ') {
        if name[..at].chars().count() > columns {
            break;
        }
        first = String::from(&name[..at]);
        rest = &name[at + 1..];
    }
    if first.is_empty() {
        let split = name.char_indices().nth(columns).map_or(name.len(), |(at, _)| at);
        first = String::from(&name[..split]);
        rest = &name[split..];
    }
    [first, cut(rest)]
}

fn roots(windows: &[Window]) -> impl Iterator<Item = &Window> {
    windows.iter().rev().filter(|w| !w.popup && !w.tray && w.parent.is_none())
}

impl Server {
    /// What a launcher offers, in its order. Trusted: only the session's launcher says.
    pub fn set_home_apps(&mut self, mut apps: Vec<HomeApp>) {
        apps.truncate(MAX_HOME_APPS);
        self.text_seat.shell.order.sort(&mut apps);
        if self.text_seat.shell.apps != apps {
            self.text_seat.shell.apps = apps;
            self.text_seat.shell.page = 0;
            self.add_damage(self.screen.bounds());
        }
    }
    /// The command of a program tapped on Home since last asked, for the launcher to start or bring forward.
    pub fn take_home_open(&mut self) -> Option<String> {
        self.text_seat.shell.open.take()
    }
    /// Asks a platform's source for the status bar's time.
    pub fn poll_status(&mut self, source: &mut impl StatusSource) {
        let before = self.desktop.minute;
        self.set_wall_time(source.wall_time());
        if before != self.desktop.minute {
            if self.text_seat.lock.showing() { self.add_damage(self.screen.bounds()); }
            else { self.damage_status(); }
        }
    }
    /// The panel's cutout. Apps are laid out again below a bar that clears it.
    pub fn set_cutout(&mut self, cutout: Cutout) -> Vec<Delivery> {
        let mut out = Vec::new();
        if self.text_seat.shell.cutout != cutout {
            self.text_seat.shell.cutout = cutout;
            self.resize_input_area(&mut out);
        }
        out
    }
    /// How much of the top of the screen the status bar has. None of it outside the touch shell.
    pub fn status_height(&self) -> u32 {
        if bar_shown(&self.text_seat, self.screen.height()) { self.status_layout().bar.h } else { 0 }
    }
    pub fn status_layout(&self) -> StatusLayout {
        self.text_seat.shell.status(self.screen.width())
    }
    pub fn home_layout(&self) -> HomeLayout {
        HomeLayout::new(self.screen.bounds(), self.status_height(), self.text_seat.shell.apps.len())
    }
    pub(super) fn damage_status(&mut self) {
        if self.text_seat.mobile {
            self.add_damage(self.status_layout().bar);
        }
    }
    fn home_target(&self, x: i32, y: i32) -> Option<Target> {
        let shell = &self.text_seat.shell;
        self.home_layout().hit(x, y, shell.running, shell.page, shell.apps.len(), roots(&self.windows).count())
    }
    /// A press on the status bar goes to no window, to its end. On a tray icon, or on the clock when something listens
    /// for that, it is the tray's (`take_tray_press`), as on the desktop's taskbar.
    pub(super) fn status_pointer(&mut self, x: i32, y: i32, down: bool, out: &mut Vec<Delivery>) -> bool {
        if !self.text_seat.mobile { return false; }
        if self.text_seat.shell.bar_start.is_none() {
            if !(down && !self.down && self.capture.is_none() && y < self.status_height() as i32) { return false; }
            self.text_seat.shell.bar_start = Some((x,y));
        }
        if down { return true; }
        let (sx,sy)=self.text_seat.shell.bar_start.take().unwrap();
        let (dx,dy)=(x-sx,y-sy);
        if dy>32 && dy>dx.abs() { out.extend(self.show_clock(true)); }
        else if dx.abs()<16 && dy.abs()<16 {
            let layout=self.status_layout();
            let near=|r:Rect|Rect::new(r.x-3,0,r.w+6,layout.bar.h).contains(sx,sy);
            let pressed=(0..self.desktop.tray.len()).find(|&i|layout.tray_icon(i).is_some_and(near))
                .map(|i|self.desktop.tray[i].0)
                .or_else(||(self.desktop.clock_pressable && near(layout.time)).then_some(super::desktop::CLOCK_PRESS));
            if let Some(id)=pressed && self.desktop.tray_pressed.len()<super::desktop::MAX_TRAY_ICONS {
                self.desktop.tray_pressed.push(id);
                self.desktop.tray_anchor=sx;
            }
        }
        true
    }
    /// Home has the whole screen between the bar and the strip. A pull down opens the launcher.
    pub(super) fn home_pointer(&mut self, x: i32, y: i32, down: bool, out: &mut Vec<Delivery>) {
        if self.arranging_pointer(x,y,down) { return; }
        if down {
            if self.text_seat.home_down.is_none() {
                self.text_seat.home_down = Some((x, y));
                self.text_seat.shell.pressed = self.home_target(x, y);
                if self.text_seat.in_touch && let Some(Target::App(i))=self.text_seat.shell.pressed {
                    self.hold_home_app(self.text_seat.shell.apps.get(i).map(|a|a.command.clone()));
                }
                self.add_damage(self.screen.bounds());
            } else if let Some((sx, sy)) = self.text_seat.home_down
                && ((sx - x).abs() > 24 || (sy - y).abs() > 24)
                && self.text_seat.shell.pressed.take().is_some()
            {
                self.hold_home_app(None);
                self.add_damage(self.screen.bounds());
            }
            return;
        }
        let Some((sx, sy)) = self.text_seat.home_down.take() else {
            return;
        };
        self.hold_home_app(None);
        let pressed = self.text_seat.shell.pressed.take();
        self.add_damage(self.screen.bounds());
        let (dx, dy) = (x - sx, y - sy);
        if !self.text_seat.shell.running && dx.abs() > 44 && dx.abs() > dy.abs() {
            let last = self.home_layout().pages(self.text_seat.shell.apps.len()).saturating_sub(1);
            let page = &mut self.text_seat.shell.page;
            *page = if dx < 0 { (*page + 1).min(last) } else { page.saturating_sub(1) };
            return;
        }
        if self.text_seat.shell.running && dy.abs() > 32 && dy.abs() > dx.abs() && sy >= self.home_layout().grid.y {
            let last = roots(&self.windows).count().saturating_sub(self.home_layout().visible_rows());
            let step = (dy.unsigned_abs() / (TOUCH + GAP)).max(1) as usize;
            let offset = self.text_seat.shell.running_offset.min(last);
            self.text_seat.shell.running_offset = if dy < 0 { (offset + step).min(last) } else { offset.saturating_sub(step) };
            return;
        }
        if dy > 32 && dy > dx.abs() {
            self.launcher_wanted = true;
            return;
        }
        if (sx - x).abs() > 24 || (sy - y).abs() > 24 || pressed.is_none() || pressed != self.home_target(x, y) {
            return;
        }
        match pressed.unwrap() {
            Target::Search => self.launcher_wanted = true,
            Target::Tab(running) => self.text_seat.shell.running = running,
            Target::Page(next) => {
                let pages = self.home_layout().pages(self.text_seat.shell.apps.len());
                let page = &mut self.text_seat.shell.page;
                *page = if next { (*page + 1).min(pages - 1) } else { page.saturating_sub(1) };
            }
            Target::App(index) => self.text_seat.shell.open = self.text_seat.shell.apps.get(index).map(|app| app.command.clone()),
            Target::Running(row) | Target::CloseRunning(row) => {
                let last = roots(&self.windows).count().saturating_sub(self.home_layout().visible_rows());
                let id = roots(&self.windows).nth(row + self.text_seat.shell.running_offset.min(last)).map(|w| w.id);
                if let Some(id) = id {
                    let root=id;
                    let id = self.input_window(id);
                    self.raise(id);
                    self.text_seat.home = false;
                    self.set_focus(Some(id), out);
                    if id==root && matches!(pressed, Some(Target::CloseRunning(_)))
                        && let Some(w) = self.windows.iter().find(|w| w.id == id) {
                        // Let the app save or ask before closing, just like its title-bar control.
                        out.push(Self::delivery(w,0,Message::CloseRequested));
                    }
                }
            }
        }
    }
}

pub(super) fn button(c: &mut impl Painter, r: Rect, face: u32, pressed: bool, text: &str) {
    bevel(c, r, face, pressed);
    let width = text.chars().count() as i32 * crate::canvas::char_w();
    let nudge = i32::from(pressed);
    c.text(r.x + (r.w as i32 - width) / 2 + nudge, r.y + (r.h as i32 - crate::canvas::CHAR_H) / 2 + nudge, text, Theme::INK, r);
}

pub(super) fn paint_home(seat: &TextSeat, windows: &[Window], c: &mut impl Painter) {
    let shell = &seat.shell;
    let bounds = c.bounds();
    let layout = HomeLayout::new(bounds, shell.status(bounds.w).bar.h, shell.apps.len());
    let pressed = |target| shell.pressed == Some(target);
    // The field is recessed, as one to type in is. Typing happens in the launcher it opens.
    bevel(c, layout.search, Theme::PAPER, true);
    c.text(layout.search.x + 12, layout.search.y + (TOUCH as i32 - crate::canvas::CHAR_H) / 2, "Search apps", Theme::SHADOW, layout.search);
    for (tab, name) in ["Apps", "Running"].into_iter().enumerate() {
        let running = tab == 1;
        let face = if shell.running == running { Theme::TAB } else { Theme::FACE };
        button(c, layout.tabs[tab], face, pressed(Target::Tab(running)), name);
    }
    if shell.running {
        let last = roots(windows).count().saturating_sub(layout.visible_rows());
        for (row, w) in roots(windows).skip(shell.running_offset.min(last)).enumerate() {
            let rect = layout.row(row);
            if rect.y + rect.h as i32 > bounds.h as i32 - NAV as i32 {
                break;
            }
            bevel(c, rect, Theme::FACE, pressed(Target::Running(row)));
            let close = layout.close_button(row);
            c.text(rect.x + 12, rect.y + (TOUCH as i32 - crate::canvas::CHAR_H) / 2, &w.title, Theme::INK,
                Rect::new(rect.x,rect.y,rect.w.saturating_sub(TOUCH+4),rect.h));
            button(c,close,Theme::FACE,pressed(Target::CloseRunning(row)),"x");
        }
        return;
    }
    let pages = layout.pages(shell.apps.len());
    let page = shell.page.min(pages - 1);
    let first = page * layout.per_page();
    let columns = (layout.cell_w.saturating_sub(4) / crate::canvas::char_w() as u32) as usize;
    for (slot, app) in shell.apps.iter().skip(first).take(layout.per_page()).enumerate() {
        let down = pressed(Target::App(first + slot));
        let tile = layout.tile(slot);
        bevel(c, tile, Theme::FACE, down);
        let inset = ((TILE - SPRITE * 3) / 2) as i32 + i32::from(down);
        paint_sprite(c, sprite(&app.command), tile.x + inset, tile.y + inset, 3);
        shell.order.badge(&app.command,c,tile);
        let cell = layout.cell(slot);
        for (line, text) in label_lines(&app.name, columns).iter().enumerate() {
            let width = text.chars().count() as i32 * crate::canvas::char_w();
            let (x, y) = (cell.x + (cell.w as i32 - width) / 2, tile.y + TILE as i32 + 4 + line as i32 * crate::canvas::CHAR_H);
            // The desktop is dark and stippled: a shadow under light letters keeps them legible.
            c.text(x + 1, y + 1, text, Theme::INK, cell);
            c.text(x, y, text, Theme::LIGHT, cell);
        }
    }
    if let Some([back, forward]) = layout.pager {
        button(c, back, Theme::FACE, pressed(Target::Page(false)), "<");
        button(c, forward, Theme::FACE, pressed(Target::Page(true)), ">");
        let text = alloc::format!("{}/{}", page + 1, pages);
        let width = text.len() as i32 * crate::canvas::char_w();
        let y = back.y + (TOUCH as i32 - crate::canvas::CHAR_H) / 2;
        c.text((bounds.w as i32 - width) / 2 + 1, y + 1, &text, Theme::INK, bounds);
        c.text((bounds.w as i32 - width) / 2, y, &text, Theme::LIGHT, bounds);
    }
    shell.order.paint(&shell.apps,c);
}

pub(super) fn paint_status(seat: &TextSeat, tray: &[(u32, alloc::sync::Arc<crate::canvas::Canvas>)], minute: Option<u64>, c: &mut impl Painter) {
    let shell = &seat.shell;
    let layout = shell.status(c.bounds().w);
    bevel(c, layout.bar, Theme::PANEL, false);
    for (index, (_, icon)) in tray.iter().enumerate() {
        if let Some(r) = layout.tray_icon(index) {
            c.blit(icon, r.x, r.y);
        }
    }
    bevel(c, layout.time, Theme::FACE, true);
    let time = crate::status::clock_text(minute, shell.twelve_hour);
    c.text(layout.time.x + 7, layout.time.y + 3, &time, Theme::INK, layout.time);
}
