//! settingsd's rules on the host: the store keeps what it doesn't know, values come saved then boot then default, a
//! change the owner refuses is not kept, and a restart or an owner's return gives every value again.
use oscar_settingsd::{
    keys::{Key, Kind, Owner},
    service::{Authority, Keeper, Owners, Service},
    store::{Permissions, Settings},
    wire::{self, Message, op, status},
};

#[derive(Default)]
struct Fake {
    /// Owners on this machine.
    present: Vec<Owner>,
    /// Keys whose changes the owner refuses.
    refuse: Vec<&'static str>,
    /// What each owner was given, in order.
    given: Vec<(&'static str, String)>,
}
impl Owners for Fake {
    fn present(&self, key: &Key) -> bool {
        self.present.contains(&key.owner)
    }
    fn apply(&mut self, key: &'static Key, values: &Keeper) -> bool {
        if self.refuse.contains(&key.name) {
            return false;
        }
        self.given.push((key.name, values.value(key)));
        true
    }
}

fn service(text: &str, boot: &[(&str, &str)], present: &[Owner]) -> Service<Fake> {
    let boot: Vec<(String, String)> = boot.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let keeper = Keeper::new(Settings::parse(text), Permissions::default(), |name| {
        boot.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    });
    Service::new(keeper, Fake { present: present.to_vec(), ..Fake::default() })
}
fn ask(s: &mut Service<Fake>, authority: Authority, op: u32, body: &str) -> (i32, String) {
    let reply = s.handle(authority, &Message::request(op, 7, body));
    assert_eq!((reply.magic, reply.id), (*wire::REPLY, 7));
    (reply.word, reply.body)
}
fn change(s: &mut Service<Fake>, op: u32, body: &str) -> (i32, String) {
    ask(s, Authority::Change, op, body)
}

#[test]
fn the_store_keeps_lines_it_does_not_know_and_drops_bad_values() {
    let text = "timezone Europe/London\nfuture-key 3\nkey-repeat-delay 99999\nclock 12\n";
    let settings = Settings::parse(text);
    assert_eq!(settings.get("timezone"), Some("Europe/London"));
    assert_eq!(settings.get("clock"), Some("12"));
    assert_eq!(settings.get("key-repeat-delay"), None);
    let again = settings.text();
    assert!(again.contains("future-key 3\n") && again.contains("key-repeat-delay 99999\n"), "{again}");
    assert_eq!(Settings::parse(&again), settings);
}

#[test]
fn values_are_saved_then_boot_then_default() {
    let mut s = service("", &[("timezone", "Asia/Tokyo")], &[Owner::Window]);
    assert_eq!(change(&mut s, op::GET, "timezone"), (status::DONE, "Asia/Tokyo".into()));
    assert_eq!(change(&mut s, op::GET, "clock"), (status::DONE, "24".into()));
    let mut s = service("timezone Europe/Paris\n", &[("timezone", "Asia/Tokyo")], &[Owner::Window]);
    assert_eq!(change(&mut s, op::GET, "timezone"), (status::DONE, "Europe/Paris".into()));
    // Reset goes back to the boot value, not the built-in default.
    assert_eq!(change(&mut s, op::RESET, "timezone"), (status::DONE, "Asia/Tokyo".into()));
    assert!(s.keeper.unsaved);
    assert_eq!(s.keeper.settings.get("timezone"), None);
}

#[test]
fn only_keys_whose_owner_is_here_are_described() {
    let s = service("", &[], &[Owner::Window]);
    let names: Vec<String> = s.describe().into_iter().map(|d| d.name).collect();
    assert_eq!(names, ["timezone", "background", "text-size", "strong-focus", "clock", "layout", "key-repeat-delay", "key-repeat-rate", "pointer-speed", "natural-scroll"]);
    let mut s = service("volume 30\n", &[], &[Owner::Window]);
    assert_eq!(change(&mut s, op::GET, "volume").0, status::UNKNOWN);
    assert_eq!(change(&mut s, op::SET, "volume 40").0, status::UNKNOWN);
    // Brightness is described once the panel has said what it is, or a value is saved.
    let mut s = service("", &[], &[Owner::Display]);
    assert!(s.describe().is_empty());
    s.keeper.report("brightness", "63");
    let described = s.describe();
    assert_eq!((described[0].value.as_str(), described[0].default.as_str()), ("63", "63"));
}

#[test]
fn a_describe_reply_reads_back_as_it_was_written() {
    let mut s = service("key-repeat-delay 350\n", &[], &[Owner::Window, Owner::Power]);
    let (done, body) = change(&mut s, op::DESCRIBE, "");
    assert_eq!(done, status::DONE);
    let keys = wire::described(&body);
    assert_eq!(keys, s.describe());
    let delay = keys.iter().find(|k| k.name == "key-repeat-delay").unwrap();
    assert_eq!((delay.kind, delay.value.as_str(), delay.default.as_str(), delay.changed()), (Kind::Range(200, 1000), "350", "500", true));
    let off = keys.iter().find(|k| k.name == "display-off-battery").unwrap();
    assert_eq!((off.kind, off.changed()), (Kind::Seconds(60, 1800), false));
    assert_eq!(keys.iter().find(|k| k.name == "layout").unwrap().kind, Kind::Layouts);
    assert_eq!(keys.iter().find(|k| k.name == "clock").unwrap().kind, Kind::Choice(&["24", "12"]));
}

#[test]
fn out_of_range_and_malformed_values_are_refused() {
    let mut s = service("", &[], &[Owner::Window, Owner::Power]);
    for body in ["key-repeat-delay 199", "key-repeat-delay 1001", "key-repeat-delay x", "pointer-speed 0", "clock 13",
        "timezone Mars/Olympus", "layout us,test-composer", "layout us,us", "layout ", "natural-scroll 2",
        "display-off-battery 59", "display-off-charger 1801", "display-off-battery 0", "clock"] {
        let (refused, _) = change(&mut s, op::SET, body);
        assert!(refused == status::INVALID, "{body}: {refused}");
    }
    assert!(s.owners.given.is_empty() && !s.keeper.unsaved);
    assert_eq!(change(&mut s, op::SET, "layout us-intl, ar"), (status::DONE, "us-intl,ar".into()));
    assert_eq!(change(&mut s, op::SET, "display-off-battery never"), (status::DONE, "never".into()));
    assert_eq!(change(&mut s, op::SET, "key-repeat-delay 0350"), (status::DONE, "350".into()));
}

#[test]
fn a_change_is_applied_before_it_is_saved_and_a_refused_one_is_not_kept() {
    let mut s = service("brightness 40\n", &[], &[Owner::Display, Owner::Window]);
    s.owners.refuse.push("brightness");
    assert_eq!(change(&mut s, op::SET, "brightness 80"), (status::FAILED, "40".into()));
    assert_eq!(s.keeper.settings.get("brightness"), Some("40"));
    assert!(!s.keeper.unsaved && s.events.is_empty());
    s.owners.refuse.clear();
    assert_eq!(change(&mut s, op::SET, "brightness 80"), (status::DONE, "80".into()));
    assert_eq!(s.owners.given, [("brightness", "80".to_string())]);
    assert!(s.keeper.unsaved);
    assert_eq!(s.events, ["brightness 80"]);
    // A reset the owner refuses keeps the saved value too.
    s.owners.refuse.push("brightness");
    s.keeper.report("brightness", "55");
    assert_eq!(change(&mut s, op::RESET, "brightness"), (status::FAILED, "80".into()));
}

#[test]
fn read_connections_can_read_and_not_change() {
    let mut s = service("", &[], &[Owner::Window]);
    assert_eq!(ask(&mut s, Authority::Read, op::GET, "clock"), (status::DONE, "24".into()));
    assert_eq!(ask(&mut s, Authority::Read, op::DESCRIBE, "").0, status::DONE);
    for (op, body) in [(op::SET, "clock 12"), (op::RESET, "clock"), (op::RESET, "all"), (op::GRANT, "shell microphone allow"), (op::REVOKE, "shell microphone allow")] {
        assert_eq!(ask(&mut s, Authority::Read, op, body).0, status::DENIED);
    }
    assert!(s.owners.given.is_empty());
}

#[test]
fn every_value_is_given_again_after_a_restart_or_an_owners_return() {
    // A new run: the saved values and the defaults for the rest.
    let mut s = service("clock 12\npointer-speed 8\nvolume 30\n", &[], &[Owner::Window, Owner::Audio]);
    assert!(s.apply_all(Owner::Window, true));
    let given: Vec<&str> = s.owners.given.iter().map(|(n, _)| *n).collect();
    assert_eq!(given, ["timezone", "background", "text-size", "strong-focus", "clock", "layout", "key-repeat-delay", "key-repeat-rate", "pointer-speed", "natural-scroll"]);
    assert!(s.owners.given.contains(&("clock", "12".into())) && s.owners.given.contains(&("pointer-speed", "8".into())));
    s.owners.given.clear();
    assert!(s.apply_all(Owner::Audio, false));
    assert_eq!(s.owners.given, [("volume", "30".into())], "mute is the owner's own default");
    s.owners.given.clear();
    assert!(s.apply_all(Owner::Audio, true));
    assert_eq!(s.owners.given, [("volume", "30".into()), ("mute", "0".into())]);
    // An owner that doesn't answer yet is tried again by the program.
    s.owners.refuse.push("volume");
    assert!(!s.apply_all(Owner::Audio, false));
}

#[test]
fn reset_all_returns_every_key_and_tells_the_watchers() {
    let mut s = service("clock 12\nlayout us,ar\nfuture-key 1\n", &[], &[Owner::Window]);
    assert_eq!(change(&mut s, op::RESET, "all").0, status::DONE);
    assert_eq!(s.keeper.settings.get("clock"), None);
    assert_eq!(s.events, ["clock 24", "layout us"]);
    assert!(s.keeper.settings.text().contains("future-key 1"));
}

#[test]
fn the_old_files_are_imported_once_without_overriding_what_is_saved() {
    let mut keeper = Keeper::new(Settings::parse("clock 12\n"), Permissions::default(), |_| None);
    assert!(!keeper.settings.imported());
    keeper.import(&Settings::parse("timezone Europe/Berlin\nclock 24\n"), &Permissions::parse("shell microphone allow\n"));
    assert!(keeper.settings.imported() && keeper.unsaved && keeper.permissions_unsaved);
    assert_eq!(keeper.settings.get("timezone"), Some("Europe/Berlin"));
    assert_eq!(keeper.settings.get("clock"), Some("12"));
    let text = keeper.settings.text();
    assert!(Settings::parse(&text).imported(), "{text}");
}

#[test]
fn permissions_are_listed_granted_and_revoked() {
    let mut s = service("", &[], &[Owner::Window]);
    assert_eq!(change(&mut s, op::GRANTS, ""), (status::DONE, "".into()));
    assert_eq!(change(&mut s, op::GRANT, "shell microphone allow").0, status::DONE);
    assert_eq!(change(&mut s, op::GRANT, "shell  bluetooth   allow").0, status::DONE);
    assert_eq!(change(&mut s, op::GRANT, "shell microphone allow").0, status::DONE);
    assert_eq!(change(&mut s, op::GRANT, "app camera allow").0, status::INVALID);
    assert_eq!(change(&mut s, op::GRANTS, ""), (status::DONE, "shell microphone allow\nshell bluetooth allow".into()));
    assert_eq!(change(&mut s, op::REVOKE, "shell microphone allow").0, status::DONE);
    assert_eq!(change(&mut s, op::REVOKE, "shell microphone allow").0, status::UNKNOWN);
    assert_eq!(s.keeper.permissions.text(), "shell bluetooth allow\n");
    assert!(s.keeper.permissions_unsaved);
    assert_eq!(s.events, ["permissions", "permissions", "permissions", "permissions"]);
}

#[test]
fn messages_round_trip_and_malformed_ones_are_refused() {
    let m = Message::request(op::SET, 9, "clock 12");
    assert_eq!(Message::decode(&m.encode(), 0), Some(m.clone()));
    assert_eq!(Message::decode(&m.encode(), 1), None, "no handles");
    assert_eq!(Message::decode(&m.encode()[..15], 0), None);
    let mut bad = m.encode();
    bad[0] = b'X';
    assert_eq!(Message::decode(&bad, 0), None);
    let mut bad = m.encode();
    bad.push(0xff);
    assert_eq!(Message::decode(&bad, 0), None, "not UTF-8");
    let mut s = service("", &[], &[Owner::Window]);
    assert_eq!(change(&mut s, 99, "").0, status::INVALID);
    assert_eq!(change(&mut s, op::SET, "clock").0, status::INVALID);
}

#[test]
fn app_sensor_restrictions_are_scoped_and_withhold_reconnect_handles() {
    use oscar_settingsd::store::{blocked_handle, deny_line};
    let mut s = service("", &[], &[]);
    assert_eq!(deny_line("two words", "camera"), None);
    assert_eq!(deny_line("maps", "network"), None);
    let line = deny_line("maps", "location").unwrap();
    assert_eq!(change(&mut s, op::GRANT, &line).0, status::DONE);
    let (_, denied) = ask(&mut s, Authority::Read, op::APP_ACCESS, "maps");
    assert!(blocked_handle(&denied, "location") && blocked_handle(&denied, "location-view"));
    assert!(!blocked_handle(&denied, "camera"));
    assert_eq!(change(&mut s, op::APP_ACCESS, "gps"), (status::DONE, "".into()));
    assert_eq!(Permissions::parse(&s.keeper.permissions.text()), s.keeper.permissions);
    assert_eq!(change(&mut s, op::REVOKE, &line).0, status::DONE);
    assert_eq!(change(&mut s, op::APP_ACCESS, "maps"), (status::DONE, "".into()));
}


#[test]
fn a_stored_restriction_after_the_list_reply_limit_survives_reload() {
    let mut text = String::new();
    for n in 0..400 {
        text.push_str(&format!("app program-{n} camera deny\n"));
    }
    assert!(text.len() > oscar_settingsd::wire::MAX_BODY);
    let mut loaded = Permissions::default();
    loaded.import(&Permissions::parse(&text));
    assert_eq!(loaded.text(), text);
}
