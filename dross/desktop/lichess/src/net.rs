//! Official Board API, HTTPS only. Streaming responses are bounded and polled without blocking.
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::time::Duration;
use oscar_http::{Connector, Error, Request, Response};
use serde_json::Value;

pub enum Command {
    Login(String),
    Logout,
    Seek(usize),
    Cancel,
    Move(String, String),
    Resign(String),
    Reconnect,
}
#[derive(Debug)]
pub enum News {
    Account(String),
    Event(Value),
    Game(Value),
    Searching(bool),
    Sent,
    Failed(String),
}
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Account,
    Events,
    Game,
    Seek,
    Action,
}
struct Pending<T> {
    response: Response<T>,
    kind: Kind,
    bytes: Vec<u8>,
    moved: u64,
    touched: u64,
    terminal: bool,
}
pub const TIMES: &[(u16, u16)] = &[(10, 0), (10, 5), (15, 10), (30, 0)];
pub struct Client<C: Connector> {
    connector: C,
    // Never derived Debug, persisted, or included in an error.
    authorization: String,
    pending: Vec<Pending<C::Stream>>,
    pub game: Option<String>,
    events_ready: bool,
    backoff_until: u64,
}
impl<C: Connector> Client<C> {
    pub fn new(connector: C) -> Self {
        Self {
            connector,
            authorization: String::new(),
            pending: Vec::new(),
            game: None,
            events_ready: false,
            backoff_until: 0,
        }
    }
    fn start(
        &mut self,
        kind: Kind,
        method: &str,
        path: &str,
        body: Option<&str>,
        now: u64,
    ) -> Result<(), String> {
        if now < self.backoff_until {
            return Err("Rate limited. Wait one minute, then reconnect.".into());
        }
        let headers = [
            ("Authorization", self.authorization.as_str()),
            ("Accept", "application/x-ndjson"),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ];
        let request = Request {
            method,
            path,
            headers: &headers,
            body: body.map(str::as_bytes),
        };
        let response = oscar_http::begin(
            &mut self.connector,
            "lichess.org:443",
            &request,
            Duration::from_secs(15),
        )
        .map_err(|_| "Could not connect to Lichess.")?;
        self.pending.push(Pending {
            response,
            kind,
            bytes: Vec::new(),
            moved: 0,
            touched: now,
            terminal: false,
        });
        Ok(())
    }
    pub fn command(&mut self, command: Command, now: u64) -> Result<(), String> {
        match command {
            Command::Login(token) => {
                if token.is_empty()
                    || token.len() > 4096
                    || !token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Err("Enter a valid access token.".into());
                }
                self.pending.clear();
                self.game = None;
                self.events_ready = false;
                self.authorization = format!("Bearer {token}");
                self.start(Kind::Account, "GET", "/api/account", None, now)
            }
            Command::Logout => {
                self.pending.clear();
                self.authorization.clear();
                self.game = None;
                self.events_ready = false;
                Ok(())
            }
            Command::Cancel => {
                self.pending.retain(|p| p.kind != Kind::Seek);
                Ok(())
            }
            Command::Reconnect => {
                self.pending.clear();
                self.events_ready = false;
                if self.authorization.is_empty() {
                    return Err("Log in first.".into());
                }
                self.start(Kind::Account, "GET", "/api/account", None, now)
            }
            Command::Seek(index) => {
                if !self.events_ready
                    || self.game.is_some()
                    || self.pending.iter().any(|p| p.kind == Kind::Seek)
                {
                    return Err("Connect before finding a game.".into());
                }
                let (time, increment) = TIMES.get(index).ok_or("Choose a time control.")?;
                self.start(
                    Kind::Seek,
                    "POST",
                    "/api/board/seek",
                    Some(&format!(
                        "rated=false&variant=standard&time={time}&increment={increment}"
                    )),
                    now,
                )
            }
            Command::Move(id, mv) => {
                if self.game.as_deref() != Some(&id) || !id_ok(&id) || !move_ok(&mv) {
                    return Err("Invalid move request.".into());
                }
                self.action(&format!("/api/board/game/{id}/move/{mv}"), now)
            }
            Command::Resign(id) => {
                if self.game.as_deref() != Some(&id) || !id_ok(&id) {
                    return Err("No active game.".into());
                }
                self.action(&format!("/api/board/game/{id}/resign"), now)
            }
        }
    }
    fn action(&mut self, path: &str, now: u64) -> Result<(), String> {
        if self.pending.iter().any(|p| p.kind == Kind::Action) {
            return Err("Wait for the previous request.".into());
        }
        self.start(Kind::Action, "POST", path, Some(""), now)
    }
    pub fn poll(&mut self, now: u64) -> Vec<News> {
        let mut news = Vec::new();
        let mut index = 0;
        // At most eight lines per connection per frame, even if the peer never stops sending.
        while index < self.pending.len() {
            let p = &mut self.pending[index];
            let result = (|| -> Result<bool, String> {
                match p.response.advance() {
                    Ok(()) => {}
                    Err(Error::WouldBlock) => return Ok(false),
                    Err(_) => return Err("Connection lost. Reconnect to continue.".into()),
                }
                let status = p.response.status();
                if status == 429 {
                    self.backoff_until = now + 60_000;
                    return Err("Rate limited. Wait one minute, then reconnect.".into());
                }
                if !(200..300).contains(&status) {
                    return Err(format!(
                        "Lichess returned HTTP {status}. Check token permissions or reconnect."
                    ));
                }
                if p.kind == Kind::Events {
                    self.events_ready = true;
                }
                for _ in 0..8 {
                    // A full limit-sized line is rejected: read_line_cut may have truncated it.
                    match p.response.read_line_cut(128 << 10) {
                        Err(Error::WouldBlock) => return Ok(false),
                        Err(_) => return Err("Connection lost. Reconnect to continue.".into()),
                        Ok(None) => return Ok(true),
                        Ok(Some(line)) => {
                            if line.len() >= 128 << 10 {
                                return Err("Lichess response is too large.".into());
                            }
                            if p.kind == Kind::Account || p.kind == Kind::Action {
                                if p.bytes.len() + line.len() > 128 << 10 {
                                    return Err("Lichess response is too large.".into());
                                }
                                p.bytes.extend(line);
                            } else if !line.is_empty() && p.kind != Kind::Seek {
                                let value: Value = serde_json::from_slice(&line)
                                    .map_err(|_| "Invalid Lichess response.")?;
                                if p.kind == Kind::Game {
                                    let state = if value["type"] == "gameFull" {
                                        &value["state"]
                                    } else {
                                        &value
                                    };
                                    p.terminal |= state["status"]
                                        .as_str()
                                        .is_some_and(|s| s != "started" && s != "created");
                                }
                                news.push(if p.kind == Kind::Events {
                                    News::Event(value)
                                } else {
                                    News::Game(value)
                                });
                            }
                        }
                    }
                }
                Ok(false)
            })();
            let p = &mut self.pending[index];
            let moved = p.response.moved();
            if moved != p.moved {
                p.moved = moved;
                p.touched = now;
            }
            let result = if now.saturating_sub(p.touched) > 45_000 {
                Err("Connection timed out. Reconnect to continue.".into())
            } else {
                result
            };
            match result {
                Ok(false) => index += 1,
                Err(why) => {
                    let kind = self.pending.remove(index).kind;
                    if kind == Kind::Events {
                        self.events_ready = false;
                        self.pending.retain(|p| p.kind != Kind::Seek);
                        index = 0;
                    }
                    news.push(News::Failed(why));
                }
                Ok(true) => {
                    let p = self.pending.remove(index);
                    match p.kind {
                        Kind::Account => {
                            let value: Result<Value, _> = serde_json::from_slice(&p.bytes);
                            if let Some(id) = value
                                .ok()
                                .and_then(|v| v["id"].as_str().map(ToString::to_string))
                            {
                                news.push(News::Account(id));
                                if let Err(e) =
                                    self.start(Kind::Events, "GET", "/api/stream/event", None, now)
                                {
                                    news.push(News::Failed(e));
                                }
                                if let Some(game) = self.game.clone() {
                                    if let Err(e) = self.start(
                                        Kind::Game,
                                        "GET",
                                        &format!("/api/board/game/stream/{game}"),
                                        None,
                                        now,
                                    ) {
                                        news.push(News::Failed(e));
                                    }
                                }
                            } else {
                                news.push(News::Failed("Invalid account response.".into()));
                            }
                        }
                        Kind::Action => news.push(News::Sent),
                        Kind::Events => {
                            self.events_ready = false;
                            news.push(News::Failed(
                                "Event stream closed. Reconnect to continue.".into(),
                            ));
                        }
                        Kind::Game => {
                            if !p.terminal {
                                news.push(News::Failed(
                                    "Game stream closed. Reconnect to continue.".into(),
                                ));
                            }
                        }
                        Kind::Seek => news.push(News::Searching(false)),
                    }
                }
            }
        }
        // Admit game streams only after processing responses, avoiding mutation while reading them.
        let mut admission_errors = Vec::new();
        for item in &news {
            if let News::Event(value) = item {
                if value["type"] == "gameStart" {
                    if let Some(id) = value["game"]["id"].as_str().filter(|id| id_ok(id)) {
                        if self.game.as_deref() != Some(id) {
                            self.pending
                                .retain(|p| p.kind != Kind::Seek && p.kind != Kind::Game);
                            self.game = Some(id.into());
                            if let Err(why) = self.start(
                                Kind::Game,
                                "GET",
                                &format!("/api/board/game/stream/{id}"),
                                None,
                                now,
                            ) {
                                admission_errors.push(News::Failed(why));
                            }
                        }
                    }
                } else if value["type"] == "gameFinish"
                    && value["game"]["id"].as_str() == self.game.as_deref()
                {
                    self.game = None;
                }
            }
        }
        news.extend(admission_errors);
        if now < self.backoff_until {
            self.pending.clear();
            self.events_ready = false;
        }
        let ended = news.iter().any(|n| match n {
            News::Game(v) => {
                let s = if v["type"] == "gameFull" {
                    &v["state"]
                } else {
                    v
                };
                s["status"]
                    .as_str()
                    .is_some_and(|s| s != "started" && s != "created")
            }
            _ => false,
        });
        if ended {
            self.game = None;
        }
        news
    }
}
fn id_ok(s: &str) -> bool {
    s.len() == 8 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}
fn move_ok(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() == 4 || b.len() == 5)
        && (b'a'..=b'h').contains(&b[0])
        && (b'1'..=b'8').contains(&b[1])
        && (b'a'..=b'h').contains(&b[2])
        && (b'1'..=b'8').contains(&b[3])
        && (b.len() == 4 || b"qrbn".contains(&b[4]))
}
