//! Desktop chrome shares the window server's ownership, modal routing and theme.
use super::*;
pub(super) const TASKBAR_H: u32 = 32;
const TRAY_W: u32 = 36;
const CLOCK_W: u32 = 64;
/// Tray icons are 16 pixels square, this far apart.
const TRAY_STEP: u32 = 22;
pub const MAX_TRAY_ICONS: usize = 8;
/// What a press on the clock is reported as, among the tray's presses: no icon has this number.
pub const CLOCK_PRESS: u32 = u32::MAX;

/// Artwork can be supplied here later without changing either shell surface.
#[derive(Clone, Default)]
pub enum AppIcon {
    #[default]
    Placeholder,
    Bitmap(alloc::sync::Arc<Canvas>),
}
impl AppIcon {
    fn paint(&self, c: &mut impl Painter, x: i32, y: i32) {
        if let Self::Bitmap(image) = self {
            c.blit(image, x, y);
            return;
        }
        bevel(c, Rect::new(x, y, 16, 16), Theme::PAPER, false);
        c.fill(Rect::new(x + 2, y + 2, 12, 4), Theme::TITLE);
        c.fill(Rect::new(x + 4, y + 9, 8, 1), Theme::SHADOW);
    }
}
#[derive(Default)]
pub(super) struct Desktop {
    pub activities: super::activities::Activities,
    pub files: desktop_files::Icons,
    pub background: Option<u32>,
    pub wallpaper: Option<Canvas>,
    pub switcher: Vec<u32>,
    pub selected: usize,
    pub modifier: u8,
    pub minute: Option<u64>,
    /// Seconds on the OS wall clock, in UTC, as last told.
    pub seconds: Option<u64>,
    /// Where the clock is read. None shows UTC.
    pub zone: Option<crate::timezone::Zone>,
    pub twelve_hour: bool,
    pub icons: Vec<(Client, AppIcon)>,
    /// Status icons by number, in that order from the left. Only what a machine has is here.
    pub tray: Vec<(u32, alloc::sync::Arc<Canvas>)>,
    pub tray_pressed: Vec<u32>,
    /// Clients whose windows are the tray's panels: above the tray, with no taskbar button.
    pub tray_clients: Vec<Client>,
    /// Something listens for presses on the clock, to offer its settings.
    pub clock_pressable: bool,
    /// Where along the taskbar the last reported press was, so that its panel opens above it.
    pub tray_anchor: i32,
    pub launcher: bool,
    /// The tray accepts explicit open requests, so the shell can cancel even while Wi-Fi is busy.
    pub panel_protocol: bool,
    pub panel_wanted: Option<u32>,
    pub panel_requests: Vec<(Client, u32)>,
    /// The lock screen, while it's up (server_power).
    pub lock: Option<super::power::Lock>,
}
fn tray_width(icons: usize) -> u32 {
    TRAY_W.max(6 + TRAY_STEP * icons as u32 + 2)
}
fn tray_rect(bounds: Rect, index: usize) -> Rect {
    Rect::new((6 + TRAY_STEP * index as u32) as i32, bounds.h as i32 - TASKBAR_H as i32 + 8, 16, 16)
}
fn apps<'a>(windows: &'a [Window], tray: &[Client]) -> Vec<&'a Window> {
    // A dialog belongs to its top-level application. Popups never get a button.
    let mut result: Vec<&Window> = Vec::new();
    let mut roots: Vec<_> = windows
        .iter()
        .filter(|w| !w.popup && !w.system && w.parent.is_none() && !tray.contains(&w.owner))
        .collect();
    roots.sort_by_key(|w| w.id);
    for w in roots {
        if !result.iter().any(|other| other.owner == w.owner) {
            result.push(w);
        }
    }
    result
}
struct SwitchLayout {
    panel: Rect,
    columns: usize,
    cell_width: u32,
}
impl SwitchLayout {
    fn entry(&self, index: usize) -> Rect {
        Rect::new(
            self.panel.x + 8 + (index % self.columns) as i32 * self.cell_width as i32,
            self.panel.y + 8 + (index / self.columns) as i32 * 64,
            self.cell_width.saturating_sub(4),
            60,
        )
    }
    fn hit(&self, x: i32, y: i32, count: usize) -> Option<usize> {
        (0..count).find(|i| self.entry(*i).contains(x, y))
    }
}
fn switch_layout(bounds: Rect, count: usize) -> SwitchLayout {
    let count = count.max(1);
    let max_rows = ((bounds.h - 40) / 64).max(1) as usize;
    let columns = (((bounds.w - 40) / 128).max(1) as usize)
        .max(count.div_ceil(max_rows))
        .min(count);
    let rows = count.div_ceil(columns);
    let width = (columns as u32 * 128 + 16).min(bounds.w - 24);
    let height = rows as u32 * 64 + 16;
    SwitchLayout {
        panel: Rect::new(
            (bounds.w - width) as i32 / 2,
            (bounds.h - height) as i32 / 2,
            width,
            height,
        ),
        columns,
        cell_width: (width - 16) / columns as u32,
    }
}
/// The taskbar clock's width, which a 12-hour clock's longer text needs more of.
fn clock_width(twelve_hour: bool) -> u32 {
    CLOCK_W.max(crate::status::clock_chars(twelve_hour) * crate::canvas::char_w() as u32 + 14)
}
const LAUNCHER_W: u32 = 54;
fn launcher_rect(bounds: Rect, clock: u32) -> Rect {
    Rect::new(bounds.w as i32 - (clock + LAUNCHER_W + 5) as i32, bounds.h as i32 - 27, LAUNCHER_W - 3, 24)
}
fn task_rect(bounds: Rect, tray: u32, clock: u32, index: usize, count: usize) -> Rect {
    let available = bounds.w.saturating_sub(tray + clock + 12);
    let width = (available / count.max(1) as u32).min(168);
    Rect::new(
        (tray + 6 + width * index as u32) as i32,
        bounds.h as i32 - 27,
        width.saturating_sub(3),
        24,
    )
}
impl Desktop {
    fn icon(&self, owner: Client) -> &AppIcon {
        self.icons
            .iter()
            .find(|(client, _)| *client == owner)
            .map_or(&AppIcon::Placeholder, |(_, icon)| icon)
    }
}
fn title(c: &mut impl Painter, w: &Window, x: i32, y: i32, clip: Rect) {
    if let Some(mask) = &w.title_mask {
        c.mask(
            x,
            y,
            mask.width,
            mask.height,
            &mask.coverage,
            Theme::INK,
            clip,
        );
    } else {
        c.text(x, y, &w.title, Theme::INK, clip);
    }
}
impl Server {
    /// Trusted app metadata; both shell surfaces use the same 16-pixel artwork.
    pub fn set_app_icon(&mut self, client: Client, icon: AppIcon) -> Result<(), Fault> {
        if let AppIcon::Bitmap(image) = &icon
            && (image.width(), image.height()) != (16, 16)
        {
            return Err(Fault::Geometry);
        }
        self.desktop.icons.retain(|(owner, _)| *owner != client);
        if self.desktop.icons.len() >= MAX_WINDOWS {
            return Err(Fault::Limit);
        }
        self.desktop.icons.push((client, icon));
        self.damage_desktop();
        Ok(())
    }

    /// Trusted status artwork: 16 pixels square, or None to take the icon away. Icons sit in order of `id`.
    pub fn set_tray_icon(&mut self, id: u32, icon: Option<Canvas>) -> Result<(), Fault> {
        if icon.as_ref().is_some_and(|image| (image.width(), image.height()) != (16, 16)) {
            return Err(Fault::Geometry);
        }
        self.desktop.tray.retain(|(other, _)| *other != id);
        if let Some(icon) = icon {
            if self.desktop.tray.len() >= MAX_TRAY_ICONS {
                return Err(Fault::Limit);
            }
            let at = self.desktop.tray.partition_point(|(other, _)| *other < id);
            self.desktop.tray.insert(at, (id, alloc::sync::Arc::new(icon)));
        }
        self.tray_changed();
        Ok(())
    }
    /// The taskbar, or the touch shell's status bar, shows the tray as it is now.
    fn tray_changed(&mut self) {
        self.text_seat.shell.tray = self.desktop.tray.len() as u32;
        self.damage_desktop();
        self.damage_status();
    }
    /// Takes every status icon away, as when the program that draws them ends.
    pub fn clear_tray(&mut self) {
        self.desktop.panel_protocol = false;
        self.desktop.panel_wanted = None;
        self.desktop.tray.clear();
        self.desktop.tray_pressed.clear();
        self.tray_changed();
    }
    /// A status icon pressed since last asked, oldest first.
    pub fn take_tray_press(&mut self) -> Option<u32> {
        (!self.desktop.tray_pressed.is_empty()).then(|| self.desktop.tray_pressed.remove(0))
    }
    /// Whether a press on the clock is reported, as `CLOCK_PRESS` from `take_tray_press`.
    pub fn set_clock_pressable(&mut self, pressable: bool) {
        self.desktop.clock_pressable = pressable;
    }
    pub fn enable_tray_panels(&mut self) {
        self.desktop.panel_protocol = true;
    }
    pub fn explicit_tray_panels(&self) -> bool {
        self.desktop.panel_protocol && !self.text_seat.mobile
    }
    pub fn connect_tray_panel(&mut self, client: Client, icon: u32) {
        self.set_tray_client(client);
        if self.tray_client(client) { self.desktop.panel_requests.push((client, icon)); }
    }
    pub(super) fn dismiss_tray(&mut self, out: &mut Vec<Delivery>) {
        if let Some(i) = self.windows.iter().position(|w| w.tray) {
            out.push(Self::delivery(&self.windows[i], 0, Message::Closed));
            self.remove(i, out);
        }
    }
    fn press_tray(&mut self, id: Option<u32>, x: i32, out: &mut Vec<Delivery>) {
        if self.explicit_tray_panels() {
            let previous = self.desktop.panel_wanted;
            self.dismiss_tray(out);
            self.desktop.panel_wanted = id.filter(|icon| Some(*icon) != previous);
            self.desktop.tray_pressed.clear();
            if self.desktop.panel_wanted.is_none() { return; }
        }
        if let Some(id) = id && self.desktop.tray_pressed.len() < MAX_TRAY_ICONS {
            self.desktop.tray_pressed.push(id);
            self.desktop.tray_anchor = x;
        }
    }
    /// Where a tray panel this wide opens: above the last press, inside the screen.
    pub(super) fn tray_panel_x(&self, frame_w: u32) -> i32 {
        let most = (self.screen.width() as i32 - frame_w as i32 - 4).max(4);
        (self.desktop.tray_anchor - frame_w as i32 / 2).clamp(4, most).min((self.screen.width() as i32 - frame_w as i32).max(0))
    }
    /// This client's windows are the tray's panels: they open above the tray and have no taskbar button.
    pub fn set_tray_client(&mut self, client: Client) {
        if self.desktop.tray_clients.len() < MAX_WINDOWS {
            self.desktop.tray_clients.push(client);
        }
    }
    pub(super) fn tray_client(&self, client: Client) -> bool {
        self.desktop.tray_clients.contains(&client)
    }

    pub(super) fn desktop_bottom(&self) -> u32 {
        self.screen
            .height()
            .saturating_sub(if self.text_seat.mobile { 0 } else { TASKBAR_H })
    }

    pub fn set_background(&mut self, color: Option<u32>) {
        self.desktop.background = color;
        self.desktop.wallpaper = None;
        self.add_damage(self.screen.bounds());
    }

    /// Scale once on selection. Compositing thereafter uses the normal cached canvas path.
    pub fn set_wallpaper(&mut self, width: u32, height: u32, pixels: &[u32], fill: bool) -> bool {
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) != pixels.len() as u64
        {
            return false;
        }
        let sw = u64::from(self.screen.width());
        let sh = u64::from(self.screen.height());
        let w = u64::from(width);
        let h = u64::from(height);
        let width_limited = (sw * h <= sh * w) != fill;
        let (draw_w, draw_h) = if width_limited {
            (sw, (sw * h / w).max(1))
        } else {
            ((sh * w / h).max(1), sh)
        };
        let Ok(mut canvas) = Canvas::new(sw as u32, sh as u32) else {
            return false;
        };
        let dx = (sw as i64 - draw_w as i64) / 2;
        let dy = (sh as i64 - draw_h as i64) / 2;
        let target = canvas.pixels_mut();
        for y in 0..sh {
            let v = y as i64 - dy;
            if v < 0 || v as u64 >= draw_h {
                continue;
            }
            let row = (v as u64 * h / draw_h * w) as usize;
            for x in 0..sw {
                let u = x as i64 - dx;
                if u >= 0 && (u as u64) < draw_w {
                    target[(y * sw + x) as usize] = pixels[row + (u as u64 * w / draw_w) as usize];
                }
            }
        }
        self.desktop.wallpaper = Some(canvas);
        self.add_damage(self.screen.bounds());
        true
    }
    /// The time zone the taskbar's clock shows, by its IANA name, summer time included. False, changing nothing, for
    /// a name that isn't one. Until this is called the clock shows UTC.
    pub fn set_time_zone(&mut self, name: &str) -> bool {
        let Some(zone) = crate::timezone::zone(name) else { return false };
        self.desktop.zone = Some(zone);
        self.set_wall_time(self.desktop.seconds);
        true
    }
    /// A 12-hour clock (`1:05 PM`) rather than a 24-hour one (`13:05`), on the taskbar and the status bar.
    pub fn set_twelve_hour(&mut self, twelve_hour: bool) {
        if self.desktop.twelve_hour != twelve_hour {
            self.desktop.twelve_hour = twelve_hour;
            self.text_seat.shell.twelve_hour = twelve_hour;
            self.damage_desktop();
            if self.text_seat.mobile {
                self.add_damage(self.status_layout().bar);
            }
        }
    }
    /// Seconds on the OS wall clock, in UTC. None means the platform has no valid wall clock.
    pub fn set_wall_time(&mut self, seconds: Option<u64>) {
        self.desktop.seconds = seconds;
        let minute = seconds.map(|s| {
            let offset = self.desktop.zone.map_or(0, |zone| zone.offset_at(s as i64));
            (s as i64 + offset as i64).div_euclid(60).rem_euclid(24 * 60) as u64
        });
        if self.desktop.minute != minute {
            self.desktop.minute = minute;
            self.damage_desktop();
        }
    }
    pub(super) fn damage_desktop(&mut self) {
        if !self.text_seat.mobile {
            self.add_damage(Rect::new(
                0,
                self.screen.height() as i32 - TASKBAR_H as i32,
                self.screen.width(),
                TASKBAR_H,
            ));
        }
        if !self.desktop.switcher.is_empty() {
            self.add_damage(self.screen.bounds());
        }
    }
    fn activate_window(&mut self, root: u32, out: &mut Vec<Delivery>) {
        // Return to the most recently raised window of the app, including modeless dialogs.
        let owner = self.windows.iter().find(|w| w.id == root).map(|w| w.owner);
        if let Some(id) = self
            .windows
            .iter()
            .rfind(|w| {
                !w.popup
                    && self
                        .windows
                        .iter()
                        .find(|root| root.id == self.root_of(w.id))
                        .is_some_and(|root| Some(root.owner) == owner)
            })
            .map(|w| w.id)
        {
            let id = self.input_window(id);
            self.raise(id);
            self.set_focus(Some(id), out);
        }
    }
    pub(super) fn cycle_apps(&mut self, reverse: bool, modifier: u8, out: &mut Vec<Delivery>) {
        self.dismiss_popup(out);
        let starting = self.desktop.switcher.is_empty();
        if starting {
            let mut order: Vec<u32> = Vec::new();
            for w in self.windows.iter().rev().filter(|w| !w.popup && !self.tray_client(w.owner)) {
                let root = self.root_of(w.id);
                let owner = self.windows.iter().find(|w| w.id == root).map(|w| w.owner);
                if !order.iter().any(|id| {
                    self.windows
                        .iter()
                        .any(|w| w.id == *id && Some(w.owner) == owner)
                }) {
                    order.push(root);
                }
            }
            self.desktop.switcher = order;
            self.desktop.selected = 0;
            self.desktop.modifier = modifier;
        }
        let count = self.desktop.switcher.len();
        if count != 0 {
            self.desktop.selected = if starting && self.focus.is_none() {
                if reverse { count - 1 } else { 0 }
            } else {
                (self.desktop.selected + if reverse { count - 1 } else { 1 }) % count
            };
            self.add_damage(self.screen.bounds());
        }
    }
    pub(super) fn finish_switch(&mut self, commit: bool, out: &mut Vec<Delivery>) {
        let id = self.desktop.switcher.get(self.desktop.selected).copied();
        if self.desktop.switcher.is_empty() {
            return;
        }
        self.desktop.switcher.clear();
        self.add_damage(self.screen.bounds());
        if commit && let Some(id) = id {
            self.activate_window(id, out);
        }
    }
    pub(super) fn desktop_pointer(
        &mut self,
        x: i32,
        y: i32,
        down: bool,
        out: &mut Vec<Delivery>,
    ) -> bool {
        if !self.desktop.switcher.is_empty() && down && !self.down {
            let layout = switch_layout(self.screen.bounds(), self.desktop.switcher.len());
            if layout.panel.contains(x, y) {
                if let Some(index) = layout.hit(x, y, self.desktop.switcher.len()) {
                    self.desktop.selected = index;
                }
                self.finish_switch(true, out);
                self.down = down;
                return true;
            }
        }
        if self.text_seat.mobile
            || self.capture.is_some()
            || self.drag.is_some()
            || self.resize.is_some()
            || y < self.screen.height() as i32 - TASKBAR_H as i32
        {
            return false;
        }
        if down && !self.down {
            self.finish_switch(false, out);
            self.dismiss_popup(out);
            let bounds = self.screen.bounds();
            if let Some(index) = (0..self.desktop.tray.len()).find(|i| {
                let r = tray_rect(bounds, *i);
                Rect::new(r.x - 3, r.y - 3, r.w + 6, r.h + 6).contains(x, y)
            }) {
                self.press_tray(Some(self.desktop.tray[index].0), x, out);
                self.down = down;
                return true;
            }
            let clock = clock_width(self.desktop.twelve_hour);
            if self.desktop.clock_pressable && x >= bounds.w as i32 - clock as i32 - 4 {
                self.press_tray(Some(CLOCK_PRESS), x, out);
                self.down = down;
                return true;
            }
            self.press_tray(None, x, out);
            if self.desktop.launcher && launcher_rect(bounds, clock).contains(x, y) {
                self.launcher_wanted = true;
                self.down = down;
                return true;
            }
            let tray = tray_width(self.desktop.tray.len());
            let entries = apps(&self.windows, &self.desktop.tray_clients);
            let id = entries
                .iter()
                .enumerate()
                .find(|(i, _)| task_rect(bounds, tray, clock + if self.desktop.launcher { LAUNCHER_W } else { 0 }, *i, entries.len()).contains(x, y))
                .map(|(_, w)| w.id);
            if let Some(id) = id {
                self.activate_window(id, out);
            }
        }
        self.down = down;
        true
    }
}
pub(super) fn paint(
    windows: &[Window],
    focus: Option<u32>,
    seat: &text_input::TextSeat,
    desktop: &Desktop,
    c: &mut impl Painter,
) {
    let bounds = c.bounds();
    if !seat.mobile {
        let bar = Rect::new(0, bounds.h as i32 - TASKBAR_H as i32, bounds.w, TASKBAR_H);
        bevel(c, bar, Theme::FACE, false);
        // Only icons a status program supplied: no pretend services or inert controls.
        let tray = tray_width(desktop.tray.len());
        for (i, (_, icon)) in desktop.tray.iter().enumerate() {
            let r = tray_rect(bounds, i);
            c.blit(icon, r.x, r.y);
        }
        c.fill(Rect::new(tray as i32, bar.y + 5, 1, 22), Theme::SHADOW);
        c.fill(Rect::new(tray as i32 + 1, bar.y + 5, 1, 22), Theme::LIGHT);
        let entries = apps(windows, &desktop.tray_clients);
        let mut active = windows.iter().find(|w| Some(w.id) == focus);
        while let Some(parent) = active.and_then(|w| w.parent) {
            active = windows.iter().find(|w| w.id == parent);
        }
        let active_owner = active.map(|w| w.owner);
        for (i, w) in entries.iter().enumerate() {
            let r = task_rect(bounds, tray, clock_width(desktop.twelve_hour) + if desktop.launcher { LAUNCHER_W } else { 0 }, i, entries.len());
            let active = Some(w.owner) == active_owner;
            bevel(
                c,
                r,
                if active { Theme::PAPER } else { Theme::FACE },
                active,
            );
            if r.w >= 22 {
                desktop.icon(w.owner).paint(c, r.x + 4, r.y + 4);
            }
            if r.w > 30 {
                title(
                    c,
                    w,
                    r.x + 25,
                    r.y + 4,
                    Rect::new(r.x + 25, r.y + 2, r.w - 29, 20),
                );
            }
        }
        let width = clock_width(desktop.twelve_hour);
        if desktop.launcher {
            let r = launcher_rect(bounds, width);
            bevel(c, r, Theme::FACE, false);
            c.text(r.x + 8, r.y + 4, "Open", Theme::INK, r);
        }
        let clock = Rect::new(bounds.w as i32 - width as i32 - 4, bar.y + 5, width, 24);
        bevel(c, clock, Theme::FACE, true);
        let time = crate::status::clock_text(desktop.minute, desktop.twelve_hour);
        c.text(clock.x + 7, clock.y + 4, &time, Theme::INK, clock);
    }
    if desktop.switcher.is_empty() {
        return;
    }
    let count = desktop.switcher.len();
    let layout = switch_layout(bounds, count);
    bevel(c, layout.panel, Theme::FACE, false);
    for (i, id) in desktop.switcher.iter().enumerate() {
        let r = layout.entry(i);
        if i == desktop.selected {
            bevel(c, r, Theme::TAB, true);
        }
        if let Some(w) = windows.iter().find(|w| w.id == *id) {
            desktop
                .icon(w.owner)
                .paint(c, r.x + (r.w as i32 - 16) / 2, r.y + 8);
            let clip = Rect::new(r.x + 4, r.y + 36, r.w.saturating_sub(8), 20);
            let width = w
                .title_mask
                .as_ref()
                .map_or_else(
                    || w.title.chars().count() as u32 * crate::canvas::char_w() as u32,
                    |mask| mask.width,
                )
                .min(clip.w);
            title(c, w, clip.x + (clip.w - width) as i32 / 2, clip.y, clip);
        }
    }
}
