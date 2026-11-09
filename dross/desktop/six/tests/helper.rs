//! What's said to the Linux helper and what's made of its answers, with a stand-in for it.
mod common;
use common::World;
use oscar_ui::Role;
use six_run::{Ask, Tell};

type Started = (u32, Option<(u16, u16)>, String, Vec<String>);

fn started(world: &World) -> Option<Started> {
    world.asked.iter().rev().find_map(|ask| match ask {
        Ask::Start { process, terminal, directory, argv } => Some((*process, *terminal, directory.clone(), argv.clone())),
        _ => None,
    })
}

fn told(world: &mut World, tell: Tell) {
    world.app.helper_told(&mut world.ui, tell);
    world.settle();
}

#[test]
fn a_build_runs_in_the_terminal_and_its_places_go_where_they_say() {
    let mut world = World::new();
    world.disk.insert(String::from("src/a.rs"), b"one\ntwo\nthree\n".to_vec());
    world.keys(":set makeprg=cargo\\ test<CR>:set rundir=/src<CR>:make<CR>");
    let (process, terminal, directory, argv) = started(&world).expect("it asks");
    assert!(terminal.is_some(), "on a terminal");
    assert_eq!(directory, "/src");
    assert_eq!(argv, ["/bin/sh", "-c", "cargo test"]);
    told(&mut world, Tell::Output { process, error: false, bytes: b"error: oh\n --> src/a.rs:2:2\n".to_vec() });
    told(&mut world, Tell::Exit { process, code: 101 });
    assert!(world.status_says("Stopped with exit code 101"));
    // This stepped past the end of a list that only searches fill.
    world.keys(":cn<CR>");
    assert_eq!(world.app.vim.buffer().path.as_deref(), Some("src/a.rs"));
    assert_eq!(world.cursor(), (1, 1));
    world.keys(":cp<CR>");
    assert_eq!(world.cursor(), (1, 1));
}

#[test]
fn a_build_further_down_than_the_directory_given_still_finds_its_places() {
    let mut world = World::new();
    world.disk.insert(String::from("project/src/a.rs"), b"one\ntwo\n".to_vec());
    world.keys(":set rootdir=/code<CR>:set rundir=/code/project<CR>:make<CR>");
    let (process, ..) = started(&world).unwrap();
    told(&mut world, Tell::Output { process, error: false, bytes: b"error: oh\n --> src/a.rs:2:1\nerror: and\n --> /code/project/src/a.rs:1:2\n".to_vec() });
    told(&mut world, Tell::Exit { process, code: 1 });
    world.keys(":cn<CR>");
    assert_eq!(world.app.vim.buffer().path.as_deref(), Some("project/src/a.rs"));
    assert_eq!(world.cursor(), (1, 0));
    world.keys(":cn<CR>");
    assert_eq!(world.cursor(), (0, 1));
    // Git says the same way.
    world.disk.insert(String::from("project/two.txt"), b"two\n".to_vec());
    world.keys(":Git<CR>");
    let (process, ..) = started(&world).unwrap();
    told(&mut world, Tell::Output { process, error: false, bytes: b" M two.txt\n".to_vec() });
    told(&mut world, Tell::Exit { process, code: 0 });
    let list = world.ui.find(Role::List, "Results").unwrap();
    world.ui.invoke(list.id, oscar_ui::Action::ActivateRow(0));
    world.settle();
    assert_eq!(world.app.vim.buffer().path.as_deref(), Some("project/two.txt"));
    // From further down than the repository, Git's paths can go up.
    world.disk.insert(String::from("project/top.txt"), b"top\n".to_vec());
    world.keys(":set rundir=/code/project/src<CR>:Git<CR>");
    let (process, ..) = started(&world).unwrap();
    told(&mut world, Tell::Output { process, error: false, bytes: b" M ../top.txt\n".to_vec() });
    told(&mut world, Tell::Exit { process, code: 0 });
    let list = world.ui.find(Role::List, "Results").unwrap();
    world.ui.invoke(list.id, oscar_ui::Action::ActivateRow(0));
    world.settle();
    assert_eq!(world.app.vim.buffer().path.as_deref(), Some("project/top.txt"));
}

#[test]
fn a_program_that_cant_start_says_so() {
    let mut world = World::new();
    world.keys(":!nothing<CR>");
    let (process, ..) = started(&world).unwrap();
    told(&mut world, Tell::Failed { process, errno: 2 });
    assert!(world.status_says("Can't run that."));
}

#[test]
fn starting_a_second_command_stops_the_first() {
    let mut world = World::new();
    world.keys(":!one<CR>");
    let (first, ..) = started(&world).unwrap();
    world.keys(":!two<CR>");
    assert!(world.asked.iter().any(|ask| matches!(ask, Ask::Signal { process, signal: 15 } if *process == first)));
    // What the first still says is dropped, and it ending doesn't say the second did.
    let (second, ..) = started(&world).unwrap();
    assert_ne!(first, second);
    told(&mut world, Tell::Exit { process: first, code: 0 });
    told(&mut world, Tell::Exit { process: second, code: 3 });
    assert!(world.status_says("Stopped with exit code 3"));
}

#[test]
fn what_it_hears_about_nothing_it_started_is_ignored() {
    let mut world = World::new();
    told(&mut world, Tell::Output { process: 99, error: false, bytes: b"x".to_vec() });
    told(&mut world, Tell::Exit { process: 99, code: 1 });
    told(&mut world, Tell::Failed { process: 99, errno: 1 });
    world.ui.frame().unwrap();
}

#[test]
fn git_lists_what_changed_and_enter_opens_it() {
    let mut world = World::new();
    world.disk.insert(String::from("a.txt"), b"A\n".to_vec());
    world.keys(":Git<CR>");
    let (process, terminal, _, argv) = started(&world).unwrap();
    assert_eq!(terminal, None);
    assert_eq!(argv, ["git", "status", "--short"]);
    told(&mut world, Tell::Output { process, error: true, bytes: b"warning: not a file\n".to_vec() });
    told(&mut world, Tell::Output { process, error: false, bytes: b" M a.txt\nR  b.txt -> \"new name.txt\"\n?? ".to_vec() });
    told(&mut world, Tell::Output { process, error: false, bytes: b"c.txt\n".to_vec() });
    told(&mut world, Tell::Exit { process, code: 0 });
    let list = world.ui.find(Role::List, "Results").unwrap();
    assert_eq!(list.items.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), ["M a.txt", "R new name.txt", "?? c.txt"]);
    // There's nothing to type here: the keyboard is on the list, with the first chosen.
    assert!(list.focused);
    assert!(world.ui.find(Role::TextField, "Look for").is_none());
    world.ui.input(oscar_ui::Input::press(oscar_ui::Key::Enter, oscar_ui::Mods::default()));
    world.settle();
    assert_eq!(world.lines(), ["A"]);
}

#[test]
fn git_failing_or_having_nothing_says_so() {
    let mut world = World::new();
    world.keys(":Git<CR>");
    let (process, ..) = started(&world).unwrap();
    told(&mut world, Tell::Exit { process, code: 128 });
    assert!(world.status_says("Git didn't run here."));
    world.keys(":Git<CR>");
    let (process, ..) = started(&world).unwrap();
    told(&mut world, Tell::Exit { process, code: 0 });
    assert!(world.status_says("No changes."));
}

#[test]
fn no_helper_is_said_plainly() {
    let mut world = World::new();
    world.keys(":!x<CR>");
    world.app.helper_missing(&mut world.ui);
    world.settle();
    assert!(world.status_says("Linux programs aren't available here."));
}

#[test]
fn a_language_server_hears_the_file_and_what_it_says_marks_it() {
    let mut world = World::new();
    world.open("main.rs", "fn main() {\n    bad;\n}\n");
    world.keys(":set rootdir=/home<CR>:set rundir=/home<CR>:set lsp<CR>x");
    let (process, _, _, argv) = started(&world).expect("it starts one");
    assert_eq!(argv, ["rust-analyzer"]);
    let said: Vec<u8> = world.asked.iter().flat_map(|ask| match ask {
        Ask::Input { process: to, bytes } if *to == process => bytes.clone(),
        _ => Vec::new(),
    }).collect();
    let said = String::from_utf8(said).unwrap();
    assert!(said.contains("\"method\":\"initialize\""));
    let body = b"{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{\"uri\":\"file:///home/main.rs\",\"diagnostics\":[{\"range\":{\"start\":{\"line\":1,\"character\":4},\"end\":{\"line\":1,\"character\":7}},\"severity\":1,\"message\":\"this is wrong\"}]}}";
    let mut bytes = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    bytes.extend_from_slice(body);
    // What it logs on standard error can arrive anywhere among its messages.
    let (first, rest) = bytes.split_at(30);
    told(&mut world, Tell::Output { process, error: false, bytes: first.to_vec() });
    told(&mut world, Tell::Output { process, error: true, bytes: b"[ERROR notify] no inotify\n\r\n\r\n".to_vec() });
    told(&mut world, Tell::Output { process, error: false, bytes: rest.to_vec() });
    assert_eq!(world.app.vim.buffer().marked_lines, [(1, 1)]);
    world.keys(":Problems<CR>");
    let list = world.ui.find(Role::List, "Results").unwrap();
    assert_eq!(list.items.len(), 1);
    world.ui.invoke(list.id, oscar_ui::Action::ActivateRow(0));
    world.settle();
    assert_eq!(world.cursor(), (1, 4));
    // Once it's answered, a save is what starts its slower check, and what it asks gets an answer.
    let body = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}";
    let mut bytes = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    bytes.extend_from_slice(body);
    let body = b"{\"jsonrpc\":\"2.0\",\"id\":\"a\",\"method\":\"client/registerCapability\",\"params\":{}}";
    bytes.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
    bytes.extend_from_slice(body);
    told(&mut world, Tell::Output { process, error: false, bytes });
    let answered = world.asked.iter().any(|ask| matches!(ask, Ask::Input { bytes, .. } if String::from_utf8_lossy(bytes).contains("\"id\":\"a\",\"result\":null")));
    assert!(answered);
    world.keys(":w<CR>");
    let said = world.asked.iter().rev().find_map(|ask| match ask {
        Ask::Input { process: to, bytes } if *to == process => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    });
    assert!(said.unwrap().contains("\"method\":\"textDocument/didSave\""));
    // When it goes away nothing more is asked of it.
    told(&mut world, Tell::Exit { process, code: 1 });
    let before = world.asked.len();
    world.keys("x");
    assert!(world.asked[before..].is_empty());
}

#[test]
fn diagnostics_refresh_keeps_editing_focus_with_problems_open() {
    fn publish(world: &mut World, process: u32, clear: bool) {
        let diagnostics = if clear { "[]" } else {
            r#"[{"range":{"start":{"line":0,"character":22},"end":{"line":0,"character":29}},"severity":1,"message":"mismatched types"}]"#
        };
        let body = format!(r#"{{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{{"uri":"file:///home/src/main.rs","diagnostics":{diagnostics}}}}}"#);
        let bytes = format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes();
        told(world, Tell::Output { process, error: false, bytes });
    }
    let mut world = World::sized(1274, 405, "en");
    world.open("src/main.rs", "fn main(){ let n: u32 = \"wrong\"; println!(\"{n}\"); }\n");
    world.keys(":set rootdir=/home<CR>:set rundir=/home<CR>:set lsp<CR>");
    let (process, ..) = started(&world).unwrap();
    publish(&mut world, process, false);
    world.keys(":Problems<CR>");
    assert!(world.ui.find(Role::List, "Results").unwrap().focused, "opening Problems selects its list");
    publish(&mut world, process, false);
    assert!(world.ui.find(Role::List, "Results").unwrap().focused);

    let code = world.ui.find(Role::TextField, "Code").unwrap();
    for down in [true, false] {
        world.ui.input(oscar_ui::Input::Pointer { x: code.rect.x + 60, y: code.rect.y + 10, down });
        world.settle();
    }
    world.keys("<Esc>");
    assert!(world.ui.find(Role::List, "Results").is_some(), "the user keeps Problems visible while editing");
    for (index, key) in oscar_six::vim::keys::parse("ggdGifn main(){ let n: u32 = 7; println!(\"{n}\"); }<Esc>:w<CR>").into_iter().enumerate() {
        world.press(key);
        let focus = world.ui.describe().into_iter().find(|info| info.focused).unwrap().id;
        publish(&mut world, process, false);
        world.ui.backend_mut().pending.push_back(oscar_ui::BackendEvent::Resize {
            width: 1274, height: if index % 2 == 0 { 725 } else { 405 },
        });
        world.settle();
        assert_eq!(world.ui.describe().into_iter().find(|info| info.focused).unwrap().id, focus,
            "diagnostics and resize must leave Code or the command field focused after {key:?}");
        assert_eq!(world.ui.find(Role::List, "Results").unwrap().items.len(), 1);
    }
    assert_eq!(world.disk["src/main.rs"], b"fn main(){ let n: u32 = 7; println!(\"{n}\"); }\n");
    publish(&mut world, process, true);
    assert!(world.ui.find(Role::List, "Results").unwrap().items.is_empty());
    assert!(world.ui.find(Role::TextField, "Code").unwrap().focused);

    world.keys(":Problems<CR>");
    assert!(world.ui.find(Role::List, "Results").unwrap().focused);
    world.keys("<Esc>");
    publish(&mut world, process, false);
    assert!(world.ui.find(Role::List, "Results").is_none(), "a refresh must not reopen a closed panel");
    assert!(world.ui.find(Role::TextField, "Code").unwrap().focused);
}

#[test]
fn a_long_file_goes_to_the_server_when_its_saved() {
    let mut world = World::new();
    world.open("big.rs", &"// A comment that's about this long.\n".repeat(10_000));
    world.keys(":set lsp<CR>");
    let (process, ..) = started(&world).expect("it starts one");
    let body = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}";
    let mut bytes = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    bytes.extend_from_slice(body);
    told(&mut world, Tell::Output { process, error: false, bytes });
    let before = world.asked.len();
    world.keys("x");
    assert_eq!(world.asked.len(), before, "not at each key");
    world.keys(":w<CR>");
    let said: Vec<String> = world.asked[before..].iter().filter_map(|ask| match ask {
        Ask::Input { bytes, .. } => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    }).collect();
    assert!(said.iter().any(|text| text.contains("textDocument/didChange")), "the text");
    assert!(said.last().unwrap().contains("textDocument/didSave"), "and then that it's saved");
}

#[test]
fn what_isnt_installed_is_said_plainly_and_nothing_waits() {
    // A build: the shell says there's no such program, and so does the status row.
    let mut world = World::new();
    world.open("main.rs", "fn main() {}\n");
    world.keys(":make<CR>");
    let (process, ..) = started(&world).unwrap();
    told(&mut world, Tell::Output { process, error: false, bytes: b"sh: cargo: not found\r\n".to_vec() });
    told(&mut world, Tell::Exit { process, code: 127 });
    assert!(world.status_says("That program isn't installed here."));
    // Git.
    world.keys(":Git<CR>");
    let (process, ..) = started(&world).unwrap();
    told(&mut world, Tell::Failed { process, errno: 2 });
    assert!(world.status_says("Git isn't available here."));
    assert!(world.ui.dialog_window().is_none());
    // Problems, before asking for a language server and after there isn't one.
    world.keys(":Problems<CR>");
    assert!(world.status_says("rust-analyzer isn't running. Use :set lsp."));
    assert!(world.ui.find(Role::List, "Results").is_none());
    world.keys(":set lsp<CR>x");
    let (process, _, _, argv) = started(&world).unwrap();
    assert_eq!(argv, ["rust-analyzer"]);
    told(&mut world, Tell::Failed { process, errno: 2 });
    assert!(world.status_says("rust-analyzer isn't available here."));
    let before = world.asked.len();
    world.keys("x");
    assert_eq!(world.asked.len(), before, "it doesn't keep trying");
    world.keys(":Problems<CR>");
    assert!(world.status_says("rust-analyzer isn't available here."));
    // Editing and saving go on.
    world.keys("ix<Esc>:w<CR>");
    assert_eq!(world.disk["main.rs"], b"x main() {}\n");
    assert!(world.status_says("Saved main.rs"));
    assert!(world.ui.dialog_window().is_none());
    assert!(world.app.take_log().iter().any(|said| said == "Saved main.rs"));
}

#[test]
fn with_no_helper_it_all_says_so_and_editing_goes_on() {
    let mut world = World::new();
    world.open("main.rs", "fn main() {}\n");
    world.keys(":make<CR>");
    world.app.helper_missing(&mut world.ui);
    world.settle();
    assert!(world.status_says("Linux programs aren't available here."));
    assert!(world.ui.dialog_window().is_none());
    world.keys(":Problems<CR>");
    assert!(world.status_says("rust-analyzer isn't available here."));
    world.keys("ix<Esc>:w<CR>");
    assert_eq!(world.disk["main.rs"], b"xfn main() {}\n");
}
