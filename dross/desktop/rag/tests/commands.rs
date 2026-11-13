//! The command table (1.9): the one list the menus, the single keys and the Keys window are
//! all made from. What's checked here is that it says what the spec's table says, once:
//! every command in one menu, every key doing one thing, and the words on a menu line the
//! words a person would look for.

use oscar_intl::Intl;
use oscar_rag::{
    m,
    window::{
        keys::{self, ALL, Command, MENUS, Menu, find},
        menus::{self, Labels},
    },
};
use oscar_ui::{
    Key, Mods,
    widgets::{MenuEntry, Text},
};

/// A command as a person reads it.
fn words(command: Command) -> String {
    plain(&Intl::new(&["en"]).format(&command.label()))
}

/// The words beside a key, as a menu writes them.
fn shortcut(command: Command) -> String {
    let Some(at) = command.key() else {
        return String::new();
    };
    said(&at.words())
}

/// The other way, for the one command with two.
fn also(command: Command) -> String {
    command
        .also()
        .map(|at| said(&at.words()))
        .unwrap_or_default()
}

fn said(words: &Text) -> String {
    let words = match words {
        Text::Plain(text) => text.clone(),
        Text::Message(message) => Intl::new(&["en"]).format(message),
    };
    plain(&words)
}

/// The marks that keep a value from running into the words around it.
fn plain(text: &str) -> String {
    text.replace(['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'], "")
}

/// Holding what a line of the table says to hold.
fn held(at: oscar_rag::window::keys::Shortcut) -> Mods {
    let mut mods = Mods::default();
    if at.shift {
        mods.0 |= Mods::SHIFT;
    }
    if at.primary {
        mods.0 |= Mods::SUPER;
    }
    mods
}

/// A menu line as it is drawn: its words, the key beside them, and whether it can be used.
fn line(entry: &MenuEntry) -> (String, String, bool) {
    let MenuEntry::Item(item) = entry else {
        panic!("a menu of commands, not a heading or a line between them");
    };
    (
        said(&item.label),
        item.shortcut.as_ref().map(said).unwrap_or_default(),
        item.enabled,
    )
}

/// 1.9's table, in its order, with the words it uses. Two lines the spec writes on one
/// row are the two states of one line, and are named here by the state that isn't the
/// default: Subscribe and Mark Read show themselves as Unsubscribe and Mark Unread.
type Line = (Command, &'static str, &'static str);

const LAYOUT: [(Menu, &[Line]); 6] = [
    (
        Menu::File,
        &[
            (Command::Server, "Server…", ""),
            (Command::Close, "Close", "Cmd+W"),
        ],
    ),
    (
        Menu::Edit,
        &[
            (Command::Copy, "Copy", "Cmd+C"),
            (Command::SelectAll, "Select All", "Cmd+A"),
            (Command::Find, "Find in Thread…", "Cmd+F"),
        ],
    ),
    (
        Menu::View,
        &[
            (Command::Zoom, "Zoom Reading Pane", "Z"),
            (Command::HideRead, "Hide Read Posts", "H"),
            (Command::Collapse, "Collapse or Expand Comment", "C"),
            (Command::CollapseAll, "Collapse All Replies", "Cmd+Shift+C"),
            (Command::NextComment, "Next Comment", "J"),
            (Command::PreviousComment, "Previous Comment", "K"),
            (Command::NextPost, "Next Post", "N"),
            (Command::PreviousPost, "Previous Post", "P"),
            (Command::NextUnread, "Next Unread Post", "Cmd+Shift+N"),
            (Command::ReadOn, "Read On", "Space"),
        ],
    ),
    (
        Menu::Group,
        &[
            (Command::GoTo, "Go to Group…", "G"),
            (Command::GetNew, "Get New Posts", "F5"),
            (Command::Search, "Search…", "/"),
            (Command::MarkAllRead, "Mark All Read", "Cmd+Shift+M"),
            (Command::Subscribe, "Subscribe", ""),
        ],
    ),
    (
        Menu::Post,
        &[
            (Command::NewPost, "New Post…", "Cmd+N"),
            (Command::Reply, "Reply…", "R"),
            (Command::Upvote, "Upvote", "U"),
            (Command::Downvote, "Downvote", "D"),
            (Command::MarkRead, "Mark Read", "M"),
            (Command::GetComments, "Get New Comments", ""),
            (Command::CopyLink, "Copy Link", ""),
        ],
    ),
    (Menu::Help, &[(Command::Keys, "Keys", "F1")]),
];

#[test]
fn the_menus_are_the_table_in_the_order_the_spec_gives_it() {
    for (menu, expected) in LAYOUT {
        let got: Vec<(Command, String, String)> = menu
            .commands()
            .map(|command| (command, words(command), shortcut(command)))
            .collect();
        let wanted: Vec<(Command, String, String)> = expected
            .iter()
            .map(|(command, label, at)| (*command, (*label).to_string(), (*at).to_string()))
            .collect();
        assert_eq!(got, wanted, "the {:?} menu", menu);
    }
}

#[test]
fn every_command_is_in_one_menu_and_in_no_other() {
    for command in ALL {
        let in_menus: Vec<Menu> = MENUS
            .iter()
            .filter(|menu| menu.commands().any(|at| at == command))
            .copied()
            .collect();
        let expected = match command {
            Command::Server | Command::Close => vec![Menu::File],
            Command::Copy | Command::SelectAll | Command::Find => vec![Menu::Edit],
            Command::Zoom
            | Command::HideRead
            | Command::Collapse
            | Command::CollapseAll
            | Command::NextComment
            | Command::PreviousComment
            | Command::NextPost
            | Command::PreviousPost
            | Command::NextUnread
            | Command::ReadOn => vec![Menu::View],
            Command::GoTo
            | Command::GetNew
            | Command::Search
            | Command::MarkAllRead
            | Command::Subscribe => vec![Menu::Group],
            Command::NewPost
            | Command::Reply
            | Command::Upvote
            | Command::Downvote
            | Command::MarkRead
            | Command::GetComments
            | Command::CopyLink => vec![Menu::Post],
            Command::Keys => vec![Menu::Help],
        };
        assert_eq!(in_menus, expected, "{command:?} is in one menu");
    }
}

#[test]
fn every_command_has_words_and_a_number_of_its_own() {
    assert!(
        ALL.iter().all(|command| !words(*command).is_empty()),
        "every command is named"
    );
    let mut numbers: Vec<u32> = ALL.iter().map(|command| command.command()).collect();
    numbers.sort_unstable();
    let before = numbers.len();
    numbers.dedup();
    assert_eq!(numbers.len(), before, "no two commands share a number");
}

#[test]
fn a_single_key_does_one_command() {
    // Every key the table gives, asked of the window as a key would be.
    for command in ALL {
        let Some(at) = command.key() else { continue };
        let found = find(at.key, held(at));
        assert_eq!(found, Some(command), "{at:?} does {command:?}");
    }
    // And the second way of the one command that has two.
    let second = Command::GetNew.also().expect("Get New Posts has two ways");
    assert_eq!(find(second.key, held(second)), Some(Command::GetNew));
}

#[test]
fn a_key_held_the_wrong_way_does_nothing() {
    let plain = Mods::default();
    // Space with Shift on is a page up, not Read On (1.6); Escape is the window's, not a
    // command's (1.9); and a key with Alt is the browser's, not this one's.
    assert_eq!(find(Key::Character(' '), Mods(Mods::SHIFT)), None);
    assert_eq!(find(Key::Escape, plain), None);
    assert_eq!(find(Key::Character('n'), Mods(Mods::ALT)), None);
    // Nothing that isn't in the table is a command.
    assert_eq!(find(Key::Character('q'), plain), None);
    assert_eq!(find(Key::Character('x'), Mods(Mods::SUPER)), None);
    // A letter that is a command's key with the primary modifier on isn't that command:
    // R is Reply, and Cmd+R is Get New Posts.
    assert_eq!(find(Key::Character('r'), plain), Some(Command::Reply));
    assert_eq!(find(Key::Character('n'), plain), Some(Command::NextPost));
    assert_eq!(
        find(Key::Character('n'), Mods(Mods::SUPER)),
        Some(Command::NewPost)
    );
}

#[test]
fn get_new_posts_is_asked_for_two_ways_and_the_menu_says_one() {
    assert_eq!(words(Command::GetNew), "Get New Posts");
    assert_eq!(shortcut(Command::GetNew), "F5");
    assert_eq!(also(Command::GetNew), "Cmd+R");
    for other in ALL {
        if other != Command::GetNew {
            assert_eq!(also(other), "", "{other:?} has one way");
        }
    }
}

#[test]
fn the_bar_says_the_six_titles_in_order() {
    let titles: Vec<String> = MENUS
        .iter()
        .map(|menu| plain(&Intl::new(&["en"]).format(&menu.title())))
        .collect();
    assert_eq!(titles, ["File", "Edit", "View", "Group", "Post", "Help"]);
}

/// The account submenu isn't a command: what's in it is what the server says (1.11), so
/// it's the one line the table can't build. It comes first in the File menu, and with
/// nothing to choose it is one line that can't be used.
#[test]
fn the_account_line_is_the_first_of_the_file_menu() {
    let lines = menus::entries(Menu::File, Labels::default());
    let MenuEntry::Item(account) = &lines[0] else {
        panic!("the File menu starts with the accounts");
    };
    assert_eq!(said(&account.label), "Account");
    let submenu = account.submenu.as_ref().expect("it opens one");
    assert_eq!(submenu.len(), 1, "with no accounts, one line");
    let (words, _, enabled) = line(&submenu[0]);
    assert_eq!(words, "Not signed in");
    assert!(!enabled, "and it can't be used");
    // Then the two that are commands.
    let rest: Vec<(String, String, bool)> = lines[1..].iter().map(line).collect();
    assert_eq!(
        rest,
        vec![
            ("Server…".to_string(), String::new(), true),
            ("Close".to_string(), "Cmd+W".to_string(), true),
        ]
    );
}

/// The two lines whose words depend on what they'd do (1.4, 1.9). They're one line each,
/// named for the other way round.
#[test]
fn a_line_that_undoes_itself_is_called_for_the_other_way() {
    let joined = menus::entries(
        Menu::Group,
        Labels {
            subscribed: true,
            read: false,
        },
    );
    let last = line(joined.last().expect("Subscribe is the last line"));
    assert_eq!(last.0, "Unsubscribe");
    let read = menus::entries(
        Menu::Post,
        Labels {
            subscribed: false,
            read: true,
        },
    );
    let marked = read
        .iter()
        .map(line)
        .find(|(words, _, _)| words == "Mark Unread")
        .expect("the line says what it would do");
    assert_eq!(marked.1, "M");
}

/// The Keys window is the same table, said in a list (1.9). What it says is checked
/// against what the menus say, so the two can't drift apart.
#[test]
fn the_keys_window_says_the_table_the_menus_say() {
    use oscar_ui::widgets::RowKind;
    let intl = Intl::new(&["en"]);
    let rows = keys::Window::rows(&intl);
    let mut from = rows.iter();
    for menu in MENUS {
        let heading = from.next().expect("every menu has a heading");
        assert_eq!(heading.kind, RowKind::Heading, "the menus are named");
        assert_eq!(plain(&heading.title), plain(&intl.format(&menu.title())));
        let every: Vec<_> = menu.commands().collect();
        assert!(!every.is_empty(), "a menu with nothing in it");
        for what in every {
            let row = from.next().expect("a line for every command");
            assert_eq!(row.kind, RowKind::Item);
            assert_eq!(plain(&row.title), plain(&intl.format(&what.label())));
            // The key it is asked for with, or nothing when it has none.
            let key = what
                .key()
                .map(|at| at.said(&intl))
                .unwrap_or_else(String::new);
            assert_eq!(plain(&row.trailing), plain(&key), "{}", row.title);
        }
    }
    // And at the end, the one thing a key here can't do (1.11).
    let last = from.next().expect("the window ends with signing in");
    assert_eq!(last.kind, RowKind::Message, "it says, and isn't asked for");
    assert_eq!(plain(&last.title), plain(&intl.format(&m::sign_in_hint())));
    assert!(from.next().is_none(), "and nothing after that");
}
