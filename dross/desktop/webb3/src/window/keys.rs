//! The window's keys: PARITY.md section 2.12, as `Root_PreviewKeyDown` and the accelerators have them in the Windows client.
//! These reach here only when no control wanted them. A text field wants what it can type and its own editing shortcuts, so
//! all of these work from one, and a letter with no modifier never does anything but J and K: nothing answers an Inbox item
//! by accident. Super is the primary modifier and Ctrl works too (TOOLKIT.md).
use alloc::vec::Vec;
use super::{App, PAGE_TASK};
use crate::route::{Route, Section};
use oscar_ui::{AnyId, Backend, Key, Mods, Ui};

/// Super or Ctrl and a number, in order.
const NUMBERED: [Section; 5] = [Section::Inbox, Section::Webb, Section::Tasks, Section::Files, Section::Notes];

impl App {
    /// Does what a key does in the whole window. Whether it was one of those.
    pub(super) fn window_key<B: Backend>(&mut self, ui: &mut Ui<B>, key: Key, mods: Mods) -> bool {
        let (shift, alt) = (mods.has(Mods::SHIFT), mods.has(Mods::ALT));
        // Ctrl+Shift+N, Ctrl+Shift+E and so on aren't these.
        let command = mods.shortcut() && !shift && !alt;
        let bare = !mods.shortcut() && !alt;
        match key {
            Key::Escape => self.escape(ui, key, mods),
            Key::Left if alt => self.back(ui),
            Key::Right if alt => self.forward(ui),
            Key::Back => self.back(ui),
            Key::Forward => self.forward(ui),
            Key::Function(5) if bare && !shift => self.refresh_all(ui),
            Key::Function(6) if bare => self.move_pane(ui, shift),
            Key::Function(10) if bare && shift => self.menu_key(ui, key, mods),
            Key::Menu => self.menu_key(ui, key, mods),
            Key::Character(letter @ ('j' | 'J' | 'k' | 'K')) if bare => self.step(ui, matches!(letter, 'j' | 'J')),
            Key::Character(c) if command => return self.command_key(ui, c),
            _ => return false,
        }
        true
    }

    /// Super or Ctrl with a key.
    fn command_key<B: Backend>(&mut self, ui: &mut Ui<B>, c: char) -> bool {
        match c.to_ascii_lowercase() {
            digit @ '1'..='5' => {
                self.open_section(ui, NUMBERED[digit as usize - '1' as usize]);
                self.keyboard_to_section(ui);
            }
            'k' | 'e' => self.search.focus(ui),
            'n' if self.route.section() != Section::Scouts => self.shared.go_to(Route::NewTask),
            ',' => {
                self.open_section(ui, Section::Settings);
                self.keyboard_to_section(ui);
            }
            'q' => self.close(),
            // With the keyboard in a conversation, it finds in that. Anywhere else in Tasks it's the filter, and what a
            // search found gives way to the list it filters.
            'f' if self.route.section() == Section::Tasks && !self.keyboard_in_page(ui) => {
                if self.search.listing() {
                    self.leave_search_for_list(ui);
                }
                self.tasks.find(&mut self.shared);
            }
            _ => return false,
        }
        true
    }

    /// A section with more to say of its rows has first go at the keys for a row's menu.
    fn menu_key<B: Backend>(&mut self, ui: &mut Ui<B>, key: Key, mods: Mods) {
        if !self.route_event(ui, oscar_ui::Event::UnhandledKey { key, mods }) {
            self.keyboard_menu(ui);
        }
    }

    /// The keyboard follows the window to a section, so that the keys for its list work at once.
    fn keyboard_to_section<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if self.list_showing {
            ui.focus(self.list);
        }
    }

    /// In order: what's asked for in a field or Find, Settings' own way back, and back to the list in a window that has room
    /// for one or the other.
    fn escape<B: Backend>(&mut self, ui: &mut Ui<B>, key: Key, mods: Mods) {
        if self.route_event(ui, oscar_ui::Event::UnhandledKey { key, mods }) {
            return;
        }
        if self.route.section() == Section::Settings && self.history.previous().is_some_and(|place| place.section() == Section::Settings) {
            self.back(ui);
        } else if self.back_showing {
            self.back_to_list(ui);
        }
    }

    /// F5, and what the error strip's Retry does: everything is asked for again, as when the stream connects, and the
    /// streams try now rather than when they next would.
    pub(super) fn refresh_all<B: Backend>(&mut self, ui: &mut Ui<B>) {
        self.strip.clear(ui);
        self.shared.ask(crate::net::Request::Reconnect);
        // It's the only stream a task has, and connecting it says what has been missed.
        let watching = self.shared.watching.clone();
        if watching.is_some() {
            self.shared.ask(crate::net::Request::Watch(watching));
        }
        self.hear(ui, crate::net::News::Stale);
        self.shared.list_stale = true;
    }

    /// F6: the next part of the window that has room for the keyboard, or the one before it. As in the Windows client: search,
    /// the sections, the list, what's open, and a task's message box.
    fn move_pane<B: Backend>(&mut self, ui: &mut Ui<B>, backward: bool) {
        // Each is what the keyboard is in when it's there, and where it goes.
        let mut panes: Vec<(AnyId, AnyId)> = Vec::new();
        panes.push((self.search.field(), self.search.field()));
        panes.push((self.sections.into(), self.sidebar.list().into()));
        if self.list_showing {
            panes.push((self.list_pane.into(), self.list.into()));
        }
        if self.detail_showing {
            if self.page_of(&self.route) == PAGE_TASK {
                // What's left of what's open goes with the conversation.
                let [conversation, message_box] = self.task.panes();
                panes.push((self.detail_pane.into(), conversation));
                panes.push((message_box, message_box));
            } else {
                panes.push((self.detail_pane.into(), self.detail_pane.into()));
            }
        }
        let at = panes.iter().rposition(|(within, _)| ui.focus_within(*within));
        let count = panes.len();
        for step in 1..=count {
            let next = match (at, backward) {
                (Some(at), false) => (at + step) % count,
                (Some(at), true) => (at + count * step - step) % count,
                (None, false) => step - 1,
                (None, true) => count - step,
            };
            if ui.focus_first_within(panes[next].1) {
                return;
            }
        }
    }
}
