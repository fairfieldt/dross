//! The window, read the way a person can: what the groups pane lists, what opening a
//! group does, what the keys that only move about ask for (nothing), and what is said
//! when something fails. Nothing here is about pixels — every check is of what the
//! window says it contains.

use oscar_intl::Intl;
use oscar_rag::{
    App, HEIGHT, MIN_HEIGHT, WIDTH,
    api::{ApiError, Code},
    net::interpret,
    request::CommentSort,
    request::{Answer, Failure, Reply, Request},
    window,
};
use oscar_text::TextSystem;
use oscar_ui::{Action, AnyId, Event, Headless, Info, Input, Item, Key, Mods, Role, Ui, UiOptions};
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
    opened_at(HEIGHT)
}

/// The same at a given height. The list and the reading pane divide what's left, so a
/// short window is how a test gets a reading pane it has to scroll (1.3).
fn opened_at(height: u32) -> (Ui<Headless>, App) {
    let mut ui = Ui::open(
        Headless::default(),
        UiOptions {
            width: WIDTH,
            height,
            scale: 1,
            text: text(),
            intl: Intl::new(&["en"]),
        },
    )
    .unwrap();
    let app = App::build(&mut ui, height);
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
    signed_in_at(HEIGHT)
}

fn signed_in_at(height: u32) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = opened_at(height);
    app.start();
    settle(&mut ui, &mut app);
    server(&mut ui, &mut app);
    (ui, app)
}

/// The same, with the front page's first page read.
fn with_posts() -> (Ui<Headless>, App) {
    posts_at(HEIGHT)
}

fn posts_at(height: u32) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = signed_in_at(height);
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
        Request::Health => (200, body("health.json")),
        Request::Accounts => (200, body("accounts.json")),
        // The thread of whatever was asked for, said to be that post (1.6).
        Request::Comments { group, link, .. } => (200, json(&thread_for(group, link))),
        Request::More { .. } if MORE_FAILS.with(|f| f.get()) => (500, Vec::new()),
        // A branch under a comment is answered whole (2.2); a top-level row by its ids.
        Request::More {
            parent: Some(_), ..
        } => (200, json(&branch())),
        Request::More { .. } => (200, body("more.json")),
        _ => (204, Vec::new()),
    }
}

// What the fake server answers a `more` request with, when it isn't answering (1.6).
thread_local! {
    static MORE_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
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

/// The fixture thread, as the answer for the post that was asked for. The words are the
/// fixture's; which post it belongs to is the request's.
fn thread_for(group: &str, link: &str) -> Value {
    let mut thread = fixture("thread.json");
    let id = format!("t3_{link}");
    let titled = listing_posts()
        .into_iter()
        .find(|post| post["id"] == json!(id))
        .map(|post| post["title"].clone());
    let post = &mut thread["post"];
    post["id"] = json!(id);
    post["link_id"] = json!(link);
    post["sub"] = json!(group);
    if let Some(title) = titled {
        post["title"] = title;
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
fn status(ui: &mut Ui<Headless>) -> String {
    ui.describe()
        .into_iter()
        .find(|info| info.role == Role::Label && !info.name.is_empty() && info.shown)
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
        let (status, body) = match &job.request {
            Request::Me => (200, fixture("me-anon.json").to_string().into_bytes()),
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
    let (mut ui, _) = with_posts();
    let said = status(&mut ui);
    assert!(said.contains("front"), "{said}");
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
        let said = status(&mut ui);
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
    assert_eq!(again, [Request::Me, Request::Subs]);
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
    assert_eq!(status(&mut ui), "Can't reach the server. Try again.");
    // Opening another group asks again; while that is on its way the window says so,
    // and once it comes back the error is gone (1.11).
    choose(&mut ui, &mut app, "Groups", "All");
    server(&mut ui, &mut app);
    let said = status(&mut ui);
    assert!(said.contains("all") && said.contains("3 posts"), "{said}");
}

// --- the reading pane (1.6) ---

/// After the fixture's post and comments, so that nothing is said to be new and ages are
/// the ones the window shows (2.5).
const AFTER: i64 = 1_762_100_000;

/// The window with the first post open and its comments read.
fn with_thread() -> (Ui<Headless>, App) {
    thread_at(HEIGHT)
}

/// The same, in a window `height` tall. Short enough that the reading pane has to scroll.
fn thread_at(height: u32) -> (Ui<Headless>, App) {
    let (mut ui, mut app) = posts_at(height);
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

/// Clicks the words a person would click, in the reading pane.
fn click_words(ui: &mut Ui<Headless>, app: &mut App, needle: &str) {
    let id = app.reading();
    let at = ui
        .get(id)
        .and_then(|document| document.text_rect(needle))
        .unwrap_or_else(|| panic!("'{needle}' is on the page: {}", reading(ui).join(" / ")));
    let where_ = ui
        .describe()
        .into_iter()
        .find(|info| info.id == AnyId::from(id))
        .expect("the reading pane is described")
        .rect;
    let x = where_.x + at.x + at.w as i32 / 2;
    let y = where_.y + at.y + at.h as i32 / 2;
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
    settle(ui, app);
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
    let before = status(&mut ui);
    assert!(before.contains("3 unread"), "{before}");
    app.set_clock(Some(AFTER));
    use_row(&mut ui, &mut app, "Posts", "How to borrow without copying");
    server(&mut ui, &mut app);
    // It is read now: one less in the list's count (1.5).
    let said = status(&mut ui);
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
    let mut said = status(&mut ui);
    for _ in 0..40 {
        press(&mut ui, &mut app, ' ');
        server(&mut ui, &mut app);
        said = status(&mut ui);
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
    let (mut ui, mut app) = thread_at(MIN_HEIGHT);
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
    let (mut ui, mut app) = thread_at(MIN_HEIGHT);
    read_with_keyboard(&mut ui, &mut app);
    // Part way down, and not to the bottom: two pages of a pane this short is less than
    // the thread is tall.
    for _ in 0..2 {
        press(&mut ui, &mut app, ' ');
    }
    let left = place(&mut ui);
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
