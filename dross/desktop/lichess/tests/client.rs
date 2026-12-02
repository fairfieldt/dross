use cozy_chess::{Piece, Square};
use oscar_http::{Connector, Error, Transport};
use oscar_lichess::{
    App,
    game::Game,
    net::{Client, Command, News},
};
use oscar_ui::{Action, Event, Headless, Input, Role, Scale, Ui, UiOptions};
use serde_json::json;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

fn full(moves: &str) -> serde_json::Value {
    json!({"type":"gameFull","id":"abcdefgh","variant":{"key":"standard"},"initialFen":"startpos","white":{"id":"alice"},"black":{"id":"bob"},"state":{"moves":moves,"status":"started","wtime":600000,"btime":590000}})
}
#[test]
fn authoritative_replay_and_pending_ack() {
    let mut game = Game::default();
    game.apply(&full(""), "alice", 100).unwrap();
    game.choose(Square::E2, Piece::Queen);
    assert_eq!(
        game.choose(Square::E4, Piece::Queen).as_deref(),
        Some("e2e4")
    );
    assert!(game.pending);
    assert_eq!(game.board.piece_on(Square::E2), Some(Piece::Pawn));
    game.apply(
        &json!({"type":"gameState","moves":"","status":"started","wtime":600000,"btime":590000}),
        "alice",
        200,
    )
    .unwrap();
    assert!(game.pending);
    game.apply(&full("e2e4 e7e5"), "alice", 300).unwrap();
    assert!(!game.pending);
    assert_eq!(game.board.piece_on(Square::E4), Some(Piece::Pawn));
    let before = game.board.clone();
    assert!(game.apply(&full("e2e5"), "alice", 400).is_err());
    assert_eq!(game.board, before);
    assert_eq!(game.clock_text(1300), "White 9:59   Black 9:50");
}
#[test]
fn special_moves_and_wrong_turn() {
    let mut game = Game::default();
    game.apply(&full("e2e4 e7e5 g1f3 b8c6 f1e2 g8f6 e1g1"), "alice", 0)
        .unwrap();
    assert_eq!(game.board.piece_on(Square::G1), Some(Piece::King));
    assert_eq!(game.board.piece_on(Square::F1), Some(Piece::Rook));
    game.choose(Square::A7, Piece::Queen);
    assert!(game.selected.is_none());
    game.apply(&full("e2e4 a7a6 e4e5 d7d5 e5d6"), "alice", 0)
        .unwrap();
    assert!(game.board.piece_on(Square::D5).is_none());
    game = Game::default();
    game.board = "7k/P7/8/8/8/8/8/7K w - - 0 1".parse().unwrap();
    game.choose(Square::A7, Piece::Knight);
    assert_eq!(
        game.choose(Square::A8, Piece::Knight).as_deref(),
        Some("a7a8n")
    );
    assert_eq!(game.board.piece_on(Square::A8), Some(Piece::Knight));
}
#[derive(Clone)]
struct Mock {
    replies: Arc<Mutex<VecDeque<Vec<u8>>>>,
    sent: Arc<Mutex<Vec<Vec<u8>>>>,
}
struct Wire {
    data: VecDeque<u8>,
    sent: Arc<Mutex<Vec<Vec<u8>>>>,
    index: usize,
    open: bool,
}
impl Transport for Wire {
    fn read(&mut self, out: &mut [u8], _: Duration) -> Result<usize, Error> {
        if self.data.is_empty() && self.open {
            return Err(Error::WouldBlock);
        }
        let n = out.len().min(self.data.len()).min(7);
        for b in &mut out[..n] {
            *b = self.data.pop_front().unwrap();
        }
        Ok(n)
    }
    fn write(&mut self, bytes: &[u8], _: Duration) -> Result<usize, Error> {
        self.sent.lock().unwrap()[self.index].extend(bytes);
        Ok(bytes.len())
    }
}
impl Connector for Mock {
    type Stream = Wire;
    fn connect(&mut self, address: &str, _: Duration) -> Result<Wire, Error> {
        assert_eq!(address, "lichess.org:443");
        let mut sent = self.sent.lock().unwrap();
        let index = sent.len();
        sent.push(Vec::new());
        let data = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected request");
        let open = data.starts_with(b"HTTP/1.1 200 OK\r\n\r\n");
        Ok(Wire {
            data: data.into(),
            sent: self.sent.clone(),
            index,
            open,
        })
    }
}
fn reply(s: &str) -> Vec<u8> {
    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{s}", s.len()).into_bytes()
}
fn mock(replies: Vec<Vec<u8>>) -> Mock {
    Mock {
        replies: Arc::new(Mutex::new(replies.into())),
        sent: Arc::default(),
    }
}
#[test]
fn login_event_before_seek_move_and_cancel() {
    let transport = mock(vec![
        reply(r#"{"id":"alice"}"#),
        b"HTTP/1.1 200 OK\r\n\r\n\n".to_vec(),
        b"HTTP/1.1 200 OK\r\n\r\n\n".to_vec(),
    ]);
    let sent = transport.sent.clone();
    let mut client = Client::new(transport);
    assert!(
        client
            .command(Command::Login("bad\r\nX: value".into()), 0)
            .is_err()
    );
    client
        .command(Command::Login("fixture_token".into()), 0)
        .unwrap();
    let news = client.poll(1);
    assert!(
        news.iter()
            .any(|n| matches!(n,News::Account(id) if id=="alice"))
    );
    client.command(Command::Seek(2), 2).unwrap();
    client.poll(3);
    let requests = sent.lock().unwrap();
    let requests: Vec<_> = requests
        .iter()
        .map(|x| String::from_utf8_lossy(x))
        .collect();
    assert!(requests[0].starts_with("GET /api/account"));
    assert!(requests[1].starts_with("GET /api/stream/event"));
    assert!(requests[2].contains("rated=false&variant=standard&time=15&increment=10"));
    drop(requests);
    assert!(
        client
            .command(Command::Move("abcdefgh".into(), "e2e4".into()), 4)
            .is_err()
    );
    client.command(Command::Cancel, 4).unwrap();
    client.command(Command::Logout, 5).unwrap();
}
#[test]
fn rate_limit_and_stalled_connection() {
    let mut client = Client::new(mock(vec![
        b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\n\r\n".to_vec(),
    ]));
    client.command(Command::Login("fixture".into()), 0).unwrap();
    assert!(client.poll(1).iter().any(|n| matches!(n, News::Failed(_))));
    assert!(client.command(Command::Reconnect, 2).is_err());
    let mut client = Client::new(mock(vec![
        reply(r#"{"id":"alice"}"#),
        b"HTTP/1.1 200 OK\r\n\r\n\n".to_vec(),
    ]));
    client.command(Command::Login("fixture".into()), 0).unwrap();
    client.poll(1);
    assert!(
        client
            .poll(46002)
            .iter()
            .any(|n| matches!(n, News::Failed(_)))
    );
}
fn ui() -> Ui<Headless> {
    let mut text = oscar_text::TextSystem::new(1 << 20);
    text.register(include_bytes!("../../fonts/NotoSans-Regular.ttf"));
    text.register(include_bytes!("../../fonts/texgyretermes-regular.otf"));
    Ui::open(
        Headless::default(),
        UiOptions {
            width: 720,
            height: 800,
            scale: Scale::ONE,
            text,
            intl: oscar_intl::Intl::new(&["en"]),
        },
    )
    .unwrap()
}
#[test]
fn connection_error_blocks_online_moves() {
    let mut ui = ui();
    let mut app = App::build(&mut ui);
    app.game.apply(&full(""), "alice", 0).unwrap();
    app.news(&mut ui, News::Failed("Connection lost.".into()), 1);
    assert!(!app.game.connected);
    app.game.choose(Square::E2, Piece::Queen);
    assert!(app.game.choose(Square::E4, Piece::Queen).is_none());
    assert_eq!(app.game.board.piece_on(Square::E2), Some(Piece::Pawn));
}
#[test]
fn board_click_drag_rotation_keyboard_and_pixels() {
    let mut ui = ui();
    let mut app = App::build(&mut ui);
    app.news(&mut ui, News::Failed("No trusted certificates.".into()), 0);
    assert!(
        app.game.connected,
        "offline practice survives connection errors"
    );
    ui.frame().unwrap();
    let info = ui.find(Role::List, "Chess board").unwrap();
    assert_eq!(info.items.len(), 64);
    assert!(info.items[52].name.starts_with("e2"));
    let origin = info.items[52].rect;
    let dest = info.items[36].rect;
    ui.input(Input::Pointer {
        x: origin.x + origin.w as i32 / 2,
        y: origin.y + origin.h as i32 / 2,
        down: true,
    });
    ui.input(Input::Pointer {
        x: dest.x + dest.w as i32 / 2,
        y: dest.y + dest.h as i32 / 2,
        down: false,
    });
    loop {
        let now = ui.backend().clock;
        let event = ui.wait(now).unwrap();
        if event == Event::Timeout {
            break;
        }
        app.event(&mut ui, event);
    }
    assert_eq!(app.game.board.piece_on(Square::E4), Some(Piece::Pawn));
    ui.update(app.board, |b, _| b.set_rotated(true));
    ui.frame().unwrap();
    let info = ui.find(Role::List, "Chess board").unwrap();
    assert!(info.items[0].rect.y > info.items[63].rect.y);
    let before = ui.canvas().pixels().to_vec();
    ui.invoke(app.board.into(), Action::Choose(12));
    loop {
        let now = ui.backend().clock;
        let e = ui.wait(now).unwrap();
        if e == Event::Timeout {
            break;
        }
        app.event(&mut ui, e);
    }
    ui.frame().unwrap();
    assert_ne!(before, ui.canvas().pixels());
    ui.focus(app.board);
    ui.input(Input::press(
        oscar_ui::Key::Right,
        oscar_ui::Mods::default(),
    ));
    ui.input(Input::press(
        oscar_ui::Key::Enter,
        oscar_ui::Mods::default(),
    ));
    loop {
        let now = ui.backend().clock;
        let e = ui.wait(now).unwrap();
        if e == Event::Timeout {
            break;
        }
        app.event(&mut ui, e);
    }
    assert_eq!(app.game.selected, Some(Square::D7));
}

#[test]
fn game_stream_move_resign_and_reconnect_requests() {
    let events =
        b"HTTP/1.1 200 OK\r\n\r\n{\"type\":\"gameStart\",\"game\":{\"id\":\"abcdefgh\"}}\n"
            .to_vec();
    let game = format!("HTTP/1.1 200 OK\r\n\r\n{}\n", full("")).into_bytes();
    let transport = mock(vec![
        reply(r#"{"id":"alice"}"#),
        events,
        game.clone(),
        reply(r#"{"ok":true}"#),
        reply(r#"{"ok":true}"#),
        reply(r#"{"id":"alice"}"#),
        b"HTTP/1.1 200 OK\r\n\r\n\n".to_vec(),
        game,
    ]);
    let sent = transport.sent.clone();
    let mut client = Client::new(transport);
    client.command(Command::Login("fixture".into()), 0).unwrap();
    client.poll(1);
    let news = client.poll(2);
    assert!(news.iter().any(|n| matches!(n, News::Game(_))));
    assert!(
        client
            .command(Command::Move("abcdefgh".into(), "e2e4/abort".into()), 3)
            .is_err()
    );
    client
        .command(Command::Move("abcdefgh".into(), "e2e4".into()), 3)
        .unwrap();
    client.poll(4);
    client
        .command(Command::Resign("abcdefgh".into()), 5)
        .unwrap();
    client.poll(6);
    client.command(Command::Reconnect, 7).unwrap();
    client.poll(8);
    let requests: Vec<_> = sent
        .lock()
        .unwrap()
        .iter()
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .collect();
    assert!(requests[2].starts_with("GET /api/board/game/stream/abcdefgh"));
    assert!(requests[3].starts_with("POST /api/board/game/abcdefgh/move/e2e4"));
    assert!(requests[4].starts_with("POST /api/board/game/abcdefgh/resign"));
    assert!(requests[7].starts_with("GET /api/board/game/stream/abcdefgh"));
    let mut game = Game::default();
    assert!(
        game.apply(
            &json!({"type":"gameState","moves":"","status":"started"}),
            "alice",
            0
        )
        .is_err()
    );
}

#[test]
fn piece_artwork_has_transparent_antialiased_edges() {
    let game = Game::default();
    let tiles = game.tiles();
    for tile in tiles.iter().filter(|t| t.icon.is_some()) {
        let image = tile.icon.as_ref().unwrap();
        assert_eq!((image.width(), image.height()), (128, 128));
        assert_eq!(image.pixels()[3], 0, "transparent square corner");
        if tile.name.contains("White") {
            assert!(
                image
                    .pixels()
                    .chunks_exact(4)
                    .any(|p| p[3] > 200 && p[0] < 50 && p[1] < 50 && p[2] < 50),
                "white pieces retain their dark strokes: {}",
                tile.name
            );
        }
        assert!(
            image
                .pixels()
                .chunks_exact(4)
                .any(|p| p[3] > 0 && p[3] < 255)
        );
        assert!(image.pixels().chunks_exact(4).any(|p| p[3] == 255));
    }
    assert!(oscar_ui::widgets::RgbaPicture::new(1, 1, vec![0; 3]).is_none());
}
