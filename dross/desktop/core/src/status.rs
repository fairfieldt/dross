//! The touch shell's status bar: the time, left of the panel's cutout, and the status tray's icons right of it (the
//! tray program draws them, as on the desktop's taskbar). A platform supplies the time as a `StatusSource`; the window
//! server asks it once a frame and repaints only when it changes.
use crate::canvas::Rect;

/// Where the status bar's time comes from. It is asked once a frame, so an answer must not block.
pub trait StatusSource {
    /// Seconds on the wall clock, as `Server::set_wall_time` takes them.
    fn wall_time(&mut self) -> Option<u64>;
}

/// A time that doesn't change, for tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FixedStatus {
    pub wall_time: Option<u64>,
}
impl StatusSource for FixedStatus {
    fn wall_time(&mut self) -> Option<u64> {
        self.wall_time
    }
}

/// The part of the panel a camera takes out of the top edge, centered, in compositor units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cutout {
    pub width: u32,
    pub height: u32,
}
impl Cutout {
    /// `WIDTHxHEIGHT` in panel pixels, as a profile writes it, in compositor units that cover all of it.
    pub fn parse(text: &str, scale: u32) -> Option<Self> {
        let (width, height) = text.split_once('x')?;
        let (width, height): (u32, u32) = (width.parse().ok()?, height.parse().ok()?);
        let scale = scale.max(1);
        Some(Self { width: width.div_ceil(scale), height: height.div_ceil(scale) })
    }
    pub fn rect(self, screen_width: u32) -> Rect {
        Rect::new((screen_width.saturating_sub(self.width) / 2) as i32, 0, self.width.min(screen_width), self.height)
    }
}

/// The clock's text for a minute of the day: `13:05`, or `1:05 PM` with a 12-hour clock, and `--:--` with no clock.
pub fn clock_text(minute: Option<u64>, twelve_hour: bool) -> alloc::string::String {
    let Some(minute) = minute else { return "--:--".into() };
    let (hour, minute) = (minute / 60 % 24, minute % 60);
    if twelve_hour {
        let half = if hour < 12 { "AM" } else { "PM" };
        alloc::format!("{}:{minute:02} {half}", (hour + 11) % 12 + 1)
    } else {
        alloc::format!("{hour:02}:{minute:02}")
    }
}
/// The most letters `clock_text` makes.
pub fn clock_chars(twelve_hour: bool) -> u32 {
    if twelve_hour { 8 } else { 5 }
}

/// The least a status bar is high.
pub const BAR_H: u32 = 32;
/// What the bar keeps clear at each side, for a panel's rounded corners.
pub const SIDE: u32 = 18;
const WELL_H: u32 = 22;
const GAP: u32 = 8;
/// The tray's icons are 16 pixels square, this far apart, as on the desktop's taskbar.
pub const TRAY_ICON: u32 = 16;
const TRAY_STEP: u32 = 22;

/// Where the status bar's parts go. The time is left of the cutout and the tray right of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusLayout {
    pub bar: Rect,
    /// The recessed well the time is in.
    pub time: Rect,
    /// The status tray's icons, the first `tray_shown` of them in order from the left (`tray_icon`).
    pub tray: Rect,
    pub tray_shown: u32,
}
impl StatusLayout {
    /// `char_w` is the width of one letter of the shell's font. `tray` is how many icons the status tray has: as many
    /// as fit between the cutout and the bar's right side are shown.
    pub fn new(width: u32, cutout: Cutout, char_w: u32, twelve_hour: bool, tray: u32) -> Self {
        let height = BAR_H.max(cutout.height);
        let bar = Rect::new(0, 0, width, height);
        let middle = |h: u32| (height.saturating_sub(h) / 2) as i32;
        let time = Rect::new(SIDE as i32, middle(WELL_H), clock_chars(twelve_hour) * char_w + 14, WELL_H);
        let right = width.saturating_sub(SIDE) as i32;
        // Right of the cutout, or of the time where there is none.
        let left = (cutout.rect(width).x + cutout.rect(width).w as i32).max(time.x + time.w as i32) + GAP as i32;
        let room = (right - left + (TRAY_STEP - TRAY_ICON) as i32).max(0) as u32;
        let tray_shown = tray.min(room / TRAY_STEP);
        let tray_w = (tray_shown * TRAY_STEP).saturating_sub(TRAY_STEP - TRAY_ICON);
        let tray = Rect::new(right - tray_w as i32, middle(TRAY_ICON), tray_w, if tray_shown == 0 { 0 } else { TRAY_ICON });
        Self { bar, time, tray, tray_shown }
    }
    /// Where the tray's icon `index` (from the left) is, if it's shown.
    pub fn tray_icon(&self, index: usize) -> Option<Rect> {
        (index < self.tray_shown as usize)
            .then(|| Rect::new(self.tray.x + (index as u32 * TRAY_STEP) as i32, self.tray.y, TRAY_ICON, TRAY_ICON))
    }
    /// Every part that draws something.
    pub fn parts(&self) -> impl Iterator<Item = Rect> {
        [Some(self.time), Some(self.tray).filter(|t| t.w > 0)].into_iter().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_twelve_hour_clock_says_am_and_pm() {
        let at = |hour: u64, minute: u64| Some(hour * 60 + minute);
        for (time, twelve, text) in [
            (at(0, 0), true, "12:00 AM"),
            (at(0, 5), true, "12:05 AM"),
            (at(9, 30), true, "9:30 AM"),
            (at(11, 59), true, "11:59 AM"),
            (at(12, 0), true, "12:00 PM"),
            (at(13, 5), true, "1:05 PM"),
            (at(23, 59), true, "11:59 PM"),
            (at(0, 0), false, "00:00"),
            (at(13, 5), false, "13:05"),
            (None, true, "--:--"),
            (None, false, "--:--"),
        ] {
            assert_eq!(clock_text(time, twelve), text);
            assert!(text.len() as u32 <= clock_chars(twelve));
        }
    }

    #[test]
    fn the_time_well_fits_a_twelve_hour_clock() {
        let cutout = Cutout::default();
        let well = |twelve| StatusLayout::new(400, cutout, 8, twelve, 0).time;
        assert_eq!(well(false).w, 5 * 8 + 14);
        assert_eq!(well(true).w, 8 * 8 + 14);
    }
}
