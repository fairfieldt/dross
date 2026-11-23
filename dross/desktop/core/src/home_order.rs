//! The user's Home arrangement. Unknown installed commands are appended in catalog order.
//! Entries for temporarily unavailable applications keep their relative order across boots.
use super::*;

pub const HOME_ORDER_BYTES: usize = home::MAX_HOME_APPS * 67;
#[derive(Default)]
pub(super) struct Order {
    entries: Vec<(String, bool)>,
    pending: bool,
    editing: Option<String>,
    held: Option<(String, u64)>,
    suppress_release: bool,
    pressed: Option<Action>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Favorite,
    Earlier,
    Later,
    Done,
}
fn command_valid(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && !s.chars().any(char::is_control)
}
impl Order {
    fn favorite(&self, cmd: &str) -> bool {
        self.entries.iter().any(|(id, pin)| id == cmd && *pin)
    }
    pub(super) fn sort(&self, apps: &mut [HomeApp]) {
        apps.sort_by_key(|app| {
            self.entries
                .iter()
                .enumerate()
                .find(|(_, e)| e.0 == app.command)
                .map_or((true, usize::MAX), |(i, e)| (!e.1, i))
        });
    }
    fn remember(&mut self, apps: &[HomeApp], favorite: Option<&str>) {
        let mut next: Vec<_> = apps
            .iter()
            .filter(|a| command_valid(&a.command))
            .map(|a| {
                (
                    a.command.clone(),
                    self.favorite(&a.command) ^ (favorite == Some(&a.command)),
                )
            })
            .collect();
        for entry in &self.entries {
            if next.len() >= home::MAX_HOME_APPS {
                break;
            }
            if !next.iter().any(|v| v.0 == entry.0) {
                next.push(entry.clone());
            }
        }
        next.sort_by_key(|entry| !entry.1);
        self.entries = next;
        self.pending = true;
    }
    pub(super) fn badge(&self, cmd: &str, c: &mut impl Painter, tile: Rect) {
        if self.favorite(cmd) {
            let x = tile.x + tile.w as i32 - 13;
            c.fill(Rect::new(x, tile.y + 2, 9, 15), Theme::INK);
            c.fill(Rect::new(x + 1, tile.y + 2, 7, 13), Theme::TAB);
            for row in 0..4 {
                c.fill(
                    Rect::new(
                        x + 2 + row,
                        tile.y + 16 - row,
                        5u32.saturating_sub(2 * row as u32),
                        1,
                    ),
                    Theme::FACE,
                );
            }
        }
    }
    fn actions(&self, apps: &[HomeApp], bounds: Rect) -> Vec<(Action, Rect, &'static str)> {
        let Some(index) = apps
            .iter()
            .position(|app| Some(&app.command) == self.editing.as_ref())
        else {
            return vec![];
        };
        let pin = self.favorite(&apps[index].command);
        let mut options = vec![(
            Action::Favorite,
            if pin {
                "Remove favorite"
            } else {
                "Add to favorites"
            },
        )];
        if index > 0 && self.favorite(&apps[index - 1].command) == pin {
            options.push((Action::Earlier, "Move earlier"));
        }
        if index + 1 < apps.len() && self.favorite(&apps[index + 1].command) == pin {
            options.push((Action::Later, "Move later"));
        }
        options.push((Action::Done, "Done"));
        let width = bounds.w.saturating_sub(24).min(236);
        let x = (bounds.w - width) as i32 / 2;
        let top = (bounds.h as i32 - options.len() as i32 * 48) / 2 + 12;
        options
            .into_iter()
            .enumerate()
            .map(|(i, (action, label))| {
                (action, Rect::new(x, top + i as i32 * 48, width, 44), label)
            })
            .collect()
    }
    pub(super) fn paint(&self, apps: &[HomeApp], c: &mut impl Painter) {
        if self.editing.is_none() {
            return;
        }
        let options = self.actions(apps, c.bounds());
        let Some((_, first, _)) = options.first() else {
            return;
        };
        let frame = Rect::new(
            first.x - 6,
            first.y - 34,
            first.w + 12,
            options.len() as u32 * 48 + 36,
        );
        bevel(c, frame, Theme::PANEL, false);
        if let Some(app) = apps
            .iter()
            .find(|a| Some(&a.command) == self.editing.as_ref())
        {
            c.text(first.x + 4, first.y - 26, &app.name, Theme::INK, frame);
        }
        for (action, r, label) in options {
            home::button(c, r, Theme::FACE, self.pressed == Some(action), label);
        }
    }
}
impl Server {
    pub fn set_home_order(&mut self, text: &str) {
        if text.len() > HOME_ORDER_BYTES {
            return;
        }
        let shell = &mut self.text_seat.shell;
        let mut entries = Vec::new();
        for line in text.lines().take(home::MAX_HOME_APPS) {
            if let Some((flag, command)) = line.split_once('\t')
                && matches!(flag, "1" | "0")
                && command_valid(command)
                && !entries.iter().any(|(id, _)| id == command)
            {
                entries.push((String::from(command), flag == "1"));
            }
        }
        if entries != shell.order.entries {
            shell.order.entries = entries;
            shell.order.sort(&mut shell.apps);
            shell.page = 0;
            self.add_damage(self.screen.bounds());
        }
    }
    pub fn home_order_to_save(&self) -> Option<String> {
        let order = &self.text_seat.shell.order;
        if !order.pending {
            return None;
        }
        let mut text = String::new();
        for (id, favorite) in &order.entries {
            text.push_str(if *favorite { "1\t" } else { "0\t" });
            text.push_str(id);
            text.push('\n');
        }
        Some(text)
    }
    pub fn home_order_sent(&mut self) {
        self.text_seat.shell.order.pending = false;
    }
    pub(super) fn hold_home_app(&mut self, command: Option<String>) {
        self.text_seat.shell.order.held = command.map(|c| (c, self.text_seat.touch_time));
    }
    pub fn home_hold_tick(&mut self, now: u64) {
        let shell = &mut self.text_seat.shell;
        if !self.text_seat.home
            || shell.running
            || self.text_seat.home_down.is_none()
            || self.text_seat.lock.showing()
        {
            shell.order.held = None;
        }
        if shell
            .order
            .held
            .as_ref()
            .is_some_and(|(_, start)| now.saturating_sub(*start) >= 500_000_000)
        {
            shell.order.editing = shell.order.held.take().map(|(c, _)| c);
            shell.order.suppress_release = true;
            shell.pressed = None;
            self.text_seat.home_down = None;
            self.add_damage(self.screen.bounds());
        }
    }
    pub(super) fn arranging_pointer(&mut self, x: i32, y: i32, down: bool) -> bool {
        let bounds = self.screen.bounds();
        let per = self.home_layout().per_page();
        let shell = &mut self.text_seat.shell;
        let order = &mut shell.order;
        let Some(command) = order.editing.clone() else {
            return false;
        };
        if order.suppress_release {
            if !down {
                order.suppress_release = false;
            }
            return true;
        }
        let action = order
            .actions(&shell.apps, bounds)
            .iter()
            .find(|(_, r, _)| r.contains(x, y))
            .map_or(Action::Done, |(a, _, _)| *a);
        if down {
            order.pressed.get_or_insert(action);
        } else if order.pressed.take() == Some(action) {
            if let Some(index) = shell.apps.iter().position(|a| a.command == command) {
                match action {
                    Action::Done => order.editing = None,
                    Action::Favorite => {
                        order.remember(&shell.apps, Some(&command));
                        order.sort(&mut shell.apps);
                    }
                    Action::Earlier | Action::Later => {
                        let to = if action == Action::Earlier {
                            index.saturating_sub(1)
                        } else {
                            (index + 1).min(shell.apps.len() - 1)
                        };
                        shell.apps.swap(index, to);
                        order.remember(&shell.apps, None);
                    }
                }
                shell.page = shell
                    .apps
                    .iter()
                    .position(|a| a.command == command)
                    .unwrap_or(0)
                    / per;
            } else {
                order.editing = None;
            }
        }
        self.add_damage(bounds);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::TouchPhase;
    fn apps() -> Vec<HomeApp> {
        ["notes", "clock", "maps"]
            .into_iter()
            .map(|s| HomeApp {
                command: s.into(),
                name: s.into(),
            })
            .collect()
    }
    fn home() -> Server {
        let mut server = Server::new(360, 780).unwrap();
        server.set_input_service(99, true);
        server.set_home_apps(apps());
        server.show_home(&mut Vec::new());
        server
    }
    fn hold(server: &mut Server, index: usize) {
        let cell = server.home_layout().tile(index);
        let (x, y) = (cell.x + 20, cell.y + 20);
        let touch = |phase, time| Input::Touch {
            device: 4,
            id: 0,
            phase,
            time,
            x,
            y,
        };
        server.input(touch(TouchPhase::Down, 1_000_000_000));
        server.home_hold_tick(1_300_000_000);
        assert!(server.text_seat.shell.order.editing.is_none());
        server.home_hold_tick(1_600_000_000);
        server.input(touch(TouchPhase::Up, 1_650_000_000));
        assert!(server.take_home_open().is_none());
    }
    fn choose(server: &mut Server, action: Action) {
        let shell = &server.text_seat.shell;
        let (_, r, _) = shell
            .order
            .actions(&shell.apps, server.screen.bounds())
            .into_iter()
            .find(|(a, _, _)| *a == action)
            .unwrap();
        for down in [true, false] {
            server.input(Input::Pointer {
                x: r.x + 15,
                y: r.y + 20,
                down,
            });
        }
    }
    #[test]
    fn holding_changes_order_without_launching_and_restores_it_on_boot() {
        let mut s = home();
        hold(&mut s, 2);
        choose(&mut s, Action::Earlier);
        assert_eq!(s.text_seat.shell.apps[1].command, "maps");
        choose(&mut s, Action::Favorite);
        choose(&mut s, Action::Done);
        let saved = s.home_order_to_save().unwrap();
        assert_eq!(saved, "1\tmaps\n0\tnotes\n0\tclock\n");
        s.home_order_sent();
        assert!(s.home_order_to_save().is_none());
        let mut restored = home();
        restored.set_home_order(&saved);
        restored.set_home_apps(apps());
        assert_eq!(restored.text_seat.shell.apps[0].command, "maps");
        hold(&mut restored, 0);
        choose(&mut restored, Action::Favorite);
        choose(&mut restored, Action::Later);
        assert_eq!(
            restored.home_order_to_save().unwrap(),
            "0\tnotes\n0\tmaps\n0\tclock\n"
        );
    }
    #[test]
    fn missing_apps_rejoin_at_their_saved_position_and_invalid_entries_are_ignored() {
        let mut s = home();
        s.set_home_order("1\tmaps\n1\tmaps\n9\tnotes\n1\t\n0\tclock\n");
        s.set_home_apps(apps()[..2].to_vec());
        hold(&mut s, 1);
        choose(&mut s, Action::Favorite);
        s.set_home_apps(apps());
        assert_eq!(
            s.text_seat
                .shell
                .apps
                .iter()
                .map(|a| a.command.as_str())
                .collect::<Vec<_>>(),
            ["notes", "maps", "clock"]
        );
    }
    #[test]
    fn running_close_gives_the_document_its_request_and_preserves_its_save_prompt() {
        let mut s = home();
        let create = |s: &mut Server, id| {
            s.request(
                id,
                Packet::new(
                    1,
                    0,
                    Message::CreateShared {
                        width: 320,
                        height: 250,
                        title: "Document".into(),
                    },
                ),
            )[0]
            .packet
            .window
        };
        let root = create(&mut s, 1);
        let close = |s: &mut Server| {
            s.show_home(&mut Vec::new());
            let layout = s.home_layout();
            let tap = |s: &mut Server, x, y| {
                s.input(Input::Pointer { x, y, down: true });
                s.input(Input::Pointer { x, y, down: false })
            };
            let tab = layout.tabs[1];
            tap(s, tab.x + 10, tab.y + 10);
            let row = layout.row(0);
            tap(s, row.x + row.w as i32 - 16, row.y + 16)
        };
        let out = close(&mut s);
        assert!(out.iter().any(|d| d.client == 1
            && d.packet.window == root
            && d.packet.message == Message::CloseRequested));
        assert!(s.window_rect(root).is_some());
        assert!(s.open_child(1, root, 2, true, true));
        let prompt = create(&mut s, 2);
        let out = close(&mut s);
        assert_eq!(s.focused(), Some(prompt));
        assert!(
            !out.iter()
                .any(|d| d.packet.message == Message::CloseRequested)
        );
        assert!(s.window_rect(root).is_some() && s.window_rect(prompt).is_some());
    }
}
