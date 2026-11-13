//! The one table of what the program can be asked to do (1.9). The menu bar, the keys and
//! the Keys window are all built from here, so the three can't disagree about what a key
//! does, or about what a command is called.
//!
//! A single key is a letter on a Latin layout, and it's the *key* rather than the letter
//! that's matched: on a layout that isn't Latin the same physical key does the same thing
//! (1.9). Super is the primary modifier, and Ctrl works as its alias (TOOLKIT.md).

use crate::m;
use alloc::{format, string::String, vec::Vec};
use oscar_intl::Intl;
use oscar_ui::{
    Backend, Event, Id, Key, Mods, Msg, Ui,
    widgets::{
        Frame, List, ListRow, MenuEntry, MenuItem, RowKind, Scroll, Text, primary_shift_shortcut,
        primary_shortcut,
    },
};

/// The number the first command is reported as. Nothing else reports a command in this
/// range: the comment sort's menu has its own, above this.
pub const COMMAND_FIRST: u32 = 0x3000;
/// The first of the account submenu's lines, which are accounts rather than commands and so
/// are numbered after every command there is.
pub const ACCOUNT_FIRST: u32 = COMMAND_FIRST + ALL.len() as u32;

/// The commands, in the order the menus show them. The Keys window lists them in this order.
pub const ALL: [Command; 28] = [
    Command::Server,
    Command::Close,
    Command::Copy,
    Command::SelectAll,
    Command::Find,
    Command::Zoom,
    Command::HideRead,
    Command::Collapse,
    Command::CollapseAll,
    Command::NextComment,
    Command::PreviousComment,
    Command::NextPost,
    Command::PreviousPost,
    Command::NextUnread,
    Command::ReadOn,
    Command::GoTo,
    Command::GetNew,
    Command::Search,
    Command::MarkAllRead,
    Command::Subscribe,
    Command::NewPost,
    Command::Reply,
    Command::Upvote,
    Command::Downvote,
    Command::MarkRead,
    Command::GetComments,
    Command::CopyLink,
    Command::Keys,
];

/// What the person can ask for, from a menu, a key, or the toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    // File. The accounts are a submenu of their own, since what's in them is what the
    // server says and not something a table can hold (1.11).
    Server,
    Close,
    // Edit.
    Copy,
    SelectAll,
    Find,
    // View.
    Zoom,
    HideRead,
    Collapse,
    CollapseAll,
    NextComment,
    PreviousComment,
    NextPost,
    PreviousPost,
    NextUnread,
    ReadOn,
    // Group.
    GoTo,
    GetNew,
    Search,
    MarkAllRead,
    Subscribe,
    // Post.
    NewPost,
    Reply,
    Upvote,
    Downvote,
    MarkRead,
    GetComments,
    CopyLink,
    // Help.
    Keys,
}

/// Which menu a command is under. The order here is the order of the menu bar (1.9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    File,
    Edit,
    View,
    Group,
    Post,
    Help,
}

/// The menus, in the order they are drawn.
pub const MENUS: [Menu; 6] = [
    Menu::File,
    Menu::Edit,
    Menu::View,
    Menu::Group,
    Menu::Post,
    Menu::Help,
];

impl Menu {
    /// The menu's title in the menu bar.
    pub fn title(self) -> Msg {
        match self {
            Self::File => m::menu_file(),
            Self::Edit => m::menu_edit(),
            Self::View => m::menu_view(),
            Self::Group => m::menu_group(),
            Self::Post => m::menu_post(),
            Self::Help => m::menu_help(),
        }
    }

    /// Its commands, in order.
    pub fn commands(self) -> impl Iterator<Item = Command> {
        ALL.into_iter().filter(move |at| at.menu() == self)
    }
}

/// A menu line with given words on it, for the one command whose name depends on the state
/// (Subscribe, which is Unsubscribe in a group you're in).
pub fn labeled(command: Command, words: Msg) -> MenuEntry {
    let mut line = MenuItem::new(words, command.command());
    if let Some(shortcut) = command.key() {
        line = line.shortcut(shortcut.words());
    }
    MenuEntry::Item(line)
}

/// The command a key does, if it does one. The table is looked through in order, so a key
/// that two commands share is the first of them (1.9).
pub fn find(key: Key, mods: Mods) -> Option<Command> {
    ALL.into_iter()
        .find(|command| command.key().is_some_and(|at| at.matches(key, mods)))
        .or_else(|| {
            ALL.into_iter()
                .find(|command| command.also().is_some_and(|at| at.matches(key, mods)))
        })
}

/// A key with no modifier, and nothing else: what 1.9 calls a single key.
fn only(key: Key) -> Shortcut {
    Shortcut {
        key,
        shift: false,
        primary: false,
    }
}

/// A single key with Shift on it.
fn shifted(key: Key) -> Shortcut {
    Shortcut {
        key,
        shift: true,
        primary: false,
    }
}

/// The primary modifier with a key: what a menu writes as `Cmd-C`.
fn primary(key: Key) -> Shortcut {
    Shortcut {
        key,
        shift: false,
        primary: true,
    }
}

/// A key, and what's held with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub key: Key,
    pub shift: bool,
    pub primary: bool,
}

impl Shortcut {
    /// Whether this key is this one. What a layout types with it is not what's asked: the
    /// position is, so a Cyrillic keyboard still reads on with the same key (1.9).
    pub fn matches(self, key: Key, mods: Mods) -> bool {
        if key != self.key {
            return false;
        }
        let (shift, primary, alt) = (mods.has(Mods::SHIFT), mods.shortcut(), mods.has(Mods::ALT));
        // A function key is itself: nothing may be held with it.
        match self.key {
            Key::Function(_) => !shift && !primary && !alt,
            _ => shift == self.shift && primary == self.primary && !alt,
        }
    }

    /// The key written out for the Keys window, which is a list of rows and not a menu
    /// (1.9).
    pub fn said(self, intl: &Intl) -> String {
        let letter = key_words(self.key);
        if self.primary {
            return intl.format(&primary_shortcut(&letter));
        }
        if self.shift {
            return intl.format(&primary_shift_shortcut(&letter));
        }
        letter
    }

    /// What the menu writes at the end of the line, and the Keys window says.
    pub fn words(self) -> Text {
        let letter = key_words(self.key);
        if self.primary {
            return primary_shortcut(&letter).into();
        }
        if self.shift {
            return primary_shift_shortcut(&letter).into();
        }
        // A single key is written as itself, with no modifier in front of it.
        letter.into()
    }
}

/// A key's name, as it is written on the keyboard.
fn key_words(key: Key) -> String {
    use oscar_ui::Key::*;
    match key {
        Character(' ') => "Space".into(),
        Character(c) => c.to_uppercase().collect(),
        Escape => "Esc".into(),
        Tab => "Tab".into(),
        Backspace => "Backspace".into(),
        Function(n) => format!("F{n}"),
        _ => String::new(),
    }
}

impl Command {
    /// The menu it's under.
    pub fn menu(self) -> Menu {
        use Command::*;
        match self {
            Server | Close => Menu::File,
            Copy | SelectAll | Find => Menu::Edit,
            Zoom | HideRead | Collapse | CollapseAll | NextComment | PreviousComment | NextPost
            | PreviousPost | NextUnread | ReadOn => Menu::View,
            GoTo | GetNew | Search | MarkAllRead | Subscribe => Menu::Group,
            NewPost | Reply | Upvote | Downvote | MarkRead | GetComments | CopyLink => Menu::Post,
            Keys => Menu::Help,
        }
    }

    /// Its number, which is what comes back as `Event::Command`. The menu bar looks a
    /// number up across every menu at once, so it can't be per-menu.
    pub fn command(self) -> u32 {
        COMMAND_FIRST
            + ALL
                .iter()
                .position(|at| *at == self)
                .expect("every command is in the table") as u32
    }

    /// What it's called. `Subscribe` and `Unsubscribe` are one item whose words depend on
    /// being subscribed, and are said by the menu rather than here.
    pub fn label(self) -> Msg {
        use Command::*;
        match self {
            Server => m::cmd_server(),
            Close => m::menu_close(),
            Copy => m::cmd_copy(),
            SelectAll => m::cmd_select_all(),
            Find => m::cmd_find(),
            Zoom => m::cmd_zoom(),
            HideRead => m::cmd_hide_read(),
            Collapse => m::cmd_collapse(),
            CollapseAll => m::cmd_collapse_all(),
            NextComment => m::cmd_next_comment(),
            PreviousComment => m::cmd_prev_comment(),
            NextPost => m::cmd_next_post(),
            PreviousPost => m::cmd_prev_post(),
            NextUnread => m::cmd_next_unread(),
            ReadOn => m::cmd_read_on(),
            GoTo => m::cmd_go_to(),
            GetNew => m::cmd_get_new(),
            Search => m::cmd_search(),
            MarkAllRead => m::cmd_mark_all_read(),
            Subscribe => m::cmd_subscribe(),
            NewPost => m::cmd_new_post(),
            Reply => m::cmd_reply(),
            Upvote => m::cmd_upvote(),
            Downvote => m::cmd_downvote(),
            MarkRead => m::cmd_mark_read(),
            GetComments => m::cmd_get_comments(),
            CopyLink => m::cmd_copy_link(),
            Keys => m::cmd_keys(),
        }
    }

    /// The key that does it, if one does. Only the first of two ways is written on the
    /// menu line: `Get New Posts` is F5 and also Super-R, and the menu says F5.
    pub fn key(self) -> Option<Shortcut> {
        use Command::*;
        let letter = |c: char| only(Key::Character(c));
        Some(match self {
            Close => primary(Key::Character('w')),
            Copy => primary(Key::Character('c')),
            SelectAll => primary(Key::Character('a')),
            Find => primary(Key::Character('f')),
            Zoom => letter('z'),
            HideRead => letter('h'),
            Collapse => letter('c'),
            CollapseAll => shifted(Key::Character('c')),
            NextComment => letter('j'),
            PreviousComment => letter('k'),
            NextPost => letter('n'),
            PreviousPost => letter('p'),
            NextUnread => shifted(Key::Character('n')),
            ReadOn => only(Key::Character(' ')),
            GoTo => letter('g'),
            GetNew => only(Key::Function(5)),
            Search => letter('/'),
            MarkAllRead => shifted(Key::Character('m')),
            NewPost => primary(Key::Character('n')),
            Reply => letter('r'),
            Upvote => letter('u'),
            Downvote => letter('d'),
            MarkRead => letter('m'),
            Keys => only(Key::Function(1)),
            // These are asked for from a menu or the toolbar (1.9).
            Server | Subscribe | GetComments | CopyLink => return None,
        })
    }

    /// The other way, for a command with two (Get new posts is F5 and Super-R).
    pub fn also(self) -> Option<Shortcut> {
        match self {
            Self::GetNew => Some(primary(Key::Character('r'))),
            _ => None,
        }
    }

    /// Whether the key needs the reading pane or a thread before it can do anything (1.9).
    pub fn needs_thread(self) -> bool {
        use Command::*;
        matches!(
            self,
            Find | Collapse
                | CollapseAll
                | NextComment
                | PreviousComment
                | GetComments
                | CopyLink
                | Reply
        )
    }

    /// A line of a menu: its words, its key, and what comes back when it's used.
    pub fn item(self) -> MenuEntry {
        labeled(self, self.label())
    }
}

/// The Keys window (1.9): every command and the key that does it, said from this table so
/// that the window, the menus and the keys themselves can't disagree. It is a child window
/// of the main one, like a picture is.
pub struct Window {
    list: Id<List>,
    /// Set when it has been asked to close; the program drops the window, which ends it.
    closed: bool,
}

/// A window the whole table fits in (1.9).
pub const KEYS_WIDTH: u32 = 420;
pub const KEYS_HEIGHT: u32 = 640;

impl Window {
    /// The window's one control.
    pub fn build<B: Backend>(window: &mut Ui<B>) -> Self {
        let frame = window.add(window.root(), Frame::sunken());
        window.set_flex(frame, 1);
        let scroll = window.add(frame, Scroll::new());
        let list = window.add(scroll, List::new().without_type_ahead());
        Self {
            list,
            closed: false,
        }
    }

    /// What it shows: the menus in order, each command with its key at the end of the
    /// line, and at the end the one thing a key here can't do (1.11).
    pub fn rows(intl: &Intl) -> Vec<ListRow> {
        let mut rows = Vec::new();
        for menu in MENUS {
            rows.push(ListRow {
                key: format!("menu/{}", menu as usize),
                kind: RowKind::Heading,
                title: intl.format(&menu.title()),
                ..Default::default()
            });
            for what in menu.commands() {
                let key = what
                    .key()
                    .map(|at| at.said(intl))
                    .unwrap_or_else(String::new);
                rows.push(ListRow {
                    key: format!("cmd/{}", what.command()),
                    kind: RowKind::Item,
                    depth: 1,
                    title: intl.format(&what.label()),
                    trailing: key,
                    ..Default::default()
                });
            }
        }
        // Signing in is not one of the keys: qoi has no pass through this program (1.11).
        rows.push(ListRow {
            key: "sign-in".into(),
            kind: RowKind::Message,
            title: intl.format(&m::sign_in_hint()),
            ..Default::default()
        });
        rows
    }

    /// Fills it. `rows` is built outside, because the window is what holds the words.
    pub fn refresh<B: Backend>(&self, window: &mut Ui<B>) {
        let rows = Self::rows(window.intl());
        window.update(self.list, |list, cx| list.set_rows(cx, rows));
    }

    /// One event from the window: Escape or its close box ends it (1.9).
    pub fn event(&mut self, event: &Event) {
        match event {
            Event::UnhandledKey {
                key: Key::Escape, ..
            }
            | Event::CloseRequested => self.closed = true,
            _ => {}
        }
    }

    /// Whether the window has been asked to close.
    pub fn closed(&self) -> bool {
        self.closed
    }
}
