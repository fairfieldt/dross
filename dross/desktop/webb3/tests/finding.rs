//! Search, the keyboard, presence, the error strip, links, and what can be done to a row: PARITY.md sections 2.1, 2.2, 2.4,
//! 2.10, 2.11 and 2.12. One test for each rule, driven through what the window reports.
mod harness;
use harness::*;
use oscar_intl::Intl;
use oscar_ui::{Action, Event, Headless, Info, Input, Key, Mods, Role, Scale, Ui, UiOptions};
use oscar_webb3::{
    App, Request, News, HEIGHT, WIDTH,
    api::{InboxItem, SearchHit},
    endpoints::{Answer, Api},
    route::Route,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

/// The only places these tests send keys from.
fn press(ui: &mut Ui<Headless>, key: Key, mods: u8) {
    ui.input(Input::press(key, Mods(mods)));
}
fn press_key(ui: &mut Ui<Headless>, app: &mut App, key: Key, mods: u8) -> Vec<Request> {
    press(ui, key, mods);
    pump(ui, app)
}
fn type_keys(ui: &mut Ui<Headless>, app: &mut App, text: &str) -> Vec<Request> {
    ui.type_text(text);
    pump(ui, app)
}
const SUPER: u8 = Mods::SUPER;
const CTRL: u8 = Mods::CTRL;
const ALT: u8 = Mods::ALT;
const SHIFT: u8 = Mods::SHIFT;

fn hit(session: &str, item: &str, title: &str, snippet: &str) -> Value {
    json!({"sessionId": session, "itemId": item, "snippet": snippet, "title": title, "harness": "claude", "lastActivityAt": CLOCK_NOW - 300_000, "kind": "agentMessage", "ord": 3})
}
fn found(query: &str, hits: Vec<Value>) -> News {
    News::Answer(Answer::Search { query: query.into(), hits: hits.iter().filter_map(SearchHit::parse).collect() })
}
fn searches(requests: &[Request]) -> Vec<String> {
    requests.iter().filter_map(|r| if let Request::Api(Api::Search(q)) = r { Some(q.clone()) } else { None }).collect()
}
fn field(ui: &mut Ui<Headless>, name: &str) -> Info {
    ui.frame().unwrap();
    ui.find(Role::TextField, name).unwrap_or_else(|| panic!("no field {name}"))
}
fn search_field(ui: &mut Ui<Headless>) -> Info {
    field(ui, "Search tasks and messages")
}
fn focused(ui: &mut Ui<Headless>) -> Option<Info> {
    ui.frame().unwrap();
    ui.describe().into_iter().find(|info| info.focused)
}
fn focused_name(ui: &mut Ui<Headless>) -> String {
    focused(ui).map_or(String::new(), |info| info.name)
}
fn the_list(ui: &mut Ui<Headless>, app: &App) -> Info {
    ui.frame().unwrap();
    let id = app.list();
    ui.describe().into_iter().find(|info| info.id == id).unwrap()
}
fn names(ui: &mut Ui<Headless>, app: &App) -> Vec<String> {
    the_list(ui, app).items.into_iter().map(|item| item.name).collect()
}
fn selected_name(ui: &mut Ui<Headless>, app: &App) -> Option<String> {
    let list = ui.get(app.list()).unwrap();
    let row = list.selected()?;
    Some(list.row(row).unwrap().title.clone())
}
fn choose(ui: &mut Ui<Headless>, app: &mut App, title: &str) -> Vec<Request> {
    let at = names(ui, app).iter().position(|name| name == title).unwrap_or_else(|| panic!("no row {title}"));
    ui.invoke(app.list().into(), Action::Choose(at));
    pump(ui, app)
}
fn menu_on(ui: &mut Ui<Headless>, app: &mut App, title: &str) -> Vec<String> {
    let list = the_list(ui, app);
    let at = names(ui, app).iter().position(|name| name == title).unwrap_or_else(|| panic!("no row {title}"));
    let place = list.items[at].rect;
    ui.input(Input::SecondaryPress { x: place.x + 40, y: place.y + 8 });
    pump(ui, app);
    menu_lines(ui)
}
fn menu_lines(ui: &mut Ui<Headless>) -> Vec<String> {
    ui.frame().unwrap();
    ui.describe().into_iter().find(|info| info.role == Role::Menu).map_or(Vec::new(), |menu| menu.items.into_iter().map(|item| item.name).collect())
}
fn menu_choose(ui: &mut Ui<Headless>, app: &mut App, line: &str) -> Vec<Request> {
    let menu = ui.describe().into_iter().find(|info| info.role == Role::Menu).expect("a menu");
    let at = menu.items.iter().position(|item| item.name == line).unwrap_or_else(|| panic!("no {line}"));
    let place = menu.items[at].rect;
    ui.input(Input::Pointer { x: place.x + 4, y: place.y + 2, down: true });
    ui.input(Input::Pointer { x: place.x + 4, y: place.y + 2, down: false });
    pump(ui, app)
}
fn button_named(ui: &mut Ui<Headless>, name: &str) -> Option<Info> {
    ui.frame().unwrap();
    ui.find(Role::Button, name).filter(|info| info.shown)
}
fn presence(requests: &[Request]) -> Option<(String, Vec<String>, Option<u32>)> {
    requests.iter().rev().find_map(|r| match r {
        Request::Api(Api::Presence { state, items, idle, .. }) => Some((state.clone(), items.clone(), *idle)),
        _ => None,
    })
}
/// As time passes, with what falls due happening as it would.
fn after(ui: &mut Ui<Headless>, app: &mut App, ms: u64) -> Vec<Request> {
    let until = ui.backend().clock + ms * 1_000_000;
    let mut requests = Vec::new();
    while app.wake_at() <= until {
        ui.backend_mut().clock = app.wake_at().max(ui.backend().clock);
        app.handle(ui, Event::Timeout);
        requests.extend(pump(ui, app));
    }
    ui.backend_mut().clock = until;
    requests.extend(pump(ui, app));
    requests
}
fn clocked() -> (Ui<Headless>, App) {
    let (ui, mut app) = opened();
    app.set_clock(clock_now);
    (ui, app)
}
/// Two tasks, the first open, the keyboard in its message box with a few words in it.
fn in_a_message_box() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = clocked();
    let recent = json!({"lastActivityAt": CLOCK_NOW - 60_000});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", recent.clone()), session("b", 2, "Second", "idle", recent)], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    app.news(&mut ui, page(vec![agent("i1", 1, "Hello.")], false));
    pump(&mut ui, &mut app);
    assert_eq!(focused_name(&mut ui), "Message");
    ui.type_text("words");
    pump(&mut ui, &mut app);
    (ui, app)
}
fn message_box(ui: &mut Ui<Headless>) {
    let id = field(ui, "Message").id;
    ui.focus(id);
}
fn message_box_is_as_it_was(ui: &mut Ui<Headless>) {
    assert_eq!(field(ui, "Message").value, "words", "keys for the window aren't typed");
}
fn inbox_items() -> Vec<Value> {
    vec![
        json!({"id": "m1", "kind": "message", "state": "open", "text": "First note", "createdAt": CLOCK_NOW - 60_000, "seenAt": 1}),
        json!({"id": "q1", "kind": "question", "state": "open", "text": "Which?", "createdAt": CLOCK_NOW - 120_000, "seenAt": 1, "questions": [{"id": "x", "question": "Which?", "options": [{"label": "A"}]}]}),
    ]
}

// Search.

#[test]
fn the_field_searches_once_typing_pauses() {
    let (mut ui, mut app) = clocked();
    press(&mut ui, Key::Character('k'), SUPER);
    pump(&mut ui, &mut app);
    assert!(search_field(&mut ui).focused);
    ui.type_text("needle");
    let early = pump(&mut ui, &mut app);
    assert!(searches(&early).is_empty(), "{early:?}");
    let requests = after(&mut ui, &mut app, 300);
    assert_eq!(searches(&requests), ["needle"]);
    assert_eq!(app.route(), &Route::Search("needle".into()));
    assert_eq!(app.route().to_hash(), "#/search?q=needle");
    assert!(search_field(&mut ui).focused, "typing goes on");
}

#[test]
fn what_it_finds_is_listed_with_the_snippet_plain_and_an_age() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Search("needle".into()));
    pump(&mut ui, &mut app);
    assert_eq!(names(&mut ui, &app), ["Loading…"]);
    app.news(&mut ui, found("needle", vec![hit("a", "i1", "Find the thread", "a \u{1}needle\u{2} in\na haystack"), json!({"sessionId": "b", "itemId": "i2", "snippet": "x", "title": null})]));
    assert_eq!(names(&mut ui, &app), ["Find the thread", "A task"]);
    let list = ui.get(app.list()).unwrap();
    let row = list.row(0).unwrap();
    assert_eq!(row.detail[0].text, "a needle in a haystack", "no markers, and on one line");
    assert_eq!(row.trailing.replace(['\u{2068}', '\u{2069}'], ""), "5m");
    assert!(row.tooltip.contains("UTC"), "{}", row.tooltip);
    assert_eq!(row.detail[0].spans.len(), 1, "what matched stands out");
    assert_eq!(&row.detail[0].text[row.detail[0].spans[0].range.clone()], "needle");
}

#[test]
fn a_search_with_nothing_found_says_so() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Search("needle".into()));
    app.news(&mut ui, found("needle", vec![]));
    assert_eq!(names(&mut ui, &app), ["No matches."]);
}

#[test]
fn a_task_asked_for_by_number_that_also_matches_is_listed_once() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Search("#7".into()));
    app.news(&mut ui, found("#7", vec![hit("a", "i1", "First", "\u{1}#7\u{2}"), hit("a", "i1", "First", "again"), hit("a", "i2", "First", "other")]));
    assert_eq!(the_list(&mut ui, &app).items.len(), 2);
}

#[test]
fn a_failed_search_can_be_tried_again() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Search("needle".into()));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::Search("needle".into()), status: None, why: "no".into() });
    assert_eq!(names(&mut ui, &app), ["Couldn't search.", "no", "Try again"]);
    let at = 2;
    ui.invoke(app.list().into(), Action::Choose(at));
    let requests = pump(&mut ui, &mut app);
    assert_eq!(searches(&requests), ["needle"]);
}

#[test]
fn a_result_opens_its_task_at_the_item_it_found() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Search("needle".into()));
    app.news(&mut ui, found("needle", vec![hit("a", "i1", "Find the thread", "x")]));
    let requests = choose(&mut ui, &mut app, "Find the thread");
    assert!(requests.contains(&Request::OpenAt { session: "a".into(), item: "i1".into() }), "{requests:?}");
    assert_eq!(app.route(), &Route::Task { id: "a".into(), item: Some("i1".into()) });
    assert_eq!(names(&mut ui, &app), ["Find the thread"], "the list stays what was found");
    assert_eq!(selected_name(&mut ui, &app).as_deref(), Some("Find the thread"));
}

#[test]
fn j_and_k_go_through_what_was_found_even_within_one_task() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Search("needle".into()));
    app.news(&mut ui, found("needle", vec![hit("a", "i1", "One", "x"), hit("a", "i2", "Two", "x"), hit("b", "i3", "Three", "x")]));
    type_keys(&mut ui, &mut app, "j");
    assert_eq!(app.route(), &Route::Task { id: "a".into(), item: Some("i1".into()) });
    type_keys(&mut ui, &mut app, "j");
    assert_eq!(app.route(), &Route::Task { id: "a".into(), item: Some("i2".into()) });
    type_keys(&mut ui, &mut app, "k");
    assert_eq!(app.route(), &Route::Task { id: "a".into(), item: Some("i1".into()) });
}

#[test]
fn back_from_a_result_finds_the_list_as_it_was_without_asking_again() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Search("needle".into()));
    app.news(&mut ui, found("needle", vec![hit("a", "i1", "Find the thread", "x")]));
    pump(&mut ui, &mut app);
    choose(&mut ui, &mut app, "Find the thread");
    let requests = press_key(&mut ui, &mut app, Key::Left, ALT);
    assert_eq!(app.route(), &Route::Search("needle".into()));
    assert!(searches(&requests).is_empty(), "{requests:?}");
    assert_eq!(names(&mut ui, &app), ["Find the thread"]);
    assert_eq!(search_field(&mut ui).value, "needle");
}

#[test]
fn typing_more_is_still_one_place_for_back() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Inbox(None));
    press_key(&mut ui, &mut app, Key::Character('e'), CTRL);
    ui.type_text("nee");
    pump(&mut ui, &mut app);
    after(&mut ui, &mut app, 300);
    ui.type_text("dle");
    pump(&mut ui, &mut app);
    after(&mut ui, &mut app, 300);
    assert_eq!(app.route(), &Route::Search("needle".into()));
    press_key(&mut ui, &mut app, Key::Left, ALT);
    assert_eq!(app.route(), &Route::Inbox(None));
}

#[test]
fn what_is_typed_while_a_search_is_out_waits_for_it_and_the_old_answer_changes_nothing() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Search("one".into()));
    let first = pump(&mut ui, &mut app);
    assert_eq!(searches(&first), ["one"]);
    app.go(&mut ui, Route::Search("two".into()));
    let second = pump(&mut ui, &mut app);
    assert!(searches(&second).is_empty(), "{second:?}");
    app.news(&mut ui, found("one", vec![hit("a", "i1", "Old", "x")]));
    let third = pump(&mut ui, &mut app);
    assert_eq!(searches(&third), ["two"]);
    assert_eq!(names(&mut ui, &app), ["Loading…"]);
}

#[test]
fn escape_clears_the_field_and_goes_back_then_gives_the_keyboard_back() {
    let (mut ui, mut app) = in_a_message_box();
    press_key(&mut ui, &mut app, Key::Character('k'), CTRL);
    ui.type_text("needle");
    pump(&mut ui, &mut app);
    after(&mut ui, &mut app, 300);
    assert_eq!(app.route(), &Route::Search("needle".into()));
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(search_field(&mut ui).value, "");
    assert_eq!(app.route(), &Route::task("a"), "back where the search began");
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(focused_name(&mut ui), "Message");
    message_box_is_as_it_was(&mut ui);
}

#[test]
fn clearing_the_field_over_a_result_keeps_it_open_and_brings_the_list_back() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
    app.go(&mut ui, Route::Search("needle".into()));
    app.news(&mut ui, found("needle", vec![hit("a", "i1", "Find the thread", "x")]));
    pump(&mut ui, &mut app);
    choose(&mut ui, &mut app, "Find the thread");
    press_key(&mut ui, &mut app, Key::Character('k'), CTRL);
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(app.route(), &Route::Task { id: "a".into(), item: Some("i1".into()) });
    assert!(names(&mut ui, &app).contains(&"#1 First".to_string()) || names(&mut ui, &app).contains(&"Older tasks".to_string()), "{:?}", names(&mut ui, &app));
    assert!(ui.find(Role::TextField, "Filter tasks").is_some_and(|field| field.shown));
}

#[test]
fn enter_searches_at_once_and_gives_the_keyboard_to_the_results() {
    let (mut ui, mut app) = clocked();
    press_key(&mut ui, &mut app, Key::Character('k'), CTRL);
    ui.type_text("needle");
    pump(&mut ui, &mut app);
    let requests = press_key(&mut ui, &mut app, Key::Enter, 0);
    assert_eq!(searches(&requests), ["needle"]);
    assert!(the_list(&mut ui, &app).focused);
    assert!(after(&mut ui, &mut app, 300).iter().all(|r| !matches!(r, Request::Api(Api::Search(_)))), "once");
}

#[test]
fn a_link_to_a_search_opens_it_and_fills_the_field() {
    let (mut ui, mut app) = in_a_message_box();
    app.news(&mut ui, page(vec![agent("i1", 1, "[look](#/search?q=two%20words)")], false));
    let requests = use_control(&mut ui, &mut app, "look");
    assert_eq!(searches(&requests), ["two words"]);
    assert_eq!(search_field(&mut ui).value, "two words");
}

#[test]
fn the_filters_give_way_to_the_results_and_tasks_goes_back_to_the_list() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Filter tasks").is_some_and(|field| field.shown));
    app.go(&mut ui, Route::Search("needle".into()));
    app.news(&mut ui, found("needle", vec![hit("a", "i1", "Find the thread", "x")]));
    pump(&mut ui, &mut app);
    assert!(ui.find(Role::TextField, "Filter tasks").is_none_or(|field| !field.shown));
    press_key(&mut ui, &mut app, Key::Character('3'), CTRL);
    assert_eq!(app.route(), &Route::Tasks);
    assert!(ui.find(Role::TextField, "Filter tasks").is_some_and(|field| field.shown));
    assert!(names(&mut ui, &app).contains(&"Older tasks".to_string()), "{:?}", names(&mut ui, &app));
    assert_eq!(search_field(&mut ui).value, "");
}

#[test]
fn another_section_and_back_keeps_the_search() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Search("needle".into()));
    app.news(&mut ui, found("needle", vec![hit("a", "i1", "Find the thread", "x")]));
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Character('1'), CTRL);
    assert_eq!(app.route().section(), oscar_webb3::route::Section::Inbox);
    assert_eq!(search_field(&mut ui).value, "", "its words are for the Tasks section");
    press_key(&mut ui, &mut app, Key::Character('3'), CTRL);
    assert_eq!(app.route(), &Route::Search("needle".into()));
    assert_eq!(names(&mut ui, &app), ["Find the thread"]);
    assert_eq!(search_field(&mut ui).value, "needle");
}

#[test]
fn a_narrow_window_goes_back_from_a_result_to_the_results() {
    let (mut ui, mut app) = opened_in("en", 600, HEIGHT);
    app.go(&mut ui, Route::Search("needle".into()));
    app.news(&mut ui, found("needle", vec![hit("a", "i1", "Find the thread", "x")]));
    pump(&mut ui, &mut app);
    choose(&mut ui, &mut app, "Find the thread");
    assert!(!the_list(&mut ui, &app).shown);
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(app.route(), &Route::Search("needle".into()));
    assert!(the_list(&mut ui, &app).shown);
}

#[test]
fn f5_asks_again_what_is_being_searched_for() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Search("needle".into()));
    app.news(&mut ui, found("needle", vec![hit("a", "i1", "Find the thread", "x")]));
    pump(&mut ui, &mut app);
    let requests = press_key(&mut ui, &mut app, Key::Function(5), 0);
    assert_eq!(searches(&requests), ["needle"]);
    assert_eq!(names(&mut ui, &app), ["Find the thread"], "what's there stays until the answer");
}

// The keyboard: each with the keyboard in a list and in a text box.

fn opened_in(locale: &str, width: u32, height: u32) -> (Ui<Headless>, App) {
    let options = UiOptions { width, height, scale: Scale::ONE, text: all_text(), intl: Intl::new(&[locale]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let mut app = App::build(&mut ui, random);
    app.set_clock(clock_now);
    ui.frame().unwrap();
    (ui, app)
}
fn all_text() -> oscar_text::TextSystem {
    let mut system = text();
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let bytes = fs::read(desktop.join("fonts/NotoSansArabic-Regular.ttf")).unwrap();
    system.register(Box::leak(bytes.into_boxed_slice()));
    system
}

#[test]
fn super_and_ctrl_with_a_number_go_to_the_sections_in_order() {
    use oscar_webb3::route::Section::*;
    for modifier in [SUPER, CTRL] {
        let (mut ui, mut app) = clocked();
        for (digit, section) in [('1', Inbox), ('2', Webb), ('3', Tasks), ('5', Notes)] {
            press_key(&mut ui, &mut app, Key::Character(digit), modifier);
            assert_eq!(app.route().section(), section, "{digit}");
        }
        // Files has no page of its own yet here, but it's still the section the key goes to.
        press_key(&mut ui, &mut app, Key::Character('4'), modifier);
        assert_eq!(app.route().section(), Files);
    }
}

#[test]
fn a_number_works_from_a_text_box_and_isnt_typed() {
    let (mut ui, mut app) = in_a_message_box();
    press_key(&mut ui, &mut app, Key::Character('1'), SUPER);
    assert_eq!(app.route().section(), oscar_webb3::route::Section::Inbox);
    press_key(&mut ui, &mut app, Key::Character('3'), SUPER);
    message_box_is_as_it_was(&mut ui);
}

#[test]
fn a_number_with_shift_or_alt_does_nothing() {
    let (mut ui, mut app) = clocked();
    let before = app.route().clone();
    press_key(&mut ui, &mut app, Key::Character('1'), CTRL | SHIFT);
    assert_eq!(app.route(), &before);
    press_key(&mut ui, &mut app, Key::Character('1'), CTRL | ALT);
    assert_eq!(app.route(), &before);
}

#[test]
fn a_section_opened_by_key_has_the_keyboard_in_its_list() {
    let (mut ui, mut app) = in_a_message_box();
    press_key(&mut ui, &mut app, Key::Character('1'), SUPER);
    assert!(the_list(&mut ui, &app).focused);
}

#[test]
fn super_k_and_e_go_to_search_from_a_text_box_with_what_is_there_ready_to_replace() {
    for letter in ['k', 'K', 'e', 'E'] {
        let (mut ui, mut app) = in_a_message_box();
        app.go(&mut ui, Route::Search("old".into()));
        pump(&mut ui, &mut app);
        app.go(&mut ui, Route::task("a"));
        pump(&mut ui, &mut app);
        message_box(&mut ui);
        press_key(&mut ui, &mut app, Key::Character(letter), SUPER);
        assert!(search_field(&mut ui).focused, "{letter}");
        message_box_is_as_it_was(&mut ui);
        ui.type_text("new");
        pump(&mut ui, &mut app);
        assert_eq!(search_field(&mut ui).value, "new");
    }
}

#[test]
fn ctrl_shift_e_and_n_arent_search_and_new_task() {
    let (mut ui, mut app) = clocked();
    let before = app.route().clone();
    press_key(&mut ui, &mut app, Key::Character('E'), CTRL | SHIFT);
    assert!(!search_field(&mut ui).focused);
    press_key(&mut ui, &mut app, Key::Character('N'), CTRL | SHIFT);
    assert_eq!(app.route(), &before);
}

#[test]
fn super_f_in_a_conversation_finds_in_it() {
    let (mut ui, mut app) = in_a_message_box();
    press_key(&mut ui, &mut app, Key::Character('f'), SUPER);
    assert!(field(&mut ui, "Find in conversation").focused);
    message_box_is_as_it_was(&mut ui);
}

#[test]
fn enter_in_find_goes_on_and_shift_enter_goes_back() {
    let (mut ui, mut app) = in_a_message_box();
    let items = vec![agent("i1", 1, "One word."), agent("i2", 2, "A word again."), agent("i3", 3, "The word once more.")];
    app.news(&mut ui, page(items, false));
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Character('f'), SUPER);
    ui.type_text("word");
    pump(&mut ui, &mut app);
    after(&mut ui, &mut app, 200);
    assert!(has_label(&mut ui, "1 of 3"));
    press_key(&mut ui, &mut app, Key::Enter, 0);
    assert!(has_label(&mut ui, "2 of 3"));
    press_key(&mut ui, &mut app, Key::Enter, SHIFT);
    assert!(has_label(&mut ui, "1 of 3"));
    assert_eq!(field(&mut ui, "Find in conversation").value, "word", "nothing's added to it");
}

#[test]
fn ctrl_f_in_the_list_filters_tasks() {
    let (mut ui, mut app) = in_a_message_box();
    ui.focus(app.list());
    press_key(&mut ui, &mut app, Key::Character('f'), CTRL);
    assert!(field(&mut ui, "Filter tasks").focused);
}

#[test]
fn ctrl_f_over_what_was_found_goes_to_the_tasks_filter() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Search("needle".into()));
    app.news(&mut ui, found("needle", vec![]));
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Character('f'), CTRL);
    assert_eq!(app.route(), &Route::Tasks);
    assert!(field(&mut ui, "Filter tasks").focused);
}

#[test]
fn super_n_starts_a_new_task_from_anywhere_but_scouts() {
    let (mut ui, mut app) = in_a_message_box();
    press_key(&mut ui, &mut app, Key::Character('n'), SUPER);
    assert_eq!(app.route(), &Route::NewTask);
    app.go(&mut ui, Route::Scouts(None));
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Character('n'), CTRL);
    assert_eq!(app.route(), &Route::Scouts(None));
}

#[test]
fn super_comma_opens_settings_from_a_text_box() {
    let (mut ui, mut app) = in_a_message_box();
    press_key(&mut ui, &mut app, Key::Character(','), SUPER);
    assert_eq!(app.route().section(), oscar_webb3::route::Section::Settings);
}

#[test]
fn super_q_quits_from_a_text_box() {
    let (mut ui, mut app) = in_a_message_box();
    press_key(&mut ui, &mut app, Key::Character('q'), SUPER);
    assert!(app.closed);
}

#[test]
fn super_o_opens_the_task_of_an_inbox_item_from_its_reply_box() {
    let (mut ui, mut app) = clocked();
    let need = json!({"id": "n1", "kind": "need", "state": "open", "text": "Well?", "createdAt": CLOCK_NOW - 1000, "seenAt": 1, "from": {"kind": "task", "id": "a", "title": "First"}});
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![need], vec![], vec![]));
    app.open_inbox_item(&mut ui, "n1");
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Character('o'), SUPER);
    assert_eq!(app.route(), &Route::task("a"));
}

#[test]
fn j_and_k_are_typed_in_a_text_box_and_move_through_rows_elsewhere() {
    let (mut ui, mut app) = in_a_message_box();
    type_keys(&mut ui, &mut app, "k");
    assert_eq!(field(&mut ui, "Message").value, "wordsk");
    assert_eq!(app.route(), &Route::task("a"));
    ui.focus(app.list());
    type_keys(&mut ui, &mut app, "k");
    assert_eq!(app.route(), &Route::task("b"), "the newer is above");
    type_keys(&mut ui, &mut app, "j");
    assert_eq!(app.route(), &Route::task("a"));
}

#[test]
fn no_other_letter_answers_an_inbox_item() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, lists(vec![], inbox_items(), vec![], vec![]));
    app.open_inbox_item(&mut ui, "q1");
    pump(&mut ui, &mut app);
    ui.focus(app.list());
    for letter in ["a", "d", "e", "y", "n", "c", "1"] {
        let requests = type_keys(&mut ui, &mut app, letter);
        assert!(requests.iter().all(|r| !matches!(r, Request::Reply { .. } | Request::Permission { .. } | Request::Api(Api::AnswerInbox { .. }))), "{letter} {requests:?}");
        assert_eq!(app.route(), &Route::Inbox(Some("q1".into())));
    }
}

#[test]
fn escape_clears_the_filter_and_then_leaves_it() {
    let (mut ui, mut app) = in_a_message_box();
    ui.focus(app.list());
    press_key(&mut ui, &mut app, Key::Character('f'), CTRL);
    ui.type_text("zz");
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(field(&mut ui, "Filter tasks").value, "");
    assert!(field(&mut ui, "Filter tasks").focused);
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert!(the_list(&mut ui, &app).focused);
}

#[test]
fn escape_closes_find_first_even_in_a_narrow_window() {
    let (mut ui, mut app) = opened_in("en", 600, HEIGHT);
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Character('f'), SUPER);
    assert!(field(&mut ui, "Find in conversation").focused);
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert!(ui.find(Role::TextField, "Find in conversation").is_none_or(|field| !field.shown));
    assert_eq!(app.route(), &Route::task("a"), "it only closed Find");
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(app.route(), &Route::Tasks, "and now it goes back");
}

#[test]
fn a_find_behind_another_section_has_no_say_in_escape() {
    let (mut ui, mut app) = opened_in("en", 600, HEIGHT);
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], inbox_items(), vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Character('f'), SUPER);
    app.open_inbox_item(&mut ui, "m1");
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(app.route(), &Route::Inbox(None), "it went back to the Inbox's list");
}

#[test]
fn escape_in_settings_goes_back_through_its_pages_and_no_further() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Inbox(None));
    app.go(&mut ui, Route::Machines);
    app.go(&mut ui, Route::Phone);
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(app.route(), &Route::Machines);
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(app.route(), &Route::Machines, "that's Settings' own");
}

#[test]
fn escape_on_adding_a_machine_goes_to_machines_even_in_a_narrow_window() {
    let (mut ui, mut app) = opened_in("en", 600, HEIGHT);
    app.go(&mut ui, Route::AddMachine("CODE".into()));
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(app.route(), &Route::Machines);
}

#[test]
fn escape_goes_back_to_the_list_in_a_narrow_window_from_a_text_box() {
    let (mut ui, mut app) = opened_in("en", 600, HEIGHT);
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert_eq!(focused_name(&mut ui), "Message");
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(app.route(), &Route::Tasks);
    assert!(the_list(&mut ui, &app).focused);
}

#[test]
fn f5_asks_for_everything_again_from_a_text_box() {
    let (mut ui, mut app) = in_a_message_box();
    let requests = press_key(&mut ui, &mut app, Key::Function(5), 0);
    assert!(requests.iter().any(|r| matches!(r, Request::Refresh(_))), "{requests:?}");
    assert!(requests.contains(&Request::Reconnect), "{requests:?}");
    assert!(requests.contains(&Request::Watch(Some("a".into()))), "{requests:?}");
    message_box_is_as_it_was(&mut ui);
}

#[test]
fn f6_goes_through_the_panes_and_shift_f6_comes_back() {
    let (mut ui, mut app) = in_a_message_box();
    let is = |ui: &mut Ui<Headless>, name: &str| assert_eq!(focused_name(ui), name);
    press_key(&mut ui, &mut app, Key::Function(6), 0);
    is(&mut ui, "Search tasks and messages");
    press_key(&mut ui, &mut app, Key::Function(6), 0);
    is(&mut ui, "Sections");
    press_key(&mut ui, &mut app, Key::Function(6), 0);
    assert!(the_list(&mut ui, &app).focused);
    press_key(&mut ui, &mut app, Key::Function(6), 0);
    assert_eq!(focused(&mut ui).unwrap().role, Role::Document);
    press_key(&mut ui, &mut app, Key::Function(6), 0);
    is(&mut ui, "Message");
    message_box_is_as_it_was(&mut ui);
    press_key(&mut ui, &mut app, Key::Function(6), SHIFT);
    assert_eq!(focused(&mut ui).unwrap().role, Role::Document);
    press_key(&mut ui, &mut app, Key::Function(6), SHIFT);
    assert!(the_list(&mut ui, &app).focused);
}

#[test]
fn f6_from_a_button_above_a_conversation_goes_on_to_the_message_box() {
    let (mut ui, mut app) = in_a_message_box();
    let previous = button_named(&mut ui, "Previous item").unwrap().id;
    ui.focus(previous);
    press_key(&mut ui, &mut app, Key::Function(6), 0);
    assert_eq!(focused_name(&mut ui), "Message");
}

#[test]
fn f6_skips_what_has_no_room() {
    let (mut ui, mut app) = opened_in("en", 600, HEIGHT);
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Function(6), 0);
    assert_eq!(focused_name(&mut ui), "Search tasks and messages");
    press_key(&mut ui, &mut app, Key::Function(6), 0);
    assert_eq!(focused_name(&mut ui), "Sections");
    press_key(&mut ui, &mut app, Key::Function(6), 0);
    assert_eq!(focused(&mut ui).unwrap().role, Role::Document, "the list has no room");
}

#[test]
fn f6_reaches_a_page_with_no_transcript() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Machines);
    pump(&mut ui, &mut app);
    ui.focus(app.list());
    press_key(&mut ui, &mut app, Key::Function(6), 0);
    let at = focused(&mut ui).unwrap();
    let pane = the_list(&mut ui, &app).rect;
    assert!(at.rect.x >= pane.x + pane.w as i32, "{at:?}");
}

#[test]
fn the_menu_key_opens_a_rows_menu_in_each_list_and_from_a_text_box() {
    let (mut ui, mut app) = in_a_message_box();
    press_key(&mut ui, &mut app, Key::Menu, 0);
    assert_eq!(menu_lines(&mut ui), ["Copy link", "Archive"]);
    press_key(&mut ui, &mut app, Key::Escape, 0);
    message_box_is_as_it_was(&mut ui);
    app.news(&mut ui, lists(vec![], inbox_items(), vec![], vec![]));
    app.open_inbox_item(&mut ui, "m1");
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Menu, 0);
    assert_eq!(menu_lines(&mut ui), ["Copy link", "Complete"]);
}

#[test]
fn shift_f10_does_as_the_menu_key_does() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, lists(vec![], inbox_items(), vec![], vec![]));
    app.open_inbox_item(&mut ui, "q1");
    pump(&mut ui, &mut app);
    press_key(&mut ui, &mut app, Key::Function(10), SHIFT);
    assert_eq!(menu_lines(&mut ui), ["Copy link"], "a question is answered, not completed");
    press_key(&mut ui, &mut app, Key::Escape, 0);
    press_key(&mut ui, &mut app, Key::Function(10), 0);
    assert!(menu_lines(&mut ui).is_empty(), "F10 alone isn't this");
}

#[test]
fn the_mouse_buttons_go_back_and_forward_from_a_text_box() {
    let (mut ui, mut app) = in_a_message_box();
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::task("a"));
    pump(&mut ui, &mut app);
    message_box(&mut ui);
    press_key(&mut ui, &mut app, Key::Back, 0);
    assert_eq!(app.route(), &Route::Inbox(None));
    press_key(&mut ui, &mut app, Key::Forward, 0);
    assert_eq!(app.route(), &Route::task("a"));
    message_box_is_as_it_was(&mut ui);
}

#[test]
fn alt_left_and_right_go_back_and_forward_from_a_text_box() {
    let (mut ui, mut app) = in_a_message_box();
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::task("a"));
    pump(&mut ui, &mut app);
    message_box(&mut ui);
    press_key(&mut ui, &mut app, Key::Left, ALT);
    assert_eq!(app.route(), &Route::Inbox(None));
    press_key(&mut ui, &mut app, Key::Right, ALT);
    assert_eq!(app.route(), &Route::task("a"));
    message_box_is_as_it_was(&mut ui);
}

#[test]
fn page_up_and_down_scroll_the_conversation_from_a_text_box() {
    let (mut ui, mut app) = in_a_message_box();
    let items: Vec<_> = (0..80).map(|n| agent(&format!("i{n}"), n, "A line of what was said.")).collect();
    app.news(&mut ui, page(items, false));
    pump(&mut ui, &mut app);
    message_box(&mut ui);
    let end = ui.get(app.transcript_scroll()).unwrap().offset();
    assert!(end > 0);
    press_key(&mut ui, &mut app, Key::PageUp, 0);
    let up = ui.get(app.transcript_scroll()).unwrap().offset();
    assert!(up < end);
    press_key(&mut ui, &mut app, Key::PageDown, 0);
    assert_eq!(ui.get(app.transcript_scroll()).unwrap().offset(), end);
}

#[test]
fn this_devices_list_has_every_key_there_is() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Settings(Some("device".into())));
    pump(&mut ui, &mut app);
    ui.frame().unwrap();
    for keys in [
        "Super+1 to 5", "Super+K, Super+E", "Super+F", "Super+N", "Super+,", "Super+O", "Super+Q", "J, K", "Menu, Shift+F10", "Esc", "Alt+Left, mouse back button",
        "Alt+Right, mouse forward button", "F5", "F6, Shift+F6", "Enter", "Shift+Enter", "Page Up, Page Down", "Ctrl works in place of Super.",
    ] {
        assert!(has_label(&mut ui, keys), "{keys}");
    }
}

// Presence.

fn focus_window(ui: &mut Ui<Headless>, focused: bool) {
    ui.backend_mut().pending.push_back(oscar_ui::BackendEvent::Focus(focused));
}
/// The server's answer to the report on its way.
fn heard_back(ui: &mut Ui<Headless>, app: &mut App) {
    app.news(ui, News::Answer(Answer::Presence(oscar_webb3::api::PresenceTiming::parse(&json!({})))));
}

/// A window with an Inbox on show and the stream connected, with what it first says said.
fn in_the_inbox(items: Vec<Value>) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, News::Stale);
    app.news(&mut ui, lists(vec![], items, vec![], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    (ui, app)
}

#[test]
fn nothing_is_reported_until_the_stream_has_connected() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Inbox(None));
    let requests = after(&mut ui, &mut app, 5_000);
    assert_eq!(presence(&requests), None, "{requests:?}");
}

#[test]
fn a_window_with_the_focus_reports_the_inbox_rows_on_screen_a_second_later() {
    let (mut ui, mut app) = in_the_inbox(inbox_items());
    assert_eq!(presence(&after(&mut ui, &mut app, 900)), None, "not yet");
    let (state, items, _) = presence(&after(&mut ui, &mut app, 200)).expect("a report");
    assert_eq!(state, "foreground");
    assert!(items.contains(&"inbox:m1".to_string()) && items.contains(&"inbox:q1".to_string()), "{items:?}");
}

#[test]
fn only_what_is_on_screen_is_reported_not_everything_loaded() {
    let many: Vec<Value> = (0..40).map(|n| json!({"id": format!("n{n}"), "kind": "message", "state": "open", "text": "A note", "createdAt": CLOCK_NOW - n, "seenAt": 1})).collect();
    let (mut ui, mut app) = in_the_inbox(many);
    let (_, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    assert!(!items.is_empty() && items.len() < 40, "{items:?}");
    heard_back(&mut ui, &mut app);
    let shown: Vec<String> = ui.get(app.list()).unwrap().visible_keys().iter().filter_map(|key| key.strip_prefix("i:")).map(|id| format!("inbox:{id}")).collect();
    assert_eq!(items, shown);
    // Scrolled down, others are.
    press(&mut ui, Key::End, 0);
    ui.focus(app.list());
    press(&mut ui, Key::End, 0);
    pump(&mut ui, &mut app);
    let (_, later, _) = presence(&after(&mut ui, &mut app, 1100)).expect("another");
    assert!(later.contains(&"inbox:n39".to_string()) && !later.contains(&"inbox:n0".to_string()), "{later:?}");
}

#[test]
fn no_more_than_fifty_go_and_none_too_long_for_the_server() {
    let keys = (0..60).map(|n| format!("inbox:{n}")).chain([format!("inbox:{}", "x".repeat(200))]);
    let (mut ui, mut app) = opened_in("en", WIDTH, 4000);
    let many: Vec<Value> = keys.map(|key| json!({"id": key.trim_start_matches("inbox:"), "kind": "message", "state": "open", "text": "A", "createdAt": CLOCK_NOW, "seenAt": 1})).collect();
    app.news(&mut ui, News::Stale);
    app.news(&mut ui, lists(vec![], many, vec![], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    let (_, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    assert_eq!(items.len(), 50);
    assert!(items.iter().all(|item| item.len() <= 120));
}

#[test]
fn the_open_item_counts_and_a_closed_one_does_not() {
    let (mut ui, mut app) = opened_in("en", 600, HEIGHT);
    app.news(&mut ui, News::Stale);
    app.news(&mut ui, lists(vec![], inbox_items(), vec![], vec![]));
    app.open_inbox_item(&mut ui, "m1");
    pump(&mut ui, &mut app);
    let (_, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    assert_eq!(items, ["inbox:m1"], "in a narrow window only the page has room");
    heard_back(&mut ui, &mut app);
    let closed = json!({"id": "old", "kind": "message", "state": "closed", "text": "Done", "createdAt": CLOCK_NOW - 9000, "closedAt": CLOCK_NOW - 100});
    app.news(&mut ui, News::Answer(Answer::InboxItem(InboxItem::parse(&closed).unwrap())));
    app.open_inbox_item(&mut ui, "old");
    pump(&mut ui, &mut app);
    let (_, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    assert!(items.is_empty(), "{items:?}");
}

#[test]
fn a_permission_above_a_tasks_message_box_counts_and_only_while_it_shows() {
    let (mut ui, mut app) = clocked();
    let ask = json!({"id": "r1", "sessionId": "a", "state": "pending", "tool": "Bash", "summary": "ls", "options": [{"kind": "allow_once", "label": "Allow"}]});
    let row = session("a", 1, "First", "awaitingApproval", json!({}));
    app.news(&mut ui, News::Stale);
    app.news(&mut ui, lists(vec![row], vec![], vec![ask], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let (_, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    assert_eq!(items, ["perm:r1"]);
    heard_back(&mut ui, &mut app);
    app.go(&mut ui, Route::Settings(None));
    pump(&mut ui, &mut app);
    let (_, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    assert!(items.is_empty(), "{items:?}");
}

#[test]
fn a_question_in_a_conversation_counts_when_in_view() {
    let (mut ui, mut app) = clocked();
    let question = json!({"id": "q9", "kind": "question", "state": "open", "text": "Which?", "createdAt": CLOCK_NOW, "sessionId": "a", "seenAt": 1, "questions": [{"id": "x", "question": "Which?", "options": [{"label": "A"}]}]});
    app.news(&mut ui, News::Stale);
    app.news(&mut ui, lists(vec![session("a", 1, "First", "waiting", json!({}))], vec![question], vec![], vec![]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let long: Vec<_> = (0..80).map(|n| agent(&format!("i{n}"), n, "A line of what was said.")).collect();
    app.news(&mut ui, page(long, false));
    pump(&mut ui, &mut app);
    let (_, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    assert_eq!(items, ["inbox:q9"], "at the end of the conversation, where the card is");
    heard_back(&mut ui, &mut app);
    ui.update(app.transcript_scroll(), |scroll, cx| scroll.scroll_to(cx, 0));
    pump(&mut ui, &mut app);
    let (_, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    assert!(items.is_empty(), "scrolled away: {items:?}");
}

#[test]
fn losing_the_focus_reports_background_with_nothing_on_show_and_then_stops() {
    let (mut ui, mut app) = in_the_inbox(inbox_items());
    after(&mut ui, &mut app, 1100);
    heard_back(&mut ui, &mut app);
    focus_window(&mut ui, false);
    pump(&mut ui, &mut app);
    let (state, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    assert_eq!(state, "background", "not 'visible', which a window can't know here");
    assert!(items.is_empty(), "{items:?}");
    heard_back(&mut ui, &mut app);
    assert_eq!(presence(&after(&mut ui, &mut app, 120_000)), None, "no heartbeat");
}

#[test]
fn coming_back_reports_foreground_again() {
    let (mut ui, mut app) = in_the_inbox(inbox_items());
    after(&mut ui, &mut app, 1100);
    heard_back(&mut ui, &mut app);
    focus_window(&mut ui, false);
    pump(&mut ui, &mut app);
    after(&mut ui, &mut app, 1100);
    heard_back(&mut ui, &mut app);
    focus_window(&mut ui, true);
    pump(&mut ui, &mut app);
    let (state, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    assert_eq!(state, "foreground");
    assert!(!items.is_empty());
}

#[test]
fn in_front_it_beats_at_the_servers_pace_within_limits_and_only_then_says_the_same_again() {
    let (mut ui, mut app) = in_the_inbox(inbox_items());
    assert!(presence(&after(&mut ui, &mut app, 1100)).is_some());
    app.news(&mut ui, News::Answer(Answer::Presence(oscar_webb3::api::PresenceTiming::parse(&json!({"heartbeat": 10, "ttl": 75})))));
    assert_eq!(presence(&after(&mut ui, &mut app, 9_000)), None, "nothing's changed, and it isn't time");
    assert!(presence(&after(&mut ui, &mut app, 1_100)).is_some());
    app.news(&mut ui, News::Answer(Answer::Presence(oscar_webb3::api::PresenceTiming::parse(&json!({"heartbeat": 1, "ttl": 75})))));
    assert_eq!(presence(&after(&mut ui, &mut app, 4_000)), None, "no faster than 5 s");
    assert!(presence(&after(&mut ui, &mut app, 7_000)).is_some());
}

#[test]
fn one_report_at_a_time_and_a_change_meanwhile_follows_it() {
    let (mut ui, mut app) = in_the_inbox(inbox_items());
    assert!(presence(&after(&mut ui, &mut app, 1100)).is_some());
    app.go(&mut ui, Route::Settings(None));
    pump(&mut ui, &mut app);
    assert_eq!(presence(&after(&mut ui, &mut app, 1100)), None, "the first is still out");
    heard_back(&mut ui, &mut app);
    let (_, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    assert!(items.is_empty());
}

#[test]
fn a_report_that_fails_is_tried_again_at_the_next_beat() {
    let (mut ui, mut app) = in_the_inbox(inbox_items());
    let (_, items, _) = presence(&after(&mut ui, &mut app, 1100)).expect("a report");
    let call = Api::Presence { conn: "x".into(), state: "foreground".into(), items, idle: None, locked: None };
    let requests = { app.news(&mut ui, News::ApiFailed { call, status: None, why: "no".into() }); pump(&mut ui, &mut app) };
    assert_eq!(presence(&requests), None);
    assert!(ui.find(Role::Label, "no").is_none(), "it isn't the user's business");
    assert!(presence(&after(&mut ui, &mut app, 31_000)).is_some());
}

#[test]
fn idle_is_how_long_since_this_window_had_input() {
    let (mut ui, mut app) = in_the_inbox(inbox_items());
    after(&mut ui, &mut app, 1100);
    heard_back(&mut ui, &mut app);
    let (_, _, idle) = presence(&after(&mut ui, &mut app, 40_000)).expect("a beat");
    assert!(idle.is_some_and(|idle| idle >= 30), "{idle:?}");
    heard_back(&mut ui, &mut app);
    press(&mut ui, Key::Down, 0);
    let (_, _, idle) = presence(&after(&mut ui, &mut app, 31_000)).expect("a beat");
    assert!(idle.is_some_and(|idle| idle <= 31), "{idle:?}");
}

#[test]
fn closing_says_so_and_goes_no_further() {
    let (mut ui, mut app) = in_the_inbox(inbox_items());
    after(&mut ui, &mut app, 1100);
    heard_back(&mut ui, &mut app);
    app.handle(&mut ui, Event::CloseRequested);
    let (state, items, _) = presence(&app.take_requests()).expect("a report");
    assert_eq!(state, "closing");
    assert!(items.is_empty());
    assert!(app.said_closing());
}

#[test]
fn closing_before_the_stream_has_connected_says_nothing_and_waits_for_nothing() {
    let (mut ui, mut app) = clocked();
    app.handle(&mut ui, Event::CloseRequested);
    assert_eq!(presence(&app.take_requests()), None);
    assert!(!app.said_closing());
}

#[test]
fn a_key_refused_stops_it_and_connecting_again_says_it_all_again() {
    let (mut ui, mut app) = in_the_inbox(inbox_items());
    after(&mut ui, &mut app, 1100);
    heard_back(&mut ui, &mut app);
    app.news(&mut ui, News::SignedOut);
    assert_eq!(presence(&after(&mut ui, &mut app, 60_000)), None);
    app.news(&mut ui, News::Stale);
    assert!(presence(&after(&mut ui, &mut app, 1100)).is_some());
}

#[test]
fn a_window_left_alone_doesnt_wake_for_presence() {
    let (mut ui, mut app) = in_the_inbox(inbox_items());
    after(&mut ui, &mut app, 1100);
    heard_back(&mut ui, &mut app);
    after(&mut ui, &mut app, 1100);
    let now = ui.backend().clock;
    assert!(app.wake_at() >= now + 20_000_000_000, "only the heartbeat, in {} ms", (app.wake_at() - now) / 1_000_000);
}

// The strip.

fn strip_says(ui: &mut Ui<Headless>, words: &str) -> bool {
    ui.frame().unwrap();
    ui.find(Role::Label, words).is_some_and(|label| label.shown)
}

#[test]
fn offline_shows_the_strip_in_plain_words_with_the_machines_words_as_its_tooltip() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, News::Offline("can't connect to x: timed out".into()));
    assert!(strip_says(&mut ui, "Can't reach the server."));
    assert!(!strip_says(&mut ui, "can't connect to x: timed out"), "those aren't plain words");
    assert!(!strip_says(&mut ui, "Showing saved content."), "there's nothing saved yet");
    assert!(button_named(&mut ui, "Retry").is_some());
    assert!(button_named(&mut ui, "Dismiss").is_some());
}

#[test]
fn with_something_loaded_it_says_it_is_showing_that() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
    app.news(&mut ui, News::Offline("x".into()));
    assert!(strip_says(&mut ui, "Showing saved content."));
}

#[test]
fn retry_asks_for_everything_again_and_clears_the_strip_until_it_fails_again() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, News::Offline("x".into()));
    click(&mut ui, "Retry");
    let requests = pump(&mut ui, &mut app);
    assert!(requests.iter().any(|r| matches!(r, Request::Refresh(_))), "{requests:?}");
    assert!(requests.contains(&Request::Reconnect), "{requests:?}");
    assert!(!strip_says(&mut ui, "Can't reach the server."));
    app.news(&mut ui, News::Offline("x".into()));
    assert!(strip_says(&mut ui, "Can't reach the server."));
}

#[test]
fn dismissed_it_stays_away_until_something_has_worked() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, News::Offline("x".into()));
    click(&mut ui, "Dismiss");
    pump(&mut ui, &mut app);
    assert!(!strip_says(&mut ui, "Can't reach the server."));
    app.news(&mut ui, News::Offline("x".into()));
    assert!(!strip_says(&mut ui, "Can't reach the server."), "the same trouble, which the user has seen");
    app.news(&mut ui, lists(vec![], vec![], vec![], vec![]));
    app.news(&mut ui, News::Offline("x".into()));
    assert!(strip_says(&mut ui, "Can't reach the server."), "new trouble");
}

#[test]
fn the_lists_coming_clears_it() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, News::Failed("500 it broke".into()));
    assert!(strip_says(&mut ui, "Couldn't load from the server."));
    app.news(&mut ui, lists(vec![], vec![], vec![], vec![]));
    assert!(!strip_says(&mut ui, "Couldn't load from the server."));
}

#[test]
fn a_refusal_and_a_key_turned_down_say_what_they_are() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, News::Refused("no".into()));
    assert!(strip_says(&mut ui, "The server refused this request."));
    app.news(&mut ui, News::SignedOut);
    assert!(strip_says(&mut ui, "The server didn't accept the device key."));
    assert!(!strip_says(&mut ui, "The server refused this request."));
}

// Links.

#[test]
fn a_link_on_this_server_opens_here() {
    let (mut ui, mut app) = in_a_message_box();
    app.set_origin("https://webb3.example:8789".into());
    app.news(&mut ui, page(vec![agent("i1", 1, "[here](https://WEBB3.example:8789/#/s/b?item=x) [there](https://other.example:8789/#/s/b)")], false));
    let requests = use_control(&mut ui, &mut app, "here");
    assert_eq!(app.route(), &Route::Task { id: "b".into(), item: Some("x".into()) });
    assert!(requests.contains(&Request::OpenAt { session: "b".into(), item: "x".into() }), "{requests:?}");
}

#[test]
fn a_link_elsewhere_is_copied() {
    let (mut ui, mut app) = in_a_message_box();
    app.set_origin("https://webb3.example:8789".into());
    app.news(&mut ui, page(vec![agent("i1", 1, "[there](https://other.example:8789/#/s/b)")], false));
    use_control(&mut ui, &mut app, "there");
    assert_eq!(app.route(), &Route::task("a"));
    assert_eq!(ui.clipboard(), "https://other.example:8789/#/s/b");
    assert!(has_label(&mut ui, "Link copied."));
}

// What can be done to a row and to what's open.

#[test]
fn a_rows_menu_copies_a_link_the_other_clients_open() {
    let (mut ui, mut app) = clocked();
    app.set_origin("https://webb3.example".into());
    app.news(&mut ui, lists(vec![], inbox_items(), vec![], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    menu_on(&mut ui, &mut app, "First note");
    menu_choose(&mut ui, &mut app, "Copy link");
    assert_eq!(ui.clipboard(), "https://webb3.example#/?item=i%3Am1");
    assert!(has_label(&mut ui, "Link copied."));
}

#[test]
fn a_result_has_a_menu_with_its_link() {
    let (mut ui, mut app) = clocked();
    app.set_origin("https://webb3.example".into());
    app.go(&mut ui, Route::Search("needle".into()));
    app.news(&mut ui, found("needle", vec![hit("a:1", "i1", "Find the thread", "x")]));
    pump(&mut ui, &mut app);
    assert_eq!(menu_on(&mut ui, &mut app, "Find the thread"), ["Copy link"]);
    menu_choose(&mut ui, &mut app, "Copy link");
    assert_eq!(ui.clipboard(), "https://webb3.example#/s/a%3A1?item=i1");
}

#[test]
fn complete_is_on_an_open_messages_menu_and_nothing_else() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, lists(vec![], inbox_items(), vec![], vec![]));
    app.go(&mut ui, Route::Inbox(None));
    pump(&mut ui, &mut app);
    assert_eq!(menu_on(&mut ui, &mut app, "First note"), ["Copy link", "Complete"]);
    press_key(&mut ui, &mut app, Key::Escape, 0);
    assert_eq!(menu_on(&mut ui, &mut app, "Which?"), ["Copy link"]);
}

#[test]
fn complete_from_a_row_answers_it_without_touching_what_is_open() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, lists(vec![], inbox_items(), vec![], vec![]));
    app.open_inbox_item(&mut ui, "q1");
    pump(&mut ui, &mut app);
    menu_on(&mut ui, &mut app, "First note");
    let requests = menu_choose(&mut ui, &mut app, "Complete");
    assert!(requests.contains(&Request::Api(Api::AnswerInbox { id: "m1".into(), body: json!({"action": "dismiss"}) })), "{requests:?}");
    assert_eq!(app.route(), &Route::Inbox(Some("q1".into())));
}

#[test]
fn complete_on_the_row_that_is_open_goes_the_way_its_page_does() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, lists(vec![], inbox_items(), vec![], vec![]));
    app.open_inbox_item(&mut ui, "m1");
    pump(&mut ui, &mut app);
    menu_on(&mut ui, &mut app, "First note");
    let requests = menu_choose(&mut ui, &mut app, "Complete");
    assert!(requests.contains(&Request::Reply { id: "m1".into(), body: json!({"action": "dismiss"}) }), "{requests:?}");
}

#[test]
fn a_complete_that_fails_says_so() {
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, lists(vec![], inbox_items(), vec![], vec![]));
    app.open_inbox_item(&mut ui, "q1");
    pump(&mut ui, &mut app);
    menu_on(&mut ui, &mut app, "First note");
    menu_choose(&mut ui, &mut app, "Complete");
    app.news(&mut ui, News::ApiFailed { call: Api::AnswerInbox { id: "m1".into(), body: json!({"action": "dismiss"}) }, status: None, why: "no".into() });
    assert!(has_label(&mut ui, "Couldn't complete the item. no"));
}

#[test]
fn previous_and_next_move_through_the_list_and_stop_at_the_ends() {
    let (mut ui, mut app) = in_a_message_box();
    let previous = button_named(&mut ui, "Previous item").expect("a button");
    assert!(previous.enabled, "the newer is above");
    let next = button_named(&mut ui, "Next item").unwrap();
    assert!(!next.enabled, "it's the last");
    click(&mut ui, "Previous item");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("b"));
    assert!(!button_named(&mut ui, "Previous item").unwrap().enabled);
    click(&mut ui, "Next item");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("a"));
}

#[test]
fn previous_and_next_are_for_what_is_open_from_a_list() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    assert!(button_named(&mut ui, "Next item").is_none(), "nothing's open");
    app.go(&mut ui, Route::Webb(None));
    pump(&mut ui, &mut app);
    assert!(button_named(&mut ui, "Next item").is_none(), "Webb has no list");
    app.go(&mut ui, Route::Machines);
    pump(&mut ui, &mut app);
    assert!(button_named(&mut ui, "Next item").is_none(), "nor is Settings stepped through");
    app.go(&mut ui, Route::NewTask);
    pump(&mut ui, &mut app);
    assert!(button_named(&mut ui, "Next item").is_none(), "a new task isn't in the list");
}

#[test]
fn copy_link_is_above_what_has_no_menu_of_its_own() {
    let (mut ui, mut app) = clocked();
    app.set_origin("https://webb3.example".into());
    app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], inbox_items(), vec![], vec![]));
    app.open_inbox_item(&mut ui, "m1");
    pump(&mut ui, &mut app);
    click(&mut ui, "Copy link");
    pump(&mut ui, &mut app);
    assert_eq!(ui.clipboard(), "https://webb3.example#/?item=i%3Am1");
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    assert!(button_named(&mut ui, "Copy link").is_none(), "a task's menu has it");
}

#[test]
fn a_tasks_menu_warns_of_its_vm_as_its_row_does() {
    let machine = json!({"id": "vm1", "name": "box", "online": true, "vm": {"state": "ready", "host": "h"}});
    let row = session("a", 1, "First", "idle", json!({"machineId": "vm1"}));
    let (mut ui, mut app) = clocked();
    app.news(&mut ui, lists(vec![row], vec![], vec![], vec![machine]));
    app.open_task(&mut ui, "a");
    pump(&mut ui, &mut app);
    let menu = ui.find(Role::Button, "Task menu").unwrap_or_else(|| ui.describe().into_iter().find(|info| info.name == "Task menu").expect("the task's menu"));
    ui.invoke(menu.id, Action::Activate);
    pump(&mut ui, &mut app);
    let requests = menu_choose(&mut ui, &mut app, "Archive");
    assert!(requests.iter().all(|r| !matches!(r, Request::Api(Api::Archive { .. }))), "{requests:?}");
    let header = alert_words(&mut ui);
    let dialog = ui.dialog_window().unwrap();
    let cancel = dialog.describe().into_iter().find(|info| info.role == Role::Button && info.name != "Archive").unwrap();
    dialog.invoke(cancel.id, Action::Activate);
    assert!(pump(&mut ui, &mut app).iter().all(|r| !matches!(r, Request::Api(Api::Archive { .. }))));
    press_key(&mut ui, &mut app, Key::Menu, 0);
    let requests = menu_choose(&mut ui, &mut app, "Archive");
    assert!(requests.iter().all(|r| !matches!(r, Request::Api(Api::Archive { .. }))), "{requests:?}");
    assert_eq!(alert_words(&mut ui), header, "the same warning");
    assert!(header.iter().any(|words| words == "Archiving this task deletes its VM."), "{header:?}");
}
fn alert_words(ui: &mut Ui<Headless>) -> Vec<String> {
    let dialog = ui.dialog_window().expect("an alert");
    dialog.frame().unwrap();
    dialog.describe().into_iter().filter(|info| matches!(info.role, Role::Label | Role::Document | Role::Button)).map(|info| info.name).collect()
}

#[test]
fn webbs_badge_is_asked_for_at_the_start_and_shows_from_anywhere() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Tasks);
    app.news(&mut ui, News::Stale);
    let requests = pump(&mut ui, &mut app);
    assert!(asks(&requests, |call| matches!(call, Api::WebbUnread)), "{requests:?}");
    app.news(&mut ui, News::Answer(Answer::WebbUnread(Some(oscar_webb3::api::WebbUnread { session: "w".into(), count: 3, up_to: 9 }))));
    pump(&mut ui, &mut app);
    let sidebar = ui.get(app.sidebar()).unwrap();
    let webb = (0..sidebar.len()).filter_map(|at| sidebar.row(at)).find(|row| row.key == "webb").unwrap();
    assert_eq!(webb.badge, Some(3));
}

// Where a section was left.

#[test]
fn what_is_open_in_a_section_comes_back_scrolled_as_it_was() {
    let (mut ui, mut app) = clocked();
    let long = (0..80).map(|n| format!("Line {n} of a long note.\n\n")).collect::<String>();
    let item = json!({"id": "m1", "kind": "message", "state": "open", "text": long, "createdAt": CLOCK_NOW - 60_000, "seenAt": 1});
    app.news(&mut ui, lists(vec![], vec![item], vec![], vec![]));
    app.open_inbox_item(&mut ui, "m1");
    pump(&mut ui, &mut app);
    let scroll = |ui: &mut Ui<Headless>| {
        ui.frame().unwrap();
        ui.describe().into_iter().find(|info| info.role == Role::ScrollArea && info.shown && info.rect.x > 500).expect("the page's view")
    };
    let view = scroll(&mut ui);
    let place = (view.rect.x + 20, view.rect.y + 20);
    for _ in 0..8 {
        ui.input(Input::Wheel { x: place.0, y: place.1, delta: -120 });
    }
    pump(&mut ui, &mut app);
    let scrolled = scroll(&mut ui).value;
    assert_ne!(scrolled, view.value, "it moved");
    press_key(&mut ui, &mut app, Key::Character('3'), CTRL);
    press_key(&mut ui, &mut app, Key::Character('1'), CTRL);
    assert_eq!(app.route(), &Route::Inbox(Some("m1".into())));
    assert_eq!(scroll(&mut ui).value, scrolled);
}

// The board.

fn post(id: &str, subject: &str, from: &str, body: &str) -> Value {
    json!({"id": id, "threadId": "p1", "from": {"kind": "task", "name": from}, "to": [], "subject": subject, "body": body, "createdAt": CLOCK_NOW - 60_000})
}
fn posts(values: Vec<Value>) -> Vec<oscar_webb3::api::BoardPost> {
    values.iter().filter_map(oscar_webb3::api::BoardPost::parse).collect()
}
/// A thread open, with what its list and it have said.
fn on_the_board() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Board(Some("p1".into())));
    let requests = pump(&mut ui, &mut app);
    assert!(asks(&requests, |call| matches!(call, Api::Board(_))), "{requests:?}");
    assert!(asks(&requests, |call| matches!(call, Api::BoardThread(id) if id == "p1")), "{requests:?}");
    app.news(&mut ui, News::Answer(Answer::Board(posts(vec![post("p1", "Deploy notes", "builds", "First")]))));
    app.news(&mut ui, News::Answer(Answer::BoardThread { id: "p1".into(), posts: posts(vec![post("p1", "Deploy notes", "builds", "First words"), post("p2", "Deploy notes", "you", "Second **words**")]) }));
    pump(&mut ui, &mut app);
    (ui, app)
}
fn board_says(ui: &mut Ui<Headless>, words: &str) -> bool {
    ui.frame().unwrap();
    ui.describe().into_iter().any(|info| info.role == Role::Document && info.shown && info.value.contains(words))
}

#[test]
fn a_link_leads_to_a_post_and_its_thread() {
    let (mut ui, mut app) = in_a_message_box();
    app.news(&mut ui, page(vec![agent("i1", 1, "[the post](#/board/p1)")], false));
    let requests = use_control(&mut ui, &mut app, "the post");
    assert_eq!(app.route(), &Route::Board(Some("p1".into())));
    assert!(asks(&requests, |call| matches!(call, Api::BoardThread(id) if id == "p1")), "{requests:?}");
}

#[test]
fn a_thread_shows_who_said_what_under_its_subject() {
    let (mut ui, app) = on_the_board();
    assert!(has_label(&mut ui, "Deploy notes"));
    assert!(board_says(&mut ui, "First words"));
    assert!(board_says(&mut ui, "Second words"));
    assert!(board_says(&mut ui, "builds"));
    assert_eq!(names(&mut ui, &app), ["Deploy notes"]);
    assert_eq!(selected_name(&mut ui, &app).as_deref(), Some("Deploy notes"));
}

#[test]
fn the_board_has_no_sidebar_row_of_its_own() {
    let (mut ui, app) = on_the_board();
    ui.frame().unwrap();
    let sidebar = ui.get(app.sidebar()).unwrap();
    assert_eq!(sidebar.selected(), None);
    assert!((0..sidebar.len()).filter_map(|at| sidebar.row(at)).all(|row| !row.key.contains("board")));
}

#[test]
fn a_reply_posts_under_the_same_subject_and_clears_when_it_has_gone() {
    let (mut ui, mut app) = on_the_board();
    let reply = field(&mut ui, "Reply").id;
    ui.focus(reply);
    assert!(!button_named(&mut ui, "Post").unwrap().enabled, "there's nothing to post");
    ui.type_text("My answer");
    pump(&mut ui, &mut app);
    click(&mut ui, "Post");
    let requests = pump(&mut ui, &mut app);
    let call = Api::PostBoard { to: vec![], subject: "Deploy notes".into(), body: "My answer".into(), reply_to: Some("p1".into()) };
    assert!(requests.contains(&Request::Api(call.clone())), "{requests:?}");
    assert_eq!(field(&mut ui, "Reply").value, "My answer", "not until it has gone");
    app.news(&mut ui, News::Answer(Answer::Done(call)));
    let requests = pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Reply").value, "");
    assert!(asks(&requests, |call| matches!(call, Api::BoardThread(id) if id == "p1")), "{requests:?}");
}

#[test]
fn a_reply_that_fails_keeps_its_words_and_says_so() {
    let (mut ui, mut app) = on_the_board();
    let reply = field(&mut ui, "Reply").id;
    ui.focus(reply);
    ui.type_text("My answer");
    pump(&mut ui, &mut app);
    click(&mut ui, "Post");
    pump(&mut ui, &mut app);
    let call = Api::PostBoard { to: vec![], subject: "Deploy notes".into(), body: "My answer".into(), reply_to: Some("p1".into()) };
    app.news(&mut ui, News::ApiFailed { call, status: Some(500), why: "no".into() });
    assert_eq!(field(&mut ui, "Reply").value, "My answer");
    assert!(has_label(&mut ui, "Couldn't post. Try again. no"));
    assert!(button_named(&mut ui, "Post").unwrap().enabled);
}

#[test]
fn a_new_post_says_where_it_goes_and_needs_something_to_say() {
    let (mut ui, mut app) = on_the_board();
    click(&mut ui, "New post");
    pump(&mut ui, &mut app);
    let in_dialog = |ui: &mut Ui<Headless>, name: &str, text: &str| {
        let window = ui.dialog_window().expect("a dialog");
        let id = window.find(Role::TextField, name).unwrap().id;
        window.focus(id);
        window.type_text(text);
    };
    let confirm = |ui: &mut Ui<Headless>| {
        let window = ui.dialog_window().expect("a dialog");
        let button = window.find(Role::Button, "Post").unwrap();
        window.invoke(button.id, Action::Activate);
    };
    in_dialog(&mut ui, "To", "12, webb  7");
    in_dialog(&mut ui, "Subject", "Hello");
    pump(&mut ui, &mut app);
    confirm(&mut ui);
    let requests = pump(&mut ui, &mut app);
    assert!(!asks(&requests, |call| matches!(call, Api::PostBoard { .. })), "{requests:?}");
    assert!(ui.dialog_window().is_some(), "it stays");
    in_dialog(&mut ui, "Post", "Some words");
    pump(&mut ui, &mut app);
    confirm(&mut ui);
    let requests = pump(&mut ui, &mut app);
    let call = Api::PostBoard { to: vec!["12".into(), "webb".into(), "7".into()], subject: "Hello".into(), body: "Some words".into(), reply_to: None };
    assert!(requests.contains(&Request::Api(call.clone())), "{requests:?}");
    assert!(ui.dialog_window().is_some(), "until it has gone");
    app.news(&mut ui, News::ApiFailed { call: call.clone(), status: None, why: "no".into() });
    pump(&mut ui, &mut app);
    assert!(ui.dialog_window().unwrap().find(Role::Label, "Couldn't post. Try again. no").is_some());
    app.news(&mut ui, News::Answer(Answer::Done(call)));
    let requests = pump(&mut ui, &mut app);
    assert!(ui.dialog_window().is_none());
    assert!(asks(&requests, |call| matches!(call, Api::Board(_))), "{requests:?}");
}

#[test]
fn a_post_elsewhere_brings_the_list_and_the_thread_up_to_date() {
    let (mut ui, mut app) = on_the_board();
    app.news(&mut ui, News::Post("p9".into()));
    let requests = pump(&mut ui, &mut app);
    assert!(asks(&requests, |call| matches!(call, Api::Board(_))), "{requests:?}");
    assert!(asks(&requests, |call| matches!(call, Api::BoardThread(id) if id == "p1")), "{requests:?}");
}

#[test]
fn coming_back_to_a_thread_looks_again() {
    let (mut ui, mut app) = on_the_board();
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Post("p9".into()));
    assert!(!asks(&pump(&mut ui, &mut app), |call| matches!(call, Api::BoardThread(_))), "not while it's away");
    app.go(&mut ui, Route::Board(Some("p1".into())));
    let requests = pump(&mut ui, &mut app);
    assert!(asks(&requests, |call| matches!(call, Api::BoardThread(id) if id == "p1")), "{requests:?}");
}

#[test]
fn an_empty_board_says_so() {
    let (mut ui, mut app) = clocked();
    app.go(&mut ui, Route::Board(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Answer(Answer::Board(vec![])));
    assert_eq!(names(&mut ui, &app), ["No posts yet."]);
}

#[test]
fn a_reply_being_written_is_kept_for_its_post() {
    let (mut ui, mut app) = on_the_board();
    let reply = field(&mut ui, "Reply").id;
    ui.focus(reply);
    ui.type_text("half a");
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Board(Some("p2".into())));
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Reply").value, "");
    app.go(&mut ui, Route::Board(Some("p1".into())));
    pump(&mut ui, &mut app);
    assert_eq!(field(&mut ui, "Reply").value, "half a");
}

// Pictures to look at, in each language.

fn write_png(ui: &Ui<Headless>, name: &str) {
    let canvas = ui.canvas();
    let (width, height) = (canvas.width(), canvas.height());
    let bytes: Vec<u8> = canvas.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("target/finding-shots");
    fs::create_dir_all(&directory).unwrap();
    let file = fs::File::create(directory.join(format!("{name}.png"))).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
}
fn shot(ui: &mut Ui<Headless>, app: &mut App, locale: &str, name: &str) {
    pump(ui, app);
    ui.frame().unwrap();
    write_png(ui, &format!("{name}-{locale}"));
}

#[test]
fn every_scene_draws_in_each_language() {
    for locale in ["en", "en-XA", "ar-XB"] {
        let (mut ui, mut app) = opened_in(locale, WIDTH, HEIGHT);
        let recent = json!({"lastActivityAt": CLOCK_NOW - 60_000});
        app.news(&mut ui, lists(vec![session("a", 1, "Fix the sidebar", "idle", recent.clone()), session("b", 2, "Search the logs", "running", recent)], inbox_items(), vec![], vec![]));

        // What a search found, and one of them open.
        press_key(&mut ui, &mut app, Key::Character('k'), SUPER);
        ui.type_text("needle");
        pump(&mut ui, &mut app);
        after(&mut ui, &mut app, 300);
        shot(&mut ui, &mut app, locale, "1-search-looking");
        app.news(&mut ui, found("needle", vec![
            hit("a", "i1", "Fix the sidebar", "the \u{1}needle\u{2} is in the second row, which draws its badge twice when\nthe count changes while it's folded"),
            hit("a", "i2", "Fix the sidebar", "no \u{1}needle\u{2} here"),
            hit("b", "i3", "Search the logs", "looked for the \u{1}needle\u{2} in the logs of the last hour and found nothing but noise"),
        ]));
        shot(&mut ui, &mut app, locale, "2-search-found");
        let first = the_list(&mut ui, &app).items[0].name.clone();
        choose(&mut ui, &mut app, &first);
        app.news(&mut ui, page(vec![user("u1", 1, "Where's the needle?"), agent("i1", 2, "The **needle** is in the second row.")], false));
        shot(&mut ui, &mut app, locale, "3-search-open");

        // The strip over everything.
        app.news(&mut ui, News::Offline("can't connect to webb3.tdf.sh:443: timed out".into()));
        shot(&mut ui, &mut app, locale, "4-strip");
        click(&mut ui, &word(locale, oscar_webb3::m::strip_dismiss()));
        pump(&mut ui, &mut app);

        // An Inbox item and a row's menu, with the commands above the page.
        app.news(&mut ui, lists(vec![], inbox_items(), vec![], vec![]));
        app.open_inbox_item(&mut ui, "m1");
        pump(&mut ui, &mut app);
        press_key(&mut ui, &mut app, Key::Menu, 0);
        shot(&mut ui, &mut app, locale, "5-inbox-menu");
        press_key(&mut ui, &mut app, Key::Escape, 0);

        // Every key there is.
        app.go(&mut ui, Route::Settings(Some("device".into())));
        shot(&mut ui, &mut app, locale, "6-keys");

        // The board.
        app.go(&mut ui, Route::Board(Some("p1".into())));
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::Answer(Answer::Board(posts(vec![post("p1", "Deploy notes", "builds", "First"), post("p3", "Which machine", "you", "x")]))));
        app.news(&mut ui, News::Answer(Answer::BoardThread { id: "p1".into(), posts: posts(vec![post("p1", "Deploy notes", "builds", "It finished at **14:02**."), post("p2", "Deploy notes", "you", "Thanks.")]) }));
        shot(&mut ui, &mut app, locale, "6-board");
        click(&mut ui, &word(locale, oscar_webb3::m::board_new()));
        pump(&mut ui, &mut app);
        ui.dialog_window().unwrap().frame().unwrap();
        write_png(ui.dialog_window().unwrap(), &format!("6-board-new-{locale}"));

        // A narrow window's turn for the page.
        let (mut ui, mut app) = opened_in(locale, 600, 460);
        app.go(&mut ui, Route::Search("needle".into()));
        app.news(&mut ui, found("needle", vec![hit("a", "i1", "Fix the sidebar", "the \u{1}needle\u{2} is in the second row")]));
        shot(&mut ui, &mut app, locale, "7-narrow-found");
        let first = the_list(&mut ui, &app).items[0].name.clone();
        choose(&mut ui, &mut app, &first);
        app.news(&mut ui, page(vec![agent("i1", 2, "The **needle** is in the second row.")], false));
        shot(&mut ui, &mut app, locale, "8-narrow-open");
    }
}
fn word(locale: &str, message: oscar_ui::Msg) -> String {
    Intl::new(&[locale]).format(&message)
}
