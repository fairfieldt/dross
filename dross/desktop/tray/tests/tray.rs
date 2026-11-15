use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_tray::{
    icons,
    model::{self, Battery, Joined, Power, Wired, WifiGlyph},
    panel::{BatteryPanel, NetworkPanel, Outcome, VolumePanel, Wifi, WifiPanel, ZonePanel},
    volume::{Client as VolumeClient, Volume},
    settings::Settings,
};
use oscar_ui::{Action, Event, Headless, Role, Ui, UiOptions};
use oscar_wifi_control::{
    Bss, Link, Radio, Result, ScanState, Security, Ssid, Status, capability,
    fake::Fake,
    profile::ProfileId,
    service::{Authority, Controller},
    wire::{Reply, Request, SavedNetwork},
};
use powerd::battery::{self, Snapshot};
use std::{fs, path::Path};

const SECOND: u64 = 1_000_000_000;

fn status(radio: Radio, link: Link, ssid: &[u8], dbm: Option<i16>) -> Status {
    Status {
        radio,
        link,
        profile: None,
        bssid: None,
        ssid: Ssid::new(ssid).unwrap(),
        frequency_mhz: None,
        signal_dbm: dbm,
        scan_generation: 0,
        scan: ScanState::Idle,
    }
}
fn bss(last: u8, ssid: &[u8], dbm: i16, security: Security) -> Bss {
    Bss { bssid: [2, 0, 0, 0, 0, last], ssid: Ssid::new(ssid).unwrap(), frequency_mhz: 2412, signal_dbm: dbm, security }
}

#[test]
fn wifi_icon_follows_radio_link_and_signal() {
    assert_eq!(model::wifi_glyph(&status(Radio::Off, Link::Down, b"", None)), WifiGlyph::Off);
    assert_eq!(model::wifi_glyph(&status(Radio::On, Link::Down, b"", None)), WifiGlyph::Idle);
    // Joining isn't connected: only a proven link shows bars.
    assert_eq!(model::wifi_glyph(&status(Radio::On, Link::Authenticating, b"Home", Some(-40))), WifiGlyph::Idle);
    assert_eq!(model::wifi_glyph(&status(Radio::Unknown, Link::Authorized, b"Home", Some(-40))), WifiGlyph::Idle);
    for (dbm, bars) in [(-30, 4), (-55, 4), (-56, 3), (-67, 3), (-68, 2), (-78, 2), (-79, 1), (-100, 1)] {
        assert_eq!(model::wifi_glyph(&status(Radio::On, Link::Authorized, b"Home", Some(dbm))), WifiGlyph::Bars(bars), "{dbm}");
    }
    assert_eq!(model::wifi_glyph(&status(Radio::On, Link::Authorized, b"Home", None)), WifiGlyph::Bars(4));
}

fn reading(valid: u32, flags: u32, percent: u32) -> Snapshot {
    Snapshot { valid, flags, started_ns: 10, finished_ns: 20, generation: 1, capacity_percent: percent, ..Snapshot::default() }
}

#[test]
fn battery_needs_a_fresh_level_and_never_guesses_where_power_comes_from() {
    use battery::*;
    let now = 30;
    assert_eq!(model::battery(&reading(CAPACITY, 0, 82), now), Some(Battery { percent: 82, power: Power::Unknown }));
    assert_eq!(
        model::battery(&reading(CAPACITY | SYSTEM_CHARGING | ADAPTER_ONLINE, SYSTEM_CHARGING | ADAPTER_ONLINE, 40), now),
        Some(Battery { percent: 40, power: Power::Charging })
    );
    // What hallow reported on its charger at 100%.
    assert_eq!(
        model::battery(&reading(CAPACITY | SYSTEM_CHARGING | ADAPTER_ONLINE, ADAPTER_ONLINE, 100), now),
        Some(Battery { percent: 100, power: Power::PluggedIn })
    );
    assert_eq!(
        model::battery(&reading(CAPACITY | SYSTEM_CHARGING | ADAPTER_ONLINE, 0, 55), now),
        Some(Battery { percent: 55, power: Power::OnBattery })
    );
    // A flag that isn't valid says nothing, whatever its bit holds.
    assert_eq!(model::battery(&reading(CAPACITY, SYSTEM_CHARGING, 55), now), Some(Battery { percent: 55, power: Power::Unknown }));
    assert_eq!(model::battery(&reading(SYSTEM_CHARGING, SYSTEM_CHARGING, 0), now), None, "no level");
    assert_eq!(model::battery(&reading(CAPACITY, 0, 82), now + MAX_AGE_NS), None, "stale");
    assert_eq!(model::battery(&Snapshot::default(), now), None);
    assert_eq!(model::battery(&reading(CAPACITY, 0, 101), now), None);
}

#[test]
fn wired_icon_only_with_a_wired_link() {
    use dross_rt::protocol::network::LinkInfo;
    let link = |wired, up, address: Option<[u8; 4]>| LinkInfo { wired, up, default_route: up, preferred: up, address, prefix: 24 };
    assert_eq!(model::wired(&[None, None]), None);
    assert_eq!(model::wired(&[None, Some(link(false, true, Some([10, 0, 0, 2])))]), None, "Wi-Fi alone");
    assert_eq!(
        model::wired(&[Some(link(true, true, Some([10, 0, 0, 2]))), None]),
        Some(Wired { up: true, address: Some([10, 0, 0, 2]) })
    );
    assert_eq!(model::wired(&[Some(link(true, false, Some([10, 0, 0, 2]))), None]), Some(Wired { up: false, address: None }));
    assert_eq!(model::wired(&[Some(link(true, true, None)), None]), Some(Wired { up: false, address: None }), "no address yet");
    assert_eq!(model::dotted([192, 168, 1, 20]), "192.168.1.20");
}

#[test]
fn network_list_merges_orders_and_keeps_saved_ones() {
    let scan = [
        bss(1, b"Cafe", -70, Security::Open),
        bss(2, b"Home", -80, Security::Wpa2PersonalCcmp),
        bss(3, b"Home", -50, Security::Wpa2PersonalCcmp),
        bss(4, b"", -30, Security::Open),
        bss(5, b"Office", -60, Security::OtherProtected),
    ];
    let saved = [
        SavedNetwork { id: ProfileId::new(1).unwrap(), security: Security::Wpa2PersonalCcmp, ssid: Ssid::new(b"Home").unwrap() },
        SavedNetwork { id: ProfileId::new(2).unwrap(), security: Security::Open, ssid: Ssid::new(b"Airport").unwrap() },
    ];
    let idle = status(Radio::On, Link::Down, b"", None);
    let rows = model::networks(&scan, &saved, &idle, None);
    let names: Vec<&str> = rows.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["Home", "Office", "Cafe", "Airport"], "strongest first, hidden left out, saved out of range last");
    assert_eq!((rows[0].bars, rows[0].saved.map(|id| id.get())), (Some(4), Some(1)));
    assert!(rows[0].joinable() && !rows[0].needs_password(), "saved: no password asked");
    assert!(!rows[1].joinable(), "a kind that can't be joined");
    assert!(rows[2].joinable() && !rows[2].needs_password());
    assert!(!rows[3].joinable() && rows[3].bars.is_none());
    // The one in use comes first, even when a scan missed it.
    let on_cafe = status(Radio::On, Link::Authorized, b"Cafe", Some(-70));
    let rows = model::networks(&scan, &saved, &on_cafe, None);
    assert_eq!((rows[0].name.as_str(), rows[0].joined), ("Cafe", Joined::Yes));
    let rows = model::networks(&scan[1..], &saved, &on_cafe, None);
    assert_eq!((rows[0].name.as_str(), rows[0].joined, rows[0].bars), ("Cafe", Joined::Yes, Some(2)));
    let rows = model::networks(&scan, &[], &idle, Some(Ssid::new(b"Home").unwrap()));
    assert_eq!(rows[0].joined, Joined::Joining);
    assert!(rows[0].needs_password());
    let many: Vec<Bss> = (0..200u8).map(|i| bss(i, format!("n{i}").as_bytes(), -60, Security::Open)).collect();
    assert_eq!(model::networks(&many, &[], &idle, None).len(), model::MAX_ROWS);
}

fn dark(pixels: &icons::Pixels) -> usize {
    pixels.iter().filter(|p| **p == 0x101010).count()
}
#[test]
fn icons_differ_by_state() {
    let bars: Vec<_> = (0..=4).map(|b| icons::wifi(WifiGlyph::Bars(b))).collect();
    for pair in bars.windows(2) {
        assert!(dark(&pair[0]) < dark(&pair[1]), "more signal, more dark bars");
    }
    assert_ne!(icons::wifi(WifiGlyph::Off), icons::wifi(WifiGlyph::Idle));
    assert_ne!(icons::wifi(WifiGlyph::Idle), bars[1]);
    let level = |percent, power| icons::battery(Battery { percent, power });
    assert!(dark(&level(0, Power::OnBattery)) < dark(&level(50, Power::OnBattery)));
    assert!(dark(&level(50, Power::OnBattery)) < dark(&level(100, Power::OnBattery)));
    assert_ne!(level(50, Power::Charging), level(50, Power::PluggedIn));
    assert_eq!(level(50, Power::OnBattery), level(50, Power::PluggedIn));
    assert!(level(5, Power::OnBattery).contains(&0xa02020), "low is marked");
    assert!(!level(5, Power::Charging).contains(&0xa02020));
    assert_ne!(icons::wired(Wired { up: true, address: None }), icons::wired(Wired { up: false, address: None }));
    // Every icon is drawn on the taskbar's own color, so its corners are the taskbar.
    for icon in [icons::wifi(WifiGlyph::Off), level(100, Power::Charging), icons::wired(Wired { up: false, address: None })] {
        assert_eq!((icon[0], icon[15], icon[255]), (icons::FACE, icons::FACE, icons::FACE));
    }
}

/// The real control logic over the fake radio, with a way to make joins fail as a wrong password does.
struct Service {
    controller: Controller<Fake>,
    refuse_joins: bool,
    gone: bool,
    calls: Vec<String>,
}
impl Service {
    fn new() -> Self {
        Self { controller: Controller::new(Fake::default()), refuse_joins: false, gone: false, calls: Vec::new() }
    }
}
impl Wifi for Service {
    fn call(&mut self, request: Request) -> Result<Reply> {
        if self.gone {
            return Err(oscar_wifi_control::Error::Unavailable);
        }
        self.calls.push(format!("{request:?}"));
        if self.refuse_joins && matches!(request, Request::Join(_)) {
            return self.controller.handle(Authority::ManageProfilesAndRadio, Request::Status, 0);
        }
        self.controller.handle(Authority::ManageProfilesAndRadio, request, 0)
    }
}

/// What the window says, without the marks that keep a name's direction to itself.
fn described(ui: &mut Ui<Headless>) -> Vec<oscar_ui::Info> {
    let mut all = ui.describe();
    for info in &mut all {
        info.name.retain(|c| !matches!(c, '\u{2068}' | '\u{2069}'));
    }
    all
}
fn window(width: u32, height: u32) -> Ui<Headless> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(1 << 20);
    text.register(Box::leak(fs::read(dir.join("fonts/NotoSans-Regular.ttf")).unwrap().into_boxed_slice()));
    Ui::open(Headless::default(), UiOptions { width, height, scale: 1, text, intl: Intl::new(&["en"]) }).unwrap()
}
struct Opened {
    ui: Ui<Headless>,
    panel: WifiPanel,
    service: Service,
    now: u64,
}
impl Opened {
    fn new() -> Self {
        let mut ui = window(300, 340);
        let root = ui.root();

        let mut panel = WifiPanel::build(&mut ui, root, capability::ALL);
        let mut service = Service::new();
        panel.refresh(&mut ui, &mut service, SECOND);
        ui.frame().unwrap();
        let mut opened = Self { ui, panel, service, now: SECOND };
        // The panel is drawn before its first scan, which a real radio takes seconds to start.
        assert!(opened.says("Looking for networks…") && opened.rows().is_empty());
        assert!(!opened.service.calls.iter().any(|call| call.starts_with("Scan")));
        opened.later(1);
        opened
    }
    /// Lets time pass, as the program's loop does while the panel is open.
    fn later(&mut self, seconds: u64) {
        self.now += seconds * SECOND;
        self.panel.refresh(&mut self.ui, &mut self.service, self.now);
        self.settle();
    }
    fn settle(&mut self) -> Outcome {
        let mut outcome = Outcome::Stay;
        loop {
            let clock = self.ui.backend().clock;
            match self.ui.wait(clock).unwrap() {
                Event::Timeout => return outcome,
                event => {
                    if self.panel.handle(&mut self.ui, &mut self.service, event, self.now) == Outcome::Close {
                        outcome = Outcome::Close;
                    }
                }
            }
        }
    }
    fn shown(&mut self, role: Role, name: &str) -> Option<oscar_ui::Info> {
        described(&mut self.ui).into_iter().find(|i| i.role == role && i.name == name && i.shown)
    }
    fn rows(&mut self) -> Vec<String> {
        self.shown(Role::List, "Networks").map(|list| list.items.into_iter().map(|item| item.name).collect()).unwrap_or_default()
    }
    fn choose(&mut self, name: &str) {
        let list = self.shown(Role::List, "Networks").unwrap();
        let at = list.items.iter().position(|item| item.name.starts_with(name)).unwrap_or_else(|| panic!("no row {name}"));
        self.ui.invoke(list.id, Action::Choose(at));
        self.settle();
    }
    fn press(&mut self, button: &str) {
        let button = self.shown(Role::Button, button).unwrap_or_else(|| panic!("no button {button}"));
        assert!(button.enabled);
        self.ui.invoke(button.id, Action::Activate);
        self.settle();
        // A join is asked for at the refresh after the press, which the program runs at once.
        if self.panel.wants_refresh() {
            assert!(self.says_start("Joining "));
            self.later(0);
        }
    }
    fn says_start(&mut self, text: &str) -> bool {
        described(&mut self.ui).into_iter().any(|i| i.role == Role::Label && i.shown && i.name.starts_with(text))
    }
    fn says(&mut self, text: &str) -> bool {
        self.shown(Role::Label, text).is_some()
    }
    fn buttons(&mut self) -> Vec<String> {
        described(&mut self.ui).into_iter().filter(|i| i.role == Role::Button && i.shown).map(|i| i.name).collect()
    }
}

#[test]
fn wifi_panel_lists_joins_an_open_network_disconnects_and_forgets() {
    let mut p = Opened::new();
    assert_eq!(p.rows().len(), 3);
    assert!(p.rows()[0].starts_with("Home") && p.rows()[1].starts_with("Cafe") && p.rows()[2].starts_with("Neighbour"));
    assert!(p.says("Not connected."));
    assert!(p.buttons().is_empty(), "nothing to press until a network is chosen");
    p.choose("Cafe");
    assert_eq!(p.buttons(), ["Join"]);
    p.press("Join");
    assert!(p.says("Connected to Cafe."), "{:?}", p.ui.summary());
    assert!(p.rows()[0].starts_with("Cafe"), "the one in use comes first: {:?}", p.rows());
    assert_eq!(model::wifi_glyph(p.panel.status().unwrap()), WifiGlyph::Bars(3));
    p.choose("Cafe");
    assert_eq!(p.buttons(), ["Forget", "Disconnect"]);
    p.press("Disconnect");
    assert!(p.says("Not connected."));
    p.choose("Cafe");
    assert_eq!(p.buttons(), ["Forget", "Join"], "saved now");
    p.press("Forget");
    p.choose("Cafe");
    assert_eq!(p.buttons(), ["Join"]);
    assert!(p.service.calls.iter().any(|call| call.starts_with("ForgetNetwork")));
}

#[test]
fn wifi_panel_asks_for_a_password_checks_its_length_and_never_shows_it() {
    let mut p = Opened::new();
    p.choose("Home");
    p.press("Join");
    assert!(p.says("Password for Home"));
    assert!(p.shown(Role::List, "Networks").is_none(), "the form takes the list's place");
    let field = p.shown(Role::TextField, "Password").unwrap();
    p.ui.invoke(field.id, Action::SetValue("short".into()));
    p.press("Join");
    assert!(p.says("Enter 8 to 63 characters."));
    assert!(p.says("Password for Home"), "still asking");
    p.ui.invoke(field.id, Action::SetValue("correct horse".into()));
    assert!(!p.ui.summary().contains("correct horse"), "a secret isn't in what the window says");
    p.press("Join");
    assert!(p.says("Connected to Home."), "{}", p.ui.summary());
    assert!(p.shown(Role::List, "Networks").is_some());
    assert!(!p.service.calls.iter().any(|call| call.contains("correct horse")), "nor in a request's description");
    // Saved now: joining again asks nothing.
    p.choose("Home");
    p.press("Disconnect");
    p.choose("Home");
    p.press("Join");
    assert!(p.says("Connected to Home."));
}

#[test]
fn wifi_panel_cancel_leaves_the_form_without_saving() {
    let mut p = Opened::new();
    p.choose("Home");
    p.press("Join");
    p.press("Cancel");
    assert!(p.shown(Role::List, "Networks").is_some());
    assert!(!p.service.calls.iter().any(|call| call.starts_with("SaveNetwork")));
    assert!(p.says("Not connected."));
}

#[test]
fn a_refused_join_says_so_and_forgets_the_password_it_saved() {
    let mut p = Opened::new();
    p.service.refuse_joins = true;
    p.choose("Home");
    p.press("Join");
    let field = p.shown(Role::TextField, "Password").unwrap();
    p.ui.invoke(field.id, Action::SetValue("wrong password".into()));
    p.press("Join");
    assert!(p.says("Joining Home…"), "{}", p.ui.summary());
    p.later(2);
    assert!(p.says("Joining Home…"), "a link that's down for a moment isn't a refusal yet");
    p.later(4);
    assert!(p.says("Couldn't join Home. Check the password."), "{}", p.ui.summary());
    assert!(p.service.controller.saved().is_empty(), "the wrong password isn't kept");
    // An open network that refuses has no password to check.
    p.choose("Cafe");
    p.press("Join");
    p.later(6);
    assert!(p.says("Couldn't join Cafe."));
}

#[test]
fn wifi_switch_turns_the_radio_off_and_on() {
    let mut p = Opened::new();
    p.choose("Cafe");
    p.press("Join");
    let switch = p.shown(Role::Checkbox, "Wi-Fi").unwrap();
    p.ui.invoke(switch.id, Action::Activate);
    p.settle();
    assert!(p.says("Wi-Fi is off."), "{}", p.ui.summary());
    assert!(p.rows().is_empty());
    assert_eq!(model::wifi_glyph(p.panel.status().unwrap()), WifiGlyph::Off);
    p.ui.invoke(switch.id, Action::Activate);
    p.settle();
    assert_eq!(p.rows().len(), 3);
    assert!(p.says("Not connected."));
}

#[test]
fn wifi_panel_without_a_radio_switch_or_a_service() {
    let mut ui = window(300, 340);
    let root = ui.root();

    let mut panel = WifiPanel::build(&mut ui, root, capability::SCAN | capability::JOIN | capability::DISCONNECT);
    let mut service = Service::new();
    panel.refresh(&mut ui, &mut service, SECOND);
    panel.refresh(&mut ui, &mut service, 2 * SECOND);
    assert!(ui.describe().iter().all(|i| i.role != Role::Checkbox), "no switch for a radio that can't be switched");
    service.gone = true;
    panel.refresh(&mut ui, &mut service, 3 * SECOND);
    assert!(ui.describe().iter().any(|i| i.name == "Wi-Fi isn't responding." && i.shown));
    assert!(panel.status().is_none());
}

#[test]
fn panels_close_when_asked_or_when_another_window_is_used() {
    let mut p = Opened::new();
    for event in [Event::CloseRequested, Event::WindowFocus(false)] {
        assert_eq!(p.panel.handle(&mut p.ui, &mut p.service, event, p.now), Outcome::Close);
    }
    assert_eq!(p.panel.handle(&mut p.ui, &mut p.service, Event::WindowFocus(true), p.now), Outcome::Stay);
    let mut ui = window(220, 84);
    let mut battery = BatteryPanel::build(&mut ui);
    assert_eq!(battery.handle(Event::WindowFocus(false)), Outcome::Close);
    assert_eq!(battery.handle(Event::Timeout), Outcome::Stay);
}

#[test]
fn battery_and_network_panels_say_only_what_is_known() {
    let mut ui = window(220, 84);
    let mut panel = BatteryPanel::build(&mut ui);
    let labels = |ui: &mut Ui<Headless>| -> Vec<String> {
        described(ui).into_iter().filter(|i| i.role == Role::Label && i.shown).map(|i| i.name).collect()
    };
    panel.show(&mut ui, Battery { percent: 82, power: Power::Charging });
    assert_eq!(labels(&mut ui), ["82%", "Charging"]);
    panel.show(&mut ui, Battery { percent: 100, power: Power::PluggedIn });
    assert_eq!(labels(&mut ui), ["100%", "Plugged in, not charging"]);
    panel.show(&mut ui, Battery { percent: 7, power: Power::OnBattery });
    assert_eq!(labels(&mut ui), ["7%", "On battery"]);
    panel.show(&mut ui, Battery { percent: 7, power: Power::Unknown });
    assert_eq!(labels(&mut ui), ["7%"]);
    let mut ui = window(220, 84);
    let mut panel = NetworkPanel::build(&mut ui);
    panel.show(&mut ui, Wired { up: true, address: Some([192, 168, 1, 20]) });
    assert_eq!(labels(&mut ui), ["Connected", "Address 192.168.1.20"]);
    panel.show(&mut ui, Wired { up: false, address: None });
    assert_eq!(labels(&mut ui), ["Not connected"]);
}

/// `cargo test -p oscar-tray print_icons -- --ignored --nocapture` draws the icons as text, to look at a change.
#[test]
#[ignore]
fn print_icons() {
    let level = |percent, power| icons::battery(Battery { percent, power });
    for icon in [level(82, Power::Charging), level(100, Power::Charging), level(10, Power::Charging), level(82, Power::OnBattery), level(8, Power::OnBattery)] {
        for row in icon.chunks(16) {
            println!("{}", row.iter().map(|p| match *p { 0x101010 => "##", icons::FACE => "  ", _ => "::" }).collect::<String>());
        }
        println!();
    }
}

#[test]
fn settings_keep_what_they_do_not_know_and_refuse_a_zone_that_is_not_one() {
    assert_eq!(Settings::parse(""), Settings::default());
    let settings = Settings::parse("volume 40\ntimezone Europe/London\n\nsomething new\n");
    assert_eq!(settings.timezone.as_deref(), Some("Europe/London"));
    assert_eq!(settings.text(), "timezone Europe/London\nvolume 40\nsomething new\n");
    assert_eq!(Settings::parse(&settings.text()), settings);
    assert_eq!(Settings::parse("timezone Mars/Olympus\n").timezone, None);
    let mut changed = settings.clone();
    changed.timezone = Some("Asia/Tokyo".into());
    assert_eq!(changed.text(), "timezone Asia/Tokyo\nvolume 40\nsomething new\n");
}

#[test]
fn zone_panel_starts_on_the_zone_in_use_and_sets_the_one_chosen() {
    let mut ui = window(280, 360);
    let root = ui.root();

    let mut panel = ZonePanel::build(&mut ui, root, "America/Los_Angeles");
    ui.frame().unwrap();
    let list = described(&mut ui).into_iter().find(|i| i.role == Role::List && i.name == "Time zones").unwrap();
    assert!(list.items.len() > 400);
    assert_eq!(list.value, "America/Los Angeles", "the one in use is chosen, and shown without underscores");
    let settle = |ui: &mut Ui<Headless>, panel: &mut ZonePanel| {
        let mut outcome = Outcome::Stay;
        loop {
            let clock = ui.backend().clock;
            match ui.wait(clock).unwrap() {
                Event::Timeout => return outcome,
                event => {
                    if panel.handle(ui, event) == Outcome::Close {
                        outcome = Outcome::Close;
                    }
                }
            }
        }
    };
    let london = list.items.iter().position(|item| item.name == "Europe/London").unwrap();
    ui.invoke(list.id, Action::Choose(london));
    assert_eq!(settle(&mut ui, &mut panel), Outcome::Stay, "choosing a row sets nothing yet");
    assert_eq!(panel.take_chosen(), None);
    let set = described(&mut ui).into_iter().find(|i| i.role == Role::Button && i.name == "Set").unwrap();
    ui.invoke(set.id, Action::Activate);
    assert_eq!(settle(&mut ui, &mut panel), Outcome::Close);
    assert_eq!(panel.take_chosen().as_deref(), Some("Europe/London"));
    assert_eq!(panel.take_chosen(), None, "once");
    assert_eq!(panel.handle(&mut ui, Event::WindowFocus(false)), Outcome::Close);
}

#[test]
fn volume_requests_never_wait_and_only_the_awaited_answer_counts() {
    use audiod::stream::{Endpoint, Request, reply};
    let mut client = VolumeClient::default();
    assert!(client.idle(0) && client.volume().is_none());
    let get = client.request(None, 1000);
    let asked = Request::check(&get, 0, Endpoint::Control, 1000).expect("a request the service accepts");
    assert!(!client.idle(1001), "one at a time");
    // Not an answer, and an answer to something else.
    assert!(!client.answer(&[0; 8]));
    assert!(!client.answer(&reply(asked.id + 9, 0, 0, Volume { level: 1, muted: false })));
    assert!(client.volume().is_none());
    assert!(client.answer(&reply(asked.id, 0, 0, Volume { level: 50, muted: false })));
    assert_eq!(client.volume(), Some(Volume { level: 50, muted: false }));
    assert!(client.idle(1002));
    // Setting shows at once; the service's answer is what stays.
    let set = client.request(Some(Volume { level: 80, muted: true }), 2000);
    let asked = Request::check(&set, 0, Endpoint::Control, 2000).unwrap();
    assert_eq!((asked.value, asked.flag), (80, 1));
    assert_eq!(client.volume(), Some(Volume { level: 80, muted: true }));
    assert!(client.answer(&reply(asked.id, 0, 0, Volume { level: 75, muted: true })));
    assert_eq!(client.volume(), Some(Volume { level: 75, muted: true }));
    // A request the service never answers stops blocking the next once its time is up, and a late answer to it is ignored.
    let late = Request::check(&client.request(None, 3000), 0, Endpoint::Control, 3000).unwrap();
    assert!(!client.idle(3000 + 1_000_000_000) && client.idle(3000 + 2_000_000_000));
    let next = Request::check(&client.request(None, 5_000_000_000), 0, Endpoint::Control, 5_000_000_000).unwrap();
    assert!(!client.answer(&reply(late.id, 0, 0, Volume { level: 1, muted: false })));
    assert_eq!(client.volume(), Some(Volume { level: 75, muted: true }));
    // A refusal is no volume to show.
    assert!(client.answer(&reply(next.id, -1, 0, Volume { level: 0, muted: false })));
    assert_eq!(client.volume(), None);
}

#[test]
fn volume_icon_and_panel() {
    let at = |level, muted| icons::volume(Volume { level, muted });
    assert!(dark(&at(10, false)) < dark(&at(50, false)) && dark(&at(50, false)) < dark(&at(100, false)));
    assert_eq!(at(60, true), at(0, false), "muted and zero are both silence");
    assert_ne!(at(60, true), at(60, false));
    let mut ui = window(240, 84);
    let root = ui.root();

    let mut panel = VolumePanel::build(&mut ui, root, Volume { level: 50, muted: false });
    ui.frame().unwrap();
    let find = |ui: &mut Ui<Headless>, role, name: &str| described(ui).into_iter().find(|i| i.role == role && i.name == name).unwrap();
    let settle = |ui: &mut Ui<Headless>, panel: &mut VolumePanel| loop {
        let clock = ui.backend().clock;
        match ui.wait(clock).unwrap() {
            Event::Timeout => break,
            event => assert_eq!(panel.handle(ui, event), Outcome::Stay),
        }
    };
    assert_eq!(find(&mut ui, Role::Slider, "Volume").value, "50");
    assert_eq!(panel.take_wanted(), None);
    ui.input(oscar_ui::Input::press(oscar_ui::Key::Right, oscar_ui::Mods::default()));
    settle(&mut ui, &mut panel);
    assert_eq!(panel.take_wanted(), Some(Volume { level: 55, muted: false }), "a key moves it by five");
    let mute = find(&mut ui, Role::Checkbox, "Mute");
    ui.invoke(mute.id, Action::Activate);
    settle(&mut ui, &mut panel);
    assert_eq!(panel.take_wanted(), Some(Volume { level: 55, muted: true }));
    // What the service says shows, as when another program changed it.
    panel.show(&mut ui, Volume { level: 20, muted: false });
    assert_eq!(find(&mut ui, Role::Slider, "Volume").value, "20");
    assert_eq!(panel.handle(&mut ui, Event::WindowFocus(false)), Outcome::Close);
}

#[test]
fn microphone_monitor_asks_once_then_watches_and_shows_only_while_in_use() {
    use audiod::capture::{CAPTURE_STATE, CAPTURE_WATCH, Endpoint, Reply, Request};
    use oscar_tray::microphone::Monitor;
    let said = |id, status, capturing| Reply { status, id, frames: 0, channels: 3, capturing, dropped: 0, rate: 48_000 }.encode();
    let mut monitor = Monitor::default();
    assert!(monitor.idle(0) && !monitor.in_use());
    let first = Request::check(&monitor.request(1000), 0, Endpoint::Monitor, 1000).expect("a request the service accepts");
    assert_eq!(first.op, CAPTURE_STATE);
    assert!(!monitor.idle(1001));
    assert!(monitor.answer(&said(first.id, 0, 0)));
    assert_eq!((monitor.capturing(), monitor.in_use()), (Some(0), false));
    // From then on it asks to be told of a change from what it saw.
    let watch = Request::check(&monitor.request(2000), 0, Endpoint::Monitor, 2000).unwrap();
    assert_eq!((watch.op, watch.value), (CAPTURE_WATCH, 0));
    assert!(!monitor.answer(&said(watch.id + 5, 0, 1)), "not the awaited answer");
    assert!(monitor.answer(&said(watch.id, 0, 1)));
    assert!(monitor.in_use());
    let watch = Request::check(&monitor.request(3000), 0, Endpoint::Monitor, 3000).unwrap();
    assert_eq!(watch.value, 1);
    // An answer with samples isn't one this endpoint gives.
    let mut long = said(watch.id, 0, 0).to_vec();
    long.extend_from_slice(&[0; 4]);
    assert!(!monitor.answer(&long));
    assert!(monitor.answer(&said(watch.id, 0, 0)));
    assert!(!monitor.in_use());
    // An unanswered watch is asked again only after its time and some more; a refusal hides the indicator.
    let lost = Request::check(&monitor.request(10_000), 0, Endpoint::Monitor, 10_000).unwrap();
    assert!(!monitor.idle(10_000 + 2_000_000_000) && monitor.idle(10_000 + 3_000_000_000));
    let next = Request::check(&monitor.request(4_000_000_000), 0, Endpoint::Monitor, 4_000_000_000).unwrap();
    assert!(!monitor.answer(&said(lost.id, 0, 2)));
    assert!(monitor.answer(&said(next.id, -1, 2)));
    assert_eq!((monitor.capturing(), monitor.in_use()), (None, false));
    let icon = icons::microphone();
    assert!(icon.contains(&0xa02020) && dark(&icon) > 20 && icon[0] == icons::FACE);
}

#[test]
fn a_failing_service_keeps_its_last_answer_for_a_while_then_is_replaced() {
    use oscar_tray::health::{HOLD_NS, Health};
    let mut health = Health::<u8>::default();
    assert_eq!(health.lost(0), None, "nothing to hold before any answer");
    assert_eq!(health.good(80, 1_000), Some(80));
    assert_eq!(health.failed(2_000), (Some(80), true));
    assert_eq!(health.failed(3_000), (Some(80), false), "logged once per streak");
    assert!(!health.give_up(2_000 + HOLD_NS - 1));
    assert!(health.give_up(2_000 + HOLD_NS));
    assert_eq!(health.failed(1_000 + HOLD_NS).0, None, "too old to show");
    // A new connection, and good answers again.
    health.reconnected();
    assert!(!health.give_up(1_000 + HOLD_NS));
    assert_eq!(health.good(81, 5 * HOLD_NS), Some(81));
    assert_eq!(health.failed(5 * HOLD_NS + 1).1, true, "a new streak");
    // A lost connection holds the last answer the same way.
    let mut health = Health::<u8>::default();
    health.good(7, 0);
    assert_eq!(health.lost(HOLD_NS - 1), Some(7));
    assert_eq!(health.lost(HOLD_NS), None);
}

#[test]
fn camera_icon_is_marked_live() {
    let icon = icons::camera();
    assert!(icon.contains(&0xa02020) && dark(&icon) > 20 && icon[255] == icons::FACE);
    assert_ne!(icon, icons::microphone());
}
