#![no_std]
extern crate alloc;
pub mod game;
pub mod net;
use alloc::{format, string::String, vec};
use cozy_chess::{Piece, Square};
use game::Game;
use net::{Command, News};
use oscar_ui::{
    Backend, Event, Id, Ui,
    widgets::{Button, Column, Label, Row, Select, TextArea, TileBoard},
};
include!(concat!(env!("OUT_DIR"), "/messages.rs"));
pub const WIDTH: u32 = 720;
pub const HEIGHT: u32 = 800;
pub struct App {
    pub game: Game,
    pub board: Id<TileBoard>,
    token: Id<TextArea>,
    login: Id<Button>,
    logout: Id<Button>,
    play: Id<Button>,
    cancel: Id<Button>,
    flip: Id<Button>,
    resign: Id<Button>,
    reconnect: Id<Button>,
    practice: Id<Button>,
    time: Id<Select>,
    promotion: Id<Select>,
    status: Id<Label>,
    clocks: Id<Label>,
    account_label: Id<Label>,
    account: String,
    searching: bool,
    resign_confirm: bool,
}
impl App {
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
        let root = ui.root();
        let body = ui.add(root, Column::new().padding(10).gap(6));
        ui.set_flex(body, 1);
        ui.add(body, Label::new(m::login_help()));
        let auth = ui.add(body, Row::new().gap(6));
        let token = ui.add(auth, TextArea::secret().label(m::token()));
        ui.set_flex(token, 1);
        let login = ui.add(auth, Button::new(m::login()));
        let logout = ui.add(auth, Button::new(m::logout()));
        let account_label = ui.add(body, Label::plain("Logged out"));
        let row = ui.add(body, Row::new().gap(6));
        let time = ui.add(
            row,
            Select::new(
                m::time_control(),
                vec![
                    "10 + 0".into(),
                    "10 + 5".into(),
                    "15 + 10".into(),
                    "30 + 0".into(),
                ],
            ),
        );
        ui.update(time, |t, _| t.set_chosen(Some(2)));
        let play = ui.add(row, Button::new(m::play()));
        let cancel = ui.add(row, Button::new(m::cancel()));
        let reconnect = ui.add(row, Button::new(m::reconnect()));
        let clocks = ui.add(body, Label::plain(""));
        let board = ui.add(
            body,
            TileBoard::new(8, 8, "Chess board")
                .unwrap()
                .axis_family(oscar_text::Family::Serif),
        );
        ui.update(board, |board, _| {
            board.set_axes(
                ('a'..='h').map(|c| format!("{c}")).collect(),
                (1..=8).rev().map(|r| format!("{r}")).collect(),
            )
        });
        ui.set_flex(board, 1);
        let tools = ui.add(body, Row::new().gap(6));
        let flip = ui.add(tools, Button::new(m::flip()));
        ui.add(tools, Label::new(m::promotion()));
        let promotion = ui.add(
            tools,
            Select::new(
                m::promotion(),
                vec![
                    "Queen".into(),
                    "Rook".into(),
                    "Bishop".into(),
                    "Knight".into(),
                ],
            ),
        );
        ui.update(promotion, |p, _| p.set_chosen(Some(0)));
        let resign = ui.add(tools, Button::new(m::resign()));
        let practice = ui.add(tools, Button::new(m::practice()));
        let status = ui.add(
            body,
            Label::plain("Local practice. Select a piece, then its destination."),
        );
        let mut app = Self {
            game: Game::default(),
            board,
            token,
            login,
            logout,
            play,
            cancel,
            flip,
            resign,
            reconnect,
            practice,
            time,
            promotion,
            status,
            clocks,
            account_label,
            account: String::new(),
            searching: false,
            resign_confirm: false,
        };
        app.refresh(ui);
        app
    }
    fn say<B: Backend>(&self, ui: &mut Ui<B>, text: &str) {
        ui.update(self.status, |l, _| l.set_plain(text));
    }
    fn refresh<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let tiles = self.game.tiles();
        ui.update(self.board, |b, _| {
            b.set_tiles(tiles);
            b.set_selected(self.game.selected.map(|s| s as usize ^ 56));
        });
        ui.set_enabled(
            self.play,
            !self.account.is_empty() && self.game.id.is_none() && !self.searching,
        );
        ui.set_enabled(self.cancel, self.searching);
        ui.set_enabled(
            self.resign,
            self.game.id.is_some() && self.game.active && self.game.connected,
        );
        ui.set_enabled(self.practice, self.game.id.is_none() && !self.searching);
        ui.set_enabled(
            self.logout,
            !self.account.is_empty() && self.game.id.is_none() && !self.searching,
        );
        ui.set_enabled(self.login, self.account.is_empty());
        ui.set_enabled(self.token, self.account.is_empty());
    }
    pub fn event<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) -> Option<Command> {
        let mut command = None;
        match event {
            Event::Activated(id) if id == self.login => {
                let token = ui.get(self.token).unwrap().text();
                ui.update(self.token, |t, cx| t.set_text(cx, ""));
                self.game.connected = false;
                command = Some(Command::Login(token));
                self.say(ui, "Logging in…");
            }
            Event::Activated(id) if id == self.logout => {
                self.account.clear();
                self.game = Game::default();
                ui.update(self.account_label, |l, _| l.set_plain("Logged out"));
                command = Some(Command::Logout);
                self.say(ui, "Logged out");
            }
            Event::Activated(id) if id == self.play => {
                self.searching = true;
                self.game.connected = false;
                command = Some(Command::Seek(
                    ui.get(self.time).unwrap().chosen().unwrap_or(2),
                ));
                self.say(ui, "Finding a casual game…");
            }
            Event::Activated(id) if id == self.cancel => {
                self.searching = false;
                command = Some(Command::Cancel);
                self.say(ui, "Search canceled");
            }
            Event::Activated(id) if id == self.reconnect => {
                self.game.connected = false;
                self.searching = false;
                command = Some(Command::Reconnect);
                self.say(ui, "Reconnecting…");
            }
            Event::Activated(id) if id == self.flip => {
                ui.update(self.board, |b, _| b.set_rotated(!b.rotated()));
            }
            Event::Activated(id) if id == self.practice => {
                self.game = Game::default();
                self.say(ui, "Local practice. Select a piece, then its destination.");
            }
            Event::Activated(id) if id == self.resign => {
                if self.resign_confirm {
                    command = self.game.id.clone().map(Command::Resign);
                    self.resign_confirm = false;
                    ui.update(self.resign, |b, _| b.set_message(m::resign()));
                } else {
                    self.resign_confirm = true;
                    ui.update(self.resign, |b, _| b.set_message(m::confirm_resign()));
                }
            }
            Event::RowChosen(id, index) if id == self.board && index < 64 => {
                let promotion = [Piece::Queen, Piece::Rook, Piece::Bishop, Piece::Knight]
                    [ui.get(self.promotion).unwrap().chosen().unwrap_or(0).min(3)];
                if let Some(mv) = self.game.choose(Square::index(index ^ 56), promotion) {
                    command = self.game.id.clone().map(|id| Command::Move(id, mv));
                    self.say(
                        ui,
                        if self.game.pending {
                            "Sending move…"
                        } else {
                            &self.game.status
                        },
                    );
                }
            }
            _ => return None,
        }
        self.refresh(ui);
        command
    }
    pub fn news<B: Backend>(&mut self, ui: &mut Ui<B>, news: News, now: u64) {
        match news {
            News::Account(id) => {
                self.account = id;
                ui.update(self.account_label, |l, _| {
                    l.set_plain(format!("Logged in as {}", self.account))
                });
                self.say(ui, "Connected");
            }
            News::Game(value) => {
                if let Err(why) = self.game.apply(&value, &self.account, now) {
                    self.game.connected = false;
                    self.say(ui, why);
                } else {
                    self.searching = false;
                    self.say(ui, &self.game.status);
                    if value["type"] == "gameFull" {
                        ui.update(self.board, |b, _| {
                            b.set_rotated(self.game.color == Some(cozy_chess::Color::Black))
                        });
                    }
                    if !self.game.active {
                        self.game.id = None;
                    }
                }
            }
            News::Event(value) => {
                if value["type"] == "gameStart" {
                    self.searching = false;
                    self.game.connected = false;
                    self.game.id = value["game"]["id"].as_str().map(String::from);
                    self.say(ui, "Opening game…");
                } else if value["type"] == "gameFinish"
                    && value["game"]["id"].as_str() == self.game.id.as_deref()
                {
                    self.game.active = false;
                    self.game.id = None;
                    self.game.pending = false;
                    self.say(ui, "Game finished");
                }
            }
            News::Failed(why) => {
                // A failed online request must not disable the local practice board.
                self.game.connected = self.game.id.is_none();
                self.game.pending = false;
                self.searching = false;
                self.say(ui, &why);
            }
            News::Searching(false) => {
                self.searching = false;
                if self.game.id.is_none() {
                    self.say(ui, "Search ended");
                }
            }
            News::Searching(true) | News::Sent => {}
        }
        self.refresh(ui);
    }
    pub fn tick<B: Backend>(&self, ui: &mut Ui<B>, now: u64) {
        ui.update(self.clocks, |l, _| {
            l.set_plain(if self.game.id.is_some() {
                self.game.clock_text(now)
            } else {
                String::new()
            })
        });
    }
}
