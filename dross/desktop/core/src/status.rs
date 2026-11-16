//! What the touch shell's status bar shows, and where it comes from. A platform supplies a
//! `StatusSource`; the window server asks it once a frame and repaints only when an answer changes.
//! A source that doesn't know says `None`, and the bar leaves that item out.
use crate::canvas::Rect;

/// The most bars a Wi-Fi signal shows.
pub const WIFI_BARS: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wifi {
    /// The radio is off, or there is no network.
    Off,
    /// Associated, with a signal of 0 to `WIFI_BARS` bars.
    Connected(u8),
}
impl Wifi {
    /// A fixed state as a profile writes it: `off`, or a number of bars.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "off" => Some(Self::Off),
            bars => bars.parse().ok().filter(|bars| *bars <= WIFI_BARS).map(Self::Connected),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    /// 0 to 100.
    pub percent: u8,
    pub charging: bool,
}
impl Battery {
    /// A fixed state as a profile writes it: a percentage, with `+` after it while charging.
    pub fn parse(text: &str) -> Option<Self> {
        let (number, charging) = match text.strip_suffix('+') {
            Some(number) => (number, true),
            None => (text, false),
        };
        let percent = number.parse().ok().filter(|percent| *percent <= 100)?;
        Some(Self { percent, charging })
    }
}

/// What a platform's status service tells the window server, a line a message: `battery=80+`, `wifi=3`, `wifi=off`,
/// and `battery=-` or `wifi=-` for one it can't read now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    Wifi(Option<Wifi>),
    Battery(Option<Battery>),
}
impl Report {
    pub fn parse(line: &str) -> Option<Self> {
        let (name, value) = line.trim_end().split_once('=')?;
        let unknown = value == "-";
        match name {
            "wifi" if unknown => Some(Self::Wifi(None)),
            "wifi" => Wifi::parse(value).map(|wifi| Self::Wifi(Some(wifi))),
            "battery" if unknown => Some(Self::Battery(None)),
            "battery" => Battery::parse(value).map(|battery| Self::Battery(Some(battery))),
            _ => None,
        }
    }
}

/// Where the status bar's values come from. Each is asked once a frame, so an answer must not block.
pub trait StatusSource {
    /// Seconds on the wall clock, as `Server::set_wall_time` takes them.
    fn wall_time(&mut self) -> Option<u64>;
    fn wifi(&mut self) -> Option<Wifi>;
    fn battery(&mut self) -> Option<Battery>;
}

/// Values that don't change, for a profile with no radio or battery to ask: QEMU, and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FixedStatus {
    pub wall_time: Option<u64>,
    pub wifi: Option<Wifi>,
    pub battery: Option<Battery>,
}
impl StatusSource for FixedStatus {
    fn wall_time(&mut self) -> Option<u64> {
        self.wall_time
    }
    fn wifi(&mut self) -> Option<Wifi> {
        self.wifi
    }
    fn battery(&mut self) -> Option<Battery> {
        self.battery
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
pub(crate) const WIFI_W: u32 = 19;
pub(crate) const BATTERY_W: u32 = 24;
const GAP: u32 = 8;
/// The tray's icons are 16 pixels square, this far apart, as on the desktop's taskbar.
pub const TRAY_ICON: u32 = 16;
const TRAY_STEP: u32 = 22;

/// Where the status bar's parts go. The time is left of the cutout and the rest right of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusLayout {
    pub bar: Rect,
    /// The recessed well the time is in.
    pub time: Rect,
    pub wifi: Option<Rect>,
    /// The battery's picture, and its percentage after it.
    pub battery: Option<(Rect, Rect)>,
    /// The status tray's icons, the first `tray_shown` of them in order from the left (`tray_icon`).
    pub tray: Rect,
    pub tray_shown: u32,
}
impl StatusLayout {
    /// `char_w` is the width of one letter of the shell's font. `percent` is the battery's, if it has one to show.
    /// `tray` is how many icons the status tray has: as many as fit between the cutout and the rest are shown.
    pub fn new(width: u32, cutout: Cutout, char_w: u32, twelve_hour: bool, wifi: bool, percent: Option<u8>, tray: u32) -> Self {
        let height = BAR_H.max(cutout.height);
        let bar = Rect::new(0, 0, width, height);
        let middle = |h: u32| (height.saturating_sub(h) / 2) as i32;
        let time = Rect::new(SIDE as i32, middle(WELL_H), clock_chars(twelve_hour) * char_w + 14, WELL_H);
        let mut right = width.saturating_sub(SIDE) as i32;
        let battery = percent.map(|percent| {
            let digits = if percent >= 100 { 4 } else if percent >= 10 { 3 } else { 2 };
            let text = Rect::new(right - (digits * char_w) as i32, middle(16), digits * char_w, 16);
            let picture = Rect::new(text.x - 4 - BATTERY_W as i32, middle(12), BATTERY_W, 12);
            right = picture.x - GAP as i32;
            (picture, text)
        });
        let wifi = wifi.then(|| Rect::new(right - WIFI_W as i32, middle(14), WIFI_W, 14));
        if let Some(wifi) = wifi {
            right = wifi.x - GAP as i32;
        }
        // Right of the cutout, or of the time where there is none.
        let left = (cutout.rect(width).x + cutout.rect(width).w as i32).max(time.x + time.w as i32) + GAP as i32;
        let room = (right - left + (TRAY_STEP - TRAY_ICON) as i32).max(0) as u32;
        let tray_shown = tray.min(room / TRAY_STEP);
        let tray_w = (tray_shown * TRAY_STEP).saturating_sub(TRAY_STEP - TRAY_ICON);
        let tray = Rect::new(right - tray_w as i32, middle(TRAY_ICON), tray_w, if tray_shown == 0 { 0 } else { TRAY_ICON });
        Self { bar, time, wifi, battery, tray, tray_shown }
    }
    /// Where the tray's icon `index` (from the left) is, if it's shown.
    pub fn tray_icon(&self, index: usize) -> Option<Rect> {
        (index < self.tray_shown as usize)
            .then(|| Rect::new(self.tray.x + (index as u32 * TRAY_STEP) as i32, self.tray.y, TRAY_ICON, TRAY_ICON))
    }
    /// Every part that draws something.
    pub fn parts(&self) -> impl Iterator<Item = Rect> {
        [Some(self.time), self.wifi, self.battery.map(|b| b.0), self.battery.map(|b| b.1), Some(self.tray).filter(|t| t.w > 0)]
            .into_iter()
            .flatten()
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
        let well = |twelve| StatusLayout::new(400, cutout, 8, twelve, false, None, 0).time;
        assert_eq!(well(false).w, 5 * 8 + 14);
        assert_eq!(well(true).w, 8 * 8 + 14);
    }
}
