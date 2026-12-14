// SPDX-License-Identifier: GPL-2.0-only
//! Oscar Watch UI state machine and 416x416 round-AMOLED renderer:
//! - Watch Face (analog chronograph + digital RTC + battery arc + hardware status + launcher pill)
//! - Apple Watch-style vertical honeycomb app launcher (watchOS 10+ 13-icon 3-4-3-2-1 hexagonal grid
//!   with circular-bezel perspective scaling, smooth vertical scroll, and touch + 3-button navigation)
//! - 12 Watch & Hardware Apps: Stopwatch, Haptics (PM660 ERM), Battery (PM660 FG Gen3), Wi-Fi,
//!   Bluetooth 5.0 (WCN3990 Headset + Keyboard + SSP), GPS (QMI LOC), Voice AI (ChatGPT Realtime),
//!   Touch (Raydium), Hardware (Fossil Gen 6 case visualizer), Display/Flashlight (AMOLED), Audio, System.

use alloc::{format, string::String, vec::Vec};
use hoki_hw::{
    bt_watch::{BtDeviceClass, BtDeviceInfo, BtState, BtTelemetry, BtTransport},
    chatgpt_voice::{AudioRoute, ChatState, ChatStatus},
    gnss_client::{
        GPS_STATE_BOOTING, GPS_STATE_FAILED, GPS_STATE_FIX, GPS_STATE_OFF, GPS_STATE_SEARCHING,
        GPS_STATE_STARTING, GpsSnapshot,
    },
    protocol::{
        AudioTelemetry, ButtonId, HapticPattern, InputEvent, PmicTelemetry, WifiLinkStage,
        WifiTelemetry,
    },
};
use noto_sans_mono_bitmap::{FontWeight, RasterHeight};

use crate::{
    gfx::{Surface, WATCH_CENTER, WATCH_SIZE, rgb},
    math::{CivilTime, sin_f32, sqrt_f32},
};

// Oscar Watch AMOLED palette (pure #000000 background + vibrant jewel accents)
const BG_BLACK: u32 = rgb(0, 0, 0);
const CARD_DARK: u32 = rgb(24, 26, 31);
const CARD_HI: u32 = rgb(44, 48, 58);
const TEXT_WHITE: u32 = rgb(248, 250, 252);
const TEXT_MUTED: u32 = rgb(148, 156, 170);
const TEXT_DIM: u32 = rgb(92, 99, 112);

const ACCENT_ORANGE: u32 = rgb(255, 112, 42);
const ACCENT_GREEN: u32 = rgb(46, 213, 115);
const ACCENT_EMERALD: u32 = rgb(16, 185, 129);
const ACCENT_CYAN: u32 = rgb(36, 198, 240);
const ACCENT_SKY: u32 = rgb(24, 180, 250);
const ACCENT_BLUE: u32 = rgb(56, 132, 255);
const ACCENT_PURPLE: u32 = rgb(168, 92, 255);
const ACCENT_YELLOW: u32 = rgb(255, 204, 38);
const ACCENT_RED: u32 = rgb(255, 71, 87);

pub const LAUNCHER_SCROLL_MIN: f32 = -48.0;
pub const LAUNCHER_SCROLL_MAX: f32 = 64.0;

/// Top-level watch screens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    WatchFace,
    Launcher,
    Stopwatch,
    Haptics,
    Battery,
    Wifi,
    Bluetooth,
    Gps,
    ChatGpt,
    Touch,
    Hardware,
    DisplayTest,
    Mic,
    System,
}

/// App entries in the watchOS 10+ vertical honeycomb launcher (13 icons in 3-4-3-2-1 hex grid).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchAppId {
    WatchFace,
    Stopwatch,
    Haptics,
    Battery,
    Wifi,
    Bluetooth,
    Gps,
    Mic,
    ChatGpt,
    Touch,
    Hardware,
    DisplayTest,
    System,
}

pub const LAUNCHER_APPS: [WatchAppId; 13] = [
    // Row 0 (3)
    WatchAppId::WatchFace,
    WatchAppId::Stopwatch,
    WatchAppId::Haptics,
    // Row 1 (4)
    WatchAppId::Battery,
    WatchAppId::Wifi,
    WatchAppId::Bluetooth,
    WatchAppId::Gps,
    // Row 2 (3) — ChatGpt hero in center
    WatchAppId::Mic,
    WatchAppId::ChatGpt,
    WatchAppId::Touch,
    // Row 3 (2)
    WatchAppId::Hardware,
    WatchAppId::DisplayTest,
    // Row 4 (1)
    WatchAppId::System,
];

impl WatchAppId {
    pub const fn title(self) -> &'static str {
        match self {
            Self::WatchFace => "Watch",
            Self::Stopwatch => "Timer",
            Self::Haptics => "Haptics",
            Self::Battery => "Battery",
            Self::Wifi => "Wi-Fi",
            Self::Bluetooth => "BT 5.0",
            Self::Gps => "GPS",
            Self::ChatGpt => "Voice AI",
            Self::Touch => "Touch",
            Self::Hardware => "HW/Radio",
            Self::DisplayTest => "Display",
            Self::Mic => "Audio",
            Self::System => "System",
        }
    }

    pub const fn color(self) -> u32 {
        match self {
            Self::WatchFace => rgb(36, 38, 44),
            Self::Stopwatch => ACCENT_ORANGE,
            Self::Haptics => ACCENT_PURPLE,
            Self::Battery => ACCENT_GREEN,
            Self::Wifi => ACCENT_SKY,
            Self::Bluetooth => ACCENT_BLUE,
            Self::Gps => ACCENT_GREEN,
            Self::ChatGpt => ACCENT_EMERALD,
            Self::Touch => ACCENT_CYAN,
            Self::Hardware => rgb(72, 118, 220),
            Self::DisplayTest => ACCENT_YELLOW,
            Self::Mic => ACCENT_RED,
            Self::System => rgb(88, 96, 112),
        }
    }

    pub const fn screen(self) -> Screen {
        match self {
            Self::WatchFace => Screen::WatchFace,
            Self::Stopwatch => Screen::Stopwatch,
            Self::Haptics => Screen::Haptics,
            Self::Battery => Screen::Battery,
            Self::Wifi => Screen::Wifi,
            Self::Bluetooth => Screen::Bluetooth,
            Self::Gps => Screen::Gps,
            Self::ChatGpt => Screen::ChatGpt,
            Self::Touch => Screen::Touch,
            Self::Hardware => Screen::Hardware,
            Self::DisplayTest => Screen::DisplayTest,
            Self::Mic => Screen::Mic,
            Self::System => Screen::System,
        }
    }
}

/// Side-effect requested by the UI for the native daemon loop to execute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchAction {
    PlayHaptic { pattern: HapticPattern, strength_pct: u8 },
    Reboot { bootloader: bool },
    SetAudioCapture { active: bool },
    SetAudioListen { armed: bool },
    ResetAudioWake,
    PlayChime,
    SetBrightness { pct: u8 },
    // Wi-Fi
    WifiScan,
    WifiTestHttp,
    WifiDisconnect,
    // Bluetooth
    BtScan { start: bool },
    BtConnect { index: usize },
    BtConfirmPasskey { accept: bool },
    // GPS
    GpsSetActive { active: bool },
    // ChatGPT Voice AI
    ChatStartLogin,
    ChatCancelLogin,
    ChatSetVoice { active: bool },
    ChatSetRoute(AudioRoute),
}

/// Computed circle position and radius for one honeycomb icon on screen.
#[derive(Clone, Copy, Debug)]
pub struct HoneycombItem {
    pub app: WatchAppId,
    pub index: usize,
    pub cx: f32,
    pub cy: f32,
    pub radius: f32,
}

/// 13-icon equilateral vertical hexagonal grid offsets (rows of 3-4-3-2-1, dx=68, dy=59).
const HONEYCOMB_SLOTS: [(f32, f32); 13] = [
    // Row 0 (3)
    (-68.0, -118.0),
    (0.0, -118.0),
    (68.0, -118.0),
    // Row 1 (4)
    (-102.0, -59.0),
    (-34.0, -59.0),
    (34.0, -59.0),
    (102.0, -59.0),
    // Row 2 (3)
    (-68.0, 0.0),
    (0.0, 0.0),
    (68.0, 0.0),
    // Row 3 (2)
    (-34.0, 59.0),
    (34.0, 59.0),
    // Row 4 (1)
    (0.0, 118.0),
];

/// Compute watchOS 10+ vertical hexagonal honeycomb layout (13 icons, 3-4-3-2-1) with smooth
/// vertical scroll and circular-bezel perspective scaling inside the 416px dial.
pub fn honeycomb_layout(scroll_y: f32) -> Vec<HoneycombItem> {
    let clamped_scroll = scroll_y.clamp(LAUNCHER_SCROLL_MIN, LAUNCHER_SCROLL_MAX);
    let mut items = Vec::with_capacity(LAUNCHER_APPS.len());
    for (idx, (&app, &(ox, oy))) in LAUNCHER_APPS.iter().zip(HONEYCOMB_SLOTS.iter()).enumerate() {
        let raw_x = WATCH_CENTER + ox;
        let raw_y = WATCH_CENTER - 10.0 + oy - clamped_scroll;
        let dx = raw_x - WATCH_CENTER;
        let dy = raw_y - WATCH_CENTER;
        let dist = sqrt_f32(dx * dx + dy * dy);
        // Smooth circular-edge perspective scaling: 30px at center, gracefully tapered near rim.
        let norm = (dist / 195.0).clamp(0.0, 1.0);
        let scale = 1.0 - 0.30 * norm * norm;
        let pull = 1.0 - 0.14 * norm * norm;
        items.push(HoneycombItem {
            app,
            index: idx,
            cx: WATCH_CENTER + dx * pull,
            cy: WATCH_CENTER + dy * pull,
            radius: 30.0 * scale,
        });
    }
    items
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TouchContact {
    pub active: bool,
    pub x: u16,
    pub y: u16,
    pub pressure: u16,
}

/// Complete Oscar smartwatch UI state.
pub struct WatchState {
    pub screen: Screen,
    pub telemetry: PmicTelemetry,
    pub audio: AudioTelemetry,
    pub uptime_ms: u64,
    pub gpio_hw: bool,
    pub touch_hw: bool,
    pub touch_bus: u8,

    // Physical button live state [Top, Crown, Bottom, Fn1]
    pub buttons_down: [bool; 4],
    pub button_press_count: [u32; 4],

    // Launcher state
    pub launcher_focus: usize,
    pub launcher_scroll: f32,
    drag_start_y: Option<f32>,
    drag_moved: bool,

    // Stopwatch state
    pub sw_running: bool,
    pub sw_elapsed_ms: u64,

    // Haptics demo state
    pub haptic_focus: usize,
    pub haptic_last: HapticPattern,
    pub haptic_anim_ms: u32,

    // Touch visualizer & finger paint state
    pub contacts: [TouchContact; 2],
    pub paint_points: Vec<(u16, u16, u8)>, // (x, y, slot)

    // Display test mode (0=White, 1=NightRed, 2=ColorBars, 3=BezelGrid, 4=OledBlack) + DSI0 brightness %
    pub display_mode: u8,
    pub brightness_pct: u8,
    pub brightness_hw: bool,

    // System screen focus (0=Fastboot, 1=Reboot, 2=Back)
    pub system_focus: usize,

    // Wi-Fi app state
    pub wifi: WifiTelemetry,

    // Bluetooth app state
    pub bt: BtTelemetry,
    pub bt_devices: Vec<BtDeviceInfo>,
    pub bt_selected: usize,

    // GPS app state
    pub gps: GpsSnapshot,

    // ChatGPT Voice AI app state
    pub chat: ChatStatus,
}

impl Default for WatchState {
    fn default() -> Self {
        Self::new()
    }
}

impl WatchState {
    pub fn new() -> Self {
        Self {
            screen: Screen::WatchFace,
            telemetry: PmicTelemetry {
                rtc_epoch_secs: 1_797_070_170,
                soc_pct: 86,
                hw_present: false,
                charging: true,
                pon_keys: 0,
                vbatt_mv: 4165,
                ibatt_ma: -145,
                temp_deci_c: 294,
                haptics_count: 0,
                last_status: 0,
            },
            audio: AudioTelemetry {
                capture_on: true,
                listen_armed: true,
                dbfs_neg: 96,
                ..AudioTelemetry::default()
            },
            uptime_ms: 0,
            gpio_hw: false,
            touch_hw: false,
            touch_bus: 0,
            buttons_down: [false; 4],
            button_press_count: [0; 4],
            launcher_focus: 8, // Voice AI right in center initially
            launcher_scroll: 0.0,
            drag_start_y: None,
            drag_moved: false,
            sw_running: false,
            sw_elapsed_ms: 0,
            haptic_focus: 0,
            haptic_last: HapticPattern::Click,
            haptic_anim_ms: 0,
            contacts: [TouchContact::default(); 2],
            paint_points: Vec::new(),
            display_mode: 3, // Start on crisp Bezel Alignment Grid
            brightness_pct: 80,
            brightness_hw: false,
            system_focus: 0,
            wifi: WifiTelemetry::default(),
            bt: BtTelemetry::default(),
            bt_devices: Vec::new(),
            bt_selected: 0,
            gps: GpsSnapshot::default(),
            chat: ChatStatus::default(),
        }
    }

    pub fn update_telemetry(&mut self, t: PmicTelemetry) {
        self.telemetry = t;
    }

    pub fn update_audio(&mut self, a: AudioTelemetry) {
        self.audio = a;
    }

    pub fn update_wifi(&mut self, w: WifiTelemetry) {
        self.wifi = w;
    }

    pub fn update_bt(&mut self, b: BtTelemetry) {
        self.bt = b;
    }

    pub fn update_bt_devices(&mut self, devices: Vec<BtDeviceInfo>) {
        self.bt_devices = devices;
        if self.bt_devices.is_empty() {
            self.bt_selected = 0;
        } else if self.bt_selected >= self.bt_devices.len() {
            self.bt_selected = self.bt_devices.len() - 1;
        }
    }

    pub fn update_gps(&mut self, g: GpsSnapshot) {
        self.gps = g;
    }

    pub fn update_chat(&mut self, c: ChatStatus) {
        self.chat = c;
    }

    fn ensure_launcher_focus_visible(&mut self) {
        let (_, oy) = HONEYCOMB_SLOTS[self.launcher_focus % HONEYCOMB_SLOTS.len()];
        let visible_y = oy - self.launcher_scroll;
        if visible_y < -64.0 {
            self.launcher_scroll = (oy + 64.0).clamp(LAUNCHER_SCROLL_MIN, LAUNCHER_SCROLL_MAX);
        } else if visible_y > 64.0 {
            self.launcher_scroll = (oy - 64.0).clamp(LAUNCHER_SCROLL_MIN, LAUNCHER_SCROLL_MAX);
        }
    }

    fn bt_window_start(&self) -> usize {
        if self.bt_devices.len() <= 3 || self.bt_selected == 0 {
            0
        } else if self.bt_selected + 1 >= self.bt_devices.len() {
            self.bt_devices.len() - 3
        } else {
            self.bt_selected - 1
        }
    }

    fn gps_is_active(&self) -> bool {
        self.gps.fix
            || matches!(
                self.gps.state,
                GPS_STATE_BOOTING | GPS_STATE_STARTING | GPS_STATE_SEARCHING | GPS_STATE_FIX
            )
    }

    fn chat_voice_active(&self) -> bool {
        matches!(
            self.chat.state,
            ChatState::Connecting | ChatState::Listening | ChatState::Thinking | ChatState::Speaking
        )
    }

    pub fn tick_ms(&mut self, dt_ms: u64) {
        self.uptime_ms = self.uptime_ms.saturating_add(dt_ms);
        if self.sw_running {
            self.sw_elapsed_ms = self.sw_elapsed_ms.saturating_add(dt_ms);
        }
        if self.haptic_anim_ms > 0 {
            self.haptic_anim_ms = self.haptic_anim_ms.saturating_sub(dt_ms as u32);
        }
    }

    /// Handle one physical button or touchscreen event; returns optional hardware action.
    pub fn handle_input(&mut self, event: InputEvent) -> Option<WatchAction> {
        match event {
            InputEvent::Status { gpio_hw, touch_hw, touch_bus } => {
                self.gpio_hw = gpio_hw;
                self.touch_hw = touch_hw;
                self.touch_bus = touch_bus;
                None
            }
            InputEvent::Palm => {
                self.screen = Screen::WatchFace;
                None
            }
            InputEvent::Button { id, pressed } => {
                let idx = id as usize;
                self.buttons_down[idx] = pressed;
                if !pressed {
                    return None;
                }
                self.button_press_count[idx] = self.button_press_count[idx].saturating_add(1);
                self.handle_button_press(id)
            }
            InputEvent::TouchDown { slot, x, y, pressure } => {
                let s = (slot as usize).min(1);
                self.contacts[s] = TouchContact { active: true, x, y, pressure };
                if self.screen == Screen::Touch {
                    self.push_paint(x, y, slot);
                    // Clear pill at bottom center
                    if y >= 332 && (144..=272).contains(&x) {
                        self.paint_points.clear();
                        return Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 60 });
                    }
                    return None;
                }
                if self.screen == Screen::Launcher {
                    self.drag_start_y = Some(y as f32);
                    self.drag_moved = false;
                    return None;
                }
                self.handle_tap(x, y)
            }
            InputEvent::TouchMove { slot, x, y, pressure } => {
                let s = (slot as usize).min(1);
                self.contacts[s] = TouchContact { active: true, x, y, pressure };
                if self.screen == Screen::Touch {
                    self.push_paint(x, y, slot);
                } else if self.screen == Screen::Launcher
                    && let Some(prev_y) = self.drag_start_y
                {
                    let dy = prev_y - (y as f32);
                    if dy.abs() > 4.0 {
                        self.drag_moved = true;
                        self.launcher_scroll =
                            (self.launcher_scroll + dy).clamp(LAUNCHER_SCROLL_MIN, LAUNCHER_SCROLL_MAX);
                        self.drag_start_y = Some(y as f32);
                    }
                }
                None
            }
            InputEvent::TouchUp { slot } => {
                let s = (slot as usize).min(1);
                let last = self.contacts[s];
                self.contacts[s].active = false;
                if self.screen == Screen::Launcher && s == 0 {
                    let was_drag = self.drag_moved;
                    self.drag_start_y = None;
                    self.drag_moved = false;
                    if !was_drag {
                        return self.handle_launcher_tap(last.x, last.y);
                    }
                }
                None
            }
        }
    }

    fn push_paint(&mut self, x: u16, y: u16, slot: u8) {
        if self.paint_points.len() >= 384 {
            self.paint_points.remove(0);
        }
        self.paint_points.push((x, y, slot));
    }

    fn handle_button_press(&mut self, id: ButtonId) -> Option<WatchAction> {
        // Failsafe combo: pressing Top + Bottom together immediately reboots cleanly into lk2nd fastboot.
        if self.buttons_down[ButtonId::Top as usize] && self.buttons_down[ButtonId::Bottom as usize] {
            return Some(WatchAction::Reboot { bootloader: true });
        }
        // Crown always toggles between current app -> Launcher -> WatchFace.
        match (self.screen, id) {
            (Screen::WatchFace, ButtonId::Crown) => {
                self.screen = Screen::Launcher;
                Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 65 })
            }
            (Screen::WatchFace, ButtonId::Top) => {
                self.screen = Screen::Launcher;
                None
            }
            (Screen::WatchFace, ButtonId::Bottom) => {
                self.screen = Screen::Battery;
                None
            }
            (Screen::Launcher, ButtonId::Top) => {
                self.launcher_focus = (self.launcher_focus + LAUNCHER_APPS.len() - 1) % LAUNCHER_APPS.len();
                self.ensure_launcher_focus_visible();
                Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 50 })
            }
            (Screen::Launcher, ButtonId::Bottom) => {
                self.launcher_focus = (self.launcher_focus + 1) % LAUNCHER_APPS.len();
                self.ensure_launcher_focus_visible();
                Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 50 })
            }
            (Screen::Launcher, ButtonId::Crown) => {
                self.screen = LAUNCHER_APPS[self.launcher_focus].screen();
                Some(WatchAction::PlayHaptic { pattern: HapticPattern::Click, strength_pct: 75 })
            }
            (Screen::Stopwatch, ButtonId::Top) => {
                self.sw_running = !self.sw_running;
                Some(WatchAction::PlayHaptic { pattern: HapticPattern::Click, strength_pct: 70 })
            }
            (Screen::Stopwatch, ButtonId::Bottom) => {
                self.sw_running = false;
                self.sw_elapsed_ms = 0;
                Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 60 })
            }
            (Screen::Haptics, ButtonId::Top) => {
                self.haptic_focus = (self.haptic_focus + 4) % 5;
                self.trigger_focused_haptic()
            }
            (Screen::Haptics, ButtonId::Bottom) => {
                self.haptic_focus = (self.haptic_focus + 1) % 5;
                self.trigger_focused_haptic()
            }
            (Screen::DisplayTest, ButtonId::Top) => {
                self.brightness_pct = (self.brightness_pct.saturating_add(20)).min(100);
                Some(WatchAction::SetBrightness { pct: self.brightness_pct })
            }
            (Screen::DisplayTest, ButtonId::Bottom) => {
                self.brightness_pct = self.brightness_pct.saturating_sub(20).max(20);
                Some(WatchAction::SetBrightness { pct: self.brightness_pct })
            }
            (Screen::Mic, ButtonId::Top) => {
                let next = !self.audio.capture_on;
                self.audio.capture_on = next;
                Some(WatchAction::SetAudioCapture { active: next })
            }
            (Screen::Mic, ButtonId::Bottom) => {
                let next = !self.audio.listen_armed;
                self.audio.listen_armed = next;
                Some(WatchAction::SetAudioListen { armed: next })
            }
            (Screen::Wifi, ButtonId::Top) => Some(WatchAction::WifiScan),
            (Screen::Wifi, ButtonId::Bottom) => Some(WatchAction::WifiTestHttp),
            (Screen::Bluetooth, ButtonId::Top) => {
                if self.bt.confirm_active {
                    self.bt.confirm_active = false;
                    self.bt.passkey_active = false;
                    Some(WatchAction::BtConfirmPasskey { accept: true })
                } else if !self.bt_devices.is_empty() {
                    let len = self.bt_devices.len();
                    self.bt_selected = (self.bt_selected + len - 1) % len;
                    Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 50 })
                } else {
                    let start = !self.bt.scanning;
                    self.bt.scanning = start;
                    Some(WatchAction::BtScan { start })
                }
            }
            (Screen::Bluetooth, ButtonId::Bottom) => {
                if self.bt.confirm_active {
                    self.bt.confirm_active = false;
                    self.bt.passkey_active = false;
                    Some(WatchAction::BtConfirmPasskey { accept: false })
                } else if !self.bt_devices.is_empty() {
                    let len = self.bt_devices.len();
                    self.bt_selected = (self.bt_selected + 1) % len;
                    Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 50 })
                } else {
                    let start = !self.bt.scanning;
                    self.bt.scanning = start;
                    Some(WatchAction::BtScan { start })
                }
            }
            (Screen::Bluetooth, ButtonId::Crown) => {
                if !self.bt_devices.is_empty() && !self.bt.confirm_active {
                    Some(WatchAction::BtConnect { index: self.bt_selected })
                } else {
                    self.screen = Screen::Launcher;
                    Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 60 })
                }
            }
            (Screen::Gps, ButtonId::Top | ButtonId::Bottom) => {
                let next = !self.gps_is_active();
                self.gps.state = if next { GPS_STATE_SEARCHING } else { GPS_STATE_OFF };
                if !next {
                    self.gps.fix = false;
                }
                Some(WatchAction::GpsSetActive { active: next })
            }
            (Screen::ChatGpt, ButtonId::Top) => {
                if !self.chat.logged_in {
                    if self.chat.state == ChatState::WaitingForUser {
                        self.chat.state = ChatState::Idle;
                        Some(WatchAction::ChatCancelLogin)
                    } else {
                        self.chat.state = ChatState::RequestingCode;
                        Some(WatchAction::ChatStartLogin)
                    }
                } else {
                    let next = !self.chat_voice_active();
                    self.chat.state = if next { ChatState::Connecting } else { ChatState::Idle };
                    Some(WatchAction::ChatSetVoice { active: next })
                }
            }
            (Screen::ChatGpt, ButtonId::Bottom) => {
                if !self.chat.logged_in {
                    if matches!(self.chat.state, ChatState::WaitingForUser | ChatState::RequestingCode) {
                        self.chat.state = ChatState::Idle;
                        Some(WatchAction::ChatCancelLogin)
                    } else {
                        None
                    }
                } else {
                    let next = match self.chat.audio_route {
                        AudioRoute::Watch => AudioRoute::BtHeadset,
                        AudioRoute::BtHeadset => AudioRoute::Watch,
                    };
                    self.chat.audio_route = next;
                    Some(WatchAction::ChatSetRoute(next))
                }
            }
            (Screen::System, ButtonId::Top) => {
                self.system_focus = (self.system_focus + 2) % 3;
                None
            }
            (Screen::System, ButtonId::Bottom) => {
                self.system_focus = (self.system_focus + 1) % 3;
                None
            }
            (Screen::System, ButtonId::Crown) => match self.system_focus {
                0 => Some(WatchAction::Reboot { bootloader: true }),
                1 => Some(WatchAction::Reboot { bootloader: false }),
                _ => {
                    self.screen = Screen::Launcher;
                    None
                }
            },
            (_, ButtonId::Crown) => {
                self.screen = Screen::Launcher;
                Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 60 })
            }
            (_, ButtonId::Fn1) => {
                self.screen = Screen::WatchFace;
                None
            }
            _ => None,
        }
    }

    fn trigger_focused_haptic(&mut self) -> Option<WatchAction> {
        const PATTERNS: [HapticPattern; 5] = [
            HapticPattern::Click,
            HapticPattern::DoubleTap,
            HapticPattern::Heartbeat,
            HapticPattern::Buzz,
            HapticPattern::Tick,
        ];
        let pat = PATTERNS[self.haptic_focus % PATTERNS.len()];
        self.haptic_last = pat;
        self.haptic_anim_ms = 420;
        Some(WatchAction::PlayHaptic { pattern: pat, strength_pct: 90 })
    }

    fn handle_launcher_tap(&mut self, x: u16, y: u16) -> Option<WatchAction> {
        for item in honeycomb_layout(self.launcher_scroll) {
            let dx = x as f32 - item.cx;
            let dy = y as f32 - item.cy;
            if dx * dx + dy * dy <= (item.radius + 4.0) * (item.radius + 4.0) {
                self.launcher_focus = item.index;
                self.screen = item.app.screen();
                return Some(WatchAction::PlayHaptic { pattern: HapticPattern::Click, strength_pct: 75 });
            }
        }
        None
    }

    fn handle_tap(&mut self, x: u16, y: u16) -> Option<WatchAction> {
        // Common top back pill on sub-apps (y < 76)
        if !matches!(self.screen, Screen::WatchFace | Screen::Launcher | Screen::DisplayTest)
            && y <= 76
            && (120..=296).contains(&x)
        {
            self.screen = Screen::Launcher;
            return Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 55 });
        }

        match self.screen {
            Screen::WatchFace => {
                // Bottom "APPS" pill or anywhere in lower third opens Honeycomb Launcher
                if y >= 270 {
                    self.screen = Screen::Launcher;
                    return Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 65 });
                }
                // Left battery complication opens Battery app
                if x < 165 && (160..=265).contains(&y) {
                    self.screen = Screen::Battery;
                    return Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 60 });
                }
                // Right hardware/ADSP complication opens Mic & Listen app
                if x > 250 && (160..=265).contains(&y) {
                    self.screen = Screen::Mic;
                    return Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 60 });
                }
                None
            }
            Screen::Stopwatch => {
                if y >= 260 && x < 208 {
                    self.sw_running = !self.sw_running;
                    Some(WatchAction::PlayHaptic { pattern: HapticPattern::Click, strength_pct: 75 })
                } else if y >= 260 {
                    self.sw_running = false;
                    self.sw_elapsed_ms = 0;
                    Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 60 })
                } else {
                    None
                }
            }
            Screen::Haptics => {
                // 5 haptic buttons arranged in 2 rows: [0,1,2] at y=160..220, [3,4] at y=236..296
                if (152..=222).contains(&y) {
                    self.haptic_focus = if x < 152 { 0 } else if x < 264 { 1 } else { 2 };
                    self.trigger_focused_haptic()
                } else if (232..=304).contains(&y) {
                    self.haptic_focus = if x < 208 { 3 } else { 4 };
                    self.trigger_focused_haptic()
                } else {
                    None
                }
            }
            Screen::DisplayTest => {
                if y <= 70 {
                    self.screen = Screen::Launcher;
                    None
                } else if (282..=342).contains(&y) {
                    // 4 tactile DSI0 brightness preset pills: 20%, 50%, 80%, 100%
                    self.brightness_pct = if x < 142 {
                        20
                    } else if x < 208 {
                        50
                    } else if x < 274 {
                        80
                    } else {
                        100
                    };
                    Some(WatchAction::SetBrightness { pct: self.brightness_pct })
                } else {
                    self.display_mode = (self.display_mode + 1) % 5;
                    None
                }
            }
            Screen::Mic => {
                if (256..=318).contains(&y) {
                    if x < 148 {
                        let next = !self.audio.capture_on;
                        self.audio.capture_on = next;
                        Some(WatchAction::SetAudioCapture { active: next })
                    } else if x < 268 {
                        let next = !self.audio.listen_armed;
                        self.audio.listen_armed = next;
                        Some(WatchAction::SetAudioListen { armed: next })
                    } else {
                        Some(WatchAction::PlayChime)
                    }
                } else if (216..=254).contains(&y) && x > 240 {
                    self.audio.wake_count = 0;
                    Some(WatchAction::ResetAudioWake)
                } else {
                    None
                }
            }
            Screen::Wifi => {
                if (248..=312).contains(&y) {
                    if x < 152 {
                        Some(WatchAction::WifiScan)
                    } else if x < 264 {
                        Some(WatchAction::WifiTestHttp)
                    } else {
                        Some(WatchAction::WifiDisconnect)
                    }
                } else {
                    None
                }
            }
            Screen::Bluetooth => {
                if self.bt.confirm_active {
                    if (236..=304).contains(&y) {
                        if x < 208 {
                            self.bt.confirm_active = false;
                            self.bt.passkey_active = false;
                            return Some(WatchAction::BtConfirmPasskey { accept: true });
                        } else {
                            self.bt.confirm_active = false;
                            self.bt.passkey_active = false;
                            return Some(WatchAction::BtConfirmPasskey { accept: false });
                        }
                    }
                    return None;
                }
                if self.bt.passkey_active {
                    return None;
                }
                // Device list rows: row 0 (130..=175), row 1 (177..=222), row 2 (224..=270).
                // Tapping a row selects it with haptic feedback; tapping CONNECT (or Crown) initiates pairing/connect.
                if !self.bt_devices.is_empty() && (130..=270).contains(&y) {
                    let row = if y <= 175 {
                        0
                    } else if y <= 222 {
                        1
                    } else {
                        2
                    };
                    let idx = self.bt_window_start() + row;
                    if idx < self.bt_devices.len() {
                        self.bt_selected = idx;
                        return Some(WatchAction::PlayHaptic {
                            pattern: HapticPattern::Tick,
                            strength_pct: 50,
                        });
                    }
                }
                // Bottom pills: SCAN/STOP (left) and CONNECT (right)
                if (278..=334).contains(&y) {
                    if x < 208 {
                        let start = !self.bt.scanning;
                        self.bt.scanning = start;
                        return Some(WatchAction::BtScan { start });
                    } else if !self.bt_devices.is_empty() {
                        return Some(WatchAction::BtConnect { index: self.bt_selected });
                    }
                }
                None
            }
            Screen::Gps => {
                if (282..=342).contains(&y) && (108..=308).contains(&x) {
                    let next = !self.gps_is_active();
                    self.gps.state = if next { GPS_STATE_SEARCHING } else { GPS_STATE_OFF };
                    if !next {
                        self.gps.fix = false;
                    }
                    Some(WatchAction::GpsSetActive { active: next })
                } else {
                    None
                }
            }
            Screen::ChatGpt => {
                if !self.chat.logged_in {
                    if (276..=336).contains(&y) && (96..=320).contains(&x) {
                        if matches!(self.chat.state, ChatState::WaitingForUser | ChatState::RequestingCode) {
                            self.chat.state = ChatState::Idle;
                            Some(WatchAction::ChatCancelLogin)
                        } else {
                            self.chat.state = ChatState::RequestingCode;
                            Some(WatchAction::ChatStartLogin)
                        }
                    } else {
                        None
                    }
                } else if (276..=336).contains(&y) {
                    if x < 208 {
                        let next = !self.chat_voice_active();
                        self.chat.state = if next { ChatState::Connecting } else { ChatState::Idle };
                        Some(WatchAction::ChatSetVoice { active: next })
                    } else {
                        let next = match self.chat.audio_route {
                            AudioRoute::Watch => AudioRoute::BtHeadset,
                            AudioRoute::BtHeadset => AudioRoute::Watch,
                        };
                        self.chat.audio_route = next;
                        Some(WatchAction::ChatSetRoute(next))
                    }
                } else {
                    None
                }
            }
            Screen::System => {
                if (168..=226).contains(&y) {
                    self.system_focus = 0;
                    Some(WatchAction::Reboot { bootloader: true })
                } else if (240..=298).contains(&y) {
                    self.system_focus = 1;
                    Some(WatchAction::Reboot { bootloader: false })
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Render the current screen into a 416x416 round-AMOLED `Surface`.
    pub fn render(&self, surface: &mut Surface) {
        debug_assert_eq!(surface.width, WATCH_SIZE);
        debug_assert_eq!(surface.height, WATCH_SIZE);
        surface.clear(BG_BLACK);
        match self.screen {
            Screen::WatchFace => self.render_watch_face(surface),
            Screen::Launcher => self.render_launcher(surface),
            Screen::Stopwatch => self.render_stopwatch(surface),
            Screen::Haptics => self.render_haptics(surface),
            Screen::Battery => self.render_battery(surface),
            Screen::Wifi => self.render_wifi(surface),
            Screen::Bluetooth => self.render_bluetooth(surface),
            Screen::Gps => self.render_gps(surface),
            Screen::ChatGpt => self.render_chatgpt(surface),
            Screen::Touch => self.render_touch(surface),
            Screen::Hardware => self.render_hardware(surface),
            Screen::DisplayTest => self.render_display_test(surface),
            Screen::Mic => self.render_mic(surface),
            Screen::System => self.render_system(surface),
        }
        surface.apply_round_bezel();
    }

    fn render_watch_face(&self, s: &mut Surface) {
        let cx = WATCH_CENTER;
        let cy = WATCH_CENTER;
        let t = CivilTime::from_epoch_secs(self.telemetry.rtc_epoch_secs);

        // Subtle outer dial ring
        s.stroke_circle(cx, cy, 202.0, 2.0, rgb(32, 36, 44), 255);

        // 60 minute ticks + 12 bold hour markers
        for i in 0..60 {
            let deg = (i as f32) * 6.0;
            let major = i % 5 == 0;
            let r_out = 196.0;
            let r_in = if major { 181.0 } else { 189.0 };
            let (x0, y0) = Surface::polar(cx, cy, r_in, deg);
            let (x1, y1) = Surface::polar(cx, cy, r_out, deg);
            let color = if i % 15 == 0 {
                TEXT_WHITE
            } else if major {
                rgb(190, 198, 212)
            } else {
                rgb(66, 72, 84)
            };
            s.draw_capsule(x0, y0, x1, y1, if major { 2.0 } else { 1.0 }, color, 255);
        }

        // Top date + digital clock
        let date = format!("{} {:02}", t.weekday_short(), t.day);
        s.text_centered(208, 66, &date, RasterHeight::Size16, FontWeight::Bold, ACCENT_ORANGE);
        let digital = format!("{:02}:{:02}", t.hour, t.minute);
        s.text_centered(208, 88, &digital, RasterHeight::Size32, FontWeight::Bold, TEXT_WHITE);

        // Left circular battery complication
        let bx = 116.0;
        let by = 208.0;
        s.fill_circle(bx, by, 38.0, CARD_DARK, 255);
        s.stroke_circle(bx, by, 33.0, 5.0, rgb(42, 48, 56), 255);
        let bat_col = if self.telemetry.soc_pct <= 20 { ACCENT_RED } else { ACCENT_GREEN };
        s.stroke_arc(bx, by, 33.0, 5.0, 0.0, (self.telemetry.soc_pct as f32) * 3.6, bat_col);
        let soc = format!("{}%", self.telemetry.soc_pct);
        s.text_centered(bx as i32, (by as i32) - 8, &soc, RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);

        // Right circular hardware & ADSP mic status complication (tap -> Mic & Listen)
        let hx = 300.0;
        let hy = 208.0;
        s.fill_circle(hx, hy, 38.0, CARD_DARK, 255);
        let dot_col = if self.audio.voice_active {
            ACCENT_ORANGE
        } else if self.audio.mic_live || self.telemetry.hw_present {
            ACCENT_GREEN
        } else {
            ACCENT_CYAN
        };
        s.fill_circle(hx, hy - 15.0, 5.5, dot_col, 255);
        s.text_centered(
            hx as i32,
            (hy as i32) - 3,
            if self.telemetry.hw_present { "HOKI" } else { "QEMU" },
            RasterHeight::Size16,
            FontWeight::Bold,
            TEXT_WHITE,
        );
        let sub_tag = if self.audio.mic_live {
            "MIC"
        } else if self.audio.adsp_online {
            "ADSP"
        } else {
            "OSCAR"
        };
        s.text_centered(
            hx as i32,
            (hy as i32) + 14,
            sub_tag,
            RasterHeight::Size16,
            FontWeight::Regular,
            if self.audio.mic_live { ACCENT_GREEN } else { TEXT_MUTED },
        );

        // Bottom tactile APPS launcher pill
        s.fill_rounded_rect(144, 304, 128, 40, 20.0, CARD_DARK, 255);
        s.stroke_circle(164.0, 324.0, 6.0, 2.0, ACCENT_CYAN, 255);
        s.text_centered(216, 316, "APPS", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);

        // Analog hands (hour, minute, sweeping orange second)
        let sec_f = (t.second as f32) + ((self.uptime_ms % 1000) as f32) * 0.001;
        let min_f = (t.minute as f32) + sec_f / 60.0;
        let hr_f = ((t.hour % 12) as f32) + min_f / 60.0;

        let (hx1, hy1) = Surface::polar(cx, cy, 98.0, hr_f * 30.0);
        s.draw_capsule(cx, cy, hx1, hy1, 5.0, TEXT_WHITE, 255);

        let (mx1, my1) = Surface::polar(cx, cy, 146.0, min_f * 6.0);
        s.draw_capsule(cx, cy, mx1, my1, 3.6, rgb(225, 232, 242), 255);

        let (sx0, sy0) = Surface::polar(cx, cy, -24.0, sec_f * 6.0);
        let (sx1, sy1) = Surface::polar(cx, cy, 168.0, sec_f * 6.0);
        s.draw_capsule(sx0, sy0, sx1, sy1, 1.8, ACCENT_ORANGE, 255);

        // Center pivot cap
        s.fill_circle(cx, cy, 8.5, ACCENT_ORANGE, 255);
        s.fill_circle(cx, cy, 3.5, BG_BLACK, 255);
    }

    fn render_launcher(&self, s: &mut Surface) {
        // Subtle circular dial border
        s.stroke_circle(WATCH_CENTER, WATCH_CENTER, 203.0, 2.0, rgb(34, 38, 48), 255);

        let items = honeycomb_layout(self.launcher_scroll);
        for item in &items {
            let focused = item.index == self.launcher_focus;
            if focused {
                s.stroke_circle(item.cx, item.cy, item.radius + 5.0, 3.0, TEXT_WHITE, 230);
            }
            s.fill_circle(item.cx, item.cy, item.radius, item.app.color(), 255);
            // Subtle glossy top highlight
            s.fill_circle(item.cx, item.cy - item.radius * 0.25, item.radius * 0.65, TEXT_WHITE, 22);
            draw_app_icon(s, item.app, item.cx, item.cy, item.radius * 0.54);
        }

        // Top mini digital clock
        let t = CivilTime::from_epoch_secs(self.telemetry.rtc_epoch_secs);
        let clk = format!("{:02}:{:02}", t.hour, t.minute);
        s.text_centered(208, 34, &clk, RasterHeight::Size16, FontWeight::Bold, TEXT_MUTED);

        // Bottom focused app label pill (watchOS 10+ style)
        let active = LAUNCHER_APPS[self.launcher_focus % LAUNCHER_APPS.len()];
        s.fill_rounded_rect(132, 344, 152, 32, 16.0, CARD_DARK, 240);
        s.text_centered(208, 352, active.title(), RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
    }

    fn render_header(&self, s: &mut Surface, title: &str, accent: u32) {
        s.stroke_circle(WATCH_CENTER, WATCH_CENTER, 203.0, 2.0, rgb(34, 38, 48), 255);
        s.fill_rounded_rect(144, 34, 128, 32, 16.0, CARD_DARK, 255);
        s.text_centered(208, 42, title, RasterHeight::Size16, FontWeight::Bold, accent);
    }

    fn render_stopwatch(&self, s: &mut Surface) {
        self.render_header(s, "TIMER", ACCENT_ORANGE);
        let total_tenths = self.sw_elapsed_ms / 100;
        let tenths = total_tenths % 10;
        let secs = (total_tenths / 10) % 60;
        let mins = (total_tenths / 600) % 100;

        // Animated progress ring (60 seconds per revolution)
        s.stroke_circle(208.0, 178.0, 86.0, 8.0, CARD_DARK, 255);
        let sweep = ((self.sw_elapsed_ms % 60_000) as f32 / 60_000.0) * 360.0;
        s.stroke_arc(208.0, 178.0, 86.0, 8.0, 0.0, sweep.max(4.0), ACCENT_ORANGE);

        let readout = format!("{:02}:{:02}.{}", mins, secs, tenths);
        s.text_centered(208, 162, &readout, RasterHeight::Size32, FontWeight::Bold, TEXT_WHITE);
        s.text_centered(
            208,
            204,
            if self.sw_running { "RUNNING" } else { "PAUSED" },
            RasterHeight::Size16,
            FontWeight::Regular,
            if self.sw_running { ACCENT_GREEN } else { TEXT_MUTED },
        );

        // Start/Stop and Reset buttons
        let left_col = if self.sw_running { ACCENT_RED } else { ACCENT_GREEN };
        s.fill_rounded_rect(76, 286, 122, 50, 25.0, left_col, 255);
        s.text_centered(137, 303, if self.sw_running { "STOP" } else { "START" }, RasterHeight::Size16, FontWeight::Bold, BG_BLACK);

        s.fill_rounded_rect(218, 286, 122, 50, 25.0, CARD_HI, 255);
        s.text_centered(279, 303, "RESET", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
    }

    fn render_haptics(&self, s: &mut Surface) {
        self.render_header(s, "HAPTICS", ACCENT_PURPLE);

        // Animated haptic wave bars flanking the status line (no text overlap)
        let sub = format!("PM660 ERM  #{}", self.telemetry.haptics_count);
        s.text_centered(208, 102, &sub, RasterHeight::Size16, FontWeight::Regular, TEXT_MUTED);
        if self.haptic_anim_ms > 0 {
            let phase = (420u32.saturating_sub(self.haptic_anim_ms)) as f32 * 0.04;
            let a = ((self.haptic_anim_ms * 255) / 420).min(255) as u8;
            s.draw_capsule(112.0 - phase, 102.0, 112.0 - phase, 118.0, 2.0, ACCENT_PURPLE, a);
            s.draw_capsule(304.0 + phase, 102.0, 304.0 + phase, 118.0, 2.0, ACCENT_PURPLE, a);
        }

        const PATTERNS: [HapticPattern; 5] = [
            HapticPattern::Click,
            HapticPattern::DoubleTap,
            HapticPattern::Heartbeat,
            HapticPattern::Buzz,
            HapticPattern::Tick,
        ];
        // Row 1: 3 pills
        let row1_x = [56, 158, 260];
        for (i, &x) in row1_x.iter().enumerate() {
            let sel = self.haptic_focus == i;
            let bg = if sel { ACCENT_PURPLE } else { CARD_DARK };
            s.fill_rounded_rect(x, 156, 98, 56, 20.0, bg, 255);
            s.text_centered(x + 49, 176, PATTERNS[i].name(), RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
        }
        // Row 2: 2 pills
        let row2_x = [92, 218];
        for (j, &x) in row2_x.iter().enumerate() {
            let idx = 3 + j;
            let sel = self.haptic_focus == idx;
            let bg = if sel { ACCENT_PURPLE } else { CARD_DARK };
            s.fill_rounded_rect(x, 232, 106, 56, 20.0, bg, 255);
            s.text_centered(x + 53, 252, PATTERNS[idx].name(), RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
        }

        s.text_centered(208, 318, "TAP OR TOP/BOT TO PULSE", RasterHeight::Size16, FontWeight::Regular, TEXT_DIM);
    }

    fn render_battery(&self, s: &mut Surface) {
        self.render_header(s, "BATTERY", ACCENT_GREEN);
        let t = self.telemetry;
        let ring_col = if t.soc_pct <= 20 { ACCENT_RED } else { ACCENT_GREEN };

        // Large glowing SOC arc around center-top
        s.stroke_circle(208.0, 174.0, 74.0, 12.0, CARD_DARK, 255);
        s.stroke_arc(208.0, 174.0, 74.0, 12.0, 0.0, (t.soc_pct as f32) * 3.6, ring_col);
        let soc_str = format!("{}%", t.soc_pct);
        s.text_centered(208, 154, &soc_str, RasterHeight::Size32, FontWeight::Bold, TEXT_WHITE);
        s.text_centered(
            208,
            192,
            if t.charging { "CHARGING" } else { "BATTERY" },
            RasterHeight::Size16,
            FontWeight::Bold,
            if t.charging { ACCENT_YELLOW } else { TEXT_MUTED },
        );

        // Telemetry metric pills: mV, mA, Temp
        let mv = format!("{} mV", t.vbatt_mv);
        let ma = format!("{} mA", t.ibatt_ma);
        let tc = format!("{}.{} C", t.temp_deci_c / 10, (t.temp_deci_c % 10).abs());

        s.fill_rounded_rect(54, 268, 98, 44, 14.0, CARD_DARK, 255);
        s.text_centered(103, 282, &mv, RasterHeight::Size16, FontWeight::Bold, ACCENT_CYAN);

        s.fill_rounded_rect(159, 268, 98, 44, 14.0, CARD_DARK, 255);
        s.text_centered(208, 282, &ma, RasterHeight::Size16, FontWeight::Bold, ACCENT_ORANGE);

        s.fill_rounded_rect(264, 268, 98, 44, 14.0, CARD_DARK, 255);
        s.text_centered(313, 282, &tc, RasterHeight::Size16, FontWeight::Bold, ACCENT_YELLOW);

        let src = if t.hw_present { "PM660 FG GEN3 LIVE" } else { "QEMU SIMULATED PMIC" };
        s.text_centered(208, 334, src, RasterHeight::Size16, FontWeight::Regular, TEXT_MUTED);
    }

    fn render_touch(&self, s: &mut Surface) {
        // Concentric target rings
        s.stroke_circle(208.0, 208.0, 150.0, 1.5, rgb(28, 36, 44), 255);
        s.stroke_circle(208.0, 208.0, 95.0, 1.5, rgb(28, 36, 44), 255);
        s.stroke_circle(208.0, 208.0, 42.0, 1.5, rgb(28, 36, 44), 255);

        // Draw finger-paint trail
        for &(px, py, slot) in &self.paint_points {
            let col = if slot == 0 { ACCENT_CYAN } else { ACCENT_ORANGE };
            s.fill_circle(px as f32, py as f32, 6.0, col, 220);
        }

        // Draw live multi-touch contact rings
        for (slot, c) in self.contacts.iter().enumerate() {
            if c.active {
                let col = if slot == 0 { ACCENT_CYAN } else { ACCENT_ORANGE };
                s.stroke_circle(c.x as f32, c.y as f32, 26.0, 3.5, col, 255);
                s.fill_circle(c.x as f32, c.y as f32, 8.0, TEXT_WHITE, 255);
            }
        }

        self.render_header(s, "TOUCH", ACCENT_CYAN);
        let status = if let Some(c) = self.contacts.iter().find(|c| c.active) {
            format!("X:{:03} Y:{:03} P:{}", c.x, c.y, c.pressure)
        } else if self.touch_hw {
            format!("RAYDIUM I2C{} READY", self.touch_bus)
        } else {
            format!("DRAW ON DIAL ({} PTS)", self.paint_points.len())
        };
        s.text_centered(208, 84, &status, RasterHeight::Size16, FontWeight::Regular, TEXT_MUTED);

        // Clear pill at bottom
        s.fill_rounded_rect(144, 336, 128, 38, 19.0, CARD_HI, 255);
        s.text_centered(208, 347, "CLEAR", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
    }

    fn render_hardware(&self, s: &mut Surface) {
        self.render_header(s, "HW & RADIO", ACCENT_BLUE);

        // Compact Fossil Gen 6 case & live right-side physical buttons (top half)
        let cx = 132.0;
        let cy = 152.0;
        s.fill_circle(cx, cy, 52.0, CARD_DARK, 255);
        s.stroke_circle(cx, cy, 52.0, 3.0, rgb(92, 104, 124), 255);
        s.text_centered(cx as i32, (cy as i32) - 14, "SDM429W", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
        s.text_centered(cx as i32, (cy as i32) + 6, "4x A53", RasterHeight::Size16, FontWeight::Regular, ACCENT_CYAN);

        let btns = [
            (0usize, "TOP", 98),
            (1usize, "CRWN", 136),
            (2usize, "BOT", 174),
        ];
        for (idx, label, by) in btns {
            let down = self.buttons_down[idx];
            let col = if down { ACCENT_GREEN } else { CARD_HI };
            s.fill_rounded_rect(206, by, 146, 30, 10.0, col, 255);
            let txt = format!("{} [{}]", label, self.button_press_count[idx]);
            s.text_centered(279, by + 7, &txt, RasterHeight::Size16, FontWeight::Bold, if down { BG_BLACK } else { TEXT_WHITE });
        }

        // Live Wireless, Audio, Display & Co-processor status card (lower half)
        s.fill_rounded_rect(54, 218, 308, 124, 16.0, CARD_DARK, 255);
        let a = self.audio;
        let wcnss_txt = if a.wcnss_online {
            format!(
                "WIFI/BT WCNSS v{}.{}.{}.{}",
                a.wcnss_ver[0], a.wcnss_ver[1], a.wcnss_ver[2], a.wcnss_ver[3]
            )
        } else {
            format!("WIFI/BT WCNSS: {}", if self.telemetry.hw_present { "WAIT" } else { "SIM" })
        };
        s.text_centered(
            208,
            230,
            &wcnss_txt,
            RasterHeight::Size16,
            FontWeight::Bold,
            if a.wcnss_online { ACCENT_GREEN } else { TEXT_MUTED },
        );

        let nfc_txt = if a.nfc_ok {
            format!("NFC PN544 NCI {}.{} (NXP)", a.nfc_nci_ver >> 4, a.nfc_nci_ver & 0xf)
        } else {
            format!("NFC PN544: {}", if self.telemetry.hw_present { "OFF" } else { "SIM" })
        };
        s.text_centered(
            208,
            258,
            &nfc_txt,
            RasterHeight::Size16,
            FontWeight::Bold,
            if a.nfc_ok { ACCENT_CYAN } else { TEXT_MUTED },
        );

        let spk_txt = format!(
            "SPK:{}  BL:{}% {}",
            if a.speaker_live { "TFA9897" } else { "SIM" },
            self.brightness_pct,
            if self.brightness_hw { "DSI0" } else { "SIM" }
        );
        s.text_centered(
            208,
            286,
            &spk_txt,
            RasterHeight::Size16,
            FontWeight::Bold,
            if a.speaker_live { ACCENT_ORANGE } else { TEXT_MUTED },
        );

        let mcu_txt = format!(
            "PMIC:{} TP:{} SPI3:OK",
            if self.telemetry.hw_present { "OK" } else { "SIM" },
            if self.touch_hw { "OK" } else { "SIM" }
        );
        s.text_centered(208, 314, &mcu_txt, RasterHeight::Size16, FontWeight::Regular, TEXT_MUTED);
    }

    fn render_mic(&self, s: &mut Surface) {
        self.render_header(s, "AUDIO", ACCENT_RED);
        let a = self.audio;

        // Top hardware status badge: DMIC0 + NXP TFA9897 speaker
        let hw_label = if a.mic_live && a.speaker_live {
            "DMIC0:OK  SPK:TFA9897"
        } else if a.mic_live {
            "ADSP:OK  DMIC0  16kHz"
        } else if a.adsp_online {
            "ADSP:OK  AUDIO STARTING"
        } else {
            "QEMU SIM AUDIO  16kHz"
        };
        s.text_centered(
            208,
            84,
            hw_label,
            RasterHeight::Size16,
            FontWeight::Bold,
            if a.mic_live { ACCENT_GREEN } else { TEXT_MUTED },
        );

        // Live 16-bar animated audio waveform / spectrum meter
        let meter_x0 = 64;
        let meter_w = 288;
        let base_y = 204;
        let max_h = 84;
        s.fill_rounded_rect(meter_x0 - 8, 114, meter_w + 16, 98, 16.0, CARD_DARK, 255);
        for i in 0..16 {
            let level = (a.bars[i] as i32).clamp(0, 100);
            let bh = ((level * max_h) / 100).max(4);
            let bx = meter_x0 + i as i32 * 18;
            let col = if level >= 72 {
                ACCENT_RED
            } else if level >= 42 {
                ACCENT_YELLOW
            } else {
                ACCENT_GREEN
            };
            s.fill_rounded_rect(bx, base_y - bh, 12, bh, 5.0, col, 255);
        }

        // Numeric dBFS + peak + voice wake counter row
        let db = format!("-{}dB", a.dbfs_neg);
        s.text_centered(102, 226, &db, RasterHeight::Size16, FontWeight::Bold, ACCENT_CYAN);
        if a.voice_active {
            s.fill_rounded_rect(158, 220, 100, 26, 13.0, ACCENT_GREEN, 255);
            s.text_centered(208, 225, "VOICE!", RasterHeight::Size16, FontWeight::Bold, BG_BLACK);
        } else {
            let pk = format!("PK:{}", a.peak_level);
            s.text_centered(208, 226, &pk, RasterHeight::Size16, FontWeight::Regular, TEXT_MUTED);
        }
        let wk = format!("WK:{}", a.wake_count);
        s.text_centered(314, 226, &wk, RasterHeight::Size16, FontWeight::Bold, ACCENT_ORANGE);

        // Three tactile control pills: MIC capture, LOW-POWER LISTEN, and SPEAKER CHIME
        let cap_col = if a.capture_on { ACCENT_RED } else { CARD_HI };
        s.fill_rounded_rect(48, 262, 96, 48, 20.0, cap_col, 255);
        s.text_centered(
            96,
            278,
            if a.capture_on { "MIC" } else { "OFF" },
            RasterHeight::Size16,
            FontWeight::Bold,
            TEXT_WHITE,
        );

        let lst_col = if a.listen_armed { ACCENT_GREEN } else { CARD_HI };
        s.fill_rounded_rect(154, 262, 108, 48, 20.0, lst_col, 255);
        s.text_centered(
            208,
            278,
            if a.listen_armed { "LISTEN" } else { "MUTE" },
            RasterHeight::Size16,
            FontWeight::Bold,
            if a.listen_armed { BG_BLACK } else { TEXT_WHITE },
        );

        let spk_col = if a.speaker_live { ACCENT_ORANGE } else { CARD_HI };
        s.fill_rounded_rect(272, 262, 96, 48, 20.0, spk_col, 255);
        s.text_centered(
            320,
            278,
            "CHIME",
            RasterHeight::Size16,
            FontWeight::Bold,
            if a.speaker_live { BG_BLACK } else { TEXT_WHITE },
        );

        s.text_centered(208, 330, "TAP CHIME FOR TFA9897", RasterHeight::Size16, FontWeight::Regular, TEXT_DIM);
    }

    fn render_display_test(&self, s: &mut Surface) {
        match self.display_mode {
            0 => {
                // Pure white flashlight mode
                s.clear(TEXT_WHITE);
                s.fill_rounded_rect(144, 32, 128, 32, 16.0, CARD_DARK, 220);
                s.text_centered(208, 40, "FLASHLIGHT", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
                s.text_centered(208, 344, "TAP TO CYCLE", RasterHeight::Size16, FontWeight::Bold, BG_BLACK);
            }
            1 => {
                // Night-vision red flashlight
                s.clear(rgb(210, 20, 24));
                s.fill_rounded_rect(144, 32, 128, 32, 16.0, CARD_DARK, 220);
                s.text_centered(208, 40, "NIGHT RED", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
            }
            2 => {
                // AMOLED RGB color bars
                let cols = [
                    rgb(255, 0, 0),
                    rgb(0, 255, 0),
                    rgb(0, 0, 255),
                    rgb(255, 255, 0),
                    rgb(0, 255, 255),
                    rgb(255, 0, 255),
                    rgb(255, 255, 255),
                ];
                let bar_w = WATCH_SIZE / cols.len();
                for (i, &c) in cols.iter().enumerate() {
                    let x0 = i * bar_w;
                    let x1 = if i + 1 == cols.len() { WATCH_SIZE } else { (i + 1) * bar_w };
                    for y in 0..WATCH_SIZE {
                        for x in x0..x1 {
                            s.pixels[y * WATCH_SIZE + x] = c;
                        }
                    }
                }
                s.fill_rounded_rect(134, 32, 148, 32, 16.0, BG_BLACK, 220);
                s.text_centered(208, 40, "AMOLED RGB", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
            }
            3 => {
                // Circular AMOLED bezel alignment rings
                s.clear(BG_BLACK);
                s.stroke_circle(208.0, 208.0, 204.0, 4.0, ACCENT_GREEN, 255);
                s.stroke_circle(208.0, 208.0, 160.0, 2.0, ACCENT_CYAN, 255);
                s.stroke_circle(208.0, 208.0, 110.0, 2.0, ACCENT_ORANGE, 255);
                s.stroke_circle(208.0, 208.0, 60.0, 2.0, ACCENT_PURPLE, 255);
                s.draw_capsule(208.0, 20.0, 208.0, 396.0, 1.0, rgb(64, 72, 86), 255);
                s.draw_capsule(20.0, 208.0, 396.0, 208.0, 1.0, rgb(64, 72, 86), 255);
                s.fill_rounded_rect(130, 168, 156, 48, 16.0, BG_BLACK, 235);
                s.text_centered(208, 178, "416x416 AMOLED", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
                let bl = format!(
                    "BL:{}% {}",
                    self.brightness_pct,
                    if self.brightness_hw { "DSI0" } else { "SIM" }
                );
                s.text_centered(208, 196, &bl, RasterHeight::Size16, FontWeight::Regular, ACCENT_GREEN);
            }
            _ => {
                // True OLED black check
                s.clear(BG_BLACK);
                s.stroke_circle(208.0, 208.0, 202.0, 2.0, rgb(32, 36, 44), 255);
                s.text_centered(208, 198, "OLED PURE BLACK", RasterHeight::Size16, FontWeight::Regular, TEXT_DIM);
            }
        }
        // Bottom DSI0 brightness preset bar (always visible except OLED Pure Black)
        if self.display_mode != 4 {
            let presets: [(u8, i32, &str); 4] = [
                (20, 82, "20"),
                (50, 146, "50"),
                (80, 210, "80"),
                (100, 274, "MAX"),
            ];
            for (pct, x, label) in presets {
                let active = self.brightness_pct == pct;
                let bg = if active { ACCENT_YELLOW } else { CARD_DARK };
                let fg = if active { BG_BLACK } else { TEXT_WHITE };
                s.fill_rounded_rect(x, 288, 58, 42, 16.0, bg, 235);
                s.text_centered(x + 29, 301, label, RasterHeight::Size16, FontWeight::Bold, fg);
            }
        }
    }

    fn render_system(&self, s: &mut Surface) {
        self.render_header(s, "SYSTEM", TEXT_WHITE);
        s.text_centered(208, 92, "DROSS OS  /  OSCAR WATCH", RasterHeight::Size16, FontWeight::Bold, ACCENT_CYAN);
        s.text_centered(208, 116, "FOSSIL GEN 6 (HOKI)", RasterHeight::Size16, FontWeight::Regular, TEXT_MUTED);

        let fb_bg = if self.system_focus == 0 { ACCENT_ORANGE } else { CARD_DARK };
        s.fill_rounded_rect(86, 168, 244, 54, 24.0, fb_bg, 255);
        s.text_centered(208, 187, "REBOOT FASTBOOT", RasterHeight::Size16, FontWeight::Bold, if self.system_focus == 0 { BG_BLACK } else { TEXT_WHITE });

        let rb_bg = if self.system_focus == 1 { ACCENT_RED } else { CARD_DARK };
        s.fill_rounded_rect(86, 238, 244, 54, 24.0, rb_bg, 255);
        s.text_centered(208, 257, "REBOOT WATCH", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);

        let bk_bg = if self.system_focus == 2 { CARD_HI } else { CARD_DARK };
        s.fill_rounded_rect(134, 308, 148, 42, 20.0, bk_bg, 255);
        s.text_centered(208, 321, "BACK", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
    }

    fn render_wifi(&self, s: &mut Surface) {
        self.render_header(s, "WI-FI", ACCENT_SKY);
        let w = self.wifi;

        let (stage_txt, stage_bg, stage_fg) = match w.stage {
            WifiLinkStage::Off => ("OFF", CARD_HI, TEXT_MUTED),
            WifiLinkStage::Starting => ("STARTING", ACCENT_CYAN, BG_BLACK),
            WifiLinkStage::Ready => ("READY", ACCENT_BLUE, TEXT_WHITE),
            WifiLinkStage::Scanning => ("SCANNING", ACCENT_YELLOW, BG_BLACK),
            WifiLinkStage::Connecting => ("CONNECTING", ACCENT_YELLOW, BG_BLACK),
            WifiLinkStage::Associated => ("ASSOC", ACCENT_CYAN, BG_BLACK),
            WifiLinkStage::Online => ("ONLINE", ACCENT_GREEN, BG_BLACK),
            WifiLinkStage::Error => ("ERROR", ACCENT_RED, TEXT_WHITE),
        };
        s.fill_rounded_rect(134, 74, 148, 26, 13.0, stage_bg, 255);
        s.text_centered(208, 79, stage_txt, RasterHeight::Size16, FontWeight::Bold, stage_fg);

        // Main Wi-Fi status card
        s.fill_rounded_rect(48, 108, 320, 134, 16.0, CARD_DARK, 255);

        let ssid = w.ssid_str();
        let ssid_disp = if ssid.is_empty() { "NO NETWORK" } else { truncate_str(ssid, 26) };
        s.text_centered(
            208,
            116,
            ssid_disp,
            RasterHeight::Size16,
            FontWeight::Bold,
            if ssid.is_empty() { TEXT_MUTED } else { TEXT_WHITE },
        );

        let ip_ch = format!(
            "{}.{}.{}.{}  CH{} {}dBm",
            w.ipv4[0], w.ipv4[1], w.ipv4[2], w.ipv4[3], w.channel, w.rssi_dbm
        );
        s.text_centered(208, 138, &ip_ch, RasterHeight::Size16, FontWeight::Regular, ACCENT_CYAN);

        // example.com HTTP & HTTPS status badges
        let (http_lbl, http_bg, http_fg) = if w.http_status == 200 {
            (String::from("HTTP 200 OK"), ACCENT_GREEN, BG_BLACK)
        } else if w.http_status != 0 {
            (format!("HTTP {}", w.http_status), ACCENT_RED, TEXT_WHITE)
        } else {
            (String::from("HTTP --"), CARD_HI, TEXT_MUTED)
        };
        s.fill_rounded_rect(60, 162, 142, 26, 13.0, http_bg, 255);
        s.text_centered(131, 167, &http_lbl, RasterHeight::Size16, FontWeight::Bold, http_fg);

        let (https_lbl, https_bg, https_fg) = if w.https_status == 200 {
            (String::from("HTTPS 200 OK"), ACCENT_GREEN, BG_BLACK)
        } else if w.https_status != 0 {
            (format!("HTTPS {}", w.https_status), ACCENT_RED, TEXT_WHITE)
        } else {
            (String::from("HTTPS --"), CARD_HI, TEXT_MUTED)
        };
        s.fill_rounded_rect(214, 162, 142, 26, 13.0, https_bg, 255);
        s.text_centered(285, 167, &https_lbl, RasterHeight::Size16, FontWeight::Bold, https_fg);

        let counts = format!("TX:{}  RX:{}  AP:{}", w.tx_frames, w.rx_frames, w.ap_count);
        s.text_centered(208, 196, &counts, RasterHeight::Size16, FontWeight::Regular, TEXT_MUTED);

        let note = w.note_str();
        let note_disp = if note.is_empty() { "example.com probe idle" } else { truncate_str(note, 30) };
        let note_col = if w.stage == WifiLinkStage::Error { ACCENT_RED } else { TEXT_DIM };
        s.text_centered(208, 218, note_disp, RasterHeight::Size16, FontWeight::Regular, note_col);

        // Action pills: SCAN, HTTP, DISC
        let scan_col = if w.stage == WifiLinkStage::Scanning { ACCENT_YELLOW } else { ACCENT_SKY };
        s.fill_rounded_rect(52, 254, 96, 46, 20.0, scan_col, 255);
        s.text_centered(100, 269, "SCAN", RasterHeight::Size16, FontWeight::Bold, BG_BLACK);

        s.fill_rounded_rect(156, 254, 104, 46, 20.0, ACCENT_GREEN, 255);
        s.text_centered(208, 269, "HTTP", RasterHeight::Size16, FontWeight::Bold, BG_BLACK);

        let connected = matches!(w.stage, WifiLinkStage::Associated | WifiLinkStage::Online);
        let disc_col = if connected { ACCENT_RED } else { CARD_HI };
        s.fill_rounded_rect(268, 254, 96, 46, 20.0, disc_col, 255);
        s.text_centered(316, 269, "DISC", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);

        s.text_centered(208, 316, "TOP:SCAN  BOT:HTTP", RasterHeight::Size16, FontWeight::Regular, TEXT_DIM);
    }

    fn render_bluetooth(&self, s: &mut Surface) {
        self.render_header(s, "BT 5.0", ACCENT_BLUE);
        let bt = self.bt;

        let (st_txt, st_col) = if bt.scanning || bt.state == BtState::Scanning {
            ("SCANNING", ACCENT_CYAN)
        } else if bt.wcn3990_online || bt.state == BtState::Ready {
            ("ONLINE", ACCENT_GREEN)
        } else if bt.state == BtState::Booting {
            ("BOOTING", ACCENT_YELLOW)
        } else if bt.state == BtState::Fault {
            ("FAULT", ACCENT_RED)
        } else {
            ("OFF", TEXT_MUTED)
        };
        let mac = format_bd_addr(bt.local_addr);
        let status_line = format!("{st_txt} {mac}");
        s.text_centered(208, 72, &status_line, RasterHeight::Size16, FontWeight::Bold, st_col);

        // Connected Headset & Keyboard pills
        if bt.headset_connected {
            let hs_name = self
                .bt_devices
                .iter()
                .find(|d| d.addr == bt.headset_addr && !d.name_str().is_empty())
                .map(|d| d.name_str())
                .unwrap_or("HEADSET");
            let hs_lbl = if bt.headset_audio_live {
                format!("{} SCO", truncate_str(hs_name, 11).trim_end())
            } else {
                String::from(truncate_str(hs_name, 15).trim_end())
            };
            let bg = if bt.headset_audio_live { ACCENT_GREEN } else { ACCENT_BLUE };
            let fg = if bt.headset_audio_live { BG_BLACK } else { TEXT_WHITE };
            s.fill_rounded_rect(48, 96, 156, 26, 12.0, bg, 255);
            s.text_centered(126, 101, &hs_lbl, RasterHeight::Size16, FontWeight::Bold, fg);
        } else if bt.headset_addr != [0; 6] {
            s.fill_rounded_rect(48, 96, 156, 26, 12.0, ACCENT_YELLOW, 255);
            s.text_centered(126, 101, "HFP: LINK...", RasterHeight::Size16, FontWeight::Bold, BG_BLACK);
        } else {
            s.fill_rounded_rect(48, 96, 156, 26, 12.0, CARD_DARK, 255);
            s.text_centered(126, 101, "HFP: --", RasterHeight::Size16, FontWeight::Regular, TEXT_DIM);
        }

        if bt.keyboard_connected {
            s.fill_rounded_rect(212, 96, 156, 26, 12.0, ACCENT_CYAN, 255);
            s.text_centered(290, 101, "KEYBD OK", RasterHeight::Size16, FontWeight::Bold, BG_BLACK);
        } else if bt.keyboard_addr != [0; 6] {
            s.fill_rounded_rect(212, 96, 156, 26, 12.0, ACCENT_YELLOW, 255);
            s.text_centered(290, 101, "KBD: LINK...", RasterHeight::Size16, FontWeight::Bold, BG_BLACK);
        } else {
            s.fill_rounded_rect(212, 96, 156, 26, 12.0, CARD_DARK, 255);
            s.text_centered(290, 101, "KEYBD: --", RasterHeight::Size16, FontWeight::Regular, TEXT_DIM);
        }

        // Scrollable/selectable list of discovered devices (up to 3 visible rows)
        if self.bt_devices.is_empty() {
            s.fill_rounded_rect(52, 142, 312, 112, 16.0, CARD_DARK, 255);
            s.text_centered(208, 174, "NO BT DEVICES", RasterHeight::Size16, FontWeight::Bold, TEXT_MUTED);
            s.text_centered(208, 202, "TAP SCAN TO DISCOVER", RasterHeight::Size16, FontWeight::Regular, TEXT_DIM);
        } else {
            let win = self.bt_window_start();
            for row in 0..3 {
                let idx = win + row;
                let Some(dev) = self.bt_devices.get(idx) else {
                    break;
                };
                let ry = 132 + (row as i32) * 47;
                let sel = idx == self.bt_selected;
                let row_bg = if sel { CARD_HI } else { CARD_DARK };
                s.fill_rounded_rect(46, ry, 324, 42, 12.0, row_bg, 255);
                if dev.connected {
                    s.fill_circle(54.0, (ry + 21) as f32, 3.5, ACCENT_GREEN, 255);
                }

                // Class / transport badge
                let (badge_txt, badge_bg, badge_fg) = match (dev.class, dev.transport) {
                    (BtDeviceClass::Headset, _) => ("HEADSET", ACCENT_PURPLE, TEXT_WHITE),
                    (BtDeviceClass::Keyboard, _) => ("KEYBD", ACCENT_ORANGE, BG_BLACK),
                    (BtDeviceClass::Other, BtTransport::Le) => ("BLE", ACCENT_CYAN, BG_BLACK),
                    (BtDeviceClass::Other, BtTransport::Classic) => ("BT", rgb(76, 84, 98), TEXT_WHITE),
                };
                s.fill_rounded_rect(60, ry + 9, 70, 24, 8.0, badge_bg, 255);
                s.text_centered(95, ry + 13, badge_txt, RasterHeight::Size16, FontWeight::Bold, badge_fg);

                // Device name or MAC
                let name_str = dev.name_str();
                let mac_fallback;
                let disp_name = if name_str.is_empty() {
                    mac_fallback = format_bd_addr(dev.addr);
                    truncate_str(&mac_fallback, 16)
                } else {
                    truncate_str(name_str, 16)
                };
                let name_col = if sel || dev.connected { TEXT_WHITE } else { TEXT_MUTED };
                s.text(138, ry + 13, disp_name, RasterHeight::Size16, FontWeight::Bold, name_col);

                // RSSI dBm
                let rssi_txt = if dev.rssi == 127 {
                    String::from("--")
                } else {
                    format!("{}", dev.rssi)
                };
                let rssi_col = if dev.rssi == 127 {
                    TEXT_DIM
                } else if dev.rssi >= -60 {
                    ACCENT_GREEN
                } else if dev.rssi >= -75 {
                    ACCENT_YELLOW
                } else {
                    TEXT_MUTED
                };
                s.text_centered(344, ry + 13, &rssi_txt, RasterHeight::Size16, FontWeight::Regular, rssi_col);
            }
        }

        // Interactive SCAN/STOP + CONNECT pills
        let scan_bg = if bt.scanning { ACCENT_RED } else { ACCENT_BLUE };
        s.fill_rounded_rect(68, 282, 134, 44, 20.0, scan_bg, 255);
        s.text_centered(
            135,
            296,
            if bt.scanning { "STOP" } else { "SCAN" },
            RasterHeight::Size16,
            FontWeight::Bold,
            TEXT_WHITE,
        );

        let has_devs = !self.bt_devices.is_empty();
        let conn_bg = if has_devs { ACCENT_GREEN } else { CARD_DARK };
        let conn_fg = if has_devs { BG_BLACK } else { TEXT_DIM };
        s.fill_rounded_rect(214, 282, 134, 44, 20.0, conn_bg, 255);
        s.text_centered(281, 296, "CONNECT", RasterHeight::Size16, FontWeight::Bold, conn_fg);

        let footer = if has_devs {
            format!("{}/{}  TAP OR CROWN", self.bt_selected + 1, self.bt_devices.len())
        } else {
            String::from("WCN3990 BT 5.0")
        };
        s.text_centered(208, 336, &footer, RasterHeight::Size16, FontWeight::Regular, TEXT_DIM);

        // Prominent high-contrast 6-digit SSP Passkey overlay
        if bt.passkey_active || bt.confirm_active {
            s.fill_rounded_rect(42, 88, 332, 238, 26.0, rgb(12, 16, 24), 250);
            s.fill_rounded_rect(114, 102, 188, 28, 14.0, ACCENT_YELLOW, 255);
            s.text_centered(208, 108, "SSP PASSKEY", RasterHeight::Size16, FontWeight::Bold, BG_BLACK);

            let prompt = if bt.confirm_active {
                "CONFIRM PAIRING CODE?"
            } else {
                "TYPE CODE ON KEYBOARD"
            };
            s.text_centered(208, 140, prompt, RasterHeight::Size16, FontWeight::Regular, TEXT_MUTED);

            s.fill_rounded_rect(78, 166, 260, 62, 16.0, CARD_DARK, 255);
            let code = format!("{:06}", bt.passkey % 1_000_000);
            s.text_centered(208, 181, &code, RasterHeight::Size32, FontWeight::Bold, TEXT_WHITE);

            if bt.confirm_active {
                s.fill_rounded_rect(68, 244, 132, 52, 22.0, ACCENT_GREEN, 255);
                s.text_centered(134, 262, "YES", RasterHeight::Size16, FontWeight::Bold, BG_BLACK);

                s.fill_rounded_rect(216, 244, 132, 52, 22.0, ACCENT_RED, 255);
                s.text_centered(282, 262, "NO", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
            } else {
                s.text_centered(208, 262, "PRESS ENTER ON KEYBD", RasterHeight::Size16, FontWeight::Bold, ACCENT_CYAN);
            }
        }
    }

    fn render_gps(&self, s: &mut Surface) {
        self.render_header(s, "GPS", ACCENT_GREEN);
        let g = self.gps;

        let (fix_txt, fix_bg, fix_fg) = if g.fix || g.state == GPS_STATE_FIX {
            ("3D FIX", ACCENT_GREEN, BG_BLACK)
        } else if g.state == GPS_STATE_SEARCHING {
            ("SEARCHING", ACCENT_YELLOW, BG_BLACK)
        } else if matches!(g.state, GPS_STATE_BOOTING | GPS_STATE_STARTING) {
            ("BOOTING", ACCENT_CYAN, BG_BLACK)
        } else if g.state == GPS_STATE_FAILED {
            ("FAULT", ACCENT_RED, TEXT_WHITE)
        } else {
            ("OFF", CARD_HI, TEXT_MUTED)
        };
        s.fill_rounded_rect(134, 74, 148, 26, 13.0, fix_bg, 255);
        s.text_centered(208, 79, fix_txt, RasterHeight::Size16, FontWeight::Bold, fix_fg);

        // Latitude & Longitude card
        s.fill_rounded_rect(52, 108, 312, 68, 16.0, CARD_DARK, 255);
        let has_coords = g.fix || g.lat_e7 != 0 || g.lon_e7 != 0;
        let lat_str = format_coord(g.lat_e7, 'N', 'S', has_coords);
        let lon_str = format_coord(g.lon_e7, 'E', 'W', has_coords);
        let coord_col = if g.fix { TEXT_WHITE } else { TEXT_MUTED };
        s.text_centered(208, 114, &lat_str, RasterHeight::Size24, FontWeight::Bold, coord_col);
        s.text_centered(208, 144, &lon_str, RasterHeight::Size24, FontWeight::Bold, coord_col);

        // Altitude & Accuracy pills
        let alt_str = format!("ALT {}.{}m", g.alt_dm / 10, (g.alt_dm % 10).abs());
        let unc_str = format!("+/-{}.{}m", g.hor_unc_dm / 10, g.hor_unc_dm % 10);
        s.fill_rounded_rect(48, 184, 154, 38, 12.0, CARD_DARK, 255);
        s.text_centered(125, 195, &alt_str, RasterHeight::Size16, FontWeight::Bold, ACCENT_CYAN);
        s.fill_rounded_rect(214, 184, 154, 38, 12.0, CARD_DARK, 255);
        s.text_centered(291, 195, &unc_str, RasterHeight::Size16, FontWeight::Bold, ACCENT_YELLOW);

        // Satellites used/in_view + C/N0 bar meter
        s.fill_rounded_rect(54, 228, 308, 50, 12.0, CARD_DARK, 255);
        let sats_str = format!("SATS {}/{}", g.sats_used, g.sats_in_view);
        let cn0_str = format!("C/N0 {} dB-Hz", g.best_cn0);
        s.text(68, 235, &sats_str, RasterHeight::Size16, FontWeight::Bold, ACCENT_GREEN);
        s.text_centered(292, 235, &cn0_str, RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);

        // C/N0 signal bar (0..50 dB-Hz)
        s.fill_rounded_rect(68, 258, 280, 12, 6.0, CARD_HI, 255);
        let bar_w = ((g.best_cn0.min(50) as i32) * 280) / 50;
        if bar_w > 0 {
            let bar_col = if g.best_cn0 >= 32 {
                ACCENT_GREEN
            } else if g.best_cn0 >= 20 {
                ACCENT_YELLOW
            } else {
                ACCENT_ORANGE
            };
            s.fill_rounded_rect(68, 258, bar_w.max(8), 12, 6.0, bar_col, 255);
        }

        // START / STOP toggle button
        let active = self.gps_is_active();
        let btn_bg = if active { ACCENT_RED } else { ACCENT_GREEN };
        let btn_fg = if active { TEXT_WHITE } else { BG_BLACK };
        s.fill_rounded_rect(122, 288, 172, 46, 23.0, btn_bg, 255);
        s.text_centered(
            208,
            303,
            if active { "STOP GPS" } else { "START GPS" },
            RasterHeight::Size16,
            FontWeight::Bold,
            btn_fg,
        );

        let foot = format!("NMEA:{}  {}.{}m/s", g.nmea_count, g.speed_cms / 100, (g.speed_cms % 100) / 10);
        s.text_centered(208, 344, &foot, RasterHeight::Size16, FontWeight::Regular, TEXT_DIM);
    }

    fn render_chatgpt(&self, s: &mut Surface) {
        self.render_header(s, "VOICE AI", ACCENT_EMERALD);
        let c = self.chat;

        if !c.logged_in {
            if c.state == ChatState::WaitingForUser {
                s.text_centered(208, 80, "OPEN ON PHONE / PC", RasterHeight::Size16, FontWeight::Regular, TEXT_MUTED);
                s.text_centered(
                    208,
                    102,
                    "auth.openai.com/codex/device",
                    RasterHeight::Size16,
                    FontWeight::Bold,
                    ACCENT_CYAN,
                );

                s.fill_rounded_rect(58, 134, 300, 76, 18.0, CARD_DARK, 255);
                let code = c.user_code_str();
                let code_disp = if code.is_empty() { "--------" } else { code };
                s.text_centered(208, 156, code_disp, RasterHeight::Size32, FontWeight::Bold, TEXT_WHITE);

                let prev = c.preview_str();
                let hint = if prev.is_empty() { "Waiting for approval..." } else { prev };
                for (i, line) in wrap_text(hint, 28, 2).iter().enumerate() {
                    s.text_centered(
                        208,
                        222 + (i as i32) * 20,
                        line,
                        RasterHeight::Size16,
                        FontWeight::Regular,
                        TEXT_MUTED,
                    );
                }

                s.fill_rounded_rect(124, 282, 168, 46, 23.0, ACCENT_RED, 255);
                s.text_centered(208, 297, "CANCEL", RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);
            } else {
                // Idle / RequestingCode / Error before login
                let orb_col = match c.state {
                    ChatState::RequestingCode => ACCENT_CYAN,
                    ChatState::Error => ACCENT_RED,
                    _ => ACCENT_EMERALD,
                };
                s.fill_circle(208.0, 132.0, 44.0, orb_col, 40);
                s.fill_circle(208.0, 132.0, 32.0, orb_col, 255);
                draw_app_icon(s, WatchAppId::ChatGpt, 208.0, 132.0, 20.0);

                s.text_centered(208, 184, c.state.label(), RasterHeight::Size16, FontWeight::Bold, TEXT_WHITE);

                let prev = c.preview_str();
                let msg = if prev.is_empty() { "Sign in with OpenAI account" } else { prev };
                for (i, line) in wrap_text(msg, 28, 2).iter().enumerate() {
                    s.text_centered(
                        208,
                        212 + (i as i32) * 20,
                        line,
                        RasterHeight::Size16,
                        FontWeight::Regular,
                        TEXT_MUTED,
                    );
                }

                let requesting = c.state == ChatState::RequestingCode;
                let btn_bg = if requesting { ACCENT_RED } else { ACCENT_EMERALD };
                let btn_fg = if requesting { TEXT_WHITE } else { BG_BLACK };
                s.fill_rounded_rect(114, 282, 188, 46, 23.0, btn_bg, 255);
                s.text_centered(
                    208,
                    297,
                    if requesting { "CANCEL" } else { "SIGN IN" },
                    RasterHeight::Size16,
                    FontWeight::Bold,
                    btn_fg,
                );
            }
            return;
        }

        // Logged-in Realtime Voice UI
        let (orb_col, rate, amp) = match c.state {
            ChatState::Listening => (ACCENT_CYAN, 0.0065f32, 7.5f32),
            ChatState::Thinking => (ACCENT_YELLOW, 0.0055f32, 6.0f32),
            ChatState::Speaking => (ACCENT_EMERALD, 0.0085f32, 9.0f32),
            ChatState::Connecting => (ACCENT_BLUE, 0.0050f32, 5.0f32),
            ChatState::Error => (ACCENT_RED, 0.0030f32, 3.0f32),
            _ => (rgb(84, 94, 112), 0.0025f32, 2.5f32),
        };

        let pulse = sin_f32((self.uptime_ms as f32) * rate);
        let ocx = 208.0f32;
        let ocy = 138.0f32;
        s.fill_circle(ocx, ocy, 46.0 + amp * pulse, orb_col, 35);
        s.fill_circle(ocx, ocy, 36.0 + amp * 0.65 * pulse, orb_col, 85);
        s.fill_circle(ocx, ocy, 27.0 + amp * 0.35 * pulse, orb_col, 255);
        s.fill_circle(ocx, ocy - 8.0, 14.0, TEXT_WHITE, 38);

        // Animated inner waveform bars inside the orb
        let active = self.chat_voice_active();
        let bar_offsets = [-12.0f32, 0.0, 12.0];
        for (i, &dx) in bar_offsets.iter().enumerate() {
            let phase = sin_f32((self.uptime_ms as f32) * (rate * 1.4) + (i as f32) * 1.3);
            let half_h = if active { 6.0 + (phase * 6.0).abs() } else { 4.5 };
            s.draw_capsule(ocx + dx, ocy - half_h, ocx + dx, ocy + half_h, 2.2, TEXT_WHITE, 235);
        }

        s.text_centered(208, 196, c.state.label(), RasterHeight::Size16, FontWeight::Bold, orb_col);

        let prev = c.preview_str();
        let body = if prev.is_empty() { "Tap START to talk" } else { prev };
        for (i, line) in wrap_text(body, 28, 2).iter().enumerate() {
            s.text_centered(
                208,
                220 + (i as i32) * 20,
                line,
                RasterHeight::Size16,
                FontWeight::Regular,
                if prev.is_empty() { TEXT_MUTED } else { TEXT_WHITE },
            );
        }

        // Bottom touch pills: START/STOP voice and WATCH/BT PODS audio route
        let v_bg = if active { ACCENT_RED } else { ACCENT_EMERALD };
        let v_fg = if active { TEXT_WHITE } else { BG_BLACK };
        s.fill_rounded_rect(60, 282, 142, 46, 23.0, v_bg, 255);
        s.text_centered(
            131,
            297,
            if active { "STOP" } else { "START" },
            RasterHeight::Size16,
            FontWeight::Bold,
            v_fg,
        );

        let is_bt = c.audio_route == AudioRoute::BtHeadset;
        let r_bg = if is_bt { ACCENT_BLUE } else { CARD_HI };
        s.fill_rounded_rect(214, 282, 142, 46, 23.0, r_bg, 255);
        s.text_centered(
            285,
            297,
            if is_bt { "BT PODS" } else { "WATCH" },
            RasterHeight::Size16,
            FontWeight::Bold,
            TEXT_WHITE,
        );

        s.text_centered(208, 338, "TOP:VOICE  BOT:ROUTE", RasterHeight::Size16, FontWeight::Regular, TEXT_DIM);
    }
}

fn format_bd_addr(a: [u8; 6]) -> String {
    if a == [0; 6] {
        return String::from("--:--:--:--:--:--");
    }
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        a[5], a[4], a[3], a[2], a[1], a[0]
    )
}

fn format_coord(deg_e7: i32, pos_hemi: char, neg_hemi: char, valid: bool) -> String {
    if !valid {
        return format!("--.----- {pos_hemi}");
    }
    let hemi = if deg_e7 >= 0 { pos_hemi } else { neg_hemi };
    let abs = deg_e7.unsigned_abs();
    let deg = abs / 10_000_000;
    let frac5 = (abs % 10_000_000) / 100;
    format!("{deg}.{frac5:05} {hemi}")
}

fn truncate_str(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn wrap_text(text: &str, max_chars: usize, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_chars = 0usize;
    for word in text.split_whitespace() {
        let wlen = word.chars().count();
        if cur_chars == 0 {
            let take = truncate_str(word, max_chars);
            cur.push_str(take);
            cur_chars = take.chars().count();
        } else if cur_chars + 1 + wlen <= max_chars {
            cur.push(' ');
            cur.push_str(word);
            cur_chars += 1 + wlen;
        } else {
            lines.push(cur);
            if lines.len() >= max_lines {
                return lines;
            }
            cur = String::from(truncate_str(word, max_chars));
            cur_chars = cur.chars().count();
        }
    }
    if !cur.is_empty() && lines.len() < max_lines {
        lines.push(cur);
    }
    lines
}

/// Crisp vector glyphs drawn inside each circular honeycomb app icon.
fn draw_app_icon(s: &mut Surface, app: WatchAppId, cx: f32, cy: f32, r: f32) {
    match app {
        WatchAppId::WatchFace => {
            s.stroke_circle(cx, cy, r, 2.5, TEXT_WHITE, 255);
            s.draw_capsule(cx, cy, cx, cy - r * 0.65, 1.8, TEXT_WHITE, 255);
            s.draw_capsule(cx, cy, cx + r * 0.55, cy + r * 0.2, 1.6, ACCENT_ORANGE, 255);
        }
        WatchAppId::Stopwatch => {
            s.stroke_circle(cx, cy + r * 0.1, r * 0.85, 2.8, TEXT_WHITE, 255);
            s.draw_capsule(cx - r * 0.25, cy - r * 0.95, cx + r * 0.25, cy - r * 0.95, 2.2, TEXT_WHITE, 255);
            s.draw_capsule(cx, cy + r * 0.1, cx + r * 0.45, cy - r * 0.35, 2.0, TEXT_WHITE, 255);
        }
        WatchAppId::Haptics => {
            // Vibrating core + twin wave arcs
            s.fill_rounded_rect((cx - r * 0.28) as i32, (cy - r * 0.52) as i32, (r * 0.56) as i32, (r * 1.04) as i32, 4.0, TEXT_WHITE, 255);
            s.draw_capsule(cx - r * 0.65, cy - r * 0.38, cx - r * 0.65, cy + r * 0.38, 2.0, TEXT_WHITE, 230);
            s.draw_capsule(cx + r * 0.65, cy - r * 0.38, cx + r * 0.65, cy + r * 0.38, 2.0, TEXT_WHITE, 230);
            s.draw_capsule(cx - r * 0.95, cy - r * 0.22, cx - r * 0.95, cy + r * 0.22, 1.6, TEXT_WHITE, 180);
            s.draw_capsule(cx + r * 0.95, cy - r * 0.22, cx + r * 0.95, cy + r * 0.22, 1.6, TEXT_WHITE, 180);
        }
        WatchAppId::Battery => {
            // Lightning bolt inside battery pill
            s.draw_capsule(cx + r * 0.15, cy - r * 0.72, cx - r * 0.32, cy + r * 0.05, 2.5, BG_BLACK, 255);
            s.draw_capsule(cx - r * 0.32, cy + r * 0.05, cx + r * 0.28, cy + r * 0.05, 2.5, BG_BLACK, 255);
            s.draw_capsule(cx + r * 0.28, cy + r * 0.05, cx - r * 0.15, cy + r * 0.72, 2.5, BG_BLACK, 255);
        }
        WatchAppId::Wifi => {
            // Classic Wi-Fi dot + 3 concentric upward arcs
            let oy = cy + r * 0.56;
            s.fill_circle(cx, oy, r * 0.17, TEXT_WHITE, 255);
            s.stroke_arc(cx, oy, r * 0.48, 2.4, 315.0, 90.0, TEXT_WHITE);
            s.stroke_arc(cx, oy, r * 0.84, 2.4, 315.0, 90.0, TEXT_WHITE);
            s.stroke_arc(cx, oy, r * 1.18, 2.4, 315.0, 90.0, TEXT_WHITE);
        }
        WatchAppId::Bluetooth => {
            // Classic Bluetooth rune
            s.draw_capsule(cx, cy - r * 0.82, cx, cy + r * 0.82, 2.0, TEXT_WHITE, 255);
            s.draw_capsule(cx, cy - r * 0.82, cx + r * 0.56, cy - r * 0.34, 2.0, TEXT_WHITE, 255);
            s.draw_capsule(cx + r * 0.56, cy - r * 0.34, cx - r * 0.50, cy + r * 0.42, 2.0, TEXT_WHITE, 255);
            s.draw_capsule(cx, cy + r * 0.82, cx + r * 0.56, cy + r * 0.34, 2.0, TEXT_WHITE, 255);
            s.draw_capsule(cx + r * 0.56, cy + r * 0.34, cx - r * 0.50, cy - r * 0.42, 2.0, TEXT_WHITE, 255);
        }
        WatchAppId::Gps => {
            // Precision GPS crosshair & center fix dot
            s.stroke_circle(cx, cy, r * 0.62, 2.5, BG_BLACK, 255);
            s.fill_circle(cx, cy, r * 0.22, BG_BLACK, 255);
            for deg in [0.0f32, 90.0, 180.0, 270.0] {
                let (x0, y0) = Surface::polar(cx, cy, r * 0.62, deg);
                let (x1, y1) = Surface::polar(cx, cy, r * 0.96, deg);
                s.draw_capsule(x0, y0, x1, y1, 2.1, BG_BLACK, 255);
            }
        }
        WatchAppId::ChatGpt => {
            // Voice AI orb ring + 5-bar voice waveform
            s.stroke_circle(cx, cy, r * 0.88, 1.8, TEXT_WHITE, 165);
            let bars = [
                (-0.50f32, 0.24f32),
                (-0.25, 0.50),
                (0.0, 0.72),
                (0.25, 0.46),
                (0.50, 0.22),
            ];
            for (bx, bh) in bars {
                s.draw_capsule(cx + r * bx, cy - r * bh, cx + r * bx, cy + r * bh, 1.9, TEXT_WHITE, 255);
            }
        }
        WatchAppId::Touch => {
            s.stroke_circle(cx, cy, r * 0.88, 2.4, BG_BLACK, 230);
            s.stroke_circle(cx, cy, r * 0.52, 2.4, BG_BLACK, 240);
            s.fill_circle(cx, cy, r * 0.22, BG_BLACK, 255);
        }
        WatchAppId::Hardware => {
            // Watch case + 3 side pushers
            s.stroke_circle(cx - r * 0.12, cy, r * 0.68, 2.6, TEXT_WHITE, 255);
            s.draw_capsule(cx + r * 0.72, cy - r * 0.42, cx + r * 0.92, cy - r * 0.42, 2.0, TEXT_WHITE, 255);
            s.draw_capsule(cx + r * 0.78, cy, cx + r * 1.0, cy, 2.4, TEXT_WHITE, 255);
            s.draw_capsule(cx + r * 0.72, cy + r * 0.42, cx + r * 0.92, cy + r * 0.42, 2.0, TEXT_WHITE, 255);
        }
        WatchAppId::DisplayTest => {
            // Sunburst brightness glyph
            s.fill_circle(cx, cy, r * 0.42, BG_BLACK, 255);
            for i in 0..8 {
                let deg = (i as f32) * 45.0;
                let (x0, y0) = Surface::polar(cx, cy, r * 0.62, deg);
                let (x1, y1) = Surface::polar(cx, cy, r * 0.92, deg);
                s.draw_capsule(x0, y0, x1, y1, 2.0, BG_BLACK, 255);
            }
        }
        WatchAppId::Mic => {
            // Capsule microphone glyph + stand arc
            s.fill_rounded_rect(
                (cx - r * 0.30) as i32,
                (cy - r * 0.78) as i32,
                (r * 0.60) as i32,
                (r * 0.96) as i32,
                r * 0.30,
                TEXT_WHITE,
                255,
            );
            s.stroke_arc(cx, cy - r * 0.08, r * 0.56, 2.4, 90.0, 180.0, TEXT_WHITE);
            s.draw_capsule(cx, cy + r * 0.48, cx, cy + r * 0.84, 2.2, TEXT_WHITE, 255);
            s.draw_capsule(cx - r * 0.36, cy + r * 0.84, cx + r * 0.36, cy + r * 0.84, 2.2, TEXT_WHITE, 255);
        }
        WatchAppId::System => {
            // Power glyph
            s.stroke_arc(cx, cy, r * 0.72, 3.0, 35.0, 290.0, TEXT_WHITE);
            s.draw_capsule(cx, cy - r * 0.9, cx, cy - r * 0.15, 2.4, TEXT_WHITE, 255);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn honeycomb_icons_stay_inside_round_dial() {
        assert_eq!(LAUNCHER_APPS.len(), 13);
        for scroll in [LAUNCHER_SCROLL_MIN, 0.0, LAUNCHER_SCROLL_MAX] {
            let items = honeycomb_layout(scroll);
            assert_eq!(items.len(), LAUNCHER_APPS.len());
            for item in &items {
                let dx = item.cx - WATCH_CENTER;
                let dy = item.cy - WATCH_CENTER;
                let outer = sqrt_f32(dx * dx + dy * dy) + item.radius;
                assert!(outer <= 207.0, "icon {:?} overflowed circular dial at scroll={scroll}: {outer}", item.app);
            }
        }
    }

    #[test]
    fn launcher_button_navigation_and_auto_scroll() {
        let mut st = WatchState::new();
        st.screen = Screen::Launcher;
        let start = st.launcher_focus;
        // Cycle through all 13 icons and verify wrap-around + auto-scroll clamping
        for _ in 0..LAUNCHER_APPS.len() {
            let act = st.handle_input(InputEvent::Button { id: ButtonId::Bottom, pressed: true });
            assert!(matches!(act, Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, .. })));
            let _ = st.handle_input(InputEvent::Button { id: ButtonId::Bottom, pressed: false });
            assert!((LAUNCHER_SCROLL_MIN..=LAUNCHER_SCROLL_MAX).contains(&st.launcher_scroll));
            let focused = honeycomb_layout(st.launcher_scroll)
                .into_iter()
                .find(|i| i.index == st.launcher_focus)
                .unwrap();
            assert!((focused.cy - WATCH_CENTER).abs() <= 130.0);
        }
        assert_eq!(st.launcher_focus, start);
    }

    #[test]
    fn wifi_bt_gps_chatgpt_interactions() {
        let mut st = WatchState::new();

        // Wi-Fi controls
        st.screen = Screen::Wifi;
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 100, y: 275, pressure: 40 }),
            Some(WatchAction::WifiScan)
        );
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 208, y: 275, pressure: 40 }),
            Some(WatchAction::WifiTestHttp)
        );
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 316, y: 275, pressure: 40 }),
            Some(WatchAction::WifiDisconnect)
        );

        // Bluetooth scan, device select/connect, and passkey confirm
        st.screen = Screen::Bluetooth;
        let mut pods = BtDeviceInfo {
            addr: [0x22, 0x11, 0x90, 0x38, 0xC1, 0xA4],
            class: BtDeviceClass::Headset,
            transport: BtTransport::Classic,
            rssi: -48,
            ..BtDeviceInfo::default()
        };
        pods.set_name("AirPods Pro 3");
        let mut kbd = BtDeviceInfo {
            addr: [0x66, 0x55, 0x44, 0x26, 0x2C, 0xDC],
            class: BtDeviceClass::Keyboard,
            transport: BtTransport::Le,
            rssi: -56,
            ..BtDeviceInfo::default()
        };
        kbd.set_name("Keychron K3");
        st.update_bt_devices(alloc::vec![pods, kbd]);

        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 135, y: 300, pressure: 40 }),
            Some(WatchAction::BtScan { start: true })
        );
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 200, y: 200, pressure: 40 }),
            Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, strength_pct: 50 })
        );
        assert_eq!(st.bt_selected, 1);
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 280, y: 300, pressure: 40 }),
            Some(WatchAction::BtConnect { index: 1 })
        );

        // Crown connects selected device
        assert_eq!(
            st.handle_input(InputEvent::Button { id: ButtonId::Crown, pressed: true }),
            Some(WatchAction::BtConnect { index: 1 })
        );
        let _ = st.handle_input(InputEvent::Button { id: ButtonId::Crown, pressed: false });

        // Passkey confirm overlay YES / NO
        st.bt.confirm_active = true;
        st.bt.passkey = 482_910;
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 130, y: 270, pressure: 40 }),
            Some(WatchAction::BtConfirmPasskey { accept: true })
        );
        st.bt.confirm_active = true;
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 280, y: 270, pressure: 40 }),
            Some(WatchAction::BtConfirmPasskey { accept: false })
        );

        // GPS toggle
        st.screen = Screen::Gps;
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 208, y: 310, pressure: 40 }),
            Some(WatchAction::GpsSetActive { active: true })
        );
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 208, y: 310, pressure: 40 }),
            Some(WatchAction::GpsSetActive { active: false })
        );

        // ChatGPT Voice login -> cancel -> voice start/stop -> audio route toggle
        st.screen = Screen::ChatGpt;
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 208, y: 305, pressure: 40 }),
            Some(WatchAction::ChatStartLogin)
        );
        st.chat.state = ChatState::WaitingForUser;
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 208, y: 305, pressure: 40 }),
            Some(WatchAction::ChatCancelLogin)
        );
        st.chat.logged_in = true;
        st.chat.state = ChatState::Idle;
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 130, y: 305, pressure: 40 }),
            Some(WatchAction::ChatSetVoice { active: true })
        );
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 130, y: 305, pressure: 40 }),
            Some(WatchAction::ChatSetVoice { active: false })
        );
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 280, y: 305, pressure: 40 }),
            Some(WatchAction::ChatSetRoute(AudioRoute::BtHeadset))
        );
        assert_eq!(
            st.handle_input(InputEvent::TouchDown { slot: 0, x: 280, y: 305, pressure: 40 }),
            Some(WatchAction::ChatSetRoute(AudioRoute::Watch))
        );
    }

    #[test]
    fn button_and_touch_navigation_flows() {
        let mut st = WatchState::new();
        assert_eq!(st.screen, Screen::WatchFace);

        // Crown opens Honeycomb Launcher
        let act = st.handle_input(InputEvent::Button { id: ButtonId::Crown, pressed: true });
        assert_eq!(st.screen, Screen::Launcher);
        assert!(matches!(act, Some(WatchAction::PlayHaptic { pattern: HapticPattern::Tick, .. })));

        // Tap the Haptics icon directly
        let haptics_item = honeycomb_layout(0.0).into_iter().find(|i| i.app == WatchAppId::Haptics).unwrap();
        let _ = st.handle_input(InputEvent::TouchDown { slot: 0, x: haptics_item.cx as u16, y: haptics_item.cy as u16, pressure: 40 });
        let act = st.handle_input(InputEvent::TouchUp { slot: 0 });
        assert_eq!(st.screen, Screen::Haptics);
        assert!(matches!(act, Some(WatchAction::PlayHaptic { pattern: HapticPattern::Click, .. })));

        // Trigger Buzz haptic button
        let act = st.handle_input(InputEvent::TouchDown { slot: 0, x: 140, y: 260, pressure: 40 });
        assert!(matches!(act, Some(WatchAction::PlayHaptic { pattern: HapticPattern::Buzz, .. })));

        // System reboot bootloader action
        st.screen = Screen::System;
        let act = st.handle_input(InputEvent::TouchDown { slot: 0, x: 208, y: 195, pressure: 40 });
        assert_eq!(act, Some(WatchAction::Reboot { bootloader: true }));

        // Mic & Audio screen toggles capture, listen, and speaker chime
        st.screen = Screen::Mic;
        let act = st.handle_input(InputEvent::Button { id: ButtonId::Top, pressed: true });
        assert_eq!(act, Some(WatchAction::SetAudioCapture { active: false }));
        let _ = st.handle_input(InputEvent::Button { id: ButtonId::Top, pressed: false });
        let act = st.handle_input(InputEvent::Button { id: ButtonId::Bottom, pressed: true });
        assert_eq!(act, Some(WatchAction::SetAudioListen { armed: false }));
        let act = st.handle_input(InputEvent::TouchDown { slot: 0, x: 320, y: 286, pressure: 40 });
        assert_eq!(act, Some(WatchAction::PlayChime));

        // Display screen brightness presets emit DSI0 brightness action
        st.screen = Screen::DisplayTest;
        let act = st.handle_input(InputEvent::TouchDown { slot: 0, x: 100, y: 300, pressure: 40 });
        assert_eq!(act, Some(WatchAction::SetBrightness { pct: 20 }));
    }

    #[test]
    fn all_screens_render_without_panic_and_respect_bezel() {
        let mut surf = Surface::new(WATCH_SIZE, WATCH_SIZE);
        let mut st = WatchState::new();
        for screen in [
            Screen::WatchFace,
            Screen::Launcher,
            Screen::Stopwatch,
            Screen::Haptics,
            Screen::Battery,
            Screen::Wifi,
            Screen::Bluetooth,
            Screen::Gps,
            Screen::ChatGpt,
            Screen::Touch,
            Screen::Hardware,
            Screen::DisplayTest,
            Screen::Mic,
            Screen::System,
        ] {
            st.screen = screen;
            st.render(&mut surf);
            // Corner pixel (0, 0) must be pure OLED black outside the round bezel
            assert_eq!(surf.pixels[0], 0);
            // Center region must have non-zero drawn pixels
            assert!(surf.pixels.iter().any(|&p| p != 0), "screen {screen:?} drew nothing");
        }

        // Also exercise BT passkey overlay and ChatGPT WaitingForUser + logged-in Speaking states
        st.screen = Screen::Bluetooth;
        st.bt.confirm_active = true;
        st.bt.passkey = 123_456;
        st.render(&mut surf);
        assert_eq!(surf.pixels[0], 0);

        st.screen = Screen::ChatGpt;
        st.chat.logged_in = false;
        st.chat.state = ChatState::WaitingForUser;
        st.chat.set_user_code("WXYZ-1234");
        st.render(&mut surf);
        assert_eq!(surf.pixels[0], 0);

        st.chat.logged_in = true;
        st.chat.state = ChatState::Speaking;
        st.chat.set_preview("Hello from Oscar Watch!");
        st.render(&mut surf);
        assert_eq!(surf.pixels[0], 0);
    }
}
