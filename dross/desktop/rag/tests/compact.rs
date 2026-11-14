//! What the small layout carries (1.13), read where it is decided rather than through a
//! window. The bars and menus of a small window are not a second set of commands: they are
//! the table in `window::keys` filtered by the page they're on. These are the tests that
//! say the filtering takes nothing away that belongs and adds nothing that doesn't.

use oscar_intl::Intl;
use oscar_rag::window::compact::{self, Aim};
use oscar_rag::window::keys::{self, Command, MENUS};
use oscar_rag::window::menus::{self, Labels, Open};
use oscar_rag::window::page::Page;
use oscar_ui::widgets::{MenuEntry, Text};

/// Every command the table has, so that a test can say what isn't there as well as what is.
fn table() -> Vec<Command> {
    keys::ALL.into_iter().collect()
}

/// What a page's menu would hold, flattened: the lines under each menu, in order. The
/// account line is left out: it isn't one of the table's (1.11).
fn lines(page: Page) -> Vec<(u32, bool)> {
    let account = menus::account_line(Vec::new(), None);
    let open = Open {
        thread: page == Page::Thread,
        group: matches!(page, Page::Posts | Page::Thread),
        hide_read: false,
        zoom: false,
        signed_in: true,
        subscribable: true,
    };
    let mut found = Vec::new();
    for entry in compact::entries(page, Labels::default(), &open, account) {
        let MenuEntry::Item(item) = entry else {
            continue;
        };
        for line in item.submenu.unwrap_or_default() {
            let MenuEntry::Item(line) = line else {
                continue;
            };
            if line.command >= keys::ACCOUNT_FIRST {
                continue;
            }
            found.push((line.command, line.enabled));
        }
    }
    found
}

#[test]
fn only_the_two_reading_pages_ask_for_a_thumb_bar() {
    // Groups is a list of names: there's nothing at the bottom of its window to ask for
    // (1.13). The two pages that read something each have four targets.
    assert!(compact::aims(Page::Groups).is_empty());
    assert_eq!(
        compact::aims(Page::Posts),
        [
            Aim::Command(Command::GetNew),
            Aim::Command(Command::Search),
            Aim::Sort,
            Aim::Command(Command::NextUnread),
        ]
    );
    assert_eq!(
        compact::aims(Page::Thread),
        [
            Aim::Command(Command::Upvote),
            Aim::Command(Command::Downvote),
            Aim::Command(Command::Reply),
            Aim::Command(Command::NextUnread),
        ]
    );
}

#[test]
fn every_target_is_a_command_the_table_has() {
    // Nothing in a bar is a command of its own, so nothing can be enabled, named or
    // short-keyed differently from the menu line that does the same thing (1.13, 1.9).
    let known = table();
    for page in [Page::Groups, Page::Posts, Page::Thread] {
        for aim in compact::aims(page) {
            match aim.command() {
                Some(command) => {
                    assert!(known.contains(&command), "{command:?} isn't in the table");
                    // And the page it's on carries it, since that's the other half.
                    assert!(
                        compact::carries(page, command),
                        "{command:?} is in the bar of {page:?}, which doesn't carry it"
                    );
                }
                // `Sort` is the one thing that isn't: it opens the choosing the desktop
                // window's sort row is.
                None => assert_eq!(page, Page::Posts, "only Posts asks for a sort"),
            }
        }
    }
}

#[test]
fn no_page_carries_a_line_that_would_change_what_it_cant_show() {
    // `Zoom` takes a desktop window down to its reading pane. Every page here already is
    // one pane, so there is nothing for it to do (1.13).
    for page in [Page::Groups, Page::Posts, Page::Thread] {
        assert!(!compact::carries(page, Command::Zoom), "zoom on {page:?}");
    }
    // A line that moves the choice in a list isn't carried by the page that shows the
    // thread: the list isn't on the screen to be moved.
    for command in [Command::NextPost, Command::PreviousPost, Command::HideRead] {
        assert!(
            compact::carries(Page::Posts, command),
            "{command:?} belongs with the list"
        );
        assert!(
            !compact::carries(Page::Thread, command),
            "{command:?} is carried by the thread page, which has no list"
        );
    }
    // And what a thread is asked for isn't carried where there isn't one.
    for command in [
        Command::Find,
        Command::Collapse,
        Command::Reply,
        Command::Upvote,
    ] {
        assert!(
            compact::carries(Page::Thread, command),
            "{command:?} on Thread"
        );
        assert!(
            !compact::carries(Page::Posts, command),
            "{command:?} is carried by the posts page, which has no thread"
        );
    }
    // Going somewhere and looking for something are asked for from the pages that can
    // choose them, and not from the thread being read.
    for command in [Command::GoTo, Command::Search] {
        assert!(
            compact::carries(Page::Groups, command),
            "{command:?} on Groups"
        );
        assert!(
            compact::carries(Page::Posts, command),
            "{command:?} on Posts"
        );
        assert!(
            !compact::carries(Page::Thread, command),
            "{command:?} on the thread page"
        );
    }
    // The window's own lines are on every page, because they're about the program.
    for command in [
        Command::Server,
        Command::Keys,
        Command::Copy,
        Command::Close,
    ] {
        for page in [Page::Groups, Page::Posts, Page::Thread] {
            assert!(compact::carries(page, command), "{command:?} on {page:?}");
        }
    }
}

#[test]
fn a_page_s_menu_is_its_own_lines_under_the_names_they_come_from() {
    let open = Open {
        thread: false,
        group: true,
        hide_read: false,
        zoom: false,
        signed_in: true,
        subscribable: true,
    };
    let account = menus::account_line(Vec::new(), None);
    let intl = Intl::new(&["en"]);
    for page in [Page::Groups, Page::Posts, Page::Thread] {
        let menus = compact::entries(page, Labels::default(), &open, account.clone());
        assert!(!menus.is_empty(), "{page:?} opens nothing at all");
        for entry in &menus {
            let MenuEntry::Item(item) = entry else {
                continue;
            };
            // Under a real menu's name, and with something in it (1.13).
            let said = match &item.label {
                Text::Message(at) => intl.format(at),
                Text::Plain(at) => at.clone(),
            };
            let named = MENUS
                .into_iter()
                .any(|menu| intl.format(&menu.title()) == said);
            assert!(named, "{page:?} opens a menu that is nobody's: {said}");
            let inside = item.submenu.clone().unwrap_or_default();
            assert!(!inside.is_empty(), "{page:?} opens an empty menu");
            for line in inside {
                let MenuEntry::Item(line) = line else {
                    continue;
                };
                // The account line is the one thing that isn't a command: what's in it is
                // what the server said (1.11).
                if line.command >= keys::ACCOUNT_FIRST {
                    continue;
                }
                // Every line is a command this page carries.
                let command = table()
                    .into_iter()
                    .find(|what| what.command() == line.command)
                    .unwrap_or_else(|| panic!("{page:?} has a line that is no command"));
                assert!(
                    compact::carries(page, command),
                    "{page:?} shows {} which it doesn't carry",
                    command.command()
                );
            }
        }
        // And every line the page carries is there: nothing is lost between the table and
        // the menu a person opens.
        let shown: Vec<u32> = lines(page).into_iter().map(|(at, _)| at).collect();
        let wanted: Vec<u32> = MENUS
            .into_iter()
            .flat_map(|menu| menu.commands())
            .filter(|command| compact::carries(page, *command))
            .map(Command::command)
            .collect();
        for at in &wanted {
            assert!(
                shown.contains(at),
                "a line numbered {at} is carried and not shown"
            );
        }
        assert_eq!(
            shown.len(),
            wanted.len(),
            "{page:?} shows a different number of lines than it carries"
        );
    }
}

#[test]
fn a_line_that_cant_be_used_now_is_drawn_as_one_that_cant() {
    // The same answer the menu bar gives the same line (1.9): signed out, the lines that
    // write are there and can't be used.
    let signed_out = Open {
        thread: true,
        group: true,
        hide_read: false,
        zoom: false,
        signed_in: false,
        subscribable: true,
    };
    let found = {
        let account = menus::account_line(Vec::new(), None);
        let mut found = Vec::new();
        for entry in compact::entries(Page::Thread, Labels::default(), &signed_out, account) {
            let MenuEntry::Item(item) = entry else {
                continue;
            };
            for line in item.submenu.unwrap_or_default() {
                let MenuEntry::Item(line) = line else {
                    continue;
                };
                if line.command >= keys::ACCOUNT_FIRST {
                    continue;
                }
                found.push((line.command, line.enabled));
            }
        }
        found
    };
    for command in [Command::Reply, Command::Upvote, Command::Downvote] {
        let (_, enabled) = found
            .iter()
            .find(|(at, _)| *at == command.command())
            .unwrap_or_else(|| panic!("{} is on the thread page", command.command()));
        assert!(!enabled, "{command:?} can be used while signed out");
    }
    // A thumb's target says the same thing at the same time (1.13).
    let open = Open {
        signed_in: true,
        ..signed_out
    };
    for aim in compact::aims(Page::Thread) {
        let allowed = aim.allowed(&open);
        match aim {
            Aim::Command(Command::Reply) | Aim::Command(Command::Upvote) => {
                assert!(allowed, "{aim:?} can't be used with an account")
            }
            _ => {}
        }
    }
}

#[test]
fn a_submenu_is_numbered_where_no_command_is() {
    // The top bar's menu opens submenus; their numbers must never be taken for a command,
    // an account, or one of the two choices the thumb bar's `Sort` makes.
    let account = menus::account_line(Vec::new(), None);
    let open = Open {
        thread: false,
        group: true,
        hide_read: false,
        zoom: false,
        signed_in: true,
        subscribable: true,
    };
    for page in [Page::Groups, Page::Posts, Page::Thread] {
        for entry in compact::entries(page, Labels::default(), &open, account.clone()) {
            let MenuEntry::Item(item) = entry else {
                continue;
            };
            let at = item.command;
            // No command is numbered here, and no account is: the window reads a number
            // in order — the table first, then the two choices the thumb bar's `Sort`
            // makes, then the accounts it actually has — and a submenu's number answers
            // to none of them, so opening one asks for nothing (1.13).
            assert!(
                keys::ALL.into_iter().all(|what| what.command() != at),
                "a submenu shares a number with a command"
            );
            assert!(
                at >= keys::ACCOUNT_FIRST + keys::ALL.len() as u32,
                "a submenu is numbered where an account could be"
            );
        }
    }
}
