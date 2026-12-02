//! Files, downloads and file cards: the section driven through what the window reports, with the server's answers made up,
//! and saving a file through the network thread, against a server and a disk that do as they're told. PARITY.md sections
//! 2.3 and 2.9. One test to a rule.
mod harness;
use harness::*;
use oscar_http::host::HostNetwork;
use oscar_intl::Intl;
use oscar_ui::{Action, Event, FileEntry, Headless, Input, Key, Mods, Role, Scale, Ui, UiOptions};
use oscar_webb3::{
    App, HEIGHT, Net, News, Request, WIDTH, m,
    api::{SharedFile, SharedFileList},
    endpoints::{Answer, Api},
    files::{Download, DiskError, Preview, SaveDisk, SaveFile, SaveProblem, Size, Stamp, merge, preview_of, size_of, suggested_name, temporary_path, type_of},
    http::{Client, Patience},
    net::file_picture_key,
    route::Route,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write as _},
    net::{Shutdown, TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Mutex, atomic::{AtomicI64, Ordering::Relaxed}, mpsc::{Receiver, channel}},
    thread,
    time::{Duration, Instant},
};

fn row(id: &str, name: &str, fields: Value) -> Value {
    let mut file = json!({"id": id, "name": name, "mediaType": "application/octet-stream", "kind": "other", "bytes": 2048, "sha256": "ab",
                          "uploader": "Claude", "createdAt": CLOCK_NOW - 120_000});
    for (key, value) in fields.as_object().unwrap() {
        file[key] = value.clone();
    }
    file
}
fn shared_file(id: &str, name: &str, fields: Value) -> SharedFile {
    SharedFile::parse(&row(id, name, fields)).unwrap()
}
fn listed(files: Vec<Value>, more: bool, first: bool) -> News {
    News::Answer(Answer::Files { list: SharedFileList::parse(&json!({"files": files, "more": more})), first })
}
fn press(ui: &mut Ui<Headless>, key: Key) {
    ui.input(Input::press(key, Mods::default()));
}
fn press_with(ui: &mut Ui<Headless>, key: Key, mods: u8) {
    ui.input(Input::press(key, Mods(mods)));
}
/// The section on show, having asked for its list and been given this.
fn section(files: Vec<Value>, more: bool) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened();
    app.set_clock(clock_now);
    app.go(&mut ui, Route::Files(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, listed(files, more, true));
    pump(&mut ui, &mut app);
    (ui, app)
}
fn rows(ui: &mut Ui<Headless>, app: &App) -> Vec<(String, String, String)> {
    ui.frame().unwrap();
    let list = ui.get(app.list()).unwrap();
    let plain = |text: &str| text.replace(['\u{2068}', '\u{2069}'], "");
    (0..list.len())
        .filter_map(|at| list.row(at))
        .map(|row| (plain(&row.title), row.detail.first().map_or(String::new(), |line| plain(&line.text)), plain(&row.trailing)))
        .collect()
}
fn titles(ui: &mut Ui<Headless>, app: &App) -> Vec<String> {
    rows(ui, app).into_iter().map(|row| row.0).collect()
}
fn row_at(ui: &mut Ui<Headless>, app: &App, title: &str) -> usize {
    titles(ui, app).iter().position(|name| name == title).unwrap_or_else(|| panic!("no {title} in {:?}", titles(ui, app)))
}
/// Uses a row of the list as a click does.
fn choose(ui: &mut Ui<Headless>, app: &mut App, title: &str) -> Vec<Request> {
    let at = row_at(ui, app, title);
    let info = ui.describe().into_iter().find(|info| info.id == app.list()).unwrap();
    ui.invoke(info.id, Action::Choose(at));
    let mut asked = pump(ui, app);
    ui.invoke(info.id, Action::ActivateRow(at));
    asked.extend(pump(ui, app));
    asked
}
fn labeled(ui: &mut Ui<Headless>, name: &str) -> bool {
    ui.frame().unwrap();
    ui.find(Role::Label, name).is_some()
}
fn shown(ui: &mut Ui<Headless>, role: Role, name: &str) -> bool {
    ui.frame().unwrap();
    ui.find(role, name).is_some()
}
/// A file's page, with what can be shown of it asked for and not yet come.
fn page_of(file: Value) -> (Ui<Headless>, App, Vec<Request>) {
    let id = file["id"].as_str().unwrap().to_string();
    let (mut ui, mut app) = section(vec![file], false);
    app.go(&mut ui, Route::Files(Some(id)));
    let asked = pump(&mut ui, &mut app);
    (ui, app, asked)
}
/// The window that chooses where to save, with the top folder listed.
fn saving_window(ui: &mut Ui<Headless>, app: &mut App, entries: Vec<FileEntry>) -> Ui<Headless> {
    assert!(app.file_window_wanted());
    let mut window = app.open_file_window(ui).expect("a window");
    assert_eq!(app.take_requests(), vec![Request::ListFiles(String::new())]);
    app.news(ui, News::FilesListed { folder: String::new(), entries });
    app.sync_file_window(&mut window);
    window.frame().unwrap();
    window
}
/// What happened in that window. Whether it's still open.
fn run_window(ui: &mut Ui<Headless>, app: &mut App, window: &mut Ui<Headless>) -> bool {
    let now = window.backend().clock;
    let mut open = true;
    loop {
        match window.wait(now).unwrap() {
            Event::Timeout => return open,
            event => open = app.file_window_event(ui, window, event),
        }
    }
}
fn click_in(ui: &mut Ui<Headless>, app: &mut App, window: &mut Ui<Headless>, name: &str) -> bool {
    let button = window.find(Role::Button, name).unwrap_or_else(|| panic!("no button {name}: {}", window.summary()));
    window.invoke(button.id, Action::Activate);
    run_window(ui, app, window)
}
fn the_download(requests: &[Request]) -> Download {
    requests.iter().find_map(|request| match request {
        Request::Download(download) => Some((**download).clone()),
        _ => None,
    }).unwrap_or_else(|| panic!("no download in {requests:?}"))
}
/// A file's page with Download pressed and the window that chooses where open.
fn asked_where() -> (Ui<Headless>, App, Ui<Headless>) {
    let (mut ui, mut app, _) = page_of(row("f1", "report.pdf", json!({"bytes": 1000, "sha256": "AB12"})));
    click(&mut ui, "Download");
    pump(&mut ui, &mut app);
    let window = saving_window(&mut ui, &mut app, vec![FileEntry { name: "Papers".into(), is_directory: true }, FileEntry { name: "old.txt".into(), is_directory: false }]);
    (ui, app, window)
}
/// That file on its way to `report.pdf`.
fn downloading() -> (Ui<Headless>, App, u64) {
    let (mut ui, mut app, mut window) = asked_where();
    assert!(!click_in(&mut ui, &mut app, &mut window, "Save"));
    let id = the_download(&app.take_requests()).id;
    pump(&mut ui, &mut app);
    (ui, app, id)
}
fn folder_entry(name: &str) -> FileEntry {
    FileEntry { name: name.into(), is_directory: true }
}

// ---- What the list says ------------------------------------------------------------------------------------------------

#[test]
fn sizes_are_said_as_windows_says_them() {
    assert_eq!(size_of(0), Size::Bytes(0));
    assert_eq!(size_of(1023), Size::Bytes(1023));
    assert_eq!(size_of(1024), Size::Kb(1, Some(0)));
    assert_eq!(size_of(1536), Size::Kb(1, Some(5)));
    assert_eq!(size_of(10 * 1024), Size::Kb(10, None));
    assert_eq!(size_of(1024 * 1024 - 1), Size::Kb(1024, None));
    assert_eq!(size_of(1024 * 1024), Size::Mb(1, Some(0)));
    assert_eq!(size_of(5 << 30), Size::Gb(5, Some(0)));
    assert_eq!(size_of(2048 << 30), Size::Tb(2, Some(0)));
    assert_eq!(size_of(u64::MAX), Size::Tb(16777216, None));
}

#[test]
fn a_files_type_is_its_short_extension() {
    assert_eq!(type_of(&shared_file("a", "a.tar.gz", json!({}))).as_deref(), Some("GZ"));
    assert_eq!(type_of(&shared_file("a", "a.markdown", json!({}))).as_deref(), Some("MARKDOWN"));
    assert_eq!(type_of(&shared_file("a", "a.toolongforone", json!({}))), None);
    assert_eq!(type_of(&shared_file("a", "noextension", json!({}))), None);
    assert_eq!(type_of(&shared_file("a", "ends.", json!({}))), None);
}

#[test]
fn a_saved_name_loses_its_path_and_tricks() {
    assert_eq!(suggested_name("../../etc/passwd"), "passwd");
    assert_eq!(suggested_name("C:\\Users\\me\\a.txt"), "a.txt");
    assert_eq!(suggested_name("photo\u{202e}gpj.exe"), "photogpj.exe");
    assert_eq!(suggested_name("a\u{0}b\nc.txt"), "a_b_c.txt");
    assert_eq!(suggested_name(".hidden"), "hidden");
    assert_eq!(suggested_name("  spaced . "), "spaced");
    assert_eq!(suggested_name("..."), "file");
    assert_eq!(suggested_name(""), "file");
    assert_eq!(suggested_name("a/"), "file");
    let long = format!("{}.tar.gz", "é".repeat(400));
    let cut = suggested_name(&long);
    assert!(cut.len() <= 200 && cut.ends_with(".gz"), "{cut}");
}

#[test]
fn a_temporary_file_is_hidden_beside_its_target() {
    assert_eq!(temporary_path("a.txt"), ".a.txt.partial");
    assert_eq!(temporary_path("b/c/a.txt"), "b/c/.a.txt.partial");
}

fn ids(list: &SharedFileList) -> Vec<&str> {
    list.files.iter().map(|file| file.id.as_str()).collect()
}
fn page_list(names: &[&str], more: bool) -> SharedFileList {
    SharedFileList { files: names.iter().map(|id| shared_file(id, id, json!({}))).collect(), more }
}

#[test]
fn a_refresh_keeps_the_older_pages_under_the_newest() {
    let shown = page_list(&["d", "c", "b", "a"], true);
    let merged = merge(&shown.files, shown.more, page_list(&["e", "d", "c"], true));
    assert_eq!(ids(&merged), ["e", "d", "c", "b", "a"]);
    assert!(merged.more, "there's still more under what was loaded");
}

#[test]
fn a_refresh_that_reaches_the_end_of_what_was_loaded_says_for_itself_if_theres_more() {
    let shown = page_list(&["b", "a"], true);
    let merged = merge(&shown.files, shown.more, page_list(&["c", "b", "a"], false));
    assert_eq!(ids(&merged), ["c", "b", "a"]);
    assert!(!merged.more);
}

#[test]
fn a_refresh_that_doesnt_meet_what_was_loaded_replaces_it() {
    let shown = page_list(&["b", "a"], true);
    let merged = merge(&shown.files, shown.more, page_list(&["d", "c"], false));
    assert_eq!(ids(&merged), ["d", "c"]);
    assert!(!merged.more);
    assert_eq!(ids(&merge(&[], false, page_list(&["a"], true))), ["a"]);
    assert!(merge(&shown.files, true, page_list(&[], false)).files.is_empty());
}

#[test]
fn what_can_be_shown_goes_by_what_a_file_is() {
    let preview = |name: &str, fields: Value| preview_of(&shared_file("a", name, fields));
    assert_eq!(preview("a.txt", json!({"kind": "text", "mediaType": "text/plain"})), Preview::Text);
    assert_eq!(preview("a.json", json!({"kind": "text", "mediaType": "application/json"})), Preview::Text);
    assert_eq!(preview("a.md", json!({"kind": "text", "mediaType": "text/markdown"})), Preview::Markdown);
    assert_eq!(preview("a.png", json!({"kind": "image", "mediaType": "image/png"})), Preview::Picture);
    assert_eq!(preview("a.jpeg", json!({"kind": "image", "mediaType": "image/jpeg"})), Preview::Picture);
    assert_eq!(preview("a.png", json!({"kind": "image", "bytes": 17 << 20, "mediaType": "image/png"})), Preview::None, "too large to read");
    assert_eq!(preview("a.gif", json!({"kind": "image", "mediaType": "image/gif"})), Preview::None);
    assert_eq!(preview("a.pdf", json!({"kind": "document", "mediaType": "application/pdf"})), Preview::None);
    assert_eq!(preview("a.txt", json!({"kind": "text", "bytes": 0})), Preview::None);
}

// ---- The list ----------------------------------------------------------------------------------------------------------

#[test]
fn a_row_says_size_type_and_who_shared_it_and_how_long_ago() {
    let (mut ui, app) = section(vec![row("f1", "report.pdf", json!({"bytes": 1536}))], false);
    assert_eq!(rows(&mut ui, &app), [(String::from("report.pdf"), String::from("1.5 KB · PDF · Claude"), String::from("2m"))]);
}

#[test]
fn a_file_with_no_short_extension_says_what_kind_it_is() {
    let (mut ui, app) = section(vec![row("f1", "notes", json!({"kind": "text"}))], false);
    assert_eq!(rows(&mut ui, &app)[0].1, "2.0 KB · Text · Claude");
}

#[test]
fn opening_the_section_asks_for_the_list_and_says_its_loading() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Files(None));
    let asked = pump(&mut ui, &mut app);
    assert!(asks(&asked, |call| matches!(call, Api::Files { before: None, limit: None, query, kind } if query.is_empty() && kind.is_empty())));
    assert_eq!(titles(&mut ui, &app), ["Loading…"]);
}

#[test]
fn an_empty_list_says_so() {
    let (mut ui, app) = section(vec![], false);
    assert_eq!(titles(&mut ui, &app), ["No files yet."]);
}

#[test]
fn a_list_that_failed_offers_to_try_again() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Files(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::Files { query: String::new(), kind: String::new(), before: None, limit: None }, status: Some(500), why: "it broke".into() });
    assert_eq!(titles(&mut ui, &app), ["Couldn't load files.", "it broke", "Try again"]);
    let asked = choose(&mut ui, &mut app, "Try again");
    assert!(asks(&asked, |call| matches!(call, Api::Files { .. })), "{asked:?}");
}

/// What the listener in front of the server answers for a path it doesn't pass: a status, with no words from the server.
fn list_refused() -> News {
    News::ApiFailed { call: Api::Files { query: String::new(), kind: String::new(), before: None, limit: None }, status: Some(404), why: String::new() }
}

#[test]
fn a_list_refused_says_so_without_blaming_the_network() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Files(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, list_refused());
    assert_eq!(titles(&mut ui, &app), ["Couldn't load files.", "The server doesn't allow this here (404).", "Try again"]);
}

#[test]
fn a_list_that_failed_gives_the_servers_reason_or_the_networks() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Files(None));
    pump(&mut ui, &mut app);
    let failed = |status, why: &str| News::ApiFailed { call: Api::Files { query: String::new(), kind: String::new(), before: None, limit: None }, status, why: why.into() };
    app.news(&mut ui, failed(Some(400), "unknown kind"));
    assert_eq!(titles(&mut ui, &app)[1], "unknown kind");
    click_row(&mut ui, &app, "Try again");
    pump(&mut ui, &mut app);
    app.news(&mut ui, failed(None, "can't connect to webb3: timed out"));
    assert_eq!(titles(&mut ui, &app)[1], "can't connect to webb3: timed out");
    click_row(&mut ui, &app, "Try again");
    pump(&mut ui, &mut app);
    app.news(&mut ui, failed(Some(502), ""));
    assert_eq!(titles(&mut ui, &app)[1], "The server had a problem (502).");
}

#[test]
fn trying_again_shows_loading_until_the_answer() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Files(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, list_refused());
    click_row(&mut ui, &app, "Try again");
    let asked = pump(&mut ui, &mut app);
    assert!(asks(&asked, |call| matches!(call, Api::Files { before: None, .. })), "{asked:?}");
    assert_eq!(titles(&mut ui, &app), ["Loading…"]);
    app.news(&mut ui, list_refused());
    assert_eq!(titles(&mut ui, &app), ["Couldn't load files.", "The server doesn't allow this here (404).", "Try again"], "failing again says so again");
    click_row(&mut ui, &app, "Try again");
    pump(&mut ui, &mut app);
    app.news(&mut ui, listed(vec![row("f1", "one", json!({}))], false, true));
    assert_eq!(titles(&mut ui, &app), ["one"]);
}

/// A press and a release on the row with these words.
fn click_row(ui: &mut Ui<Headless>, app: &App, title: &str) {
    ui.frame().unwrap();
    let list = app.list();
    let row = ui.describe().into_iter().find(|info| info.id == list).unwrap().items.into_iter().find(|item| item.name == title).expect("the row");
    let (x, y) = (row.rect.x + row.rect.w as i32 / 2, row.rect.y + row.rect.h as i32 / 2);
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
}

#[test]
fn trying_again_over_a_list_keeps_it_and_shows_loading() {
    let (mut ui, mut app) = section(vec![row("f1", "one", json!({}))], true);
    app.news(&mut ui, News::File);
    pump(&mut ui, &mut app);
    app.news(&mut ui, list_refused());
    assert_eq!(titles(&mut ui, &app), ["Couldn't load files.", "The server doesn't allow this here (404).", "Try again", "one", "Load more"]);
    click_row(&mut ui, &app, "Try again");
    let asked = pump(&mut ui, &mut app);
    assert!(asks(&asked, |call| matches!(call, Api::Files { before: None, .. })), "{asked:?}");
    assert_eq!(titles(&mut ui, &app), ["Loading…", "one", "Load more"]);
}

#[test]
fn trying_again_answers_a_real_click_on_its_row() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Files(None));
    pump(&mut ui, &mut app);
    app.news(&mut ui, list_refused());
    ui.frame().unwrap();
    click_row(&mut ui, &app, "Try again");
    let asked = pump(&mut ui, &mut app);
    assert!(asks(&asked, |call| matches!(call, Api::Files { before: None, .. })), "{asked:?}");
    assert_eq!(titles(&mut ui, &app), ["Loading…"]);
}

#[test]
fn the_type_narrows_the_list_on_the_server() {
    let (mut ui, mut app) = section(vec![row("f1", "a.png", json!({}))], false);
    let select = ui.find(Role::Select, "File type").expect("the type");
    assert_eq!(select.value, "All types");
    ui.invoke(select.id, Action::Choose(1));
    let asked = pump(&mut ui, &mut app);
    assert!(asks(&asked, |call| matches!(call, Api::Files { kind, .. } if kind == "image")), "{asked:?}");
    app.news(&mut ui, listed(vec![], false, true));
    assert_eq!(titles(&mut ui, &app), ["No matching files."]);
}

#[test]
fn searching_waits_for_a_pause_in_typing() {
    let (mut ui, mut app) = section(vec![], false);
    let field = ui.find(Role::TextField, "Search files").unwrap().id;
    ui.focus(field);
    type_text(&mut ui, "re");
    assert!(!asks(&pump(&mut ui, &mut app), |call| matches!(call, Api::Files { .. })));
    assert!(!asks(&wait(&mut ui, &mut app, 100), |call| matches!(call, Api::Files { .. })));
    type_text(&mut ui, "p");
    pump(&mut ui, &mut app);
    assert!(!asks(&wait(&mut ui, &mut app, 150), |call| matches!(call, Api::Files { .. })));
    let asked = wait(&mut ui, &mut app, 60);
    assert!(asks(&asked, |call| matches!(call, Api::Files { query, .. } if query == "rep")), "{asked:?}");
}

#[test]
fn escape_clears_the_search() {
    let (mut ui, mut app) = section(vec![], false);
    let field = ui.find(Role::TextField, "Search files").unwrap().id;
    ui.focus(field);
    type_text(&mut ui, "rep");
    pump(&mut ui, &mut app);
    press(&mut ui, Key::Escape);
    let asked = pump(&mut ui, &mut app);
    assert!(asks(&asked, |call| matches!(call, Api::Files { query, .. } if query.is_empty())), "{asked:?}");
}

#[test]
fn the_shortcut_finds_in_the_list() {
    let (mut ui, mut app) = section(vec![row("f1", "a.png", json!({}))], false);
    press_with(&mut ui, Key::Character('f'), Mods::CTRL);
    pump(&mut ui, &mut app);
    let field = ui.find(Role::TextField, "Search files").unwrap().id;
    assert!(ui.focus_within(field));
}

#[test]
fn an_answer_for_a_search_since_changed_is_dropped_and_the_new_one_asked() {
    let (mut ui, mut app) = section(vec![row("f1", "old", json!({}))], false);
    let select = ui.find(Role::Select, "File type").unwrap();
    ui.invoke(select.id, Action::Choose(1));
    pump(&mut ui, &mut app);
    ui.invoke(select.id, Action::Choose(2));
    assert!(!asks(&pump(&mut ui, &mut app), |call| matches!(call, Api::Files { .. })), "one at a time");
    app.news(&mut ui, listed(vec![row("f2", "images", json!({}))], false, true));
    let asked = pump(&mut ui, &mut app);
    assert!(asks(&asked, |call| matches!(call, Api::Files { kind, .. } if kind == "video")), "{asked:?}");
    assert_eq!(titles(&mut ui, &app), ["old"]);
    app.news(&mut ui, listed(vec![row("f3", "video", json!({}))], false, true));
    assert_eq!(titles(&mut ui, &app), ["video"]);
}

#[test]
fn more_comes_from_the_last_id_and_goes_under() {
    let (mut ui, mut app) = section(vec![row("f2", "two", json!({})), row("f1", "one", json!({}))], true);
    assert_eq!(titles(&mut ui, &app), ["two", "one", "Load more"]);
    let asked = choose(&mut ui, &mut app, "Load more");
    assert!(asks(&asked, |call| matches!(call, Api::Files { before: Some(id), .. } if id == "f1")), "{asked:?}");
    assert_eq!(titles(&mut ui, &app), ["two", "one", "Loading…"]);
    assert!(!asks(&choose(&mut ui, &mut app, "Loading…"), |call| matches!(call, Api::Files { .. })), "one at a time");
    app.news(&mut ui, listed(vec![row("f0", "zero", json!({}))], false, false));
    assert_eq!(titles(&mut ui, &app), ["two", "one", "zero"]);
}

#[test]
fn a_page_that_failed_keeps_the_list_and_offers_to_try_again() {
    let (mut ui, mut app) = section(vec![row("f1", "one", json!({}))], true);
    choose(&mut ui, &mut app, "Load more");
    app.news(&mut ui, News::ApiFailed { call: Api::Files { query: String::new(), kind: String::new(), before: Some("f1".into()), limit: None }, status: None, why: String::new() });
    assert_eq!(titles(&mut ui, &app), ["Couldn't load files.", "Try again", "one", "Load more"]);
}

#[test]
fn a_file_shared_while_showing_refreshes_and_keeps_whats_loaded() {
    let (mut ui, mut app) = section(vec![row("f2", "two", json!({})), row("f1", "one", json!({}))], false);
    app.news(&mut ui, News::File);
    assert!(asks(&pump(&mut ui, &mut app), |call| matches!(call, Api::Files { before: None, .. })));
    app.news(&mut ui, listed(vec![row("f3", "three", json!({})), row("f2", "two", json!({}))], true, true));
    assert_eq!(titles(&mut ui, &app), ["three", "two", "one"]);
}

#[test]
fn a_file_shared_in_another_section_is_only_looked_for_on_coming_back() {
    let (mut ui, mut app) = section(vec![], false);
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::File);
    assert!(!asks(&pump(&mut ui, &mut app), |call| matches!(call, Api::Files { .. })));
    app.go(&mut ui, Route::Files(None));
    assert!(asks(&pump(&mut ui, &mut app), |call| matches!(call, Api::Files { .. })));
}

#[test]
fn the_search_and_type_stay_for_coming_back() {
    let (mut ui, mut app) = section(vec![], false);
    let select = ui.find(Role::Select, "File type").unwrap();
    ui.invoke(select.id, Action::Choose(1));
    pump(&mut ui, &mut app);
    app.news(&mut ui, listed(vec![], false, true));
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    assert!(!shown(&mut ui, Role::TextField, "Search files"), "its controls go with it");
    app.go(&mut ui, Route::Files(None));
    let asked = pump(&mut ui, &mut app);
    assert!(asks(&asked, |call| matches!(call, Api::Files { kind, .. } if kind == "image")), "{asked:?}");
}

static LATER: AtomicI64 = AtomicI64::new(CLOCK_NOW);
fn clock_later() -> i64 {
    LATER.load(Relaxed)
}

#[test]
fn ages_say_afresh_as_time_passes() {
    let (mut ui, mut app) = section(vec![row("f1", "one", json!({}))], false);
    app.set_clock(clock_later);
    LATER.store(CLOCK_NOW + 60_000, Relaxed);
    let due = app.wake_at();
    assert!(due <= ui.backend().clock + 30_000_000_000, "{due}");
    wait(&mut ui, &mut app, 31_000);
    assert_eq!(rows(&mut ui, &app)[0].2, "3m");
}

// ---- A file's page -----------------------------------------------------------------------------------------------------

#[test]
fn a_links_route_opens_the_section_at_the_file() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::parse("#/files/f1"));
    let asked = pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Files(Some("f1".into())));
    assert!(asks(&asked, |call| *call == Api::File("f1".into())), "{asked:?}");
    assert!(labeled(&mut ui, "Loading…"));
    let selected = ui.get(app.sidebar()).unwrap().selected_key().map(String::from);
    assert_eq!(selected.as_deref(), Some("files"));
}

#[test]
fn a_page_says_all_there_is_to_know_of_a_file() {
    let (mut ui, mut app, _) = page_of(row("f1", "report.pdf", json!({"bytes": 1536, "machine": "trashcan", "sessionId": "s1", "note": "For Tuesday", "createdAt": 1_800_000_000_000i64})));
    app.news(&mut ui, News::Answer(Answer::File(shared_file("f1", "report.pdf", json!({"bytes": 1536, "machine": "trashcan", "sessionId": "s1", "note": "For Tuesday", "createdAt": 1_800_000_000_000i64})))));
    for words in ["report.pdf", "1.5 KB", "PDF", "trashcan", "2027-01-15 08:00 UTC", "For Tuesday", "Download this file to open it."] {
        assert!(labeled(&mut ui, words), "no {words}: {}", ui.summary());
    }
    assert!(shown(&mut ui, Role::Button, "Download"));
    click(&mut ui, "Claude");
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::task("s1"));
}

#[test]
fn a_page_with_no_machine_or_note_doesnt_mention_them() {
    let (mut ui, _app, _) = page_of(row("f1", "report.pdf", json!({})));
    assert!(!labeled(&mut ui, "Machine"));
    assert!(!labeled(&mut ui, "Note"));
    assert!(labeled(&mut ui, "Claude"), "with no task, it's not a link");
}

#[test]
fn a_file_thats_gone_says_so_and_closes() {
    let (mut ui, mut app, _) = page_of(row("f1", "report.pdf", json!({})));
    app.news(&mut ui, News::ApiFailed { call: Api::File("f1".into()), status: Some(404), why: "file not found".into() });
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Files(None));
    assert!(labeled(&mut ui, "This file isn't available."));
}

#[test]
fn a_file_that_cant_be_loaded_says_why_and_offers_to_try_again() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Files(Some("f1".into())));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::File("f1".into()), status: Some(500), why: String::new() });
    assert!(labeled(&mut ui, "Couldn't load this file. The server had a problem (500)."));
    click(&mut ui, "Try again");
    assert!(asks(&pump(&mut ui, &mut app), |call| *call == Api::File("f1".into())));
    assert!(labeled(&mut ui, "Loading…"), "it shows that it's trying");
    assert!(!shown(&mut ui, Role::Button, "Try again"));
}

#[test]
fn a_file_refused_in_front_of_the_server_is_not_said_to_be_gone() {
    let (mut ui, mut app) = opened();
    app.go(&mut ui, Route::Files(Some("f1".into())));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::ApiFailed { call: Api::File("f1".into()), status: Some(404), why: String::new() });
    assert_eq!(app.route(), &Route::Files(Some("f1".into())), "the page stays");
    assert!(labeled(&mut ui, "Couldn't load this file. The server doesn't allow this here (404)."));
    assert!(!labeled(&mut ui, "This file isn't available."));
    assert!(shown(&mut ui, Role::Button, "Try again"));
}

#[test]
fn copy_link_copies_where_the_file_is() {
    let (mut ui, mut app, _) = page_of(row("f 1", "report.pdf", json!({})));
    app.set_origin("https://webb.example".into());
    // What's over any page in a list has it.
    click(&mut ui, "Copy link");
    pump(&mut ui, &mut app);
    assert_eq!(ui.clipboard(), "https://webb.example#/files/f%201");
    assert!(labeled(&mut ui, "Link copied."));
}

/// What the menu on a row says.
fn menu_on(ui: &mut Ui<Headless>, app: &mut App, title: &str) -> Vec<String> {
    let at = row_at(ui, app, title);
    let list = ui.describe().into_iter().find(|info| info.id == app.list()).unwrap();
    ui.invoke(list.id, Action::Choose(at));
    pump(ui, app);
    press(ui, Key::Menu);
    pump(ui, app);
    ui.describe().into_iter().find(|info| info.role == Role::Menu).map_or(Vec::new(), |menu| menu.items.into_iter().map(|item| item.name).collect())
}
fn menu_choose(ui: &mut Ui<Headless>, app: &mut App, line: &str) {
    let menu = ui.describe().into_iter().find(|info| info.role == Role::Menu).expect("a menu");
    let at = menu.items.iter().position(|item| item.name == line).unwrap_or_else(|| panic!("no {line}"));
    ui.invoke(menu.id, Action::Choose(at));
    pump(ui, app);
}

#[test]
fn a_rows_menu_copies_its_link_and_saves_it() {
    let (mut ui, mut app) = section(vec![row("f1", "report.pdf", json!({}))], false);
    app.set_origin("https://webb.example".into());
    assert_eq!(menu_on(&mut ui, &mut app, "report.pdf"), ["Copy link", "Download"]);
    menu_choose(&mut ui, &mut app, "Copy link");
    assert_eq!(ui.clipboard(), "https://webb.example#/files/f1");
    menu_on(&mut ui, &mut app, "report.pdf");
    menu_choose(&mut ui, &mut app, "Download");
    assert!(app.file_window_wanted());
}

#[test]
fn a_text_file_shows_as_lines_of_type() {
    let (mut ui, mut app, asked) = page_of(row("f1", "a.txt", json!({"kind": "text", "mediaType": "text/plain", "bytes": 12})));
    assert!(asked.contains(&Request::FileStart { id: "f1".into(), limit: None }), "{asked:?}");
    assert!(labeled(&mut ui, "Loading preview…"));
    app.news(&mut ui, News::FileStart { id: "f1".into(), bytes: Some(b"one\ntwo\n\tgo\n".to_vec()) });
    let document = ui.describe().into_iter().find(|info| info.role == Role::Document && info.value.contains("one")).expect("the text");
    assert!(document.value.contains("two"));
    assert!(!labeled(&mut ui, "Loading preview…"));
}

#[test]
fn a_long_text_file_shows_its_start_and_says_so() {
    let (mut ui, mut app, asked) = page_of(row("f1", "a.log", json!({"kind": "text", "bytes": 5 << 20})));
    assert!(asked.contains(&Request::FileStart { id: "f1".into(), limit: Some(256 << 10) }), "{asked:?}");
    // Cut in the middle of a character, which is no reason not to show it.
    let mut bytes = b"start\n".to_vec();
    bytes.extend_from_slice(&"é".as_bytes()[..1]);
    app.news(&mut ui, News::FileStart { id: "f1".into(), bytes: Some(bytes) });
    assert!(ui.describe().iter().any(|info| info.role == Role::Document && info.value.contains("start")));
    assert!(labeled(&mut ui, "Showing the first 6 B. Download the file to see the rest."), "{}", ui.summary());
}

#[test]
fn a_file_thats_not_text_after_all_isnt_shown() {
    let (mut ui, mut app, _) = page_of(row("f1", "a.txt", json!({"kind": "text", "bytes": 4})));
    app.news(&mut ui, News::FileStart { id: "f1".into(), bytes: Some(vec![0xff, 0xfe, b'a', b'b']) });
    assert!(labeled(&mut ui, "Can't show this file. Download it to open it."));
    assert!(shown(&mut ui, Role::Button, "Download"));
}

#[test]
fn markdown_shows_as_markdown() {
    let (mut ui, mut app, _) = page_of(row("f1", "a.md", json!({"kind": "text", "mediaType": "text/markdown", "bytes": 12})));
    app.news(&mut ui, News::FileStart { id: "f1".into(), bytes: Some(b"# Title\n\n**bold**".to_vec()) });
    let document = ui.describe().into_iter().find(|info| info.role == Role::Document && info.value.contains("Title")).expect("the text");
    assert!(document.value.contains("bold") && !document.value.contains("**"), "{}", document.value);
}

#[test]
fn a_picture_shows_by_its_own_key() {
    let (mut ui, mut app, asked) = page_of(row("f1", "a.png", json!({"kind": "image", "mediaType": "image/png"})));
    assert!(asked.contains(&Request::FilePicture("f1".into())), "{asked:?}");
    let picture = oscar_ui::widgets::Picture::new(1, 1, vec![0xff00ff]).map(Arc::new);
    app.news(&mut ui, News::Image { blob: file_picture_key("other"), picture: picture.clone() });
    assert!(labeled(&mut ui, "Loading preview…"), "another's picture changes nothing");
    app.news(&mut ui, News::Image { blob: file_picture_key("f1"), picture });
    assert!(!labeled(&mut ui, "Loading preview…"));
    assert!(shown(&mut ui, Role::Image, "Picture"), "{}", ui.summary());
}

#[test]
fn a_picture_that_cant_be_read_says_so() {
    let (mut ui, mut app, _) = page_of(row("f1", "a.png", json!({"kind": "image", "mediaType": "image/png"})));
    app.news(&mut ui, News::Image { blob: file_picture_key("f1"), picture: None });
    assert!(labeled(&mut ui, "Can't show this file. Download it to open it."));
}

#[test]
fn going_to_another_file_shows_only_that_one() {
    let (mut ui, mut app) = section(vec![row("f1", "one.txt", json!({"kind": "text", "bytes": 3})), row("f2", "two.txt", json!({"kind": "text", "bytes": 3}))], false);
    app.go(&mut ui, Route::Files(Some("f1".into())));
    pump(&mut ui, &mut app);
    app.go(&mut ui, Route::Files(Some("f2".into())));
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::FileStart { id: "f1".into(), bytes: Some(b"one".to_vec()) });
    assert!(!ui.describe().iter().any(|info| info.role == Role::Document && info.value.contains("one")));
    app.news(&mut ui, News::FileStart { id: "f2".into(), bytes: Some(b"two".to_vec()) });
    assert!(ui.describe().iter().any(|info| info.role == Role::Document && info.value.contains("two")));
}

// ---- Saving, as the window has it --------------------------------------------------------------------------------------

#[test]
fn download_asks_where_and_saves_what_the_page_shows() {
    let (mut ui, mut app, mut window) = asked_where();
    assert!(window.find(Role::TextField, "File name:").unwrap().value.contains("report.pdf"));
    assert!(!click_in(&mut ui, &mut app, &mut window, "Save"));
    assert_eq!(the_download(&app.take_requests()), Download {
        id: 1,
        source: "/api/files/f1/content".into(),
        target: "report.pdf".into(),
        bytes: Some(1000),
        sha256: Some("AB12".into()),
        replace: false,
    });
}

#[test]
fn saving_in_a_folder_goes_there() {
    let (mut ui, mut app, mut window) = asked_where();
    let list = window.describe().into_iter().find(|info| info.role == Role::List).unwrap();
    window.invoke(list.id, Action::ActivateRow(0));
    assert!(run_window(&mut ui, &mut app, &mut window));
    assert_eq!(app.take_requests(), vec![Request::ListFiles("Papers".into())]);
    app.news(&mut ui, News::FilesListed { folder: "Papers".into(), entries: vec![] });
    app.sync_file_window(&mut window);
    window.frame().unwrap();
    assert!(!click_in(&mut ui, &mut app, &mut window, "Save"));
    assert_eq!(the_download(&app.take_requests()).target, "Papers/report.pdf");
}

#[test]
fn canceling_the_window_saves_nothing() {
    let (mut ui, mut app, mut window) = asked_where();
    assert!(!click_in(&mut ui, &mut app, &mut window, "Cancel"));
    assert!(app.take_requests().is_empty());
    assert!(!shown(&mut ui, Role::ProgressBar, "Saving report.pdf…"));
}

#[test]
fn a_file_of_that_name_is_replaced_only_when_the_user_agrees() {
    let (mut ui, mut app, _) = page_of(row("f1", "old.txt", json!({})));
    click(&mut ui, "Download");
    pump(&mut ui, &mut app);
    let mut window = saving_window(&mut ui, &mut app, vec![FileEntry { name: "old.txt".into(), is_directory: false }]);
    assert!(click_in(&mut ui, &mut app, &mut window, "Save"), "it asks first");
    assert!(app.take_requests().is_empty());
    let alert = window.dialog_window().expect("it asks");
    let keep = alert.find(Role::Button, "Cancel").unwrap();
    alert.invoke(keep.id, Action::Activate);
    assert!(run_window(&mut ui, &mut app, &mut window), "and back to choosing");
    assert!(app.take_requests().is_empty());
    assert!(click_in(&mut ui, &mut app, &mut window, "Save"));
    let alert = window.dialog_window().expect("it asks again");
    let replace = alert.find(Role::Button, "Replace").unwrap();
    alert.invoke(replace.id, Action::Activate);
    assert!(!run_window(&mut ui, &mut app, &mut window));
    let download = the_download(&app.take_requests());
    assert_eq!(download.target, "old.txt");
    assert!(download.replace, "the user agreed");
}

#[test]
fn a_name_the_window_didnt_list_isnt_agreed_to() {
    let (mut ui, mut app, _) = page_of(row("f1", ".hidden", json!({})));
    click(&mut ui, "Download");
    pump(&mut ui, &mut app);
    let mut window = saving_window(&mut ui, &mut app, vec![FileEntry { name: ".webb3".into(), is_directory: true }, FileEntry { name: ".secret".into(), is_directory: false }]);
    let field = window.find(Role::TextField, "File name:").unwrap().id;
    window.invoke(field, Action::SetValue(String::from(".secret")));
    assert!(!click_in(&mut ui, &mut app, &mut window, "Save"));
    assert!(!the_download(&app.take_requests()).replace);
}

#[test]
fn progress_shows_along_the_bottom_and_can_be_canceled() {
    let (mut ui, mut app, id) = downloading();
    assert!(labeled(&mut ui, "Saving report.pdf…"));
    let bar = ui.find(Role::ProgressBar, "Saving report.pdf…").expect("the bar");
    assert_eq!(bar.value, "0/1");
    app.news(&mut ui, News::Downloading { id, done: 400, total: Some(1000) });
    assert!(labeled(&mut ui, "Saving report.pdf… 40%"), "{}", ui.summary());
    assert_eq!(ui.find(Role::ProgressBar, "Saving report.pdf…").unwrap().value, "400/1000");
    click(&mut ui, "Cancel");
    assert_eq!(pump(&mut ui, &mut app), vec![Request::CancelDownload(id)]);
    assert!(!labeled(&mut ui, "Saving report.pdf… 40%"));
    assert!(!shown(&mut ui, Role::ProgressBar, "Saving report.pdf…"));
}

#[test]
fn a_file_being_saved_can_be_canceled_from_any_section() {
    let (mut ui, mut app, id) = downloading();
    app.go(&mut ui, Route::Tasks);
    pump(&mut ui, &mut app);
    app.news(&mut ui, News::Downloading { id, done: 500, total: Some(1000) });
    assert!(labeled(&mut ui, "Saving report.pdf… 50%"), "{}", ui.summary());
    click(&mut ui, "Cancel");
    assert_eq!(pump(&mut ui, &mut app), vec![Request::CancelDownload(id)]);
}

#[test]
fn a_saved_file_says_so_for_a_while() {
    let (mut ui, mut app, id) = downloading();
    app.news(&mut ui, News::Downloaded(id));
    assert!(labeled(&mut ui, "Saved report.pdf"));
    assert!(!shown(&mut ui, Role::ProgressBar, "Saving report.pdf…"));
    wait(&mut ui, &mut app, 5000);
    assert!(labeled(&mut ui, "Saved report.pdf"));
    wait(&mut ui, &mut app, 1500);
    assert!(!labeled(&mut ui, "Saved report.pdf"));
}

#[test]
fn a_saved_files_line_can_be_closed_at_once() {
    let (mut ui, mut app, id) = downloading();
    app.news(&mut ui, News::Downloaded(id));
    click(&mut ui, "Close");
    assert_eq!(pump(&mut ui, &mut app), vec![], "there's nothing to cancel");
    assert!(!labeled(&mut ui, "Saved report.pdf"));
}

#[test]
fn each_failure_is_plain_and_stays_until_its_closed() {
    for (problem, words) in [
        (SaveProblem::NoSpace, "Couldn't save report.pdf: the disk is full."),
        (SaveProblem::Network, "Couldn't save report.pdf: the connection dropped. Try again."),
        (SaveProblem::Refused, "Couldn't save report.pdf: the server refused."),
        (SaveProblem::Gone, "Couldn't save report.pdf: it's no longer available."),
        (SaveProblem::Mismatch, "Couldn't save report.pdf: the download doesn't match this file. Try again."),
        (SaveProblem::Changed, "Couldn't save report.pdf: the file changed. Download it again."),
        (SaveProblem::Exists, "Couldn't save report.pdf: a file has that name. Choose another."),
        (SaveProblem::BadName, "Couldn't save report.pdf: choose another name."),
        (SaveProblem::Disk, "Couldn't save report.pdf: the disk couldn't write it."),
        (SaveProblem::NoFolder, "Couldn't save report.pdf: there's no folder to save in."),
    ] {
        let (mut ui, mut app, id) = downloading();
        app.news(&mut ui, News::DownloadFailed { id, problem });
        assert!(labeled(&mut ui, words), "{problem:?}: {}", ui.summary());
        wait(&mut ui, &mut app, 60_000);
        assert!(labeled(&mut ui, words), "it stays");
        click(&mut ui, "Close");
        assert_eq!(pump(&mut ui, &mut app), vec![]);
        assert!(!labeled(&mut ui, words));
    }
}

#[test]
fn the_same_file_isnt_saved_twice_at_once() {
    let (mut ui, mut app, _) = downloading();
    click(&mut ui, "Download");
    pump(&mut ui, &mut app);
    let mut window = saving_window(&mut ui, &mut app, vec![]);
    assert!(!click_in(&mut ui, &mut app, &mut window, "Save"));
    assert!(app.take_requests().is_empty());
    assert!(labeled(&mut ui, "Already saving report.pdf."), "{}", ui.summary());
}

#[test]
fn two_files_save_side_by_side() {
    let (mut ui, mut app) = section(vec![row("f1", "one.bin", json!({})), row("f2", "two.bin", json!({}))], false);
    let mut started = Vec::new();
    for id in ["f1", "f2"] {
        app.go(&mut ui, Route::Files(Some(id.into())));
        pump(&mut ui, &mut app);
        click(&mut ui, "Download");
        pump(&mut ui, &mut app);
        let mut window = saving_window(&mut ui, &mut app, vec![]);
        click_in(&mut ui, &mut app, &mut window, "Save");
        started.push(the_download(&app.take_requests()).id);
    }
    assert_ne!(started[0], started[1]);
    app.news(&mut ui, News::Downloading { id: started[1], done: 1024, total: Some(2048) });
    assert!(labeled(&mut ui, "Saving one.bin…"));
    assert!(labeled(&mut ui, "Saving two.bin… 50%"));
}

#[test]
fn no_room_for_the_window_says_so() {
    let (mut ui, mut app, _) = page_of(row("f1", "report.pdf", json!({})));
    ui.backend_mut().refuse_windows = true;
    click(&mut ui, "Download");
    pump(&mut ui, &mut app);
    assert!(app.open_file_window(&mut ui).is_none());
    assert!(labeled(&mut ui, "There's no room for another window. Close one and try again."));
    assert!(!app.file_window_wanted());
}

// ---- File cards and attachments in a transcript --------------------------------------------------------------------------

const BLOB: &str = "abababababababababababababababababababababababababababababababab";

#[test]
fn a_link_to_a_file_asks_about_it_once() {
    let (mut ui, mut app) = one_task(session("a", 1, "First", "idle", json!({})));
    app.news(&mut ui, page(vec![agent("i1", 1, "See [report](#/files/f1) and [it again](#/files/f1)."), agent("i2", 2, "Plain #/s/x text")], false));
    let asked = pump(&mut ui, &mut app);
    assert_eq!(asked.iter().filter(|request| **request == Request::Api(Api::File("f1".into()))).count(), 1, "{asked:?}");
}

#[test]
fn a_link_on_its_own_becomes_a_card() {
    let (mut ui, mut app) = idle(vec![agent("i1", 1, "[report](#/files/f1)")]);
    assert!(shows(&mut ui, "report"), "its label, until more is known");
    app.news(&mut ui, News::Answer(Answer::File(shared_file("f1", "report.pdf", json!({"bytes": 2048})))));
    pump(&mut ui, &mut app);
    assert!(shows(&mut ui, "report.pdf"), "{}", transcript_text(&mut ui));
    assert!(shows(&mut ui, "2.0 KB · Claude · Download"), "{}", transcript_text(&mut ui));
    assert!(!says(&mut ui, "#/files"));
}

#[test]
fn a_cards_name_leads_to_the_files_page() {
    let (mut ui, mut app) = idle(vec![agent("i1", 1, "[report](#/files/f1)")]);
    app.news(&mut ui, News::Answer(Answer::File(shared_file("f1", "report.pdf", json!({})))));
    use_control(&mut ui, &mut app, "report.pdf");
    assert_eq!(app.route(), &Route::Files(Some("f1".into())));
}

#[test]
fn a_cards_download_goes_the_same_way_as_a_pages() {
    let (mut ui, mut app) = idle(vec![agent("i1", 1, "[report](#/files/f1)")]);
    app.news(&mut ui, News::Answer(Answer::File(shared_file("f1", "report.pdf", json!({"bytes": 1000, "sha256": "AB"})))));
    use_control(&mut ui, &mut app, "Download");
    let mut window = saving_window(&mut ui, &mut app, vec![]);
    assert!(!click_in(&mut ui, &mut app, &mut window, "Save"));
    assert_eq!(the_download(&app.take_requests()), Download {
        id: 1, source: "/api/files/f1/content".into(), target: "report.pdf".into(), bytes: Some(1000), sha256: Some("AB".into()), replace: false,
    });
    pump(&mut ui, &mut app);
    assert!(labeled(&mut ui, "Saving report.pdf…"));
}

#[test]
fn a_link_within_a_sentence_keeps_it_and_adds_a_card() {
    let (mut ui, mut app) = idle(vec![agent("i1", 1, "See [report](#/files/f1) for more.")]);
    app.news(&mut ui, News::Answer(Answer::File(shared_file("f1", "report.pdf", json!({})))));
    assert!(shows(&mut ui, "See report for more."), "{}", transcript_text(&mut ui));
    assert!(shows(&mut ui, "report.pdf"));
}

#[test]
fn a_card_for_a_file_thats_gone_says_so() {
    let (mut ui, mut app) = idle(vec![agent("i1", 1, "[report](#/files/f1)")]);
    app.news(&mut ui, News::ApiFailed { call: Api::File("f1".into()), status: Some(404), why: "file not found".into() });
    assert!(shows(&mut ui, "This file isn't available."), "{}", transcript_text(&mut ui));
    assert!(!controls(&mut ui, &app).iter().any(|control| control == "Download"));
}

#[test]
fn a_card_that_couldnt_load_says_so() {
    let (mut ui, mut app) = idle(vec![agent("i1", 1, "[report](#/files/f1)")]);
    app.news(&mut ui, News::ApiFailed { call: Api::File("f1".into()), status: Some(500), why: String::new() });
    assert!(shows(&mut ui, "Couldn't load this file."), "{}", transcript_text(&mut ui));
}

#[test]
fn a_message_has_only_so_many_cards() {
    let links: Vec<String> = (0..20).map(|at| format!("[f{at}](#/files/f{at})")).collect();
    let (mut ui, mut app) = one_task(session("a", 1, "First", "idle", json!({})));
    app.news(&mut ui, page(vec![agent("i1", 1, &links.join(" "))], false));
    let asked = pump(&mut ui, &mut app);
    assert_eq!(asked.iter().filter(|request| matches!(request, Request::Api(Api::File(_)))).count(), 8, "{asked:?}");
}

fn attachment_item(media: &str, blob: &str) -> oscar_webb3::api::Item {
    item(json!({"id": "i1", "ord": 1, "seq": 1, "kind": "agentMessage", "status": "completed",
                "content": [{"type": "file", "name": "/tmp/data.csv", "mediaType": media, "blob": blob}]}))
}

#[test]
fn an_attachment_offers_to_save_it() {
    let (mut ui, mut app) = idle(vec![attachment_item("text/csv", BLOB)]);
    assert!(shows(&mut ui, "/tmp/data.csv · Download"), "{}", transcript_text(&mut ui));
    use_control(&mut ui, &mut app, "Download");
    let mut window = saving_window(&mut ui, &mut app, vec![]);
    assert!(window.find(Role::TextField, "File name:").unwrap().value.contains("data.csv"));
    assert!(!click_in(&mut ui, &mut app, &mut window, "Save"));
    assert_eq!(the_download(&app.take_requests()), Download {
        id: 1,
        source: format!("/api/blobs/{BLOB}?name=data.csv"),
        target: "data.csv".into(),
        bytes: None,
        sha256: Some(BLOB.into()),
        replace: false,
    });
}

#[test]
fn a_picture_that_was_attached_as_a_file_shows_and_can_be_saved() {
    let (mut ui, mut app) = one_task(session("a", 1, "First", "idle", json!({})));
    app.news(&mut ui, page(vec![attachment_item("image/png", BLOB)], false));
    let asked = pump(&mut ui, &mut app);
    assert!(asked.contains(&Request::Image(BLOB.into())), "{asked:?}");
    assert!(controls(&mut ui, &app).iter().any(|control| control == "Download"));
}

#[test]
fn an_attachment_without_its_bytes_only_has_its_name() {
    let (mut ui, app) = idle(vec![attachment_item("text/csv", "../bad")]);
    assert!(shows(&mut ui, "/tmp/data.csv"));
    assert!(!controls(&mut ui, &app).iter().any(|control| control == "Download"));
}

#[test]
fn an_action_can_be_told_from_a_link_and_read_back() {
    use oscar_webb3::transcript::Action as Link;
    assert_eq!(Link::parse("action:file:f1"), Some(Link::SaveFile("f1".into())));
    assert_eq!(Link::parse("action:attachment:ab:c:d.txt"), Some(Link::SaveAttachment { blob: "ab".into(), name: "c:d.txt".into() }));
    assert_eq!(Link::parse("#/files/f1"), None);
}

// ---- Saving, through the network thread --------------------------------------------------------------------------------

const LONG: Duration = Duration::from_secs(20);

#[derive(Default)]
struct DiskState {
    files: BTreeMap<String, Vec<u8>>,
    /// Every path that was created, to see a temporary file was there.
    created: Vec<String>,
    /// Refuses to write past this many bytes.
    space: Option<u64>,
    written: u64,
    /// Takes this long for each write.
    slow: Option<Duration>,
    /// Changes the target as the file finishes.
    change_on_sync: Option<String>,
    fail_rename: bool,
    synced: u32,
}

#[derive(Clone, Default)]
struct MemoryDisk(Arc<Mutex<DiskState>>);
struct MemoryFile(Arc<Mutex<DiskState>>, String);

impl SaveDisk for MemoryDisk {
    fn stamp(&mut self, path: &str) -> Result<Option<Stamp>, DiskError> {
        Ok(self.0.lock().unwrap().files.get(path).map(|bytes| Stamp { inode: 1, size: bytes.len() as u64, modified: bytes.first().copied().unwrap_or(0).into() }))
    }
    fn create(&mut self, path: &str) -> Result<Box<dyn SaveFile>, DiskError> {
        let mut state = self.0.lock().unwrap();
        state.files.insert(path.to_string(), Vec::new());
        state.created.push(path.to_string());
        Ok(Box::new(MemoryFile(self.0.clone(), path.to_string())))
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<(), DiskError> {
        let mut state = self.0.lock().unwrap();
        if state.fail_rename {
            return Err(DiskError::Failed);
        }
        let bytes = state.files.remove(from).ok_or(DiskError::Failed)?;
        state.files.insert(to.to_string(), bytes);
        Ok(())
    }
    fn remove(&mut self, path: &str) {
        self.0.lock().unwrap().files.remove(path);
    }
    fn sync(&mut self) -> Result<(), DiskError> {
        self.0.lock().unwrap().synced += 1;
        Ok(())
    }
}
impl SaveFile for MemoryFile {
    fn write(&mut self, at: u64, bytes: &[u8]) -> Result<(), DiskError> {
        let slow = self.0.lock().unwrap().slow;
        if let Some(slow) = slow {
            thread::sleep(slow);
        }
        let mut state = self.0.lock().unwrap();
        state.written += bytes.len() as u64;
        if state.space.is_some_and(|space| state.written > space) {
            return Err(DiskError::NoSpace);
        }
        let file = state.files.get_mut(&self.1).ok_or(DiskError::Failed)?;
        assert_eq!(file.len() as u64, at, "written in order");
        file.extend_from_slice(bytes);
        Ok(())
    }
    fn sync(&mut self) -> Result<(), DiskError> {
        let mut state = self.0.lock().unwrap();
        state.synced += 1;
        if let Some(target) = state.change_on_sync.take() {
            state.files.insert(target, b"someone else's".to_vec());
        }
        Ok(())
    }
}

type Answerer = Arc<dyn Fn(&str, &mut TcpStream) + Send + Sync>;

/// A server that says hello on its event stream, then keeps saying things, and answers the rest as it's told.
struct Server {
    address: String,
    routes: Arc<Mutex<Vec<(String, Answerer)>>>,
    closed: Arc<Mutex<Vec<String>>>,
}
impl Server {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self { address: listener.local_addr().unwrap().to_string(), routes: Default::default(), closed: Default::default() };
        let (routes, closed) = (server.routes.clone(), server.closed.clone());
        thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                let (routes, closed) = (routes.clone(), closed.clone());
                thread::spawn(move || {
                    let mut head = Vec::new();
                    let mut byte = [0];
                    while !head.ends_with(b"\r\n\r\n") {
                        if socket.read(&mut byte).unwrap_or(0) == 0 {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let head = String::from_utf8_lossy(&head).into_owned();
                    let line = head.lines().next().unwrap().to_string();
                    if line.starts_with("GET /api/events") {
                        return ticking(&mut socket);
                    }
                    let route = routes.lock().unwrap().iter().find(|(start, _)| line.starts_with(start.as_str())).map(|(_, answer)| answer.clone());
                    match route {
                        Some(answer) => answer(&head, &mut socket),
                        None => answer_with(&mut socket, 200, b"{}"),
                    }
                    closed.lock().unwrap().push(line);
                });
            }
        });
        server
    }
    fn route(&self, start: &str, answer: impl Fn(&str, &mut TcpStream) + Send + Sync + 'static) {
        self.routes.lock().unwrap().insert(0, (start.to_string(), Arc::new(answer)));
    }
    fn file(&self, id: &str, bytes: Vec<u8>) {
        self.route(&format!("GET /api/files/{id}/content"), move |_, socket| answer_with(socket, 200, &bytes));
    }
    fn start(&self, disk: &MemoryDisk) -> (Net, Receiver<News>) {
        let (tell, news) = channel();
        let client = Client { connector: HostNetwork, address: self.address.clone(), key: "k".into() };
        let patience = Patience { read: Duration::from_millis(500), ..Patience::default() };
        let mut net = Net::start_with(client, patience, move |item| {
            let _ = tell.send(item);
        });
        net.set_save_disk(Box::new(disk.clone()));
        (net, news)
    }
}
fn answer_with(socket: &mut TcpStream, status: u16, body: &[u8]) {
    let head = format!("HTTP/1.1 {status} OK\r\nContent-Length: {}\r\n\r\n", body.len());
    let _ = socket.write_all(head.as_bytes());
    let _ = socket.write_all(body);
}
fn ticking(socket: &mut TcpStream) {
    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: hello\ndata: {}\n\n");
    loop {
        thread::sleep(Duration::from_millis(10));
        if socket.write_all(b"event: post\ndata: {\"id\":\"tick\"}\n\n").is_err() {
            return;
        }
    }
}
fn sha256_of(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}
fn download(id: u64, source: &str, target: &str, bytes: Option<u64>, sha256: Option<String>, replace: bool) -> Request {
    Request::Download(Box::new(Download { id, source: source.into(), target: target.into(), bytes, sha256, replace }))
}
fn body_of(size: usize) -> Vec<u8> {
    (0..size).map(|at| (at % 251) as u8).collect()
}
/// How a download ends, and what came on the way.
fn wait_for_end(news: &Receiver<News>) -> (News, Vec<News>) {
    let started = Instant::now();
    let mut told = Vec::new();
    loop {
        let item = news.recv_timeout(LONG.saturating_sub(started.elapsed())).expect("an end");
        match item {
            News::Downloaded(_) | News::DownloadFailed { .. } => return (item, told),
            News::Downloading { .. } => told.push(item),
            _ => {}
        }
    }
}

#[test]
fn a_file_saved_arrives_whole_under_its_name_with_nothing_left_over() {
    let server = Server::new();
    let body = body_of(3 << 20);
    server.file("f1", body.clone());
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(7, "/api/files/f1/content", "a/b.bin", Some(body.len() as u64), Some(sha256_of(&body)), false));
    let (end, told) = wait_for_end(&news);
    assert_eq!(end, News::Downloaded(7));
    let state = disk.0.lock().unwrap();
    assert_eq!(state.files.get("a/b.bin"), Some(&body));
    assert_eq!(state.created, ["a/.b.bin.partial"]);
    assert_eq!(state.files.len(), 1, "no temporary file left: {:?}", state.files.keys());
    assert_eq!(state.synced, 2, "the file and the directory");
    assert!(!told.is_empty() && told.len() <= 101, "{}", told.len());
    let News::Downloading { total, .. } = told[0] else { panic!() };
    assert_eq!(total, Some(body.len() as u64));
    assert!(told.windows(2).all(|pair| matches!((&pair[0], &pair[1]), (News::Downloading { done: a, .. }, News::Downloading { done: b, .. }) if a < b)));
}

#[test]
fn a_hash_in_capitals_matches() {
    let server = Server::new();
    server.file("f1", b"hello".to_vec());
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(5), Some(sha256_of(b"hello").to_uppercase()), false));
    assert_eq!(wait_for_end(&news).0, News::Downloaded(1));
}

#[test]
fn an_empty_file_saves_as_one() {
    let server = Server::new();
    server.file("f1", Vec::new());
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(0), Some(sha256_of(b"")), false));
    assert_eq!(wait_for_end(&news).0, News::Downloaded(1));
    assert_eq!(disk.0.lock().unwrap().files.get("b.bin"), Some(&Vec::new()));
}

#[test]
fn a_file_of_no_known_size_says_how_long_it_turned_out_to_be() {
    let server = Server::new();
    let body = body_of(1 << 20);
    server.file("f1", body.clone());
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", None, None, false));
    let (end, told) = wait_for_end(&news);
    assert_eq!(end, News::Downloaded(1));
    let News::Downloading { total, .. } = told[0] else { panic!("{told:?}") };
    assert_eq!(total, Some(1 << 20));
}

#[test]
fn a_file_in_chunks_of_no_known_size_saves() {
    let server = Server::new();
    server.route("GET /api/files/f1/content", |_, socket| {
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n");
    });
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", None, None, false));
    assert_eq!(wait_for_end(&news).0, News::Downloaded(1));
    assert_eq!(disk.0.lock().unwrap().files.get("b.bin").map(Vec::as_slice), Some(&b"hello world"[..]));
}

/// What's on the disk after a download that fails, which leaves the target as it was and no temporary file.
fn assert_left_alone(disk: &MemoryDisk, target: &str, before: Option<&[u8]>) {
    let state = disk.0.lock().unwrap();
    assert_eq!(state.files.get(target).map(Vec::as_slice), before);
    assert!(!state.files.contains_key(&temporary_path(target)), "{:?}", state.files.keys());
}

#[test]
fn a_wrong_hash_leaves_nothing() {
    let server = Server::new();
    server.file("f1", b"hello".to_vec());
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(5), Some(sha256_of(b"other")), false));
    assert_eq!(wait_for_end(&news).0, News::DownloadFailed { id: 1, problem: SaveProblem::Mismatch });
    assert_left_alone(&disk, "b.bin", None);
}

#[test]
fn a_file_too_short_leaves_nothing() {
    let server = Server::new();
    server.file("f1", b"hello".to_vec());
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(6), None, false));
    assert_eq!(wait_for_end(&news).0, News::DownloadFailed { id: 1, problem: SaveProblem::Mismatch });
    assert_left_alone(&disk, "b.bin", None);
}

#[test]
fn a_file_too_long_stops_as_soon_as_it_is() {
    let server = Server::new();
    server.file("f1", body_of(2 << 20));
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(100), None, false));
    assert_eq!(wait_for_end(&news).0, News::DownloadFailed { id: 1, problem: SaveProblem::Mismatch });
    assert_left_alone(&disk, "b.bin", None);
}

#[test]
fn a_connection_that_drops_says_so_and_leaves_nothing() {
    let server = Server::new();
    server.route("GET /api/files/f1/content", |_, socket| {
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n");
        let _ = socket.write_all(&[7; 100_000]);
        let _ = socket.shutdown(Shutdown::Both);
    });
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(1_000_000), None, false));
    assert_eq!(wait_for_end(&news).0, News::DownloadFailed { id: 1, problem: SaveProblem::Network });
    assert_left_alone(&disk, "b.bin", None);
}

#[test]
fn a_connection_gone_quiet_says_so_and_leaves_nothing() {
    let server = Server::new();
    server.route("GET /api/files/f1/content", |_, socket| {
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nabc");
        thread::sleep(Duration::from_secs(5));
    });
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(1000), None, false));
    assert_eq!(wait_for_end(&news).0, News::DownloadFailed { id: 1, problem: SaveProblem::Network });
    assert_left_alone(&disk, "b.bin", None);
}

#[test]
fn a_full_disk_says_so_stops_reading_and_leaves_nothing() {
    let server = Server::new();
    server.file("f1", body_of(8 << 20));
    let disk = MemoryDisk::default();
    disk.0.lock().unwrap().space = Some(1 << 20);
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(8 << 20), None, false));
    assert_eq!(wait_for_end(&news).0, News::DownloadFailed { id: 1, problem: SaveProblem::NoSpace });
    assert_left_alone(&disk, "b.bin", None);
    let closed = || server.closed.lock().unwrap().iter().any(|line| line.starts_with("GET /api/files/f1/content"));
    let started = Instant::now();
    while !closed() && started.elapsed() < LONG {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(closed(), "the server's told to stop sending");
}

#[test]
fn what_the_server_refuses_says_so() {
    for (status, problem, signed_out) in [(403, SaveProblem::Refused, false), (401, SaveProblem::Refused, true), (404, SaveProblem::Gone, false), (500, SaveProblem::Network, false)] {
        let server = Server::new();
        server.route("GET /api/files/f1/content", move |_, socket| answer_with(socket, status, b"{}"));
        let disk = MemoryDisk::default();
        let (mut net, news) = server.start(&disk);
        net.request(download(1, "/api/files/f1/content", "b.bin", None, None, false));
        let mut heard = Vec::new();
        loop {
            let item = news.recv_timeout(LONG).expect("an end");
            let ended = matches!(item, News::DownloadFailed { .. });
            heard.push(item);
            if ended {
                break;
            }
        }
        assert!(heard.contains(&News::DownloadFailed { id: 1, problem }), "{status}: {heard:?}");
        assert_eq!(heard.contains(&News::SignedOut), signed_out, "{status}: {heard:?}");
        assert_left_alone(&disk, "b.bin", None);
    }
}

#[test]
fn no_directory_to_save_in_says_so() {
    let server = Server::new();
    let (tell, news) = channel();
    let client = Client { connector: HostNetwork, address: server.address.clone(), key: "k".into() };
    let mut net = Net::start(client, move |item| {
        let _ = tell.send(item);
    });
    net.request(download(1, "/api/files/f1/content", "b.bin", None, None, false));
    assert_eq!(wait_for_end(&news).0, News::DownloadFailed { id: 1, problem: SaveProblem::NoFolder });
}

#[test]
fn a_file_of_that_name_stays_unless_the_user_agreed() {
    let server = Server::new();
    server.file("f1", b"new".to_vec());
    let disk = MemoryDisk::default();
    disk.0.lock().unwrap().files.insert("b.bin".into(), b"old".to_vec());
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(3), None, false));
    assert_eq!(wait_for_end(&news).0, News::DownloadFailed { id: 1, problem: SaveProblem::Exists });
    assert_left_alone(&disk, "b.bin", Some(b"old"));
    net.request(download(2, "/api/files/f1/content", "b.bin", Some(3), None, true));
    assert_eq!(wait_for_end(&news).0, News::Downloaded(2));
    assert_left_alone(&disk, "b.bin", Some(b"new"));
}

#[test]
fn a_file_that_changed_while_saving_isnt_replaced() {
    let server = Server::new();
    server.file("f1", b"new".to_vec());
    let disk = MemoryDisk::default();
    disk.0.lock().unwrap().change_on_sync = Some("b.bin".into());
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(3), None, false));
    assert_eq!(wait_for_end(&news).0, News::DownloadFailed { id: 1, problem: SaveProblem::Changed });
    assert_left_alone(&disk, "b.bin", Some(b"someone else's"));
}

#[test]
fn a_disk_that_wont_rename_leaves_nothing() {
    let server = Server::new();
    server.file("f1", b"new".to_vec());
    let disk = MemoryDisk::default();
    disk.0.lock().unwrap().fail_rename = true;
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(3), None, false));
    assert_eq!(wait_for_end(&news).0, News::DownloadFailed { id: 1, problem: SaveProblem::Disk });
    assert_left_alone(&disk, "b.bin", None);
}

#[test]
fn canceling_stops_the_connection_and_leaves_nothing() {
    let server = Server::new();
    let finish = Arc::new(Mutex::new(false));
    let until = finish.clone();
    server.route("GET /api/files/f1/content", move |_, socket| {
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100000000\r\n\r\n");
        while !*until.lock().unwrap() {
            if socket.write_all(&[9; 60_000]).is_err() {
                return;
            }
        }
    });
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(100_000_000), None, false));
    loop {
        if let News::Downloading { .. } = news.recv_timeout(LONG).unwrap() {
            break;
        }
    }
    net.request(Request::CancelDownload(1));
    let closed = || server.closed.lock().unwrap().iter().any(|line| line.starts_with("GET /api/files/f1/content"));
    let started = Instant::now();
    while (!closed() || disk.0.lock().unwrap().files.contains_key(".b.bin.partial")) && started.elapsed() < LONG {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(closed(), "the connection closes");
    assert_left_alone(&disk, "b.bin", None);
    *finish.lock().unwrap() = true;
    let later = Instant::now();
    while later.elapsed() < Duration::from_millis(200) {
        if let Ok(item) = news.recv_timeout(Duration::from_millis(50)) {
            assert!(!matches!(item, News::Downloaded(_) | News::DownloadFailed { .. }), "there's no more news of it: {item:?}");
        }
    }
}

#[test]
fn a_program_that_ends_leaves_no_temporary_file() {
    let server = Server::new();
    server.route("GET /api/files/f1/content", |_, socket| {
        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100000000\r\n\r\n");
        loop {
            if socket.write_all(&[9; 60_000]).is_err() {
                return;
            }
        }
    });
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(100_000_000), None, false));
    loop {
        if let News::Downloading { .. } = news.recv_timeout(LONG).unwrap() {
            break;
        }
    }
    drop(net);
    assert_left_alone(&disk, "b.bin", None);
}

#[test]
fn only_a_few_save_at_once_and_the_rest_wait_their_turn() {
    let server = Server::new();
    let open = Arc::new(Mutex::new((0usize, 0usize)));
    let counted = open.clone();
    server.route("GET /api/files/", move |_, socket| {
        {
            let mut open = counted.lock().unwrap();
            open.0 += 1;
            open.1 = open.1.max(open.0);
        }
        thread::sleep(Duration::from_millis(100));
        answer_with(socket, 200, b"data");
        counted.lock().unwrap().0 -= 1;
    });
    let disk = MemoryDisk::default();
    let (mut net, news) = server.start(&disk);
    for id in 0..6 {
        net.request(download(id, &format!("/api/files/f{id}/content"), &format!("{id}.bin"), Some(4), None, false));
    }
    for _ in 0..6 {
        assert!(matches!(wait_for_end(&news).0, News::Downloaded(_)));
    }
    assert_eq!(open.lock().unwrap().1, 3);
}

/// What the rest of the client hears while a file is being saved: how long between its stream's events, and how long a request
/// takes to be answered.
fn busy_while_saving(disk: &MemoryDisk, server: &Server) -> (Duration, Duration, u64) {
    let (mut net, news) = server.start(disk);
    let size = 64u64 << 20;
    server.route("GET /api/files/f1/content", move |_, socket| {
        let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {size}\r\n\r\n").as_bytes());
        let piece = vec![5u8; 64 << 10];
        for _ in 0..size / piece.len() as u64 {
            if socket.write_all(&piece).is_err() {
                return;
            }
        }
    });
    server.route("GET /api/notes", |_, socket| answer_with(socket, 200, br#"{"notes":[]}"#));
    net.request(download(1, "/api/files/f1/content", "b.bin", Some(size), None, false));
    let (mut last, mut gap, mut answer) = (None::<Instant>, Duration::ZERO, Duration::ZERO);
    let mut asked = None;
    let mut pieces = 0;
    loop {
        match news.recv_timeout(LONG).expect("news") {
            // From the first event on: how long the stream takes to start isn't what's being asked.
            News::Post(_) => {
                if let Some(last) = last {
                    gap = gap.max(last.elapsed());
                }
                last = Some(Instant::now());
            }
            News::Downloading { done, .. } => {
                pieces = done;
                if asked.is_none() && done >= 1 << 20 {
                    asked = Some(Instant::now());
                    net.request(Request::Api(Api::Notes));
                }
            }
            News::Answer(Answer::Notes(_)) => answer = asked.expect("asked").elapsed(),
            News::Downloaded(_) => return (gap, answer, pieces),
            News::DownloadFailed { problem, .. } => panic!("{problem:?}"),
            _ => {}
        }
    }
}

#[test]
fn the_rest_of_the_client_goes_on_during_a_download() {
    let server = Server::new();
    let disk = MemoryDisk::default();
    let (gap, answer, done) = busy_while_saving(&disk, &server);
    eprintln!("a free disk: the longest gap in events {gap:?}, a request answered in {answer:?}");
    assert!(done >= 32 << 20);
    assert!(gap < Duration::from_millis(500), "{gap:?}");
    assert!(answer < Duration::from_millis(500), "{answer:?}");
}

#[test]
fn the_rest_of_the_client_goes_on_while_a_slow_disk_holds_up_a_download() {
    let server = Server::new();
    let disk = MemoryDisk::default();
    disk.0.lock().unwrap().slow = Some(Duration::from_millis(2));
    let (gap, answer, _) = busy_while_saving(&disk, &server);
    eprintln!("a slow disk: the longest gap in events {gap:?}, a request answered in {answer:?}");
    assert!(gap < Duration::from_millis(500), "{gap:?}");
    assert!(answer < Duration::from_millis(500), "{answer:?}");
}

// ---- The pictures ------------------------------------------------------------------------------------------------------

fn fonts() -> oscar_text::TextSystem {
    let mut system = harness::text();
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let bytes = fs::read(desktop.join("fonts/NotoSansArabic-Regular.ttf")).unwrap();
    system.register(Box::leak(bytes.into_boxed_slice()));
    system
}
fn opened_in(locale: &str, width: u32, height: u32) -> (Ui<Headless>, App) {
    let options = UiOptions { width, height, scale: Scale::ONE, text: fonts(), intl: Intl::new(&[locale]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let mut app = App::build(&mut ui, random);
    app.set_clock(clock_now);
    ui.frame().unwrap();
    (ui, app)
}
fn write_png(ui: &Ui<Headless>, name: &str) {
    let canvas = ui.canvas();
    let (width, height) = (canvas.width(), canvas.height());
    let bytes: Vec<u8> = canvas.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("target/webb3-files-shots");
    fs::create_dir_all(&directory).unwrap();
    let file = fs::File::create(directory.join(format!("{name}.png"))).unwrap();
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
}

/// Every state worth looking at, in each language. See the pictures in `target/webb3-files-shots`.
#[test]
fn the_section_in_three_languages() {
    let files = || {
        vec![
            row("f5", "fuse-readings.md", json!({"kind": "text", "mediaType": "text/markdown", "bytes": 44, "machine": "trashcan", "sessionId": "s1", "note": "The readings from Tuesday.", "createdAt": CLOCK_NOW - 180_000})),
            row("f4", "boot.log", json!({"kind": "text", "mediaType": "text/plain", "bytes": 5 << 20, "uploader": "Codex", "createdAt": CLOCK_NOW - 7_200_000})),
            row("f3", "panel.png", json!({"kind": "image", "mediaType": "image/png", "bytes": 91_000, "uploader": "Webb", "createdAt": CLOCK_NOW - 90_000_000})),
            row("f2", "a report with a rather long name that won't fit on the row of a list at all.pdf", json!({"kind": "document", "mediaType": "application/pdf", "bytes": 12 << 20, "createdAt": CLOCK_NOW - 400_000_000})),
            row("f1", "dump", json!({"bytes": 2i64 << 30, "createdAt": CLOCK_NOW - 900_000_000})),
        ]
    };
    for locale in ["en", "en-XA", "ar-XB"] {
        let (mut ui, mut app) = opened_in(locale, WIDTH, HEIGHT);
        app.go(&mut ui, Route::Files(None));
        pump(&mut ui, &mut app);
        app.news(&mut ui, list_refused());
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-refused"));
        app.news(&mut ui, News::ApiFailed { call: Api::Files { query: String::new(), kind: String::new(), before: None, limit: None }, status: None, why: "can't connect to webb3.tdf.sh:8789: timed out".into() });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-offline"));
        app.go(&mut ui, Route::Files(Some("f9".into())));
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::ApiFailed { call: Api::File("f9".into()), status: Some(404), why: String::new() });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-file-refused"));
        app.go(&mut ui, Route::Files(None));
        pump(&mut ui, &mut app);
        app.news(&mut ui, listed(vec![], false, true));
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-empty"));
        app.news(&mut ui, News::File);
        pump(&mut ui, &mut app);
        app.news(&mut ui, listed(files(), true, true));
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-list"));

        app.go(&mut ui, Route::Files(Some("f5".into())));
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::FileStart { id: "f5".into(), bytes: Some(b"# Fuse readings\n\nAll **fine**.\n\n- One\n- Two\n".to_vec()) });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-markdown"));

        app.go(&mut ui, Route::Files(Some("f4".into())));
        pump(&mut ui, &mut app);
        let log: String = (0..400).map(|at| format!("[{at:>4}] the fuse at position {at} reads fine\n")).collect();
        app.news(&mut ui, News::FileStart { id: "f4".into(), bytes: Some(log.into_bytes()) });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-text"));

        app.go(&mut ui, Route::Files(Some("f3".into())));
        pump(&mut ui, &mut app);
        let pixels = (0..480 * 320).map(|at: u32| 0x2060a0 + (at % 480) * 256 / 480 * 0x10000 + (at / 480) / 2).collect();
        let picture = oscar_ui::widgets::Picture::new(480, 320, pixels).map(Arc::new);
        app.news(&mut ui, News::Image { blob: file_picture_key("f3"), picture });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-picture"));

        app.go(&mut ui, Route::Files(Some("f2".into())));
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-no-preview"));

        let download = ui.intl().format(&m::files_download());
        ui.frame().unwrap();
        click(&mut ui, &download);
        pump(&mut ui, &mut app);
        let mut window = saving_window(&mut ui, &mut app, vec![folder_entry("Papers"), FileEntry { name: "old.txt".into(), is_directory: false }]);
        window.frame().unwrap();
        write_png(&window, &format!("{locale}-choosing"));
        // The first button is the one that goes ahead, whatever it's called here.
        let save = window.describe().into_iter().find(|info| info.role == Role::Button).unwrap();
        window.invoke(save.id, Action::Activate);
        assert!(!run_window(&mut ui, &mut app, &mut window));
        let id = the_download(&app.take_requests()).id;
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::Downloading { id, done: 3 << 20, total: Some(12 << 20) });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-saving"));
        app.news(&mut ui, News::DownloadFailed { id, problem: SaveProblem::NoSpace });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-failed"));

        // In a transcript.
        app.news(&mut ui, lists(vec![session("a", 1, "First", "idle", json!({}))], vec![], vec![], vec![]));
        app.open_task(&mut ui, "a");
        pump(&mut ui, &mut app);
        let card = item(json!({"id": "i1", "ord": 1, "seq": 1, "kind": "agentMessage", "status": "completed", "content": [
            {"type": "text", "text": "Here they are:\n\n[readings](#/files/f5)"},
            {"type": "file", "name": "data.csv", "mediaType": "text/csv", "blob": BLOB}]}));
        app.news(&mut ui, page(vec![card], false));
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::Answer(Answer::File(shared_file("f5", "fuse-readings.md", json!({"bytes": 44})))));
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-card"));

        // In the smallest window there is, the list and what's open in it take turns.
        let (mut ui, mut app) = opened_in(locale, oscar_webb3::MIN_WIDTH, oscar_webb3::MIN_HEIGHT);
        app.go(&mut ui, Route::Files(None));
        pump(&mut ui, &mut app);
        app.news(&mut ui, listed(files(), true, true));
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-small-list"));
        app.go(&mut ui, Route::Files(Some("f5".into())));
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::FileStart { id: "f5".into(), bytes: Some(b"# Fuse readings\n\nAll **fine**.\n\n- One\n- Two\n".to_vec()) });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-small-page"));
        let download = ui.intl().format(&m::files_download());
        click(&mut ui, &download);
        pump(&mut ui, &mut app);
        let mut window = saving_window(&mut ui, &mut app, vec![]);
        let save = window.describe().into_iter().find(|info| info.role == Role::Button).unwrap();
        window.invoke(save.id, Action::Activate);
        assert!(!run_window(&mut ui, &mut app, &mut window));
        let id = the_download(&app.take_requests()).id;
        pump(&mut ui, &mut app);
        app.news(&mut ui, News::Downloading { id, done: 3 << 20, total: Some(12 << 20) });
        pump(&mut ui, &mut app);
        write_png(&ui, &format!("{locale}-small-saving"));
    }
}

#[test]
fn a_file_gone_from_the_list_stays_open() {
    let (mut ui, mut app, _) = page_of(row("f1", "report.pdf", json!({})));
    app.news(&mut ui, News::File);
    pump(&mut ui, &mut app);
    app.news(&mut ui, listed(vec![], false, true));
    pump(&mut ui, &mut app);
    assert_eq!(app.route(), &Route::Files(Some("f1".into())));
    assert!(labeled(&mut ui, "report.pdf"));
}

#[test]
fn trying_again_answers_the_keyboard() {
    let (mut ui, mut app) = opened();
    press_with(&mut ui, Key::Character('4'), Mods::CTRL);
    pump(&mut ui, &mut app);
    app.news(&mut ui, list_refused());
    pump(&mut ui, &mut app);
    ui.focus(app.list());
    press(&mut ui, Key::Down);
    press(&mut ui, Key::Enter);
    let asked = pump(&mut ui, &mut app);
    assert!(asks(&asked, |call| matches!(call, Api::Files { before: None, .. })), "{asked:?}");
    assert_eq!(titles(&mut ui, &app), ["Loading…"]);
}
