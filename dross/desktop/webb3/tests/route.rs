//! Routes read and written as the other clients do, from `windows/Webb.Core/WebbRoute.cs`.
use oscar_webb3::route::{History, Route, Section, local_route};

#[test]
fn links_open_what_they_name() {
    let id = |text: &str| Some(text.to_string());
    let cases = [
        ("#/", Route::Inbox(None)),
        ("#/?item=i1", Route::Inbox(id("i1"))),
        ("#/?item=i:i1", Route::Inbox(id("i1"))),
        ("#/?item=c:i1", Route::Inbox(id("i1"))),
        ("#/?item=p:r1", Route::Permission("r1".into())),
        ("#/inbox/i1", Route::Inbox(id("i1"))),
        ("#/?item=i%3Aq", Route::Inbox(id("q"))),
        ("https://webb3.example/#/?item=i1", Route::Inbox(id("i1"))),
        ("#/s/claude%3A12", Route::task("claude:12")),
        ("#/s/a?item=x%20y", Route::Task { id: "a".into(), item: id("x y") }),
        ("#/embed/s/a?item=x", Route::Task { id: "a".into(), item: id("x") }),
        ("#/embed/file/f1", Route::Files(id("f1"))),
        ("#/s", Route::Tasks),
        ("#/tasks", Route::Tasks),
        ("#/search?q=a+b", Route::Search("a b".into())),
        ("#/new", Route::NewTask),
        ("#/settings", Route::Settings(None)),
        ("#/settings/about", Route::Settings(id("about"))),
        ("#/settings/webb", Route::WebbDisplay),
        ("#/machines", Route::Machines),
        ("#/add", Route::Machines),
        ("#/add/CODE", Route::AddMachine("CODE".into())),
        ("#/connect", Route::Connect),
        ("#/phone", Route::Phone),
        ("#/webb", Route::Webb(None)),
        ("#/webb?item=i", Route::Webb(id("i"))),
        ("#/webb/todos", Route::Todos { id: None, create: false }),
        ("#/webb/notes", Route::Notes(None)),
        ("#/webb/notes/a/b%20c.md", Route::Notes(id("a/b c.md"))),
        ("#/webb/scouts/night", Route::Scouts(id("night"))),
        ("#/board/p1", Route::Board(id("p1"))),
        ("#/files", Route::Files(None)),
        ("#/files/f1", Route::Files(id("f1"))),
        ("#/todos", Route::Todos { id: None, create: false }),
        ("#/todos/7", Route::Todos { id: id("7"), create: false }),
        ("#/todos/new", Route::Todos { id: None, create: true }),
        ("#/register/0", Route::Todos { id: None, create: false }),
        ("#/anything/else", Route::Inbox(None)),
    ];
    for (link, route) in cases {
        assert_eq!(Route::parse(link), route, "{link}");
    }
}

#[test]
fn a_route_written_out_reads_back_the_same() {
    let id = |text: &str| Some(text.to_string());
    for route in [
        Route::Inbox(None),
        Route::Inbox(id("i 1")),
        Route::Permission("p 1".into()),
        Route::Tasks,
        Route::Task { id: "claude:1".into(), item: id("a/b") },
        Route::NewTask,
        Route::Search("what & why".into()),
        Route::Webb(id("i")),
        Route::Notes(id("dir/a b.md")),
        Route::Scouts(id("night")),
        Route::Board(id("p")),
        Route::Files(id("f")),
        Route::Settings(id("about")),
        Route::Machines,
        Route::AddMachine("C/D".into()),
        Route::Phone,
        Route::Connect,
        Route::WebbDisplay,
        Route::Todos { id: id("3"), create: false },
        Route::Todos { id: None, create: true },
    ] {
        assert_eq!(Route::parse(&route.to_hash()), route, "{}", route.to_hash());
    }
    assert_eq!(Route::Task { id: "claude:1".into(), item: None }.to_hash(), "#/s/claude%3A1");
    assert_eq!(Route::Notes(id("dir/a b.md")).to_hash(), "#/webb/notes/dir/a%20b.md");
}

#[test]
fn a_bad_escape_stays_as_it_was() {
    assert_eq!(Route::parse("#/s/a%2"), Route::task("a%2"));
    assert_eq!(Route::parse("#/s/a%zz"), Route::task("a%zz"));
    assert_eq!(Route::parse("#/s/%ff"), Route::task("%ff"));
}

#[test]
fn routes_belong_to_sections() {
    assert_eq!(Route::Permission("p".into()).section(), Section::Inbox);
    assert_eq!(Route::Todos { id: None, create: false }.section(), Section::Inbox);
    assert_eq!(Route::NewTask.section(), Section::Tasks);
    assert_eq!(Route::Search(String::new()).section(), Section::Tasks);
    assert_eq!(Route::Notes(None).section(), Section::Notes);
    assert_eq!(Route::Scouts(None).section(), Section::Scouts);
    assert_eq!(Route::Machines.section(), Section::Settings);
    for section in [Section::Inbox, Section::Webb, Section::Notes, Section::Scouts, Section::Tasks, Section::Board, Section::Files, Section::Settings] {
        assert_eq!(section.top().section(), section);
    }
}

#[test]
fn history_goes_back_and_forward_and_forgets_what_a_new_visit_replaces() {
    let mut history = History::default();
    assert_eq!(history.back(), None);
    for name in ["a", "b", "c"] {
        history.visit(Route::task(name));
    }
    // The same place again isn't a visit.
    history.visit(Route::task("c"));
    assert_eq!(history.back(), Some(Route::task("b")));
    assert_eq!(history.back(), Some(Route::task("a")));
    assert_eq!(history.back(), None);
    assert_eq!(history.forward(), Some(Route::task("b")));
    history.visit(Route::task("d"));
    assert_eq!(history.forward(), None);
    assert_eq!(history.back(), Some(Route::task("b")));
}

#[test]
fn history_keeps_two_hundred_places() {
    let mut history = History::default();
    for number in 0..300 {
        history.visit(Route::task(&number.to_string()));
    }
    let mut back = 0;
    while history.back().is_some() {
        back += 1;
    }
    assert_eq!(back, 199);
}

#[test]
fn a_link_on_this_server_is_a_place_here_however_it_is_written() {
    let origin = "https://webb3.example:8789";
    let here = Some(Route::task("a"));
    for link in [
        "#/s/a",
        "/#/s/a",
        "https://webb3.example:8789#/s/a",
        "https://webb3.example:8789/#/s/a",
        "https://WEBB3.Example:8789/#/s/a",
        "HTTPS://webb3.example:8789/index.html#/s/a",
        "https://webb3.example:8789/?from=mail#/s/a",
        " https://webb3.example:8789/#/s/a ",
    ] {
        assert_eq!(local_route(link, origin), here, "{link}");
    }
    assert_eq!(local_route("https://webb3.example:443/#/s/a", "https://webb3.example"), here);
    assert_eq!(local_route("https://webb3.example/#/s/a", "https://webb3.example"), here);
    assert_eq!(local_route("http://webb3.example:80/#/s/a", "http://webb3.example"), here);
}

#[test]
fn a_link_anywhere_else_is_not() {
    let origin = "https://webb3.example:8789";
    for link in [
        "https://other.example:8789/#/s/a",
        "https://webb3.example/#/s/a",
        "https://webb3.example:8790/#/s/a",
        "http://webb3.example:8789/#/s/a",
        "https://user@webb3.example:8789/#/s/a",
        "https://webb3.example:8789.evil.example/#/s/a",
        "https://webb3.example:8789/other#/s/a",
        "https://webb3.example:8789/",
        "https://webb3.example:8789/#anchor",
        "ftp://webb3.example:8789/#/s/a",
        "webb3://webb3.example:8789/#/s/a",
        "mailto:a@b.example",
        "plain words",
    ] {
        assert_eq!(local_route(link, origin), None, "{link}");
    }
    assert_eq!(local_route("https://webb3.example/#/s/a", ""), None, "with no server, nothing's on it");
    assert_eq!(local_route("#/s/a", ""), Some(Route::task("a")), "but a route is a route");
}

#[test]
fn back_says_where_it_would_go() {
    let mut history = History::default();
    assert_eq!(history.previous(), None);
    history.visit(Route::Tasks);
    assert_eq!(history.previous(), None);
    history.visit(Route::Machines);
    assert_eq!(history.previous(), Some(&Route::Tasks));
    history.back();
    assert_eq!(history.previous(), None);
}
