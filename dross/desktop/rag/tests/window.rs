//! The window, read the way a person can: what the groups pane lists, what opening a
//! group does, what the keys that only move about ask for (nothing), and what is said
//! when something fails. Nothing here is about pixels — every check is of what the
//! window says it contains.

use oscar_intl::Intl;
use oscar_rag::{
    App, HEIGHT, WIDTH,
    api::{self, ApiError, Code},
    net::interpret,
    request::CommentSort,
    request::Vote,
    request::{Answer, Failure, Reply, Request},
    window,
    window::keys::Command,
    window::menus,
};
use oscar_rag::{
    model::View,
    request::{SearchSort, Sort, Top, UserSort},
    store::Settings,
};
use oscar_text::TextSystem;
use oscar_ui::{
    Action, AnyId, BackendEvent, Event, Headless, Id, Info, Input, Item, Key, KeyState, Mods, Role,
    Ui, UiOptions, widgets::TextArea,
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

fn desktop() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn text() -> TextSystem {
    let mut system = TextSystem::new(1 << 20);
    for font in [
        "fonts/NotoSans-Regular.ttf",
        "fonts/NotoSans-Bold.ttf",
        "fonts/NotoSans-Italic.ttf",
        "fonts/NotoSans-BoldItalic.ttf",
        "fonts/NotoSansArabic-Regular.ttf",
    ] {
        let file = desktop().join(font);
        let bytes = fs::read(&file)
            .unwrap_or_else(|_| panic!("{} missing; run fonts/fetch.sh", file.display()));
        system.register(Box::leak(bytes.into_boxed_slice()));
    }
    system
}

/// A window with nothing in it yet, as it opens.
fn opened() -> (Ui<Headless>, App) {
    opened_at(WIDTH, HEIGHT)
}

/// The same at a given height. The list and the reading pane divide what's left, so a
/// short window is how a test gets a reading pane it has to scroll (1.3).
fn opened_at(width: u32, height: u32) -> (Ui<Headless>, App) {
    opened_in(width, height, "en")
}

/// The same in another language, which is how a test finds out whether what the window
/// says still fits where it's said (1.13).
fn opened_in(width: u32, height: u32, language: &str) -> (Ui<Headless>, App) {
    let mut ui = Ui::open(
        Headless::default(),
        UiOptions {
            width,
            height,
            scale: 1,
            text: text(),
            intl: Intl::new(&[language]),
        },
    )
    .unwrap();
    let app = App::build(&mut ui, width, height);
    ui.frame().unwrap();
    (ui, app)
}

/// The window's own loop, until nothing is left waiting.
fn settle(ui: &mut Ui<Headless>, app: &mut App) {
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return,
            Event::CloseRequested => app.closed = true,
            event => app.handle(ui, event),
        }
    }
}

/// Asks for what the window has decided, gives each one the answer the fake server has
/// for it, and says what those were. The interpretation is the program's own, so a wrong
/// shape is a wrong answer here too.
fn server(ui: &mut Ui<Headless>, app: &mut App) -> Vec<Request> {
    let jobs = app.take_jobs();
    let asked: Vec<Request> = jobs.iter().map(|job| job.request.clone()).collect();
    for (job, request) in jobs.iter().zip(&asked) {
        let (status, body) = said(request);
        app.news(
            ui,
            Reply {
                id: job.id,
                generation: job.generation,
                answer: interpret(request, status, &body),
            },
        );
    }
    settle(ui, app);
    asked
}

/// What the window has asked for and hasn't been told about, without answering it.
fn pending(app: &mut App) -> Vec<Request> {
    app.take_jobs().into_iter().map(|job| job.request).collect()
}

/// Opens the window, asks what it asks at start, and answers it. The account is `dross`,
/// and reads three groups.
fn signed_in() -> (Ui<Headless>, App) {
    signed_in_at(WIDTH, HEIGHT)
}

fn signed_in_at(width: u32, height: u32) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened_at(width, height);
    app.start();
    settle(&mut ui, &mut app);
    server(&mut ui, &mut app);
    (ui, app)
}

/// The same, with the front page's first page read.
fn with_posts() -> (Ui<Headless>, App) {
    posts_at(WIDTH, HEIGHT)
}

fn posts_at(width: u32, height: u32) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = signed_in_at(width, height);
    // The front page is what a window with an account opens on (1.4).
    let asked = server(&mut ui, &mut app);
    assert!(matches!(asked.as_slice(), [Request::Listing { group, .. }] if group == "front"));
    (ui, app)
}

fn fixture(name: &str) -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
    let body = fs::read(format!("{path}{name}")).expect("the fixture is there");
    serde_json::from_slice(&body).expect("the fixture is JSON")
}

/// The next page of the same group: other posts, and nothing after them.
fn later() -> Value {
    let mut page = fixture("listing.json");
    let ids = ["t3_z4", "t3_z5", "t3_z6"];
    let posts = page["posts"].as_array_mut().unwrap();
    assert_eq!(posts.len(), ids.len());
    for (at, (post, id)) in posts.iter_mut().zip(ids).enumerate() {
        post["id"] = json!(id);
        post["link_id"] = json!(id.trim_start_matches("t3_"));
        post["title"] = json!(format!("Second page {}", at + 1));
    }
    page["after"] = json!(null);
    page
}

/// What the fake qoi answers each request with. Only the fixtures; nothing here goes
/// near Reddit, or near the real server (2.7).
fn said(request: &Request) -> (u16, Vec<u8>) {
    let body = |name: &str| fixture(name).to_string().into_bytes();
    let json = |value: &Value| value.to_string().into_bytes();
    match request {
        Request::Me => (200, body("me.json")),
        Request::Subs => (200, body("subs.json")),
        // The second page of whatever was asked for, by cursor.
        Request::Listing { after: Some(_), .. } => (200, json(&later())),
        Request::Listing { .. } => (200, body("listing.json")),
        // A search is answered the same way a listing is (1.10).
        Request::Search { .. } => (200, body("listing.json")),
        Request::Health => (200, body("health.json")),
        Request::Accounts => (200, body("accounts.json")),
        // Choosing which account to be is answered with the list again, and with which
        // one is in use now: the one that was just chosen (1.11).
        Request::SelectAccount { name } => (
            200,
            json(&json!({ "accounts": ["dross", "alt"], "current": name })),
        ),
        // The thread of whatever was asked for, said to be that post (1.6).
        Request::Comments { group, link, .. } => (200, json(&thread_for(group, link))),
        Request::More { .. } if MORE_FAILS.with(|f| f.get()) => (500, Vec::new()),
        // A branch under a comment is answered whole (2.2); a top-level row by its ids.
        Request::More {
            parent: Some(_), ..
        } => (200, json(&branch())),
        Request::More { .. } => (200, body("more.json")),
        // A picture is its bytes, and this one has three: a picture, something that isn't,
        // and whatever else is asked for (1.7).
        Request::Picture { url } => (200, picture(url)),
        // A reply is answered with the comment it made, or refused (1.8).
        Request::Comment { .. } if REFUSED.with(|r| r.get()) => (200, body("write-refused.json")),
        Request::Comment { .. } => (200, body("comment.json")),
        // A new post, the same way (1.8).
        Request::Submit { .. } if REFUSED.with(|r| r.get()) => (200, body("write-refused.json")),
        Request::Submit { .. } => (200, body("submit.json")),
        _ => (204, Vec::new()),
    }
}

/// The bytes of a fixture picture, by the address it's asked for.
fn picture(url: &str) -> Vec<u8> {
    let name = if url.ends_with("not-a-picture.jpg") {
        "picture-bad.bin"
    } else {
        "picture.png"
    };
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
    fs::read(format!("{path}{name}")).expect("the fixture picture is there")
}

// What the fake server answers a `more` request with, when it isn't answering (1.6), and
// whether a write is refused rather than done (1.8).
thread_local! {
    static MORE_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static REFUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The next write is refused, or isn't (1.8).
fn refused(no: bool) {
    REFUSED.with(|r| r.set(no));
}

/// The posts of both pages the fake server has, which is where a thread's title comes
/// from: the same post, said the same way.
fn listing_posts() -> Vec<Value> {
    let mut out = fixture("listing.json")["posts"].as_array().unwrap().clone();
    out.extend(later()["posts"].as_array().unwrap().clone());
    out
}

/// What the fake server answers a branch under a comment with: that whole branch, the
/// reply that was already there, the one that comes now, and what is still held back.
fn branch() -> Value {
    let mut answer = fixture("more.json");
    let things = answer["things"].as_array_mut().unwrap();
    things.retain(|thing| {
        thing["parent_id"] == json!("t1_c1") || thing["more"]["parent_id"] == json!("t1_c1")
    });
    let reply = fixture("thread.json")["comments"][0]["children"][0].clone();
    things.insert(0, reply);
    answer
}

// What the fake server answers the next thread with, in place of what the listing says
// the post carries. For the tests that read a post with a picture, a marked one, or a
// gallery — which is none of the posts the list has (1.7).
thread_local! {
    static MEDIA: std::cell::RefCell<Option<Value>> = const { std::cell::RefCell::new(None) };
}

/// The next thread answered has this `media`, is `marked` over 18, and is of that kind.
fn carrying(media: Value, marked: bool) {
    MEDIA.with(|held| *held.borrow_mut() = Some(json!({"media": media, "marked": marked})));
}

/// One of the fixture's pictures, at the size qoi would offer it.
fn preview(at: &str, width: u32, height: u32) -> Value {
    json!({
        "kind": "image", "src": "https://i.redd.it/wherever.jpg",
        "preview": {"src": at, "width": width, "height": height},
    })
}

/// The fixture thread, as the answer for the post that was asked for. The words are the
/// fixture's; which post it belongs to, and what it carries, are the request's.
fn thread_for(group: &str, link: &str) -> Value {
    let mut thread = fixture("thread.json");
    let id = format!("t3_{link}");
    let asked = listing_posts()
        .into_iter()
        .find(|post| post["id"] == json!(id));
    let post = &mut thread["post"];
    post["id"] = json!(id);
    post["link_id"] = json!(link);
    post["sub"] = json!(group);
    // The same post, said the same way: its title, where it leads, and what it carries.
    if let Some(found) = asked {
        for field in ["title", "media", "hint", "domain", "url", "over18"] {
            if found[field] != Value::Null {
                post[field] = found[field].clone();
            }
        }
    }
    if let Some(said) = MEDIA.with(|held| held.borrow().clone()) {
        post["media"] = said["media"].clone();
        post["hint"] = said["media"]["kind"].clone();
        post["over18"] = json!(said["marked"].as_bool().unwrap_or(false));
        MEDIA.with(|held| *held.borrow_mut() = None);
    }
    thread
}

// --- reading the window ---

fn pane(ui: &mut Ui<Headless>, name: &str) -> Info {
    ui.describe()
        .into_iter()
        .find(|info| info.role == Role::List && info.name == name && info.shown)
        .unwrap_or_else(|| panic!("there's a {name} pane"))
}

fn rows(ui: &mut Ui<Headless>, name: &str) -> Vec<String> {
    pane(ui, name)
        .items
        .into_iter()
        .map(|item| plain(&item.name))
        .collect()
}

/// What a row says, without the marks around the parts that could run the other way.
fn plain(text: &str) -> String {
    text.replace(['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'], "")
}

fn item(ui: &mut Ui<Headless>, name: &str, text: &str) -> Option<Item> {
    pane(ui, name)
        .items
        .into_iter()
        .find(|item| plain(&item.name) == text)
}

fn shown(ui: &mut Ui<Headless>, name: &str, text: &str) -> bool {
    item(ui, name, text).is_some()
}

fn pane_id(ui: &mut Ui<Headless>, name: &str) -> AnyId {
    pane(ui, name).id
}

/// The status line: the one line of text the window says things with. The marks it is
/// wrapped in for direction are not part of what it says.
/// What the window says in its status line (1.3). The line is found by its id, which
/// the window hands out: the words in it change with what the window is doing, and the
/// window has other labels in it by then (the sort row names its own choice).
fn status(ui: &mut Ui<Headless>, app: &App) -> String {
    let line = app.status_line_id();
    ui.describe()
        .into_iter()
        .find(|info| info.id == line)
        .map(|info| plain(&info.name))
        .unwrap_or_default()
}

fn choose(ui: &mut Ui<Headless>, app: &mut App, name: &str, text: &str) {
    let row = row_number(ui, name, text);
    let id = pane_id(ui, name);
    ui.invoke(id, Action::Choose(row));
    settle(ui, app);
}

fn use_row(ui: &mut Ui<Headless>, app: &mut App, name: &str, text: &str) {
    let row = row_number(ui, name, text);
    let id = pane_id(ui, name);
    ui.invoke(id, Action::ActivateRow(row));
    settle(ui, app);
}

fn row_number(ui: &mut Ui<Headless>, name: &str, text: &str) -> usize {
    rows(ui, name)
        .iter()
        .position(|row| row == text)
        .unwrap_or_else(|| panic!("{} is in the {name} pane", rows(ui, name).join(", ")))
}

// --- the groups pane (1.4) ---

#[test]
fn the_groups_are_what_the_account_reads() {
    let (mut ui, _) = signed_in();
    // Front page is there because there is an account, and the groups are the ones it
    // is subscribed to, under what they're called.
    // The groups are said in the order a reader would look for them: the ones they
    // follow, in order, under what they are.
    assert_eq!(
        rows(&mut ui, "Groups"),
        [
            "Front page",
            "All",
            "Subscribed",
            "programming",
            "rust",
            "unix",
        ]
    );
    // The front page is what opened, and its posts are what's listed.
    assert!(item(&mut ui, "Groups", "Front page").is_some_and(|row| row.state.selected));
}

#[test]
fn nobody_signed_in_reads_all_and_sees_no_front_page() {
    let (mut ui, mut app) = opened();
    app.start();
    settle(&mut ui, &mut app);
    // The same window, with no account: what `/api/me` says is anonymous.
    let jobs = app.take_jobs();
    for job in jobs {
        let json = |value: Value| value.to_string().into_bytes();
        let (status, body) = match &job.request {
            Request::Me => (200, fixture("me-anon.json").to_string().into_bytes()),
            // No account means no accounts to choose between (1.11).
            Request::Accounts => (200, json(json!({ "accounts": [] }))),
            _ => (200, fixture("subs.json").to_string().into_bytes()),
        };
        let answer = interpret(&job.request, status, &body);
        app.news(
            &mut ui,
            Reply {
                id: job.id,
                generation: job.generation,
                answer,
            },
        );
    }
    settle(&mut ui, &mut app);
    assert_eq!(rows(&mut ui, "Groups"), ["All"]);
    // and it is `r/all` that was asked for, not a front page.
    assert!(matches!(
        server(&mut ui, &mut app).as_slice(),
        [Request::Listing { group, .. }] if group == "all"
    ));
}

#[test]
fn opening_a_group_lists_its_posts() {
    let (mut ui, mut app) = with_posts();
    assert!(shown(&mut ui, "Posts", "How to borrow without copying"));
    choose(&mut ui, &mut app, "Groups", "rust");
    // The ask is for that group, and its own start.
    assert!(matches!(
        server(&mut ui, &mut app).as_slice(),
        [Request::Listing { group, after: None, .. }] if group == "rust"
    ));
    server(&mut ui, &mut app);
    assert!(shown(&mut ui, "Posts", "How to borrow without copying"));
    assert!(shown(&mut ui, "Groups", "rust"));
    assert!(item(&mut ui, "Groups", "rust").is_some_and(|row| row.state.selected));
}

#[test]
fn the_keys_that_move_about_ask_for_nothing() {
    let (mut ui, mut app) = with_posts();
    // The groups pane has the keyboard. Down and Up walk it; nothing is loaded for a
    // group just because the line reached it (1.4).
    for _ in 0..3 {
        ui.input(Input::press(Key::Down, Mods::default()));
        settle(&mut ui, &mut app);
        assert!(pending(&mut app).is_empty(), "an arrow loads nothing");
    }
    for _ in 0..3 {
        ui.input(Input::press(Key::Up, Mods::default()));
        settle(&mut ui, &mut app);
        assert!(pending(&mut app).is_empty(), "an arrow loads nothing");
    }
    // The same in the post list (1.5).
    let posts = pane_id(&mut ui, "Posts");
    ui.focus(posts);
    for _ in 0..2 {
        ui.input(Input::press(Key::Down, Mods::default()));
        settle(&mut ui, &mut app);
        assert!(pending(&mut app).is_empty(), "an arrow loads nothing");
    }
}

// --- the post list (1.5) ---

#[test]
fn load_more_adds_the_next_page() {
    let (mut ui, mut app) = with_posts();
    assert_eq!(posts(&mut ui), 3);
    assert!(shown(&mut ui, "Posts", "Load more posts"));
    use_row(&mut ui, &mut app, "Posts", "Load more posts");
    // Asked for by cursor, from the same place.
    assert!(matches!(
        server(&mut ui, &mut app).as_slice(),
        [Request::Listing { after: Some(cursor), .. }] if cursor == "t3_z3"
    ));
    assert_eq!(posts(&mut ui), 6, "the next page is added, not swapped in");
    // There's nothing after the second page, so nothing left to ask for.
    assert!(!shown(&mut ui, "Posts", "Load more posts"));
}

/// How many posts the list shows. The rows that aren't posts are the ones the list says
/// are headings, messages or actions.
fn posts(ui: &mut Ui<Headless>) -> usize {
    pane(ui, "Posts")
        .items
        .iter()
        .filter(|item| item.role == Role::ListItem)
        .count()
}

#[test]
fn the_status_line_says_what_is_in_the_list() {
    let (mut ui, app) = with_posts();
    let said = status(&mut ui, &app);
    // What's in the list and what isn't read yet (1.3) — and the place is named as the
    // row is named, never by what qoi calls it (1.4).
    assert!(said.contains("Front page"), "{said}");
    assert!(!said.contains("front:"), "{said}");
    assert!(said.contains("3 posts"), "{said}");
    assert!(said.contains("3 unread"), "{said}");
}

#[test]
fn the_sort_row_is_for_a_group_and_nobody_else() {
    let (mut ui, mut app) = with_posts();
    let sorts = |ui: &mut Ui<Headless>| {
        ui.describe()
            .into_iter()
            .find(|info| info.role == Role::Select && info.name == "Sort")
            .filter(|info| info.shown)
            .map(|info| {
                info.items
                    .into_iter()
                    .map(|item| item.name)
                    .collect::<Vec<_>>()
            })
    };
    // A group's list has one, and `best` is the front page's own start (1.5).
    assert_eq!(
        sorts(&mut ui),
        Some(
            ["Best", "Hot", "New", "Top", "Rising"]
                .map(String::from)
                .to_vec()
        )
    );
    // Choosing one starts the list again at that sort.
    let sorts = ui
        .describe()
        .into_iter()
        .find(|info| info.role == Role::Select && info.name == "Sort")
        .unwrap();
    let top = sorts
        .items
        .iter()
        .position(|item| item.name == "Top")
        .expect("Top is offered");
    ui.invoke(sorts.id, Action::Choose(top));
    settle(&mut ui, &mut app);
    assert!(matches!(
        pending(&mut app).as_slice(),
        [Request::Listing {
            sort: oscar_rag::request::Sort::Top,
            ..
        }]
    ));
}

// --- what goes wrong (1.11) ---

/// Every failure and the words it is said with. The table of 1.11, in order.
fn failures() -> Vec<(Failure, &'static str)> {
    let api = |status: u16, code: Code| {
        Failure::Api(ApiError {
            status,
            code: Some(code),
            retry_after: None,
            message: String::new(),
        })
    };
    vec![
        (Failure::Unreachable, "Can't reach the server. Try again."),
        (Failure::TimedOut, "Can't reach the server. Try again."),
        (Failure::NoServer, "Can't reach the server. Try again."),
        (
            Failure::Certificate,
            "The server's certificate couldn't be checked.",
        ),
        (
            api(429, Code::RateLimited),
            "Reddit is busy. Try again in a minute.",
        ),
        (
            Failure::Api(ApiError {
                status: 429,
                code: Some(Code::RateLimited),
                retry_after: Some(37),
                message: String::new(),
            }),
            "Reddit is busy. Try again in 37 seconds.",
        ),
        (
            api(502, Code::Blocked),
            "Reddit refused this request from the server.",
        ),
        (
            api(502, Code::Challenge),
            "Reddit refused this request from the server.",
        ),
        (
            api(403, Code::Forbidden),
            "This account can't view this group.",
        ),
        (api(404, Code::NotFound), "Not found on Reddit."),
        (
            api(401, Code::Reauth),
            "Sign in again: open qoi in a browser.",
        ),
        (api(502, Code::Upstream), "Reddit had a problem. Try again."),
        // Anything it doesn't recognise is said the one way (1.11).
        (api(500, Code::Upstream), "Reddit had a problem. Try again."),
        (
            Failure::Api(ApiError {
                status: 500,
                code: None,
                retry_after: None,
                message: String::new(),
            }),
            "Reddit had a problem. Try again.",
        ),
        (Failure::Unreadable, "The server sent something unreadable."),
        (Failure::TooBig, "The server sent something unreadable."),
    ]
}

#[test]
fn a_list_that_failed_says_so_and_offers_to_ask_again() {
    for (why, words) in failures() {
        let (mut ui, mut app) = signed_in();
        let jobs = app.take_jobs();
        for job in jobs {
            // The groups are read; it's the first page of posts that doesn't come back.
            if matches!(job.request, Request::Listing { .. }) {
                app.news(
                    &mut ui,
                    Reply {
                        id: job.id,
                        generation: job.generation,
                        answer: Answer::Failed(why.clone()),
                    },
                );
            } else {
                let (status, body) = said(&job.request);
                let answer = interpret(&job.request, status, &body);
                app.news(
                    &mut ui,
                    Reply {
                        id: job.id,
                        generation: job.generation,
                        answer,
                    },
                );
            }
        }
        settle(&mut ui, &mut app);
        // The words are in the status line, and in the pane, with Try again (1.11).
        let said = status(&mut ui, &app);
        assert_eq!(said, words, "what the status line says for {why:?}");
        let rows = rows(&mut ui, "Posts");
        assert_eq!(rows, [words, "Try again"], "what the pane says for {why:?}");
    }
}

#[test]
fn trying_again_asks_for_the_same_place() {
    let (mut ui, mut app) = signed_in();
    let jobs = app.take_jobs();
    for job in jobs {
        let answer = if matches!(job.request, Request::Listing { .. }) {
            Answer::Failed(Failure::Unreachable)
        } else {
            let (status, body) = said(&job.request);
            interpret(&job.request, status, &body)
        };
        app.news(
            &mut ui,
            Reply {
                id: job.id,
                generation: job.generation,
                answer,
            },
        );
    }
    settle(&mut ui, &mut app);
    assert!(shown(&mut ui, "Posts", "Try again"));
    use_row(&mut ui, &mut app, "Posts", "Try again");
    assert!(matches!(
        pending(&mut app).as_slice(),
        [Request::Listing { group, after: None, .. }] if group == "front"
    ));
    // Nothing is asked by itself: until that is used, nothing more happens.
    settle(&mut ui, &mut app);
    assert!(pending(&mut app).is_empty());
}

#[test]
fn a_group_that_failed_says_so_in_its_own_pane() {
    let (mut ui, mut app) = opened();
    app.start();
    settle(&mut ui, &mut app);
    let jobs = app.take_jobs();
    for job in jobs {
        app.news(
            &mut ui,
            Reply {
                id: job.id,
                generation: job.generation,
                answer: Answer::Failed(Failure::Unreachable),
            },
        );
    }
    settle(&mut ui, &mut app);
    // The groups pane says what went wrong where its groups would be, and nothing else
    // is asked for.
    assert_eq!(
        rows(&mut ui, "Groups"),
        ["Can't reach the server. Try again.", "Try again"]
    );
    assert!(pending(&mut app).is_empty());
    // Using it asks again — both of what the pane is built from — and the pane is
    // filled when the answers come.
    use_row(&mut ui, &mut app, "Groups", "Try again");
    let again = server(&mut ui, &mut app);
    assert_eq!(again, [Request::Me, Request::Subs, Request::Accounts]);
    assert!(shown(&mut ui, "Groups", "Front page"));
    assert!(shown(&mut ui, "Groups", "rust"));
}

#[test]
fn an_error_is_held_until_the_next_thing_works() {
    let (mut ui, mut app) = signed_in();
    let jobs = app.take_jobs();
    for job in jobs {
        let answer = if matches!(job.request, Request::Listing { .. }) {
            Answer::Failed(Failure::Unreachable)
        } else {
            let (status, body) = said(&job.request);
            interpret(&job.request, status, &body)
        };
        app.news(
            &mut ui,
            Reply {
                id: job.id,
                generation: job.generation,
                answer,
            },
        );
    }
    settle(&mut ui, &mut app);
    assert_eq!(status(&mut ui, &app), "Can't reach the server. Try again.");
    // Opening another group asks again; while that is on its way the window says so,
    // and once it comes back the error is gone (1.11).
    choose(&mut ui, &mut app, "Groups", "All");
    server(&mut ui, &mut app);
    // The place is named as its row is named (1.4), never as qoi calls it.
    let said = status(&mut ui, &app);
    assert!(said.contains("All:") && said.contains("3 posts"), "{said}");
}

// --- the reading pane (1.6) ---

/// After the fixture's post and comments, so that nothing is said to be new and ages are
/// the ones the window shows (2.5).
const AFTER: i64 = 1_762_100_000;

/// The window with the first post open and its comments read.
fn with_thread() -> (Ui<Headless>, App) {
    thread_at(WIDTH, HEIGHT)
}

/// The same, in a window `height` tall. Short enough that the reading pane has to scroll.
/// The shortest window that is still the desktop layout. Below this the window is a small
/// one and shows one pane at a time (1.13), which is not what the two tests that make a
/// short reading pane are about; at this height the pane is still short enough to need
/// scrolling, which is what they ask.
const DESKTOP_SHORTEST: u32 = oscar_rag::window::page::COMPACT_HEIGHT;

fn thread_at(width: u32, height: u32) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = posts_at(width, height);
    app.set_clock(Some(AFTER));
    use_row(&mut ui, &mut app, "Posts", "How to borrow without copying");
    let asked = server(&mut ui, &mut app);
    assert!(
        matches!(asked.as_slice(), [Request::Comments { link, .. }] if link == "z1"),
        "opening a post asks for its comments"
    );
    (ui, app)
}

/// What the reading pane says, line by line, without the direction marks.
fn reading(ui: &mut Ui<Headless>) -> Vec<String> {
    ui.describe()
        .into_iter()
        .find(|info| info.role == Role::Document && info.shown)
        .map(|info| info.value.lines().map(plain).collect())
        .unwrap_or_default()
}

fn says(ui: &mut Ui<Headless>, text: &str) -> bool {
    reading(ui).iter().any(|line| line == text)
}

/// Where the reading pane is scrolled to, and how far it could go. The third scroll in
/// the tree is the reading pane's: groups, posts, reading (1.3).
fn place(ui: &mut Ui<Headless>) -> (u32, u32) {
    let at = ui
        .describe()
        .into_iter()
        .filter(|info| info.role == Role::ScrollArea)
        .nth(2)
        .expect("the reading pane scrolls");
    let (here, all) = at.value.split_once('/').expect("a place is said");
    (here.parse().unwrap(), all.parse().unwrap())
}

/// Steps the reading pane down or up by one thing in it, as the arrows do (1.6). Less
/// than a page, which is what a test that wants to stop part way down needs.
fn step_reading(ui: &mut Ui<Headless>, app: &mut App, down: bool) {
    ui.input(Input::press(
        if down { Key::Down } else { Key::Up },
        Mods::default(),
    ));
    settle(ui, app);
}

/// Clicks a point in the reading pane, given in the document's own heights.
fn click_reading(ui: &mut Ui<Headless>, app: &mut App, x: i32, y: i32) {
    let id = app.reading();
    let where_ = ui
        .describe()
        .into_iter()
        .find(|info| info.id == AnyId::from(id))
        .expect("the reading pane is described")
        .rect;
    ui.input(Input::Pointer {
        x: where_.x + x,
        y: where_.y + y,
        down: true,
    });
    ui.input(Input::Pointer {
        x: where_.x + x,
        y: where_.y + y,
        down: false,
    });
    settle(ui, app);
}

/// Clicks the words a person would click, in the reading pane.
fn click_words(ui: &mut Ui<Headless>, app: &mut App, needle: &str) {
    let id = app.reading();
    let at = ui
        .get(id)
        .and_then(|document| document.text_rect(needle))
        .unwrap_or_else(|| panic!("'{needle}' is on the page: {}", reading(ui).join(" / ")));
    click_reading(ui, app, at.x + at.w as i32 / 2, at.y + at.h as i32 / 2);
}

/// Gives the reading pane the keyboard, which is where the single keys are asked (1.9).
fn read_with_keyboard(ui: &mut Ui<Headless>, app: &mut App) {
    let id = AnyId::from(app.reading());
    ui.focus(id);
    settle(ui, app);
}

/// A key as the window server gives one: the key, what it types, the release. A plain
/// letter is only the program's once nothing wanted what it types (1.9).
fn press(ui: &mut Ui<Headless>, app: &mut App, letter: char) {
    ui.type_text(&letter.to_string());
    settle(ui, app);
}

#[test]
fn opening_a_post_shows_it_and_marks_it_read() {
    let (mut ui, mut app) = with_posts();
    let before = status(&mut ui, &app);
    assert!(before.contains("3 unread"), "{before}");
    app.set_clock(Some(AFTER));
    use_row(&mut ui, &mut app, "Posts", "How to borrow without copying");
    server(&mut ui, &mut app);
    // It is read now: one less in the list's count (1.5).
    let said = status(&mut ui, &app);
    assert!(said.contains("2 unread"), "{said}");
    // And the reading pane says the post, in the order 1.6 gives.
    let lines = reading(&mut ui);
    let at = lines
        .iter()
        .position(|line| line == "How to borrow without copying")
        .expect("the title is the first thing");
    assert_eq!(
        &lines[at + 1..at + 4],
        ["From u/seaofbroccoli", "Group rust", lines[at + 3].as_str()],
        "who, where, then when"
    );
    assert!(lines[at + 3].starts_with("Posted "), "{}", lines[at + 3]);
    assert!(says(&mut ui, "Borrow it."), "the post's own words");
    assert!(says(&mut ui, "Comments, sorted by Best"));
    assert!(says(&mut ui, "Borrow it."));
    assert!(says(&mut ui, "Or move it."));
    // The list row shows it as the one that's open.
    assert!(
        item(&mut ui, "Posts", "How to borrow without copying")
            .is_some_and(|row| row.state.selected)
    );
}

/// One key on a layout that isn't Latin: the press of the physical key, what the layout
/// types with it, and the release. `usage` is the USB HID usage, the same everywhere.
fn typed_on(ui: &mut Ui<Headless>, app: &mut App, usage: u8, letter: char) {
    ui.input(Input::Key {
        usage,
        logical: Key::Character(letter),
        state: KeyState::Press,
        mods: Mods::default(),
    });
    ui.text(&letter.to_string());
    ui.input(Input::Key {
        usage,
        logical: Key::Character(letter),
        state: KeyState::Release,
        mods: Mods::default(),
    });
    settle(ui, app);
}

#[test]
fn a_key_is_the_key_and_not_the_letter_on_a_layout_that_isnt_latin() {
    let (mut ui, mut app) = with_thread();
    read_with_keyboard(&mut ui, &mut app);
    // The key that types `j` on a Latin layout, with a Cyrillic layout on it: `й`. It
    // moves the current comment the same way (1.9).
    typed_on(&mut ui, &mut app, 0x0d, 'й');
    // C is the proof: it acts on whatever is current, so what it hides says what the
    // key above did.
    press(&mut ui, &mut app, 'c');
    let lines = reading(&mut ui);
    assert!(!lines.iter().any(|l| l == "Or move it."), "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("u/seaofbroccoli") && l.ends_with("· 4 replies")),
        "{lines:?}"
    );
}

#[test]
fn an_author_line_closes_its_comment_and_counts_its_replies() {
    let (mut ui, mut app) = with_thread();
    read_with_keyboard(&mut ui, &mut app);
    // J makes the first comment the one commands act on, and C closes it: its words and
    // its replies go, and the line says what's hidden (1.6).
    press(&mut ui, &mut app, 'j');
    press(&mut ui, &mut app, 'c');
    let lines = reading(&mut ui);
    assert!(!lines.iter().any(|l| l == "Or move it."), "{lines:?}");
    let line = lines
        .iter()
        .find(|l| l.starts_with("u/seaofbroccoli") && l.contains("replies"))
        .expect("the line counts what it hides");
    assert!(line.ends_with("· 4 replies"), "{line}");
    // C again, and it's open as it was.
    press(&mut ui, &mut app, 'c');
    assert!(says(&mut ui, "Or move it."));
    // J again reaches the reply under it, and C acts on that one instead: what J moved
    // is what C acts on. It has no replies of its own, so its line says no number.
    press(&mut ui, &mut app, 'j');
    press(&mut ui, &mut app, 'c');
    let lines = reading(&mut ui);
    assert!(!lines.iter().any(|l| l == "Or move it."), "{lines:?}");
    assert!(
        !lines
            .iter()
            .any(|l| l.starts_with("u/seaofbroccoli") && l.contains("replies")),
        "the one above it is still open: {lines:?}"
    );
}

#[test]
fn what_was_held_back_is_asked_for_and_put_in_place() {
    let (mut ui, mut app) = with_thread();
    assert!(says(&mut ui, "Load 3 more replies"));
    click_words(&mut ui, &mut app, "more replies");
    // While it's on its way the row says so, and clicking it again asks for nothing:
    // one click, one request (1.6).
    assert!(says(&mut ui, "Loading…"));
    click_words(&mut ui, &mut app, "Loading…");
    // One request, for the ids it was given (1.6, 2.2).
    let asked = server(&mut ui, &mut app);
    assert_eq!(asked.len(), 1, "the second click asked for nothing");
    assert!(
        matches!(asked.as_slice(), [Request::More { link, parent: Some(parent), ids, .. }]
            if link == "z1" && parent == "t1_c1" && ids.is_empty()),
        "{asked:?}"
    );
    // The comments come in where the row was: after the reply that was already there,
    // under the comment they answer, and before the next one at the top level.
    let lines = reading(&mut ui);
    let at = lines
        .iter()
        .position(|l| l == "I agree.")
        .expect("what was held back is there");
    let before = lines[..at].to_vec();
    assert!(
        before.iter().any(|l| l == "Or move it."),
        "after the reply that was there: {lines:?}"
    );
    assert!(
        !before.iter().any(|l| l == "Counterpoint."),
        "before the next top-level comment: {lines:?}"
    );
    // And the row that's left says what it still holds back.
    assert!(says(&mut ui, "Load 2 more replies"));
}

#[test]
fn a_row_that_failed_says_so_and_can_be_used_again() {
    let (mut ui, mut app) = with_thread();
    MORE_FAILS.with(|f| f.set(true));
    click_words(&mut ui, &mut app, "Load more comments");
    let asked = server(&mut ui, &mut app);
    assert!(matches!(asked.as_slice(), [Request::More { .. }]));
    // The row says what happened, and is still a row (1.6).
    assert!(says(&mut ui, "Couldn't load. Try again."));
    assert!(!says(&mut ui, "Loading…"));
    // Using it again asks again; this time it comes back.
    MORE_FAILS.with(|f| f.set(false));
    click_words(&mut ui, &mut app, "Couldn't load. Try again.");
    let asked = server(&mut ui, &mut app);
    assert!(matches!(asked.as_slice(), [Request::More { .. }]));
    assert!(says(&mut ui, "I agree."));
}

#[test]
fn reading_on_walks_the_unread_and_says_when_there_are_none() {
    let (mut ui, mut app) = with_thread();
    read_with_keyboard(&mut ui, &mut app);
    // Space goes down the page; at the bottom of it it opens the next unread post,
    // loading more posts when the list runs out, and says when there is nothing left (1.6).
    let mut said = status(&mut ui, &app);
    for _ in 0..40 {
        press(&mut ui, &mut app, ' ');
        server(&mut ui, &mut app);
        said = status(&mut ui, &app);
        if said == "No more unread posts." {
            break;
        }
    }
    assert_eq!(said, "No more unread posts.");
    // It walked the whole list: the last post of the page after is what's on the page,
    // and nothing else happened.
    assert!(says(&mut ui, "Second page 3"));
}

#[test]
fn a_page_up_goes_back_up_the_thread() {
    let (mut ui, mut app) = thread_at(WIDTH, DESKTOP_SHORTEST);
    read_with_keyboard(&mut ui, &mut app);
    press(&mut ui, &mut app, ' ');
    assert!(place(&mut ui).0 > 0, "Space went down the page");
    // Shift-Space goes back up (1.6). A shifted key comes as the key with Shift on it
    // and then what it types, which is what makes it the program's and not a field's.
    ui.input(Input::press(Key::Character(' '), Mods(Mods::SHIFT)));
    ui.text(" ");
    settle(&mut ui, &mut app);
    assert_eq!(place(&mut ui).0, 0, "back to the top");
    press(&mut ui, &mut app, ' ');
    assert!(place(&mut ui).0 > 0);
    // And so does `B`.
    press(&mut ui, &mut app, 'b');
    assert_eq!(place(&mut ui).0, 0, "back to the top");
}

#[test]
fn coming_back_to_a_thread_returns_to_where_it_was() {
    // A window short enough that the thread doesn't fit its reading pane.
    let (mut ui, mut app) = thread_at(WIDTH, DESKTOP_SHORTEST);
    read_with_keyboard(&mut ui, &mut app);
    // Part way down, and not to the bottom: the thread is taller than a pane this short.
    // Stepping a little at a time rather than by pages, because how far a page goes
    // depends on how tall the pane is, and this is about coming back, not about that.
    let mut left = place(&mut ui);
    for _ in 0..10 {
        step_reading(&mut ui, &mut app, true);
        left = place(&mut ui);
        if left.0 > 0 {
            break;
        }
    }
    assert!(left.0 > 0 && left.0 < left.1, "part way down: {left:?}");
    // On to the next post, and back.
    press(&mut ui, &mut app, 'n');
    server(&mut ui, &mut app);
    assert!(says(&mut ui, "A parser in 400 lines"));
    press(&mut ui, &mut app, 'p');
    // It comes back from memory: nothing is asked for, and the place is where it was.
    assert!(
        pending(&mut app).is_empty(),
        "it is read from what was read"
    );
    assert!(says(&mut ui, "How to borrow without copying"));
    assert_eq!(place(&mut ui), left, "back to the same place");
}

#[test]
fn the_sort_link_names_the_other_sorts_and_asks_again() {
    let (mut ui, mut app) = with_thread();
    click_words(&mut ui, &mut app, "Best");
    // A menu of the sorts, the one it says marked (1.6).
    let menu = ui
        .describe()
        .into_iter()
        .find(|info| info.role == Role::Menu)
        .expect("the sort link opens a menu");
    // A menu writes a `&` that is part of a word twice, so that it isn't taken for the
    // mark on a letter.
    let offered: Vec<String> = menu.items.iter().map(|item| plain(&item.name)).collect();
    assert_eq!(
        offered,
        ["Best", "Top", "New", "Old", "Controversial", "Q&&A"]
    );
    // Choosing one asks for the comments in it, and the heading says so.
    app.handle(&mut ui, Event::Command(window::SORT_FIRST + 1));
    let asked = server(&mut ui, &mut app);
    assert!(
        matches!(
            asked.as_slice(),
            [Request::Comments {
                sort: CommentSort::Top,
                ..
            }]
        ),
        "{asked:?}"
    );
    assert!(says(&mut ui, "Comments, sorted by Top"));
}

// --- pictures, galleries and addresses (1.7) ---

/// What the fake qoi would answer, as an answer.
fn from_server(request: &Request) -> Answer {
    let (status, body) = said(request);
    interpret(request, status, &body)
}

/// Takes what the window is asking for, answers each one with `said`, and says what those
/// were. `server` answers everything at once; a picture's answer comes after the thread's
/// and is told apart from it, which is what this is for (1.7).
fn answering(
    ui: &mut Ui<Headless>,
    app: &mut App,
    said: impl Fn(&Request) -> Answer,
) -> Vec<Request> {
    let jobs = app.take_jobs();
    let asked: Vec<Request> = jobs.iter().map(|job| job.request.clone()).collect();
    for job in jobs {
        let answer = said(&job.request);
        app.news(
            ui,
            Reply {
                id: job.id,
                generation: job.generation,
                answer,
            },
        );
    }
    settle(ui, app);
    asked
}

/// A post carrying `media`, marked over 18 or not, opened and read as far as its comments (1.7).
fn reading_a_post(media: Value, marked: bool) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = posts_at(WIDTH, HEIGHT);
    carrying(media, marked);
    use_row(&mut ui, &mut app, "Posts", "How to borrow without copying");
    let asked = answering(&mut ui, &mut app, from_server);
    assert!(
        matches!(asked.as_slice(), [Request::Comments { .. }]),
        "{asked:?}"
    );
    (ui, app)
}

/// Where a picture's place is, from the words that say what's on its way: they are written
/// in the room the picture will take, which is where a person finds it to click (1.7).
fn picture_place(ui: &mut Ui<Headless>, app: &App) -> (i32, i32) {
    let at = ui
        .get(app.reading())
        .and_then(|document| document.text_rect("Loading picture…"))
        .expect("a picture's place says what's on its way");
    (at.x + 4, at.y + 60)
}

/// Three pictures, the way qoi says a gallery does (1.7).
fn gallery() -> Value {
    let item = |at: &str| {
        json!({
            "kind": "image",
            "src": format!("https://i.redd.it/{at}.jpg"),
            "preview": {
                "src": format!("https://preview.redd.it/{at}.jpg"),
                "width": 800, "height": 600,
            },
        })
    };
    json!({"kind": "gallery", "items": [item("g0"), item("g1"), item("g2")]})
}

#[test]
fn a_list_never_asks_for_a_picture() {
    // The front page here has a link post with a preview and an image post, and a picture
    // is not a thing a row shows (1.5).
    let (mut ui, mut app) = posts_at(WIDTH, HEIGHT);
    assert!(pending(&mut app).is_empty());
    use_row(&mut ui, &mut app, "Posts", "Load more posts");
    let asked = server(&mut ui, &mut app);
    assert!(
        matches!(asked.as_slice(), [Request::Listing { .. }]),
        "{asked:?}"
    );
    assert_eq!(posts(&mut ui), 6);
    assert!(
        pending(&mut app).is_empty(),
        "paging a list asked for a picture"
    );
}

#[test]
fn a_picture_post_asks_for_its_picture_once_and_shows_it() {
    let (mut ui, mut app) = posts_at(WIDTH, HEIGHT);
    // The image post the list has, at the size qoi offers it.
    use_row(&mut ui, &mut app, "Posts", "Two days with the D700");
    // Its place says what's on its way before anything is answered (1.7).
    assert!(
        says(&mut ui, "Loading picture…"),
        "{}",
        reading(&mut ui).join(" / ")
    );
    // The picture is asked for with the thread, and once: it's the post being read, so
    // it's fetched as soon as it is (1.7).
    let asked = answering(&mut ui, &mut app, from_server);
    assert!(
        matches!(asked.as_slice(),
            [Request::Comments { .. }, Request::Picture { url }]
            if url == "https://preview.redd.it/z3.jpg"),
        "{asked:?}"
    );
    // The bytes came, so the words that stood in its place are gone (1.7).
    assert!(
        !says(&mut ui, "Loading picture…"),
        "{}",
        reading(&mut ui).join(" / ")
    );
    // And it isn't asked for again.
    assert!(pending(&mut app).is_empty());
}

#[test]
fn a_marked_post_asks_for_nothing_until_its_picture_is_asked_for() {
    let (mut ui, mut app) = reading_a_post(
        preview("https://preview.redd.it/marked.jpg", 640, 480),
        true,
    );
    // Nothing fetched, nothing shown in its place: only the row that asks (1.7).
    assert!(
        pending(&mut app).is_empty(),
        "a marked post fetched a picture"
    );
    assert!(!says(&mut ui, "Loading picture…"));
    assert!(says(&mut ui, "Show picture"));
    click_words(&mut ui, &mut app, "Show picture");
    let asked = answering(&mut ui, &mut app, from_server);
    assert!(
        matches!(asked.as_slice(), [Request::Picture { url }] if url.ends_with("marked.jpg")),
        "{asked:?}"
    );
    assert!(!says(&mut ui, "Show picture"), "and it stays shown");
    // That holds for the session: leaving the post and coming back asks for nothing and
    // shows the row again no more (1.7).
    use_row(&mut ui, &mut app, "Posts", "A parser in 400 lines");
    let asked = answering(&mut ui, &mut app, from_server);
    assert!(
        matches!(asked.as_slice(), [Request::Comments { .. }]),
        "{asked:?}"
    );
    use_row(&mut ui, &mut app, "Posts", "How to borrow without copying");
    assert!(
        pending(&mut app).is_empty(),
        "coming back asked for a picture again"
    );
    assert!(!says(&mut ui, "Show picture"));
}

#[test]
fn a_picture_that_can_not_be_shown_says_why_and_gives_the_address() {
    // Bytes that aren't a picture this can read.
    let (mut ui, mut app) = reading_a_post(
        preview("https://preview.redd.it/not-a-picture.jpg", 640, 480),
        false,
    );
    let asked = answering(&mut ui, &mut app, from_server);
    assert!(
        matches!(asked.as_slice(), [Request::Picture { url }] if url.ends_with("not-a-picture.jpg")),
        "{asked:?}"
    );
    assert!(says(&mut ui, "Couldn't read that picture. Link"));
    // A body too big to take at all, which is never a picture's bytes.
    let (mut ui, mut app) =
        reading_a_post(preview("https://preview.redd.it/huge.jpg", 640, 480), false);
    let asked = answering(&mut ui, &mut app, |_| Answer::Failed(Failure::TooBig));
    assert!(
        matches!(asked.as_slice(), [Request::Picture { url }] if url.ends_with("huge.jpg")),
        "{asked:?}"
    );
    assert!(says(&mut ui, "The server sent something unreadable. Link"));
    // Neither is asked for a second time.
    assert!(pending(&mut app).is_empty());
}

#[test]
fn the_link_dialog_shows_the_address_and_not_the_words() {
    let (mut ui, mut app) = reading_a_post(
        preview("https://preview.redd.it/not-a-picture.jpg", 640, 480),
        false,
    );
    answering(&mut ui, &mut app, from_server);
    click_words(&mut ui, &mut app, "Link");
    let link = app.link().expect("the Link dialog is open");
    // The whole address, which is what a link is for; the word it was written with is not
    // what it shows, so it can't say it leads somewhere else (1.7).
    let shown = ui
        .get(link.field())
        .map(|field| field.text())
        .unwrap_or_default();
    assert_eq!(shown, "https://preview.redd.it/not-a-picture.jpg");
    // Copy puts that on the clipboard, and leaves the dialog open to be read.
    let copy = link.copy();
    app.handle(&mut ui, Event::Activated(copy));
    settle(&mut ui, &mut app);
    assert_eq!(
        ui.dialog_window()
            .map(|dialog| dialog.clipboard().to_string())
            .as_deref(),
        Some("https://preview.redd.it/not-a-picture.jpg"),
        "Copy put something else on the clipboard"
    );
    assert!(app.link().is_some(), "Copy is not Close");
    // Escape closes it. Its keys come to the dialog's own window, which the window under
    // it runs; the close box and its Close button end it the same way (1.7).
    ui.dialog_window()
        .expect("the dialog is a window of its own")
        .input(Input::press(Key::Escape, Mods::default()));
    settle(&mut ui, &mut app);
    assert!(app.link().is_none(), "Escape left it open");
}

#[test]
fn clicking_a_picture_opens_a_window_that_steps_one_at_a_time() {
    // A tall window, so that the whole of the post is on the page to be clicked (1.3).
    let (mut ui, mut app) = posts_at(WIDTH, 1_200);
    carrying(gallery(), false);
    use_row(&mut ui, &mut app, "Posts", "How to borrow without copying");
    answering(&mut ui, &mut app, from_server);
    // Of the three, the first is asked for, and only the first (1.7).
    let place = picture_place(&mut ui, &app);
    let asked = answering(&mut ui, &mut app, from_server);
    assert!(
        matches!(asked.as_slice(), [Request::Picture { url }] if url.ends_with("g0.jpg")),
        "{asked:?}"
    );
    assert!(says(&mut ui, "1 of 3"));
    // Clicking the picture opens a window on the one that was clicked (1.7).
    click_reading(&mut ui, &mut app, place.0, place.1);
    let at = app
        .take_picture()
        .expect("clicking the picture asks for its window");
    assert_eq!(at, 0, "the one that was clicked is the first");
    let mut child = app
        .open_picture(&mut ui, at)
        .expect("the picture window opens");
    child.frame().unwrap();
    // The one it shows is already here, so it asks for nothing.
    assert!(pending(&mut app).is_empty());
    // Right steps to the next, and asks for that one alone (1.7).
    app.picture_event(
        &mut child,
        Event::UnhandledKey {
            key: Key::Right,
            mods: Mods::default(),
        },
    );
    let asked = answering(&mut ui, &mut app, from_server);
    assert!(
        matches!(asked.as_slice(), [Request::Picture { url }] if url.ends_with("g1.jpg")),
        "{asked:?}"
    );
    app.picture_refresh(&mut child);
    // Left goes back to the one that's already here, and asks for nothing.
    app.picture_event(
        &mut child,
        Event::UnhandledKey {
            key: Key::Left,
            mods: Mods::default(),
        },
    );
    assert!(
        pending(&mut app).is_empty(),
        "stepping back to a picture it has asked for it again"
    );
    // At the first there's nothing to go back to; the window stays on it (1.7).
    app.picture_event(
        &mut child,
        Event::UnhandledKey {
            key: Key::Left,
            mods: Mods::default(),
        },
    );
    assert!(pending(&mut app).is_empty());
    // Escape ends it, and the window is dropped.
    app.picture_event(
        &mut child,
        Event::UnhandledKey {
            key: Key::Escape,
            mods: Mods::default(),
        },
    );
    assert!(app.take_close_picture(), "Escape didn't close it");
    assert!(!app.take_close_picture(), "and it's said once");
}

// --- the menus, the single keys, and what they do (1.9) ---

/// Whether a pane is on the window at all. Zoom takes them away (1.9), and a pane that
/// isn't there says so by not being in what the window says it contains.
fn pane_shown(ui: &mut Ui<Headless>, name: &str) -> bool {
    ui.describe()
        .into_iter()
        .any(|info| info.role == Role::List && info.name == name && info.shown)
}

/// A key with something held, as the window is given it: the key, then what it types.
fn hold(ui: &mut Ui<Headless>, app: &mut App, at: Key, mods: Mods) {
    ui.input(Input::press(at, mods));
    if let Key::Character(letter) = at {
        ui.text(
            &if mods.has(Mods::SHIFT) {
                letter.to_uppercase().to_string()
            } else {
                letter.to_string()
            }[..1],
        );
    }
    settle(ui, app);
}

/// Using a menu line, by the command it carries (1.9).
fn command(ui: &mut Ui<Headless>, app: &mut App, what: Command) {
    app.handle(ui, Event::Command(what.command()));
    settle(ui, app);
}

/// The keyboard, in the post list (1.9).
fn in_posts(ui: &mut Ui<Headless>, app: &mut App) {
    let posts = pane_id(ui, "Posts");
    ui.focus(posts);
    settle(ui, app);
}

/// The first post's title, as its row says it.
const ONE: &str = "How to borrow without copying";

#[test]
fn a_line_of_the_menu_and_its_key_do_the_same_thing() {
    let (mut ui, mut app) = with_posts();
    in_posts(&mut ui, &mut app);
    let before = posts(&mut ui);
    assert_eq!(before, 3);
    // Marking one read (1.9) — the line and the key are the same command, so either
    // way leaves the same state.
    choose(&mut ui, &mut app, "Posts", ONE);
    press(&mut ui, &mut app, 'm');
    assert!(
        !status(&mut ui, &app).contains("3 unread"),
        "{}",
        status(&mut ui, &app)
    );
    // Then Hide Read Posts from the menu: the read one is out of the list (1.5).
    command(&mut ui, &mut app, Command::HideRead);
    assert_eq!(posts(&mut ui), 2, "the read post is hidden");
    // And its key again brings it back — the same command, the other way (1.9).
    press(&mut ui, &mut app, 'h');
    assert_eq!(posts(&mut ui), 3);
}

#[test]
fn the_open_post_stays_in_the_list_when_read_ones_are_hidden() {
    let (mut ui, mut app) = with_thread();
    in_posts(&mut ui, &mut app);
    // Every post the list has is read now, one of them by being opened (1.6).
    hold(&mut ui, &mut app, Key::Character('m'), Mods(Mods::SHIFT));
    assert_eq!(posts(&mut ui), 3, "nothing is hidden yet");
    // Hide read posts (1.5) takes every one of them away but the one being read.
    press(&mut ui, &mut app, 'h');
    let shown = rows(&mut ui, "Posts");
    assert_eq!(
        shown
            .iter()
            .filter(|row| !row.starts_with("Load more"))
            .count(),
        1,
        "{shown:?}"
    );
    assert!(shown.iter().any(|row| row.contains(ONE)), "{shown:?}");
}

#[test]
fn mark_all_read_leaves_nothing_unread() {
    let (mut ui, mut app) = with_posts();
    in_posts(&mut ui, &mut app);
    hold(&mut ui, &mut app, Key::Character('m'), Mods(Mods::SHIFT));
    let said = status(&mut ui, &app);
    assert!(said.contains("3 posts"), "{said}");
    assert!(said.contains("0 unread"), "{said}");
    // Nothing was asked of the server: this is the window's own record (2.6).
    assert!(pending(&mut app).is_empty());
}

#[test]
fn zoom_gives_the_window_to_the_reading_pane_and_escape_gives_it_back() {
    let (mut ui, mut app) = with_thread();
    assert!(pane_shown(&mut ui, "Groups") && pane_shown(&mut ui, "Posts"));
    press(&mut ui, &mut app, 'z');
    assert!(!pane_shown(&mut ui, "Groups"), "the groups pane is hidden");
    assert!(!pane_shown(&mut ui, "Posts"), "the post list is hidden");
    // The thread is still there to read (1.9).
    assert!(says(&mut ui, "How to borrow without copying"));
    // Escape leaves zoom, and the panes are where they were (1.9).
    hold(&mut ui, &mut app, Key::Escape, Mods::default());
    assert!(pane_shown(&mut ui, "Groups"));
    assert!(pane_shown(&mut ui, "Posts"));
    // The sort row is part of what isn't shown while the reading pane has the window.
    press(&mut ui, &mut app, 'z');
    assert!(
        ui.describe()
            .into_iter()
            .filter(|info| info.role == Role::Select && info.name == "Sort")
            .all(|info| !info.shown),
        "the sort row is still on the window"
    );
}

#[test]
fn back_and_forward_walk_the_places_of_the_session() {
    let (mut ui, mut app) = with_posts();
    // The front page is where the window started, so it is the first place (1.9).
    use_row(&mut ui, &mut app, "Groups", "rust");
    server(&mut ui, &mut app);
    assert!(
        status(&mut ui, &app).contains("rust"),
        "{}",
        status(&mut ui, &app)
    );
    use_row(&mut ui, &mut app, "Groups", "unix");
    server(&mut ui, &mut app);
    assert!(
        status(&mut ui, &app).contains("unix"),
        "{}",
        status(&mut ui, &app)
    );
    // Alt-Left is the place before this one (1.9).
    hold(&mut ui, &mut app, Key::Left, Mods(Mods::ALT));
    server(&mut ui, &mut app);
    assert!(
        status(&mut ui, &app).contains("rust"),
        "{}",
        status(&mut ui, &app)
    );
    // And again, to where the window opened.
    hold(&mut ui, &mut app, Key::Left, Mods(Mods::ALT));
    server(&mut ui, &mut app);
    assert!(
        status(&mut ui, &app).contains("Front page"),
        "{}",
        status(&mut ui, &app)
    );
    // There's nothing before the first place: back asks for nothing (1.9).
    hold(&mut ui, &mut app, Key::Left, Mods(Mods::ALT));
    assert!(pending(&mut app).is_empty(), "back from the first place");
    // Forward walks the same way (1.9).
    for name in ["rust", "unix"] {
        hold(&mut ui, &mut app, Key::Right, Mods(Mods::ALT));
        server(&mut ui, &mut app);
        assert!(
            status(&mut ui, &app).contains(name),
            "{}",
            status(&mut ui, &app)
        );
    }
    assert!(
        !pane_shown(&mut ui, "Posts") || posts(&mut ui) > 0,
        "the list is still a list"
    );
}

#[test]
fn a_thread_is_a_place_too() {
    let (mut ui, mut app) = with_posts();
    use_row(&mut ui, &mut app, "Posts", ONE);
    server(&mut ui, &mut app);
    assert!(says(&mut ui, "Comments, sorted by Best"));
    // Back to the list (1.9). The thread isn't closed by going back; it's a place to
    // come forward to.
    hold(&mut ui, &mut app, Key::Left, Mods(Mods::ALT));
    server(&mut ui, &mut app);
    // Forward is the thread again, from what's already here (1.6): nothing is asked.
    hold(&mut ui, &mut app, Key::Right, Mods(Mods::ALT));
    let asked = server(&mut ui, &mut app);
    assert!(
        asked.is_empty() || matches!(asked.as_slice(), [Request::Comments { .. }]),
        "{asked:?}"
    );
    assert!(says(&mut ui, "How to borrow without copying"));
}

#[test]
fn choosing_a_place_after_going_back_drops_what_was_ahead() {
    let (mut ui, mut app) = with_posts();
    use_row(&mut ui, &mut app, "Groups", "rust");
    server(&mut ui, &mut app);
    use_row(&mut ui, &mut app, "Groups", "unix");
    server(&mut ui, &mut app);
    hold(&mut ui, &mut app, Key::Left, Mods(Mods::ALT));
    server(&mut ui, &mut app);
    assert!(status(&mut ui, &app).contains("rust"));
    // Somewhere else now, and the branch that was left is gone — forward has nothing
    // to go to (1.9).
    use_row(&mut ui, &mut app, "Groups", "programming");
    server(&mut ui, &mut app);
    hold(&mut ui, &mut app, Key::Right, Mods(Mods::ALT));
    assert!(
        pending(&mut app).is_empty(),
        "forward went somewhere it shouldn't"
    );
    assert!(status(&mut ui, &app).contains("programming"));
}

#[test]
fn get_new_posts_asks_for_the_same_list_again_two_ways() {
    let (mut ui, mut app) = with_posts();
    in_posts(&mut ui, &mut app);
    // F5 (1.9).
    hold(&mut ui, &mut app, Key::Function(5), Mods::default());
    let asked = server(&mut ui, &mut app);
    assert!(
        matches!(asked.as_slice(), [Request::Listing { group, .. }] if group == "front"),
        "{asked:?}"
    );
    // And the same with the other way the table gives it.
    hold(&mut ui, &mut app, Key::Character('r'), Mods(Mods::SUPER));
    let asked = server(&mut ui, &mut app);
    assert!(
        matches!(asked.as_slice(), [Request::Listing { group, .. }] if group == "front"),
        "{asked:?}"
    );
}

#[test]
fn a_vote_the_same_way_again_takes_it_back() {
    let (mut ui, mut app) = with_thread();
    let before = reading(&mut ui).join("\n");
    // The post the window has open is one the account has already upvoted (1.8), so
    // the first U takes the vote back rather than adding one.
    read_with_keyboard(&mut ui, &mut app);
    let asked = vote(&mut ui, &mut app, 'u');
    assert!(
        matches!(
            asked,
            Request::Vote {
                dir: Vote::None,
                ..
            }
        ),
        "{asked:?}"
    );
    // With no vote there, the same key is an upvote again (1.8).
    let asked = vote(&mut ui, &mut app, 'u');
    assert!(
        matches!(asked, Request::Vote { dir: Vote::Up, .. }),
        "{asked:?}"
    );
    // And down from up is a downvote, not a vote taken back.
    let asked = vote(&mut ui, &mut app, 'd');
    assert!(
        matches!(
            asked,
            Request::Vote {
                dir: Vote::Down,
                ..
            }
        ),
        "{asked:?}"
    );
    assert_ne!(
        reading(&mut ui).join("\n"),
        before,
        "the points said it first"
    );
}

/// A vote asked for with a key, and what the window decided to send.
fn vote(ui: &mut Ui<Headless>, app: &mut App, letter: char) -> Request {
    press(ui, app, letter);
    let asked = server(ui, app);
    match asked.as_slice() {
        [one] => one.clone(),
        other => panic!("one vote, not {other:?}"),
    }
}

#[test]
fn a_command_with_nothing_to_act_on_asks_for_nothing() {
    let (mut ui, mut app) = with_posts();
    in_posts(&mut ui, &mut app);
    // There's no thread, so the commands that act on one do nothing at all (1.9).
    for what in [
        Command::Upvote,
        Command::Downvote,
        Command::GetComments,
        Command::Reply,
        Command::Collapse,
        Command::CollapseAll,
    ] {
        command(&mut ui, &mut app, what);
        assert!(pending(&mut app).is_empty(), "{what:?} asked for something");
    }
}

#[test]
fn copy_link_puts_the_post_s_address_on_the_clipboard() {
    let (mut ui, mut app) = with_thread();
    command(&mut ui, &mut app, Command::CopyLink);
    // The address Reddit gives the post, which is what someone else would open (1.9).
    let wanted = fixture("listing.json")["posts"][0]["permalink"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(ui.clipboard(), wanted, "the clipboard says something else");
}

#[test]
fn collapse_all_hides_every_reply_and_shows_it_again() {
    let (mut ui, mut app) = with_thread();
    let before = reading(&mut ui);
    assert!(
        before.iter().any(|line| line.contains("seaofbroccoli")),
        "{before:?}"
    );
    // Shift-C (1.9).
    hold(&mut ui, &mut app, Key::Character('c'), Mods(Mods::SHIFT));
    let hidden = reading(&mut ui);
    let replies = hidden
        .iter()
        .filter(|line| line.contains("seaofbroccoli"))
        .count();
    assert!(
        replies
            < before
                .iter()
                .filter(|l| l.contains("seaofbroccoli"))
                .count(),
        "the replies are still shown: {hidden:?}"
    );
    // The same key again, since a hidden comment's line is the only way to it.
    hold(&mut ui, &mut app, Key::Character('c'), Mods(Mods::SHIFT));
    assert_eq!(reading(&mut ui), before, "back as they were");
}

// --- Go to Group, and Server (1.9, 1.11) ---

/// Typing into the dialog that's open, as a person would.
fn type_words(ui: &mut Ui<Headless>, app: &mut App, words: &str) {
    ui.dialog_window()
        .expect("a dialog is open")
        .type_text(words);
    settle(ui, app);
}

/// What's in a dialog's field.
fn typed(ui: &mut Ui<Headless>, field: Id<TextArea>) -> String {
    ui.get(field).map(|field| field.text()).unwrap_or_default()
}

/// The Go to Group dialog, open.
fn going_to() -> (Ui<Headless>, App) {
    let (mut ui, mut app) = with_posts();
    command(&mut ui, &mut app, Command::GoTo);
    assert!(app.go_to().is_some(), "the dialog is open");
    (ui, app)
}

/// Pressing a dialog's main button, which is what Enter is (1.9).
fn confirm(ui: &mut Ui<Headless>, app: &mut App) {
    ui.dialog_window()
        .expect("a dialog is open")
        .input(Input::press(Key::Enter, Mods::default()));
    settle(ui, app);
}

#[test]
fn the_field_takes_what_a_person_might_have() {
    use oscar_rag::window::{Place, go_to};
    let group = |name: &str| {
        Some(Place::List(View::Group {
            name: name.into(),
            sort: Sort::Hot,
            t: Top::All,
        }))
    };
    let person = |name: &str| {
        Some(Place::List(View::User {
            name: name.into(),
            sort: UserSort::Hot,
        }))
    };
    // The name on its own, and with its `r/` on the front, are the same place.
    assert_eq!(go_to::meant("rust"), group("rust"));
    assert_eq!(go_to::meant("r/rust"), group("rust"));
    assert_eq!(go_to::meant("  r/rust  "), group("rust"));
    // A group of groups is one name with the `+` in it (1.4).
    assert_eq!(go_to::meant("rust+golang"), group("rust+golang"));
    // Someone's posts.
    assert_eq!(go_to::meant("u/seaofbroccoli"), person("seaofbroccoli"));
    assert_eq!(go_to::meant("user/seaofbroccoli"), person("seaofbroccoli"));
    // An address of a group, of a person, or of a post — which is the only one of
    // these that says where a thread is (1.9).
    assert_eq!(
        go_to::meant("https://www.reddit.com/r/rust/"),
        group("rust")
    );
    assert_eq!(
        go_to::meant("https://old.reddit.com/user/seaofbroccoli"),
        person("seaofbroccoli")
    );
    assert_eq!(
        go_to::meant("https://reddit.com/r/rust/comments/z1/a_post/"),
        Some(Place::Thread {
            group: "rust".into(),
            link: "z1".into()
        })
    );
    // A pasted address that lost its scheme is still Reddit's.
    assert_eq!(go_to::meant("reddit.com/r/rust"), group("rust"));
    // And what isn't a place is nothing: a name Reddit can't have, an address that
    // only looks like one, and nothing at all.
    assert_eq!(go_to::meant(""), None);
    assert_eq!(go_to::meant("r/not a group"), None);
    assert_eq!(go_to::meant("https://example.com/r/rust"), None);
    assert_eq!(go_to::meant("https://reddit.com.evil.test/r/rust"), None);
}

#[test]
fn going_to_a_group_opens_it_and_closes_the_dialog() {
    let (mut ui, mut app) = going_to();
    let field = app.go_to().expect("open").field();
    type_words(&mut ui, &mut app, "r/golang");
    assert_eq!(typed(&mut ui, field), "r/golang");
    confirm(&mut ui, &mut app);
    assert!(app.go_to().is_none(), "Go closed it");
    let asked = server(&mut ui, &mut app);
    assert!(
        matches!(
            asked.as_slice(),
            [Request::Listing { group, .. }] if group == "golang"
        ),
        "{asked:?}"
    );
    assert!(
        status(&mut ui, &app).contains("golang"),
        "{}",
        status(&mut ui, &app)
    );
}

#[test]
fn a_name_that_isn_t_one_is_said_in_the_dialog_and_it_stays_open() {
    let (mut ui, mut app) = going_to();
    type_words(&mut ui, &mut app, "not a group");
    confirm(&mut ui, &mut app);
    // The words are in the dialog, and the window didn't move (1.9).
    let said = ui
        .dialog_window()
        .expect("the dialog stays open")
        .describe()
        .into_iter()
        .filter(|info| info.role == Role::Label)
        .map(|info| plain(&info.name))
        .collect::<Vec<_>>()
        .join(" / ");
    assert!(said.contains("No such group."), "{said}");
    assert!(
        status(&mut ui, &app).contains("Front page"),
        "{}",
        status(&mut ui, &app)
    );
    assert!(pending(&mut app).is_empty(), "nothing was asked");
    // Cancel leaves it, as Escape does.
    ui.dialog_window()
        .expect("still open")
        .input(Input::press(Key::Escape, Mods::default()));
    settle(&mut ui, &mut app);
    assert!(app.go_to().is_none(), "Escape left it open");
}

#[test]
fn a_pasted_post_address_opens_that_thread() {
    let (mut ui, mut app) = with_posts();
    command(&mut ui, &mut app, Command::GoTo);
    type_words(
        &mut ui,
        &mut app,
        "https://www.reddit.com/r/golang/comments/q9/another/",
    );
    confirm(&mut ui, &mut app);
    assert!(app.go_to().is_none());
    // The thread is asked for by where it is.
    let jobs = app.take_jobs();
    let asked: Vec<Request> = jobs.iter().map(|job| job.request.clone()).collect();
    assert!(
        matches!(
            asked.as_slice(),
            [Request::Comments { group, link, .. }] if group == "golang" && link == "q9"
        ),
        "{asked:?}"
    );
    // And until the answer brings the post, the reading pane has nothing to say
    // about it but that it's on its way (1.9).
    assert!(says(&mut ui, "Loading…"), "{:?}", reading(&mut ui));
    for job in &jobs {
        let (status, body) = said(&job.request);
        app.news(
            &mut ui,
            Reply {
                id: job.id,
                generation: job.generation,
                answer: interpret(&job.request, status, &body),
            },
        );
    }
    settle(&mut ui, &mut app);
    assert!(says(&mut ui, "How to borrow without copying"));
}

#[test]
fn the_server_dialog_opens_when_there_is_no_address() {
    let (mut ui, mut app) = opened();
    assert!(app.server().is_none(), "nothing asked yet");
    app.set_address(&mut ui, None);
    settle(&mut ui, &mut app);
    assert!(app.server().is_some(), "it asks where qoi is (1.11)");
    // The window asks nothing until there is an address.
    assert!(pending(&mut app).is_empty());
}

#[test]
fn connect_keeps_an_address_only_when_something_answers() {
    let (mut ui, mut app) = opened();
    app.set_address(&mut ui, Some("rd.tdf.sh".into()));
    settle(&mut ui, &mut app);
    assert!(app.server().is_none(), "there was an address");
    command(&mut ui, &mut app, Command::Server);
    let dialog = app.server().expect("the dialog is open");
    // It says what it has now, which is what a person would want to correct.
    let field = dialog.field();
    assert_eq!(
        ui.get(field).map(|field| field.text()).unwrap_or_default(),
        "rd.tdf.sh"
    );
    // Connect asks that address whether it answers (1.11).
    confirm(&mut ui, &mut app);
    let jobs = app.take_jobs();
    let asked: Vec<Request> = jobs.iter().map(|job| job.request.clone()).collect();
    assert_eq!(asked, [Request::Health]);
    assert_eq!(app.address(), Some("rd.tdf.sh"));
    // The dialog is still open: it only closes when something answered.
    assert!(app.server().is_some());
    // It says no. The window is back where it was, and the dialog says why.
    app.news(
        &mut ui,
        Reply {
            id: jobs[0].id,
            generation: jobs[0].generation,
            answer: Answer::Failed(Failure::Unreachable),
        },
    );
    settle(&mut ui, &mut app);
    assert!(app.server().is_some(), "it stays open to be changed");
    let said = ui
        .dialog_window()
        .expect("the dialog is open")
        .describe()
        .into_iter()
        .filter(|info| info.role == Role::Label)
        .map(|info| plain(&info.name))
        .collect::<Vec<_>>()
        .join(" / ");
    assert!(said.contains("Can't reach the server"), "{said}");
    // It says yes. The dialog closes and everything is asked again there.
    confirm(&mut ui, &mut app);
    let jobs = app.take_jobs();
    assert_eq!(jobs.len(), 1, "one Health ask");
    app.news(
        &mut ui,
        Reply {
            id: jobs[0].id,
            generation: jobs[0].generation,
            answer: Answer::Health,
        },
    );
    settle(&mut ui, &mut app);
    assert!(app.server().is_none(), "it closed");
    let asked = pending(&mut app);
    assert!(
        asked.contains(&Request::Me) && asked.contains(&Request::Subs),
        "{asked:?}"
    );
}

// --- Search (1.10) ---

/// Whether the search row is being shown: a window with it has a field in it.
fn row_shown(ui: &mut Ui<Headless>) -> bool {
    ui.describe()
        .into_iter()
        .any(|info| info.shown && info.role == Role::TextField)
}

/// `/`, then words, then Enter (1.10).
fn searched(ui: &mut Ui<Headless>, app: &mut App, words: &str) {
    command(ui, app, Command::Search);
    assert!(row_shown(ui), "the row is above the list");
    ui.type_text(words);
    ui.input(Input::press(Key::Enter, Mods::default()));
    settle(ui, app);
}

#[test]
fn a_search_replaces_the_list_and_says_what_it_found() {
    let (mut ui, mut app) = with_posts();
    assert!(!row_shown(&mut ui), "nothing is being searched for");
    searched(&mut ui, &mut app, "borrow");
    // From the Front page there is no one group to search, so it is over all of them.
    let jobs = app.take_jobs();
    let asked: Vec<Request> = jobs.iter().map(|job| job.request.clone()).collect();
    assert!(
        matches!(
            asked.as_slice(),
            [Request::Search { query, group, sort, .. }]
                if query == "borrow" && group.is_none() && *sort == SearchSort::Relevance
        ),
        "{asked:?}"
    );
    // The results are the list now, and the line says what was searched for (1.10).
    for job in &jobs {
        let answer = from_server(&job.request);
        app.news(
            &mut ui,
            Reply {
                id: job.id,
                generation: job.generation,
                answer,
            },
        );
    }
    settle(&mut ui, &mut app);
    let said = status(&mut ui, &app);
    assert!(said.contains("Search \"borrow\""), "{said}");
    assert!(said.contains("3 posts"), "{said}");
    assert_eq!(posts(&mut ui), 3);
}

#[test]
fn a_search_is_limited_to_the_group_it_was_asked_in() {
    let (mut ui, mut app) = with_posts();
    use_row(&mut ui, &mut app, "Groups", "rust");
    server(&mut ui, &mut app);
    searched(&mut ui, &mut app, "borrow");
    let asked = pending(&mut app);
    assert!(
        matches!(
            asked.as_slice(),
            [Request::Search { group: Some(at), .. }] if at == "rust"
        ),
        "{asked:?}"
    );
}

#[test]
fn the_scope_and_the_sort_search_the_same_words_again() {
    let (mut ui, mut app) = with_posts();
    use_row(&mut ui, &mut app, "Groups", "rust");
    server(&mut ui, &mut app);
    searched(&mut ui, &mut app, "borrow");
    app.take_jobs();
    let (_, scope, sort, _) = app.search();
    // All groups, from the second line of the scope (1.10).
    app.handle(&mut ui, Event::RowChosen(scope.into(), 1));
    settle(&mut ui, &mut app);
    let asked = pending(&mut app);
    assert!(
        matches!(
            asked.as_slice(),
            [Request::Search { query, group, .. }] if query == "borrow" && group.is_none()
        ),
        "{asked:?}"
    );
    app.take_jobs();
    // Most comments, from the last line of the sort.
    app.handle(&mut ui, Event::RowChosen(sort.into(), 4));
    settle(&mut ui, &mut app);
    let asked = pending(&mut app);
    assert!(
        matches!(
            asked.as_slice(),
            [Request::Search { sort: SearchSort::Comments, query, .. }] if query == "borrow"
        ),
        "{asked:?}"
    );
}

#[test]
fn closing_the_row_brings_the_list_back_and_asks_for_nothing() {
    let (mut ui, mut app) = with_posts();
    use_row(&mut ui, &mut app, "Groups", "rust");
    server(&mut ui, &mut app);
    let (_, _, _, close) = app.search();
    searched(&mut ui, &mut app, "borrow");
    answering(&mut ui, &mut app, from_server);
    assert!(status(&mut ui, &app).contains("Search \"borrow\""));
    // Escape first closes the row (1.9), and the group's list is back without being
    // asked for again.
    hold(&mut ui, &mut app, Key::Escape, Mods::default());
    assert!(!row_shown(&mut ui), "the row is put away");
    assert!(pending(&mut app).is_empty(), "nothing was asked");
    let said = status(&mut ui, &app);
    assert!(said.contains("rust"), "{said}");
    assert!(!said.contains("Search"), "{said}");
    // The button does the same.
    searched(&mut ui, &mut app, "borrow");
    app.take_jobs();
    app.handle(&mut ui, Event::Activated(close.into()));
    assert!(!row_shown(&mut ui));
    assert!(status(&mut ui, &app).contains("rust"));
}

// --- Find in Thread (1.9) ---

/// Super-F, words, then Enter.
fn found_in(ui: &mut Ui<Headless>, app: &mut App, words: &str) {
    command(ui, app, Command::Find);
    assert!(row_shown(ui), "the field is above the reading pane");
    ui.type_text(words);
    ui.input(Input::press(Key::Enter, Mods::default()));
    settle(ui, app);
}

#[test]
fn finding_in_a_thread_opens_the_comment_the_match_is_behind() {
    let (mut ui, mut app) = with_thread();
    // Every comment with replies is hidden (1.9).
    hold(&mut ui, &mut app, Key::Character('c'), Mods(Mods::SHIFT));
    assert!(
        !says(&mut ui, "Or move it."),
        "a reply is behind its parent"
    );
    // The field finds it anyway, and the page is taken there (1.9).
    found_in(&mut ui, &mut app, "Or move it");
    assert!(says(&mut ui, "Or move it."), "{:?}", reading(&mut ui));
}

#[test]
fn the_find_field_walks_the_matches_and_wraps() {
    let (mut ui, mut app) = with_thread();
    found_in(&mut ui, &mut app, "borrow");
    let (every, at) = app.found();
    // The post's own words and a comment's both say it.
    assert!(every >= 2, "{every} matches");
    assert_eq!(at, Some(0), "Enter goes to the first");
    // Enter again is the next one, and Shift-Enter the previous (1.9).
    hold(&mut ui, &mut app, Key::Enter, Mods::default());
    assert_eq!(app.found().1, Some(1));
    hold(&mut ui, &mut app, Key::Enter, Mods(Mods::SHIFT));
    assert_eq!(app.found().1, Some(0));
    // Past the first there is nothing before it but the last.
    hold(&mut ui, &mut app, Key::Enter, Mods(Mods::SHIFT));
    assert_eq!(app.found().1, Some(every - 1));
}

#[test]
fn a_find_that_matches_nothing_says_nothing() {
    let (mut ui, mut app) = with_thread();
    let before = reading(&mut ui);
    found_in(&mut ui, &mut app, "nothing like this is here");
    assert_eq!(app.found(), (0, None));
    assert_eq!(reading(&mut ui), before, "the page stayed where it was");
}

#[test]
fn escape_leaves_the_find_field_and_the_thread_alone() {
    let (mut ui, mut app) = with_thread();
    found_in(&mut ui, &mut app, "Or move it");
    assert!(says(&mut ui, "Or move it."));
    hold(&mut ui, &mut app, Key::Escape, Mods::default());
    // The field is gone; what it had reached is still on the page (1.9).
    assert!(!row_shown(&mut ui), "the field is put away");
    assert!(says(&mut ui, "Or move it."));
    assert!(app.found().0 == 0, "the matches go with the field");
}

// --- What the program keeps between runs (2.6) ---

#[test]
fn the_window_starts_again_from_what_it_wrote() {
    // One run: a group opened, read ones hidden, a post read, and the group being read
    // by Top (1.5, 1.9). A clock is what says a post was read at a time (2.5).
    let (mut ui, mut app) = with_posts();
    app.set_clock(Some(AFTER));
    use_row(&mut ui, &mut app, "Groups", "rust");
    server(&mut ui, &mut app);
    let (sort, _) = app.sort_row();
    app.handle(&mut ui, Event::RowChosen(sort.into(), 2));
    let asked = server(&mut ui, &mut app);
    assert!(
        asked.contains(&Request::Listing {
            group: "rust".into(),
            sort: Sort::Top,
            t: Top::All,
            after: None
        }),
        "{asked:?}"
    );
    hold(&mut ui, &mut app, Key::Character('h'), Mods::default());
    use_row(&mut ui, &mut app, "Posts", "How to borrow without copying");
    server(&mut ui, &mut app);
    // What the files would hold. These bytes are all the next run is given (2.6).
    let settings = Settings::parse(&app.settings(&mut ui).bytes());
    let read = app.save_read().expect("a post was read");
    assert!(settings.hide_read, "read ones are hidden");
    assert_eq!(settings.group.as_deref(), Some("rust"));
    assert_eq!(settings.sort_of("rust"), Some((Sort::Top, Top::All)));

    // The next run, from those bytes and nothing else.
    let (mut ui, mut app) = opened();
    app.restore(&mut ui, &settings);
    app.load_read(&read);
    let asked = server(&mut ui, &mut app);
    // The same group, read the same way (2.6).
    assert!(
        asked.contains(&Request::Listing {
            group: "rust".into(),
            sort: Sort::Top,
            t: Top::All,
            after: None
        }),
        "{asked:?}"
    );
    let said = status(&mut ui, &app);
    assert!(said.contains("rust"), "{said}");
    // And the post that was read is still known to have been read, so it is still
    // hidden from a list that hides read ones.
    assert_eq!(posts(&mut ui), 2, "{:?}", rows(&mut ui, "Posts"));
}

#[test]
fn a_window_with_nothing_to_read_starts_where_it_was_not_told() {
    // With no files, the person is asked where qoi is before anything else is (1.11).
    let (mut ui, mut app) = opened();
    app.restore(&mut ui, &Settings::default());
    settle(&mut ui, &mut app);
    assert!(app.server().is_some(), "the Server dialog is what asks");
    assert!(
        pending(&mut app).is_empty(),
        "nothing goes out without an address"
    );
    // And with an address but no group, the window waits for the account as it always
    // has, and opens the front page or r/all when it knows (1.4).
    let (mut ui, mut app) = opened();
    app.restore(
        &mut ui,
        &Settings {
            server: Some("rd.tdf.sh".into()),
            ..Default::default()
        },
    );
    // The program asks what it asks at start, whatever the files said (2.6).
    app.start();
    settle(&mut ui, &mut app);
    assert!(app.server().is_none(), "it was told where to ask");
    assert_eq!(app.address(), Some("rd.tdf.sh"));
    let asked = server(&mut ui, &mut app);
    assert!(asked.contains(&Request::Me), "{asked:?}");
}

/// A control of a window, by what it says on it.
fn control(ui: &mut Ui<Headless>, role: Role, words: &str) -> Option<Info> {
    ui.describe()
        .into_iter()
        .find(|info| info.role == role && plain(&info.name) == words)
}

/// What the field of a window holds.
fn held(ui: &mut Ui<Headless>) -> String {
    ui.describe()
        .into_iter()
        .find(|info| info.role == Role::TextField)
        .map(|info| info.value)
        .unwrap_or_default()
}

/// A thread being read, and the reply window `R` opened on the post (1.8).
fn replying() -> (Ui<Headless>, App, Ui<Headless>) {
    replying_at(WIDTH, HEIGHT)
}

/// The same, in a window of a given size, so that a thread has a part out of sight.
fn replying_at(width: u32, height: u32) -> (Ui<Headless>, App, Ui<Headless>) {
    let (mut ui, mut app) = thread_at(width, height);
    read_with_keyboard(&mut ui, &mut app);
    press(&mut ui, &mut app, 'r');
    let child = opening_reply(&mut ui, &mut app, "t3_z1", "seaofbroccoli");
    (ui, app, child)
}

/// The reply window the window just asked for, opened, and its parent checked.
fn opening_reply(ui: &mut Ui<Headless>, app: &mut App, at: &str, by: &str) -> Ui<Headless> {
    let (parent, quote) = app.take_reply().expect("R opens a reply window");
    assert_eq!(parent.id, at);
    assert_eq!(parent.author, by);
    assert!(quote.is_empty(), "nothing was selected");
    app.show_reply(ui, &parent, &quote)
        .expect("the reply window opens")
}

/// Everything the reply window has been given, to the program, as the driver would give
/// it. Typing is what makes Send be there to use, so this is what a person does before
/// they use it (1.8).
fn route(app: &mut App, at: &str, child: &mut Ui<Headless>) {
    loop {
        let event = match child.wait(0).unwrap() {
            Event::Timeout => break,
            event => event,
        };
        app.reply_event(at, child, event);
    }
}

/// What an answer said, given to the window it was about (1.8). The program hears the
/// answer; the window is a window of its own and is told when it's next drawn.
fn refresh(app: &mut App, at: &str, child: &mut Ui<Headless>) {
    app.reply_refresh(at, child);
    child.frame().unwrap();
}

/// Send, as the person using it would.
fn send_reply(app: &mut App, at: &str, child: &mut Ui<Headless>) {
    let (_, send) = app.reply_controls(at).expect("the window is open");
    app.reply_event(at, child, Event::Activated(AnyId::from(send)));
    child.frame().unwrap();
}

#[test]
fn a_reply_asks_once_and_waits_for_the_answer() {
    // A short window, so that the comment that arrives is out of sight until the reading
    // pane comes down to it (1.8).
    let (mut ui, mut app, mut child) = replying_at(WIDTH, DESKTOP_SHORTEST);
    // Nothing to send yet, so the button isn't there to use (1.8).
    assert!(
        !control(&mut child, Role::Button, "Send").is_some_and(|info| info.enabled),
        "an empty reply can't be sent"
    );
    child.type_text("Thanks.");
    child.frame().unwrap();
    route(&mut app, "t3_z1", &mut child);
    assert!(control(&mut child, Role::Button, "Send").is_some_and(|info| info.enabled));
    send_reply(&mut app, "t3_z1", &mut child);
    // While it's on its way the button says so (1.8).
    let sending = control(&mut child, Role::Button, "Sending…").expect("it says what it's doing");
    assert!(!sending.enabled);
    // Using Send again asks for nothing: a send is never repeated by itself (1.8).
    send_reply(&mut app, "t3_z1", &mut child);
    let asked = answering(&mut ui, &mut app, from_server);
    assert!(
        matches!(asked.as_slice(), [Request::Comment { parent, text }]
            if parent == "t3_z1" && text == "Thanks."),
        "{asked:?}"
    );
    // It worked: the window is done with, and the words are in the thread (1.8).
    assert_eq!(app.take_close_replies(), vec!["t3_z1".to_string()]);
    assert!(app.open_replies().is_empty());
    let lines = reading(&mut ui);
    let at = lines
        .iter()
        .position(|line| line.starts_with("u/dross"))
        .expect("the new comment is in the thread");
    assert!(lines[at + 1].contains("Thanks."), "{lines:?}");
    // It is the comment commands act on, and the reading pane came down to it (1.8).
    assert!(place(&mut ui).0 > 0, "the reading pane moved to it");
}

#[test]
fn a_reply_that_was_refused_stays_and_says_why() {
    let (mut ui, mut app, mut child) = replying();
    child.type_text("Thanks.");
    child.frame().unwrap();
    route(&mut app, "t3_z1", &mut child);
    refused(true);
    send_reply(&mut app, "t3_z1", &mut child);
    let asked = answering(&mut ui, &mut app, from_server);
    refused(false);
    refresh(&mut app, "t3_z1", &mut child);
    assert!(
        matches!(asked.as_slice(), [Request::Comment { .. }]),
        "{asked:?}"
    );
    // The window stays with the words as they were, and says Reddit's own reason (1.8).
    assert!(app.take_close_replies().is_empty());
    assert_eq!(held(&mut child), "Thanks.");
    assert!(
        control(&mut child, Role::Label, "that comment was deleted").is_some(),
        "the reason is said above the buttons"
    );
    // Send is Send again, and nothing has been asked since (1.8).
    let send = control(&mut child, Role::Button, "Send").expect("the button is itself again");
    assert!(send.enabled);
    assert!(app.take_jobs().is_empty());
    // The status line says it too, and the thread is as it was (1.11).
    let said = status(&mut ui, &app);
    assert!(said.contains("that comment was deleted"), "{said}");
    assert!(!reading(&mut ui).iter().any(|line| line == "Thanks."));
}

#[test]
fn a_reply_closed_with_words_in_it_comes_back_for_the_same_thing() {
    let (mut ui, mut app, mut child) = replying();
    child.type_text("Half written.");
    child.frame().unwrap();
    // Closing it keeps the words for that parent (1.8).
    app.reply_event("t3_z1", &mut child, Event::CloseRequested);
    assert!(app.open_replies().is_empty());
    let said = app.save_drafts().expect("there's something to keep");
    assert!(said.contains("Half written."), "{said}");
    app.drafts_saved();
    assert!(app.save_drafts().is_none(), "it was written down");
    // Reply on the same thing opens with them again (1.8).
    press(&mut ui, &mut app, 'r');
    let mut again = opening_reply(&mut ui, &mut app, "t3_z1", "seaofbroccoli");
    assert_eq!(held(&mut again), "Half written.");
    // Emptying the field and closing takes the draft away (1.8).
    let (field, _) = app.reply_controls("t3_z1").expect("the window is open");
    again.update(field, |pane, cx| pane.set_text(cx, ""));
    let at = AnyId::from(field);
    app.reply_event("t3_z1", &mut again, Event::Changed(at));
    app.reply_event("t3_z1", &mut again, Event::CloseRequested);
    let said = app
        .save_drafts()
        .expect("the file has to say it isn't there");
    assert!(!said.contains("Half written."), "{said}");
}

#[test]
fn a_reply_answers_the_comment_that_is_current() {
    let (mut ui, mut app) = with_thread();
    read_with_keyboard(&mut ui, &mut app);
    // J makes the first comment the one being answered (1.6, 1.8).
    press(&mut ui, &mut app, 'j');
    press(&mut ui, &mut app, 'r');
    let (parent, quote) = app.take_reply().expect("R opens a reply window");
    assert_eq!(parent.id, "t1_c1");
    assert_eq!(parent.author, "seaofbroccoli");
    assert!(quote.is_empty());
}

#[test]
fn what_was_selected_is_quoted_line_by_line() {
    // Quoted with `> ` on each line and a blank line after, so the answer starts on its
    // own (1.8).
    assert_eq!(
        window::reply::quoted("Borrow it.\nOr move it."),
        "> Borrow it.\n> Or move it.\n\n"
    );
    // Nothing selected is nothing quoted, not a window that starts with a blank line.
    assert_eq!(window::reply::quoted(""), "");
    // One line is still quoted, and still followed by the blank line.
    assert_eq!(window::reply::quoted("One line."), "> One line.\n\n");
}

/// A menu line by its number, as the bar would send it.
fn number(ui: &mut Ui<Headless>, app: &mut App, at: u32) {
    app.handle(ui, Event::Command(at));
    settle(ui, app);
}

#[test]
fn choosing_an_account_asks_for_it_and_asks_again_what_it_changes() {
    let (mut ui, mut app) = opened();
    app.start();
    settle(&mut ui, &mut app);
    let asked = server(&mut ui, &mut app);
    // Who is signed in, what they're subscribed to, and which accounts there are (1.4, 1.11).
    assert_eq!(asked, [Request::Me, Request::Subs, Request::Accounts]);
    // What being signed in opens is asked for as well; that's over with before the
    // person gets to the menu.
    assert!(app.take_jobs().iter().any(|job| job.request
        == Request::Listing {
            group: "front".to_string(),
            sort: Sort::Best,
            t: Top::All,
            after: None
        }));
    // The File menu's Account line is built from what qoi said; the second of its two
    // accounts is the one the menu's number stands for (1.11).
    number(&mut ui, &mut app, window::keys::ACCOUNT_FIRST + 2);
    let asked = app.take_jobs();
    assert!(
        matches!(asked.as_slice(), [job] if matches!(
            &job.request,
            Request::SelectAccount { name } if name == "alt"        )),
        "{:?}",
        asked.iter().map(|job| &job.request).collect::<Vec<_>>()
    );
    // qoi answers with the accounts again, which is what says it worked; and what the
    // other account would answer about who they are and what they read is asked again.
    let job = asked.into_iter().next().unwrap();
    app.news(
        &mut ui,
        Reply {
            id: job.id,
            generation: job.generation,
            answer: from_server(&job.request),
        },
    );
    settle(&mut ui, &mut app);
    let again = app.take_jobs();
    let asked: Vec<&Request> = again.iter().map(|job| &job.request).collect();
    assert!(asked.contains(&&Request::Me), "{asked:?}");
    assert!(asked.contains(&&Request::Subs), "{asked:?}");
    // And what the person was looking at is asked again at the new account (1.11).
    assert!(
        asked.contains(&&Request::Listing {
            group: "front".to_string(),
            sort: Sort::Best,
            t: Top::All,
            after: None
        }),
        "{asked:?}"
    );
    // Choosing the account that is already being used asks for nothing: it is what the
    // window already writes as (1.11).
    number(&mut ui, &mut app, window::keys::ACCOUNT_FIRST + 2);
    let again = app.take_jobs();
    assert!(
        again.is_empty(),
        "nothing was asked for the same account: {:?}",
        again.iter().map(|job| &job.request).collect::<Vec<_>>()
    );
}

#[test]
fn nobody_signed_in_reads_but_writes_nothing() {
    // The same window with no account: every command that would change something
    // somewhere else is drawn as one that can't be used (1.8), and none of them does
    // anything when it's reached anyway.
    let (mut ui, mut app) = opened();
    app.start();
    settle(&mut ui, &mut app);
    let jobs = app.take_jobs();
    for job in jobs {
        let json = |value: Value| value.to_string().into_bytes();
        let (status, body) = match &job.request {
            Request::Me => (200, fixture("me-anon.json").to_string().into_bytes()),
            Request::Accounts => (200, json(json!({ "accounts": [] }))),
            _ => (200, fixture("subs.json").to_string().into_bytes()),
        };
        let answer = interpret(&job.request, status, &body);
        app.news(
            &mut ui,
            Reply {
                id: job.id,
                generation: job.generation,
                answer,
            },
        );
    }
    settle(&mut ui, &mut app);
    // Reading is open: what everyone reads can be opened and read.
    use_row(&mut ui, &mut app, "Groups", "All");
    answering(&mut ui, &mut app, from_server);
    // The same state that says what the window asks also says which lines are drawn as
    // unusable (1.9), and that is one function both the menu and the toolbar read.
    let open = menus::Open {
        thread: false,
        group: true,
        hide_read: false,
        zoom: false,
        signed_in: false,
        subscribable: false,
    };
    for command in [
        Command::NewPost,
        Command::Subscribe,
        Command::Reply,
        Command::Upvote,
    ] {
        assert!(
            !menus::allowed(command, &open),
            "{:?} needs an account",
            command
        );
    }
    // Reading is unaffected: what's there to read is still there to read.
    assert!(menus::allowed(Command::Search, &open));
    assert!(menus::allowed(Command::MarkRead, &open));
    // And none of them asks for anything when reached by its number anyway.
    number(&mut ui, &mut app, Command::NewPost.command());
    number(&mut ui, &mut app, Command::Subscribe.command());
    number(&mut ui, &mut app, Command::Reply.command());
    number(&mut ui, &mut app, Command::Upvote.command());
    assert!(app.take_jobs().is_empty(), "nothing was asked");
    assert!(app.open_replies().is_empty(), "and no window was opened");
}
// --- the toolbar and the widths the window promises (1.3) ---

/// The window's own buttons, in the order they are drawn. The toolbar is the only thing
/// in the window that adds any, so this is the toolbar.
fn toolbar(ui: &mut Ui<Headless>) -> Vec<Info> {
    ui.describe()
        .into_iter()
        .filter(|info| info.role == Role::Button && info.shown)
        .collect()
}

#[test]
fn the_groups_pane_is_the_width_the_window_promises() {
    let (mut ui, mut app) = opened();
    settle(&mut ui, &mut app);
    // 170 of groups, as 1.3 measures it — the bar is drawn after that, not out of it.
    assert_eq!(app.groups_width(&ui), 170);
    // And a frame later, with the groups and the list filled in, still the same.
    settle(&mut ui, &mut app);
    assert_eq!(app.groups_width(&ui), 170);
}

#[test]
fn a_toolbar_button_is_the_same_command_as_its_line_in_the_menu() {
    let (mut ui, mut app) = with_thread();
    in_posts(&mut ui, &mut app);
    let names: Vec<String> = toolbar(&mut ui)
        .iter()
        .map(|row| plain(&row.name))
        .collect();
    // What 1.3 draws, in that order, with the words of the menu lines they are (1.9).
    assert_eq!(
        names,
        [
            "Get New Posts",
            "New Post…",
            "Reply…",
            "Upvote",
            "Downvote",
            "Next Unread Post"
        ]
    );
    // Using one is the same as its key, and nothing else. The post this window has open
    // is one the server says was already upvoted, so the first press takes the vote back
    // and the next puts it on again — the same two steps the U key takes (1.8, 1.9).
    let up = toolbar(&mut ui)
        .into_iter()
        .find(|row| plain(&row.name) == "Upvote")
        .expect("the toolbar has an upvote");
    for want in [Vote::None, Vote::Up] {
        ui.invoke(up.id, Action::Activate);
        settle(&mut ui, &mut app);
        let asked = app.take_jobs();
        assert!(
            asked.iter().any(|job| matches!(&job.request, Request::Vote { id, dir } if id == "t3_z1" && *dir == want)),
            "{want:?}: {:?}",
            asked.iter().map(|job| &job.request).collect::<Vec<_>>()
        );
        // The vote reaching the server is what changes the post, so say it answered.
        for job in asked {
            if matches!(job.request, Request::Vote { .. }) {
                app.news(
                    &mut ui,
                    Reply {
                        id: job.id,
                        generation: job.generation,
                        answer: Answer::Wrote(Box::new(api::Write::Done { made: None })),
                    },
                );
            }
        }
        settle(&mut ui, &mut app);
    }
}

#[test]
fn a_toolbar_button_is_usable_exactly_when_its_menu_line_is() {
    let (mut ui, _app) = with_posts();
    // Nothing is open: what would act on a group is asked for by the group's rows, and
    // what would act on a post is not usable yet (1.9) — the button says the same.
    let unusable = |ui: &mut Ui<Headless>, words: &str| {
        toolbar(ui)
            .iter()
            .find(|row| plain(&row.name) == words)
            .is_some_and(|row| !row.enabled)
    };
    assert!(unusable(&mut ui, "Reply…"), "nothing is being answered");
    assert!(unusable(&mut ui, "Upvote"), "nothing is voted on");
    assert!(
        !unusable(&mut ui, "Get New Posts"),
        "a group is open, so what asks it is"
    );
}

// --- what's chosen is what's read (1.5) ---

/// The window's loop waking with nothing else happening, `times` over: what a held key
/// and a single press are told apart by. The program's own loop does this every few
/// tens of milliseconds; `settle` stops at the first one, which is the point of it.
fn quiet(ui: &mut Ui<Headless>, app: &mut App, times: usize) {
    for _ in 0..times {
        let now = ui.backend().clock;
        loop {
            match ui.wait(now).unwrap() {
                Event::Timeout => {
                    app.handle(ui, Event::Timeout);
                    break;
                }
                event => app.handle(ui, event),
            }
        }
    }
    settle(ui, app);
}

#[test]
fn what_the_arrows_land_on_is_what_gets_read() {
    let (mut ui, mut app) = with_posts();
    // Landing on a row is not yet reading it: someone holding the key is still moving.
    choose(&mut ui, &mut app, "Posts", "A parser in 400 lines");
    assert!(app.take_jobs().is_empty(), "a moment hasn't gone by yet");
    // The moment goes by, and that post is read: its comments are asked for, which is
    // what showing a thread means (1.6).
    quiet(&mut ui, &mut app, 6);
    let asked = app.take_jobs();
    assert!(
        asked
            .iter()
            .any(|job| matches!(&job.request, Request::Comments { link, .. } if link == "z2")),
        "{:?}",
        asked.iter().map(|job| &job.request).collect::<Vec<_>>()
    );
}

#[test]
fn holding_the_key_down_asks_for_the_last_row_and_no_other() {
    let (mut ui, mut app) = with_posts();
    // Walked over three rows without pausing on any of them.
    for title in [
        "How to borrow without copying",
        "A parser in 400 lines",
        "Two days with the D700",
    ] {
        choose(&mut ui, &mut app, "Posts", title);
    }
    assert!(app.take_jobs().is_empty(), "nothing was asked on the way");
    quiet(&mut ui, &mut app, 6);
    let asked = app.take_jobs();
    // One thread, and it's the row the key stopped on (1.5).
    let comments: Vec<&str> = asked
        .iter()
        .filter_map(|job| match &job.request {
            Request::Comments { link, .. } => Some(link.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(comments, ["z3"]);
}

#[test]
fn a_click_reads_at_once_and_a_row_already_open_is_not_asked_again() {
    let (mut ui, mut app) = with_posts();
    // A click is a decision, not a step on the way: no waiting (1.5).
    use_row(&mut ui, &mut app, "Posts", "A parser in 400 lines");
    let asked = server(&mut ui, &mut app);
    assert!(
        asked.iter().any(|request| matches!(
            request,
            Request::Comments { link, .. } if link == "z2"
        )),
        "{asked:?}"
    );
    // Landing on it again — with the keys, or because the list came back and put the
    // selection where it was — asks for the same thread over again in no way.
    choose(&mut ui, &mut app, "Posts", "A parser in 400 lines");
    quiet(&mut ui, &mut app, 8);
    assert!(app.take_jobs().is_empty(), "it is already what's open");
}

#[test]
fn a_group_comes_up_reading_what_it_landed_on() {
    let (mut ui, mut app) = opened();
    // Opening a group selects its first post (1.5); it used to only look like it did,
    // and the reading pane stayed empty until a second click.
    choose(&mut ui, &mut app, "Groups", "All");
    let asked = server(&mut ui, &mut app);
    assert!(
        asked
            .iter()
            .any(|request| matches!(request, Request::Listing { .. })),
        "{asked:?}"
    );
    assert!(app.take_jobs().is_empty(), "the moment hasn't gone by yet");
    // The moment goes by: the post it is sitting on is read, with its comments (1.6).
    quiet(&mut ui, &mut app, 6);
    let asked = app.take_jobs();
    assert!(
        asked
            .iter()
            .any(|job| matches!(&job.request, Request::Comments { link, .. } if link == "z1")),
        "{:?}",
        asked.iter().map(|job| &job.request).collect::<Vec<_>>()
    );
}

// --- a small window (1.13) ---

/// A phone in portrait, which is the shape the small layout is drawn for. Nothing here
/// asks what machine it is on: the size is the only thing that decides (1.13).
const PHONE: u32 = 360;
const PHONE_TALL: u32 = 732;

/// A small window with an account. The front page is what a window with an account opens
/// on, so its posts page is what the person is looking at (1.4, 1.13).
fn small() -> (Ui<Headless>, App) {
    signed_in_at(PHONE, PHONE_TALL)
}

/// A list by name, whether or not it's showing. The small layout keeps the pages a person
/// isn't on rather than tearing them down, so a test asks about both.
fn listed(ui: &mut Ui<Headless>, name: &str) -> Option<Info> {
    ui.describe()
        .into_iter()
        .find(|info| info.role == Role::List && info.name == name)
}

fn showing(ui: &mut Ui<Headless>, name: &str) -> bool {
    listed(ui, name).is_some_and(|at| at.shown)
}

/// The thumb bar's targets (1.13): the window's own buttons that aren't the top bar's
/// Back and Menu, which are the same kind of thing but belong to the bar above.
fn thumb_bar(ui: &mut Ui<Headless>) -> Vec<Info> {
    toolbar(ui)
        .into_iter()
        .filter(|at| {
            let said = plain(&at.name);
            said != "Back" && said != "Menu"
        })
        .collect()
}

/// A button the person can see and press.
fn button(ui: &mut Ui<Headless>, words: &str) -> Option<Info> {
    control(ui, Role::Button, words).filter(|at| at.shown)
}

/// Presses a button the window has, by what it says.
fn press_button(ui: &mut Ui<Headless>, app: &mut App, words: &str) {
    let at = button(ui, words).unwrap_or_else(|| panic!("there's a {words} button"));
    app.handle(ui, Event::Activated(at.id));
    settle(ui, app);
}

/// Gives the window a new size, as the seat does when a phone is turned or a window is
/// dragged. The window hears it as one event and changes what it shows (1.13).
fn resized(ui: &mut Ui<Headless>, app: &mut App, width: u32, height: u32) {
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::Resize { width, height });
    settle(ui, app);
}

/// What the bar across the top says about where the person is.
fn named_in_bar(ui: &mut Ui<Headless>, words: &str) -> bool {
    control(ui, Role::Label, words).is_some_and(|at| at.shown)
}

#[test]
fn a_small_window_shows_one_page_at_a_time() {
    let (mut ui, _) = small();
    // The front page is what it opened on, so the posts page is what's showing, and the
    // groups page is there but not drawn (1.13).
    assert!(showing(&mut ui, "Posts"), "the posts page is showing");
    assert!(
        listed(&mut ui, "Groups").is_some_and(|at| !at.shown),
        "the groups page is not"
    );
    // There's no menu bar: the top bar's button and the thumb bar are how anything is
    // asked for here.
    assert!(
        ui.describe()
            .into_iter()
            .all(|at| at.role != Role::MenuBar || !at.shown),
        "a small window has no menu bar"
    );
    // The top bar: back from here, the page's name, and the menu.
    assert!(button(&mut ui, "Back").is_some(), "back from the posts");
    assert!(button(&mut ui, "Menu").is_some(), "the menu is asked for");
    // The thumb bar, in the order 1.13 gives it, with the words of the menu lines each
    // one is (1.9).
    let names: Vec<String> = thumb_bar(&mut ui)
        .iter()
        .map(|at| plain(&at.name))
        .collect();
    assert_eq!(
        names,
        ["Get New Posts", "Search…", "Sort", "Next Unread Post"]
    );
    // And the rows are thumb-sized, not the two lines a desktop list packs in.
    let tall = ui
        .describe()
        .into_iter()
        .find(|at| at.role == Role::List && at.name == "Posts")
        .expect("the posts are listed");
    assert!(
        tall.items.iter().all(|row| row.rect.h >= 56),
        "a row is something a thumb can hit"
    );
}

#[test]
fn back_on_a_small_window_returns_to_the_page_under_this_one() {
    let (mut ui, mut app) = small();
    // The groups page, from the posts page.
    press_button(&mut ui, &mut app, "Back");
    assert!(showing(&mut ui, "Groups"), "the groups are showing");
    assert!(
        listed(&mut ui, "Posts").is_some_and(|at| !at.shown),
        "the posts are not"
    );
    // The program's own name is what the bar says when the person is on the list of
    // groups, and there's nowhere further back to go (1.13).
    assert!(
        named_in_bar(&mut ui, "Rag"),
        "the bar says what the window is"
    );
    assert!(
        button(&mut ui, "Back").is_none(),
        "Groups is the first page"
    );
    // And no thumb bar: a group list asks for nothing at the bottom of the window.
    let names: Vec<String> = thumb_bar(&mut ui)
        .iter()
        .map(|at| plain(&at.name))
        .collect();
    assert!(names.is_empty(), "{names:?}");
    // Into a group, and it's the group's posts, named for the group.
    use_row(&mut ui, &mut app, "Groups", "rust");
    assert!(
        showing(&mut ui, "Posts"),
        "opening a group is going to its posts"
    );
    assert!(
        listed(&mut ui, "Groups").is_some_and(|at| !at.shown),
        "and not staying where the person was"
    );
    // Back again, and the window is where it was.
    press_button(&mut ui, &mut app, "Back");
    assert!(showing(&mut ui, "Groups"), "back to the groups");
}

#[test]
fn a_small_window_says_what_went_wrong_and_how_to_answer_it() {
    let (mut ui, mut app) = signed_in_at(PHONE, PHONE_TALL);
    // The front page comes back with nothing answering.
    let jobs = app.take_jobs();
    for job in jobs {
        let answer = if matches!(job.request, Request::Listing { .. }) {
            Answer::Failed(Failure::Unreachable)
        } else {
            let (status, body) = said(&job.request);
            interpret(&job.request, status, &body)
        };
        app.news(
            &mut ui,
            Reply {
                id: job.id,
                generation: job.generation,
                answer,
            },
        );
    }
    settle(&mut ui, &mut app);
    // There's no status line at the bottom of a small window (1.13): what went wrong is
    // said under the top bar, with the one thing to do about it.
    let said = status(&mut ui, &app);
    assert_eq!(said, "Can't reach the server. Try again.");
    assert!(
        button(&mut ui, "Try again").is_some(),
        "and it can be asked again"
    );
    press_button(&mut ui, &mut app, "Try again");
    assert!(
        matches!(
            pending(&mut app).as_slice(),
            [Request::Listing { group, after: None, .. }] if group == "front"
        ),
        "the same place is asked for"
    );
}

#[test]
fn a_small_window_opens_the_same_menus_the_menu_bar_is() {
    // The top bar's button isn't a new set of commands: it opens the table's own lines,
    // under the names the desktop window's menu bar files them under (1.13, 1.9). What
    // each page carries is tested a level above this, where it is decided.
    let (mut ui, mut app) = small();
    press_button(&mut ui, &mut app, "Menu");
    let opened = ui
        .describe()
        .into_iter()
        .find(|at| at.role == Role::Menu)
        .expect("the top bar's button opens a menu");
    let titles: Vec<String> = opened
        .items
        .iter()
        .map(|line| plain(&line.name).replace("&&", "&"))
        .collect();
    assert_eq!(
        titles,
        ["File", "Edit", "View", "Group", "Post", "Help"],
        "the same menus, in the same order"
    );
    // A menu is only a way of asking: what's on the way is what was on the way before,
    // and the front page is answered as it would otherwise have been (1.9).
    let asked = server(&mut ui, &mut app);
    assert!(
        matches!(asked.as_slice(), [Request::Listing { group, .. }] if group == "front"),
        "{asked:?}"
    );
}

#[test]
fn a_thread_page_asks_for_what_a_thread_needs() {
    let (mut ui, mut app) = thread_at(PHONE, PHONE_TALL);
    let names: Vec<String> = thumb_bar(&mut ui)
        .iter()
        .map(|at| plain(&at.name))
        .collect();
    assert_eq!(names, ["Upvote", "Downvote", "Reply…", "Next Unread Post"]);
    // Back from a thread is its group's posts, not the history of places (1.13).
    press_button(&mut ui, &mut app, "Back");
    assert!(showing(&mut ui, "Posts"));
    assert!(
        listed(&mut ui, "Groups").is_some_and(|at| !at.shown),
        "one back is one page"
    );
}

#[test]
fn a_window_that_grows_gets_its_panes_back() {
    // With the front page read, so that there is a list to lose.
    let (mut ui, mut app) = posts_at(PHONE, PHONE_TALL);
    // A window dragged wide is the desktop window again: the panes are there together and
    // the menu bar is back (1.13). Nothing about what was being read is lost.
    resized(&mut ui, &mut app, WIDTH, HEIGHT);
    assert!(showing(&mut ui, "Groups"), "both panes at once");
    assert!(showing(&mut ui, "Posts"), "both panes at once");
    assert!(
        ui.describe()
            .into_iter()
            .any(|at| at.role == Role::MenuBar && at.shown),
        "the menu bar is back"
    );
    assert!(button(&mut ui, "Menu").is_none(), "the top bar is gone");
    // Turned small again, it is one page again, and still the same list.
    resized(&mut ui, &mut app, PHONE, PHONE_TALL);
    assert!(showing(&mut ui, "Posts"));
    assert!(
        listed(&mut ui, "Groups").is_some_and(|at| !at.shown),
        "one page at a time again"
    );
    assert!(shown(&mut ui, "Posts", "How to borrow without copying"));
}

#[test]
fn a_small_window_keeps_what_it_says_inside_itself() {
    // A longer language and a direction the other way are the two things that push words
    // out of a bar (1.13). Nothing here is about which words are said, and nothing looks
    // for a particular word: it's that whatever the words are, the window keeps them to
    // itself and still leaves a thumb something to aim at.
    for language in ["en", "en-XA", "ar-XB"] {
        let (mut ui, mut app) = opened_in(PHONE, PHONE_TALL, language);
        app.start();
        settle(&mut ui, &mut app);
        server(&mut ui, &mut app);
        // The front page's posts, so that there are lines of someone else's words in it.
        server(&mut ui, &mut app);
        let out: Vec<String> = ui
            .describe()
            .into_iter()
            .filter(|at| at.shown)
            .filter(|at| {
                let (x, y) = (at.rect.x as i64, at.rect.y as i64);
                let (w, h) = (at.rect.w as i64, at.rect.h as i64);
                x < 0 || y < 0 || x + w > PHONE as i64 || y + h > PHONE_TALL as i64
            })
            .map(|at| format!("{:?} {:?} {:?}", at.role, at.name, at.rect))
            .collect();
        assert!(
            out.is_empty(),
            "{language}: says something outside itself: {out:?}"
        );
        // Every target the person can press is a thumb's target, however long the word
        // beside it is (1.13).
        let thin: Vec<String> = ui
            .describe()
            .into_iter()
            .filter(|at| at.shown && at.role == Role::Button)
            .filter(|at| at.rect.w < 44 || at.rect.h < 44)
            .map(|at| format!("{:?} {:?}", at.name, at.rect))
            .collect();
        assert!(
            thin.is_empty(),
            "{language}: a target a thumb can't hit: {thin:?}"
        );
        // And the window is still itself: there are posts there to read. By role and
        // rows, not by name, since the name is what the language changes.
        assert!(
            ui.describe()
                .into_iter()
                .any(|at| at.shown && at.role == Role::List && !at.items.is_empty()),
            "{language}: the posts are showing"
        );
    }
}

/// Go to Group on a phone is a page of the window, not a second one (1.13): the same
/// asking, with the window's own Back as the way out.
#[test]
fn going_to_a_group_on_a_phone_is_a_page_of_the_window() {
    let (mut ui, mut app) = small();
    command(&mut ui, &mut app, Command::GoTo);
    // The phone has one window, and nothing opened beside it.
    assert!(
        app.dialogs().is_empty(),
        "a phone window opens nothing beside it"
    );
    assert!(app.go_to().is_none(), "the asking is not a dialog here");
    let field = app.go_to_field().expect("the page asks for a name");
    // The page says what it is for, in the bar the window already has.
    assert!(
        ui.describe()
            .iter()
            .any(|at| at.shown && at.name == "Go to Group"),
        "the top bar says which page this is"
    );
    // A name that isn't one is said on the page, and the words stay to be corrected.
    types(&mut ui, &mut app, "r/not a group");
    app.handle(&mut ui, Event::Submitted(field.into()));
    assert!(
        app.go_to_field().is_some(),
        "the page stays when the name isn't one"
    );
    assert!(
        ui.describe()
            .iter()
            .any(|at| at.shown && at.name == "No such group."),
        "the page says why nothing happened"
    );
    // A name that is one opens it, and the page is behind — the same as Back would have
    // done, and the group's list is what's showing.
    types(&mut ui, &mut app, "r/golang");
    app.handle(&mut ui, Event::Submitted(field.into()));
    settle(&mut ui, &mut app);
    assert!(
        app.go_to_field().is_none(),
        "the page is behind once the name is said"
    );
    assert!(showing(&mut ui, "Posts"), "the group's posts are showing");
    let asked = server(&mut ui, &mut app);
    assert!(
        asked
            .iter()
            .any(|at| matches!(at, Request::Listing { group, .. } if group == "golang")),
        "the group asked for is the one named: {asked:?}"
    );
}

/// Server on a phone is a page of the window, not a second one (1.13) — and it keeps the
/// rule 1.11 has, that an address is only kept once something answers there.
#[test]
fn connecting_to_a_server_on_a_phone_is_a_page_of_the_window() {
    let (mut ui, mut app) = small();
    app.set_address(&mut ui, Some("rd.tdf.sh".into()));
    settle(&mut ui, &mut app);
    // What the window asks for before any of this is not part of the asking.
    app.take_jobs();
    command(&mut ui, &mut app, Command::Server);
    assert!(
        app.dialogs().is_empty(),
        "a phone window opens nothing beside it"
    );
    assert!(app.server().is_none(), "the asking is not a dialog here");
    let field = app.server_field().expect("the page asks for an address");
    assert!(
        ui.describe()
            .iter()
            .any(|at| at.shown && at.name == "Server"),
        "the top bar says which page this is"
    );
    // It says what it has now, which is what a person would want to correct (1.11).
    assert_eq!(
        ui.get(field).map(|field| field.text()).unwrap_or_default(),
        "rd.tdf.sh"
    );
    // An address that can't be one is said on the page, which stays.
    ui.update(field, |field, cx| field.set_text(cx, ""));
    types(&mut ui, &mut app, "no dots here");
    app.handle(&mut ui, Event::Submitted(field.into()));
    assert!(
        app.server_field().is_some(),
        "the page stays when there's no address"
    );
    // Connect asks that address whether it answers, and the page waits for the answer.
    ui.update(field, |field, cx| field.set_text(cx, ""));
    types(&mut ui, &mut app, "qoi.example");
    app.handle(&mut ui, Event::Submitted(field.into()));
    let jobs = app.take_jobs();
    let asked: Vec<Request> = jobs.iter().map(|job| job.request.clone()).collect();
    assert_eq!(asked, [Request::Health]);
    assert!(
        app.server_field().is_some(),
        "the page waits: nothing is kept yet"
    );
    // It says no. The address is given back and the page says why (1.11).
    app.news(
        &mut ui,
        Reply {
            id: jobs[0].id,
            generation: jobs[0].generation,
            answer: Answer::Failed(Failure::Unreachable),
        },
    );
    settle(&mut ui, &mut app);
    assert!(app.server_field().is_some(), "the page stays to be changed");
    assert_eq!(app.address(), Some("rd.tdf.sh"), "the old address is back");
    let said = ui
        .describe()
        .into_iter()
        .filter(|info| info.shown && info.role == Role::Label)
        .map(|info| info.name.clone())
        .collect::<Vec<_>>()
        .join(" / ");
    assert!(said.contains("Can't reach the server"), "{said}");
    // It says yes. The page is left, and everything is asked again there (1.11).
    app.handle(&mut ui, Event::Submitted(field.into()));
    let jobs = app.take_jobs();
    assert_eq!(jobs.len(), 1, "one Health ask");
    app.news(
        &mut ui,
        Reply {
            id: jobs[0].id,
            generation: jobs[0].generation,
            answer: Answer::Health,
        },
    );
    settle(&mut ui, &mut app);
    assert!(
        app.server_field().is_none(),
        "an address that answered is a reason to leave the page"
    );
    assert_eq!(app.address(), Some("qoi.example"));
}

/// Typing into the page that's showing, as a person would: the field has the focus, and
/// this is what a keyboard on the phone sends it (1.13).
fn types(ui: &mut Ui<Headless>, app: &mut App, words: &str) {
    ui.type_text(words);
    settle(ui, app);
}

/// What of an open dialog reaches past `room`. A dialog's controls are in the dialog's own
/// tree, which is why the toolkit will say them out (2.9).
fn past_the_edge(ui: &mut Ui<Headless>, at: u32, room: u32) -> Vec<(Role, i32, u32)> {
    ui.describe_dialog(at)
        .into_iter()
        .filter(|info| info.shown && info.rect.x.max(0) as u32 + info.rect.w > room)
        .map(|info| (info.role, info.rect.x, info.rect.w))
        .collect()
}

#[test]
fn a_dialog_on_a_phone_is_a_window_the_phone_has_room_for() {
    // 6T portrait: the app's window is 348x680 of a 360x780 screen. What the small layout
    // opens is a window the screen has, with nothing of it past the edge — the same rule
    // 1.13 holds the page to, for the things that aren't a page. Go to Group and Server are
    // pages of the window now, and are tested as pages; the address of a picture is still a
    // dialog, which is what this drives.
    let (mut ui, mut app) = posts_at(PHONE, PHONE_TALL);
    ui.backend_mut().screen = Some((PHONE, 780));
    carrying(
        preview("https://preview.redd.it/not-a-picture.jpg", 640, 480),
        false,
    );
    use_row(&mut ui, &mut app, "Posts", "How to borrow without copying");
    answering(&mut ui, &mut app, from_server);
    // The picture is asked for once the thread is open, and what answers it is the fallback
    // that carries the address (1.7).
    answering(&mut ui, &mut app, from_server);
    click_words(&mut ui, &mut app, "Link");
    let open = app.dialogs();
    let one = *open
        .first()
        .expect("the address of a picture opens a dialog");
    let past = past_the_edge(&mut ui, one, PHONE);
    assert!(
        past.is_empty(),
        "the address opened something past the phone's edge: {past:?}"
    );
    // What a thumb answers with is a thumb's size, as every other target on a phone is.
    let targets = ui
        .describe_dialog(one)
        .into_iter()
        .filter(|info| info.shown && info.role == Role::Button)
        .map(|info| info.rect.h)
        .collect::<Vec<_>>();
    assert!(
        !targets.is_empty(),
        "the address has the button it closes with"
    );
    assert!(
        targets
            .iter()
            .all(|tall| *tall >= oscar_rag::window::page::TARGET),
        "the address opened buttons a thumb can't be trusted to hit: {targets:?}"
    );
    // And it is the window's to leave: Escape is how a phone user gets out.
    ui.dialog_window()
        .expect("it is open over the window")
        .input(Input::press(Key::Escape, Mods::default()));
    settle(&mut ui, &mut app);
    assert!(app.dialogs().is_empty(), "the address left a dialog open");
}
