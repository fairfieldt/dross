//! The small layout (1.13): one page at a time, a bar at the top of the window and one at
//! the bottom for the thumb.
//!
//! Nothing here is a new thing the program can do. Every target is a command out of the
//! table in [`super::keys`], drawn unusable exactly when the menu line of the same name
//! is, and what the pages show is what the desktop window's panes show — the same lists,
//! the same document, given the whole window one at a time. What this file decides is only
//! which of those a page carries, and what the two bars are made of.

use super::keys::{Command, MENUS};
use super::menus::{self, Labels};
use super::page::Page;
use crate::icons;
use alloc::{vec, vec::Vec};
use oscar_ui::{
    Msg,
    widgets::{Icon, MenuEntry, MenuItem},
};

/// The number a page's menu submenu answers with. No command reports it and no command is
/// numbered down here: commands are `keys::COMMAND_FIRST` and below `ACCOUNT_FIRST`.
const SUBMENU: u32 = 0x4000;

/// What one of the thumb bar's targets asks for (1.13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aim {
    /// A command from the table. Everything in the bar is one of these but `Sort`.
    Command(Command),
    /// The list's sort (1.5). It is not a command of its own: the bar's `Sort` opens the
    /// choosing that the desktop window's sort row does, and does the same with what is
    /// chosen there.
    Sort,
}

/// The thumb bar's targets for a page, in the order 1.13 gives them. Only the two reading
/// pages have a thumb bar; Groups asks for nothing at the bottom of its window (1.13).
pub fn aims(page: Page) -> Vec<Aim> {
    use super::keys::Command::*;
    match page {
        Page::Posts => vec![
            Aim::Command(GetNew),
            Aim::Command(Search),
            Aim::Sort,
            Aim::Command(NextUnread),
        ],
        Page::Thread => {
            vec![
                Aim::Command(Upvote),
                Aim::Command(Downvote),
                Aim::Command(Reply),
                Aim::Command(NextUnread),
            ]
        }
        _ => Vec::new(),
    }
}

impl Aim {
    /// The command it asks for, which is what the window is told when it's used. `Sort`
    /// has none: it opens a choosing rather than doing a thing.
    pub fn command(self) -> Option<Command> {
        match self {
            Self::Command(command) => Some(command),
            Self::Sort => None,
        }
    }

    /// Its picture. The bars are pictures with the command's own words as their name, the
    /// way the desktop window's toolbar is (1.3) — at four to a phone's width there is no
    /// room for the words as well, and a name is what a screen reader and a test read.
    pub fn icon(self) -> Icon {
        match self.command() {
            Some(Command::GetNew) => icons::GET_NEW,
            Some(Command::Search) => icons::SEARCH,
            Some(Command::NextUnread) => icons::NEXT_UNREAD,
            Some(Command::Upvote) => icons::UPVOTE,
            Some(Command::Downvote) => icons::DOWNVOTE,
            Some(Command::Reply) => icons::REPLY,
            _ => icons::SORT,
        }
    }

    /// What the command's own menu line says (1.13), including the two lines whose words
    /// depend on what they'd do.
    pub fn label(self, labels: Labels) -> Msg {
        match self {
            Self::Command(Command::Subscribe) if labels.subscribed => crate::m::cmd_unsubscribe(),
            Self::Command(Command::MarkRead) if labels.read => crate::m::cmd_mark_unread(),
            Self::Command(command) => command.label(),
            Aim::Sort => crate::m::sort(),
        }
    }

    /// Whether it can be used now (1.13). The same answer the menu line is given: a bar's
    /// target is unusable exactly when the line that carries the same command is.
    pub fn allowed(self, open: &menus::Open) -> bool {
        match self {
            // Nothing to choose a sort of without a group's list.
            Aim::Sort => open.group,
            Self::Command(command) => menus::allowed(command, open),
        }
    }
}

/// Whether this page carries a command's line in its menu (1.13).
///
/// A page carries a line when it has the thing the line acts on, and not otherwise: being
/// on the page and being usable *now* are two different things, and it is [`menus::allowed`]
/// that says the second, exactly as the menu bar does. Where a line would change something
/// the page can't show it isn't carried at all — `Next post` moves a choice in a list that
/// isn't on the screen, and `Zoom` takes a window down to the reading pane when every page
/// already is one pane.
pub fn carries(page: Page, command: Command) -> bool {
    use super::keys::Command::*;
    // The window's own lines, which are about the program rather than what's on the page.
    let always = [Server, Close, Copy, SelectAll, Keys];
    // What a thread is asked for.
    let thread = [
        Find,
        Collapse,
        CollapseAll,
        NextComment,
        PreviousComment,
        GetComments,
        CopyLink,
        Reply,
        Upvote,
        Downvote,
    ];
    // What only a list is asked for: each moves or marks the list itself.
    let posts = [
        HideRead,
        NextPost,
        PreviousPost,
        ReadOn,
        GetNew,
        MarkAllRead,
    ];
    // What a post is asked for, whether it's being read or only chosen in the list.
    let either = [NextUnread, Subscribe, NewPost, MarkRead];
    // Where to go, and what to look for, from either of the two pages that choose them.
    let choosing = [GoTo, Search];
    if always.contains(&command) {
        return true;
    }
    if thread.contains(&command) {
        return page == Page::Thread;
    }
    if posts.contains(&command) {
        return page == Page::Posts;
    }
    if either.contains(&command) {
        return matches!(page, Page::Posts | Page::Thread);
    }
    if choosing.contains(&command) {
        return matches!(page, Page::Groups | Page::Posts);
    }
    // `Zoom`, which is what's left, is on no page: see above.
    false
}

/// The menu the top bar's button opens (1.13): the table's own order, under the names of
/// the menus the lines come from, and only the lines this page carries. A line the state
/// can't act on is drawn as one that can't be used, which is what the menu bar does with
/// the same line (1.9). The account line comes from [`menus`], because what's in it is
/// what the server says rather than anything the table knows.
pub fn entries(
    page: Page,
    labels: Labels,
    open: &menus::Open,
    account: MenuEntry,
) -> Vec<MenuEntry> {
    MENUS
        .iter()
        .filter_map(|menu| {
            let mut lines: Vec<MenuEntry> = menu
                .commands()
                .filter(|command| carries(page, *command))
                .map(|command| {
                    let words = match command {
                        Command::Subscribe if labels.subscribed => {
                            Some(crate::m::cmd_unsubscribe())
                        }
                        Command::MarkRead if labels.read => Some(crate::m::cmd_mark_unread()),
                        _ => None,
                    };
                    let line = match words {
                        Some(words) => menus::labeled(command, words),
                        None => command.item(),
                    };
                    usable(line, menus::allowed(command, open))
                })
                .collect();
            if menu == &super::keys::Menu::File {
                lines.insert(0, account.clone());
            }
            (!lines.is_empty()).then(|| {
                MenuEntry::Item(MenuItem::new(menu.title(), SUBMENU + *menu as u32).submenu(lines))
            })
        })
        .collect()
}

/// Says whether a line can be used now, keeping everything else about it.
fn usable(line: MenuEntry, allowed: bool) -> MenuEntry {
    match line {
        MenuEntry::Item(item) => MenuEntry::Item(item.enabled(allowed)),
        other => other,
    }
}
