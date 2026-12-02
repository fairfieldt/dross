//! What the task list costs on this machine, with lists shaped like the server's: 200 tasks, and a task with 600 under it,
//! a third of them running, as PARITY.md asks. `cargo run --release -p oscar-webb3 --example list_cost`. Each row is the
//! median of many: a refresh, a live row that shows, one that doesn't, a burst, and scrolling.
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{Headless, Scale, Ui, UiOptions};
use oscar_webb3::{
    App, HEIGHT, News, WIDTH,
    api::{Machine, Session},
    endpoints::Answer,
};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Instant};

const NOW: i64 = 1_794_000_000_000;

fn ms(from: Instant) -> f64 {
    from.elapsed().as_secs_f64() * 1000.0
}
fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}
fn task(id: &str, number: i64, state: &str, extra: Value) -> Value {
    let mut row = json!({"id": id, "number": number, "title": format!("A task about something that takes a few words to say {number}"), "state": state,
        "machineName": "indite", "machineId": "m1", "project": "dross", "cwd": "/home/tom/dev/dross", "createdAt": number, "promptedAt": NOW - number * 60_000,
        "lastActivityAt": NOW - number * 60_000, "headSeq": 5, "epoch": 1, "reviewed": true, "live": true, "harness": "claude",
        "control": {"can": {"send": true, "interrupt": true}}});
    for (key, field) in extra.as_object().unwrap() {
        row[key] = field.clone();
    }
    row
}
fn parsed(rows: &[Value]) -> Vec<Session> {
    rows.iter().map(|row| Session::parse(row).unwrap()).collect()
}
fn lists(sessions: Vec<Session>) -> News {
    let machines = [json!({"id": "m1", "name": "indite", "color": "teal", "connected": true})];
    News::Lists { sessions, inbox: vec![], permissions: vec![], machines: machines.iter().filter_map(Machine::parse).collect() }
}
fn opened() -> (Ui<Headless>, App) {
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(4 << 20);
    for font in ["NotoSans-Regular", "NotoSans-Bold", "NotoSans-Italic", "NotoSans-BoldItalic", "NotoSansMono-Regular", "NotoSansMono-Bold", "NotoEmoji-Regular", "NotoSansSymbols2-Regular"] {
        let bytes = fs::read(desktop.join(format!("fonts/{font}.ttf"))).unwrap();
        text.register(Box::leak(bytes.into_boxed_slice()));
    }
    let options = UiOptions { width: WIDTH, height: HEIGHT, scale: Scale::ONE, text, intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let mut app = App::build(&mut ui, || [7; 16]);
    app.set_clock(|| NOW);
    (ui, app)
}
/// As the window's loop does: the news, then a frame.
fn timed(ui: &mut Ui<Headless>, app: &mut App, news: News) -> f64 {
    let start = Instant::now();
    app.news(ui, news);
    ui.frame().unwrap();
    ms(start)
}
fn report(name: &str, samples: Vec<f64>) {
    println!("{name:<56}{:>10.3}", median(samples));
}

/// Uses a row's chevron, by its key.
fn toggle(ui: &mut Ui<Headless>, app: &mut App, wanted: impl Fn(&str) -> bool) {
    let id = app.list();
    let list = ui.get(id).unwrap();
    let at = (0..list.len()).find(|at| list.row(*at).is_some_and(|row| wanted(&row.key))).unwrap();
    ui.invoke(id.into(), oscar_ui::Action::ToggleRow(at));
    let event = ui.wait(0).unwrap();
    app.handle(ui, event);
}

/// The cost of one kind of list: `rows` from the server, and `tree` under the first task, opened, and with what's done
/// under it open too if `all`.
fn case(name: &str, rows: &[Value], tree: &[Value], all: bool) {
    println!("{name}");
    let (mut ui, mut app) = opened();
    let start = Instant::now();
    app.news(&mut ui, lists(parsed(rows)));
    if !tree.is_empty() {
        app.news(&mut ui, News::Answer(Answer::Children { parent: "t1".into(), sessions: parsed(tree) }));
        toggle(&mut ui, &mut app, |key| key == "s:t1");
        if all {
            toggle(&mut ui, &mut app, |key| key.starts_with("past:"));
        }
    }
    ui.frame().unwrap();
    println!("{:<56}{:>10.3}", "  the first list, shaped and drawn", ms(start));
    println!("{:<56}{:>10}", "  rows in the list", ui.get(app.list()).unwrap().len());

    let fresh = parsed(rows);
    report("  a refresh with nothing new", (0..50).map(|_| timed(&mut ui, &mut app, lists(fresh.clone()))).collect());

    // A task's row changes: it says something else, as it does many times as it works.
    let activities = ["thinking", "responding"];
    let working = |n: usize| task("t2", 2, "running", json!({"activity": activities[n % 2]}));
    let shows: Vec<News> = (0..100).map(|n| News::Session(Session::parse(&working(n)).unwrap())).collect();
    report("  a live row that changes what shows", shows.into_iter().map(|news| timed(&mut ui, &mut app, news)).collect());

    // Most of what the stream says is of tasks the list doesn't show.
    let hidden = |n: usize| task("hidden", 99_000 + n as i64, "running", json!({"parentId": "elsewhere"}));
    let hides: Vec<News> = (0..100).map(|n| News::Session(Session::parse(&hidden(n)).unwrap())).collect();
    report("  a live row that changes nothing that shows", hides.into_iter().map(|news| timed(&mut ui, &mut app, news)).collect());

    // Fifty arrive at once, each a row of its own: each alone, and together.
    let burst = |n: usize| -> Vec<News> {
        (0..50).map(|at| News::Session(Session::parse(&task(&format!("t{}", at + 2), at as i64 + 2, "running", json!({"activity": activities[n % 2]}))).unwrap())).collect()
    };
    report("  fifty live rows, one at a time", (0..10).map(|n| {
        let start = Instant::now();
        for news in burst(n) {
            app.news(&mut ui, news);
            ui.frame().unwrap();
        }
        ms(start)
    }).collect());
    report("  fifty live rows, together", (0..10).map(|n| {
        let start = Instant::now();
        ui.backend_mut().clock += 100_000_000;
        for news in burst(n) {
            app.hear(&mut ui, news);
        }
        app.heard(&mut ui);
        ui.frame().unwrap();
        ms(start)
    }).collect());

    // 200 live rows a second for a second, each in a wake of its own, as a busy server sends them: every one shown, and
    // as the window's loop does it, no more than ten times a second.
    let row = |n: usize| News::Session(Session::parse(&task(&format!("t{}", n % 50 + 2), (n % 50) as i64 + 2, "running", json!({"activity": activities[n % 2]}))).unwrap());
    report("  a second of 200 live rows a second, each shown", (0..5).map(|_| {
        let start = Instant::now();
        for n in 0..200 {
            app.news(&mut ui, row(n));
            ui.frame().unwrap();
        }
        ms(start)
    }).collect());
    report("  a second of 200 live rows a second, ten times a second", (0..5).map(|_| {
        let start = Instant::now();
        for n in 0..200 {
            ui.backend_mut().clock += 5_000_000;
            if app.wake_at() <= ui.backend().clock {
                app.handle(&mut ui, oscar_ui::Event::Timeout);
            }
            app.hear(&mut ui, row(n + 1));
            app.heard(&mut ui);
            ui.frame().unwrap();
        }
        ms(start)
    }).collect());
}

fn main() {
    let rows: Vec<Value> = (1..=200).map(|n| {
        let state = if n % 10 == 0 { "running" } else { "idle" };
        task(&format!("t{n}"), n, state, json!({}))
    }).collect();
    println!("{:<56}{:>10}", "case", "ms");
    case("200 tasks", &rows, &[], false);
    let tree: Vec<Value> = (0..600).map(|n| {
        let state = if n % 3 == 0 { "running" } else { "idle" };
        task(&format!("c{n}"), 1000 + n, state, json!({"parentId": "t1", "createdAt": n}))
    }).collect();
    let mut with_children = rows.clone();
    with_children[0]["children"] = json!(600);
    case("200 tasks, and 600 under the first, a third running", &with_children, &tree, false);
    case("the same, with the 400 that are done showing", &with_children, &tree, true);
}
