//! The menu bar, built from the table in `keys` (1.9). The order and the words are the
//! table's; what this adds is which lines are open now and which are marked, which is what
//! the model says at the moment.

use super::keys::{ACCOUNT_FIRST, Command, MENUS, Menu};
use crate::m;
use alloc::{string::String, vec, vec::Vec};
use oscar_ui::{
    Cx, Ui,
    widgets::{MenuBar, MenuEntry, MenuItem},
};

/// The bar as it opens. What changes after this is said by `App::sync_menus`, so that a
/// menu a person is looking at isn't rebuilt and closed under them.
pub fn bar() -> MenuBar {
    let mut bar = MenuBar::new();
    for menu in MENUS {
        bar = bar.menu(menu.title(), entries(menu, Labels::default()));
    }
    bar
}

/// What two commands are called depends on what they'd do: the same line either asks to
/// join a group or to leave it (1.4), and either marks a post read or unread again (1.9).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Labels {
    pub subscribed: bool,
    pub read: bool,
}

/// One menu's lines.
pub fn entries(menu: Menu, labels: Labels) -> Vec<MenuEntry> {
    let mut out: Vec<MenuEntry> = menu
        .commands()
        .map(|command| match command {
            Command::Subscribe if labels.subscribed => labeled(command, m::cmd_unsubscribe()),
            Command::MarkRead if labels.read => labeled(command, m::cmd_mark_unread()),
            _ => command.item(),
        })
        .collect();
    if menu == Menu::File {
        // The accounts come first: they're what the window is about, and the rest of File
        // is where the program itself is (1.11).
        let mut accounts = Vec::from([account_line(Vec::new(), None)]);
        accounts.append(&mut out);
        out = accounts;
    }
    out
}

/// A line with the table's words on it.
pub fn labeled(command: Command, words: oscar_ui::Msg) -> MenuEntry {
    super::keys::labeled(command, words)
}

/// The Account line, with whatever accounts there are beside it (1.11). The chosen one is
/// marked; with none, the one line is the words that say so, and it can't be used.
pub fn accounts(names: &[String], chosen: Option<usize>, signed_in: bool) -> Vec<MenuEntry> {
    if !signed_in || names.is_empty() {
        return vec![MenuEntry::Item(
            MenuItem::new(m::not_signed_in(), ACCOUNT_FIRST + 1).enabled(false),
        )];
    }
    names
        .iter()
        .enumerate()
        .map(|(at, name)| {
            MenuEntry::Item(
                MenuItem::new(name.clone(), ACCOUNT_FIRST + 1 + at as u32)
                    .checked(Some(at) == chosen)
                    .radio(),
            )
        })
        .collect()
}

/// The File menu with its accounts: the one place a menu holds something the table can't,
/// because what's in it is what the server says (1.11).
pub fn account_line(names: Vec<String>, chosen: Option<usize>) -> MenuEntry {
    MenuEntry::Item(MenuItem::new(m::account(), ACCOUNT_FIRST).submenu(accounts(
        &names,
        chosen,
        !names.is_empty(),
    )))
}

/// Which lines the state lets the person use, and which are marked (1.9). A command that
/// has nothing to act on is drawn so and can't be chosen, rather than doing nothing.
pub struct Open {
    /// A thread is open, so its commands have something to act on.
    pub thread: bool,
    /// A group is open, so its commands have one.
    pub group: bool,
    /// Reading is hidden, so the View line is marked.
    pub hide_read: bool,
    /// The reading pane has the window.
    pub zoom: bool,
    /// There's an account to switch between. Writing is what an account is for, so
    /// without one every command that would change something somewhere else is drawn
    /// as one that can't be used (1.8).
    pub signed_in: bool,
    /// The open group is one a person can join or leave. A `+` group, Front page, All
    /// and a person's posts can't (1.8).
    pub subscribable: bool,
}

/// Says it to the bar. Only the lines whose state differs are touched.
pub fn sync<B: oscar_ui::Backend>(ui: &mut Ui<B>, bar: oscar_ui::Id<MenuBar>, state: &Open) {
    let wanted = [
        (Command::HideRead, state.hide_read),
        (Command::Zoom, state.zoom),
    ];
    let _ = ui.update(bar, |bar, cx: &mut Cx| {
        for (command, marked) in wanted {
            bar.set_checked(cx, command.command(), marked);
        }
        for command in super::keys::ALL {
            bar.set_enabled(cx, command.command(), allowed(command, state));
        }
    });
}

/// Which line the state lets the person use (1.9). What is drawn as unusable is asked
/// nothing when it is reached another way — by its key, or by a number from a menu that
/// was open before the state changed — so this is what the window does as well as what
/// it shows, and the toolbar's buttons are said the same way (1.3).
pub fn allowed(command: Command, state: &Open) -> bool {
    // What needs an account, whatever else it needs (1.8).
    let needs_account = [
        Command::Reply,
        Command::Upvote,
        Command::Downvote,
        Command::NewPost,
        Command::Subscribe,
    ];
    let needs_thread = [
        Command::Find,
        Command::Collapse,
        Command::CollapseAll,
        Command::NextComment,
        Command::PreviousComment,
        Command::GetComments,
        Command::CopyLink,
        Command::Reply,
        Command::Upvote,
        Command::Downvote,
    ];
    // Marking a post read is the one Post command that works without a thread: what's
    // chosen in the list is enough (1.9).
    let needs_group = [
        Command::GetNew,
        Command::Search,
        Command::MarkAllRead,
        Command::Subscribe,
        Command::CopyLink,
        Command::MarkRead,
    ];
    // A line that needs an account and something to act on needs both.
    if needs_account.contains(&command) {
        return state.signed_in
            && match command {
                Command::Subscribe => state.subscribable,
                c if needs_thread.contains(&c) => state.thread,
                c if needs_group.contains(&c) => state.group,
                _ => true,
            };
    }
    match command {
        c if needs_thread.contains(&c) => state.thread,
        c if needs_group.contains(&c) => state.group,
        _ => true,
    }
}
