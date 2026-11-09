//! Desktop chrome shares the window server's ownership, modal routing and theme.
use super::*;
pub(super) const TASKBAR_H: u32 = 32;
const TRAY_W: u32 = 36;
const CLOCK_W: u32 = 64;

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
    pub switcher: Vec<u32>,
    pub selected: usize,
    pub modifier: u8,
    pub minute: Option<u64>,
    pub icons: Vec<(Client, AppIcon)>,
}
fn apps(windows: &[Window]) -> Vec<&Window> {
    // A dialog belongs to its top-level application. Popups never get a button.
    let mut result: Vec<&Window> = Vec::new();
    let mut roots: Vec<_> = windows
        .iter()
        .filter(|w| !w.popup && w.parent.is_none())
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
fn task_rect(bounds: Rect, index: usize, count: usize) -> Rect {
    let available = bounds.w.saturating_sub(TRAY_W + CLOCK_W + 12);
    let width = (available / count.max(1) as u32).min(168);
    Rect::new(
        (TRAY_W + 6 + width * index as u32) as i32,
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

    pub(super) fn desktop_bottom(&self) -> u32 {
        self.screen
            .height()
            .saturating_sub(if self.text_seat.mobile { 0 } else { TASKBAR_H })
    }

    /// Seconds on the OS wall clock. None means the platform has no valid wall clock.
    pub fn set_wall_time(&mut self, seconds: Option<u64>) {
        let minute = seconds.map(|s| s / 60);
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
            for w in self.windows.iter().rev().filter(|w| !w.popup) {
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
            let entries = apps(&self.windows);
            let id = entries
                .iter()
                .enumerate()
                .find(|(i, _)| task_rect(self.screen.bounds(), *i, entries.len()).contains(x, y))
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
        // Empty tray reservation: no pretend services or inert controls.
        c.fill(Rect::new(TRAY_W as i32, bar.y + 5, 1, 22), Theme::SHADOW);
        c.fill(Rect::new(TRAY_W as i32 + 1, bar.y + 5, 1, 22), Theme::LIGHT);
        let entries = apps(windows);
        let mut active = windows.iter().find(|w| Some(w.id) == focus);
        while let Some(parent) = active.and_then(|w| w.parent) {
            active = windows.iter().find(|w| w.id == parent);
        }
        let active_owner = active.map(|w| w.owner);
        for (i, w) in entries.iter().enumerate() {
            let r = task_rect(bounds, i, entries.len());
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
        let clock = Rect::new(bounds.w as i32 - CLOCK_W as i32 - 4, bar.y + 5, CLOCK_W, 24);
        bevel(c, clock, Theme::FACE, true);
        let time = desktop
            .minute
            .map(|m| alloc::format!("{:02}:{:02}", m / 60 % 24, m % 60));
        c.text(
            clock.x + 7,
            clock.y + 4,
            time.as_deref().unwrap_or("--:--"),
            Theme::INK,
            clock,
        );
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
