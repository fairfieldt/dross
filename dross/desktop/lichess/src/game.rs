use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use cozy_chess::{Board, Color, Piece, Square, util::parse_uci_move};
use oscar_ui::widgets::{RgbaPicture, Tile};
use serde_json::Value;

pub struct Game {
    pub board: Board,
    pub initial: Board,
    pub id: Option<String>,
    pub color: Option<Color>,
    pub active: bool,
    pub connected: bool,
    pub pending: bool,
    pub selected: Option<Square>,
    pub moves: String,
    pub clocks: [u64; 2],
    pub stamp: u64,
    pub status: String,
}
impl Default for Game {
    fn default() -> Self {
        Self {
            board: Board::default(),
            initial: Board::default(),
            id: None,
            color: None,
            active: true,
            connected: true,
            pending: false,
            selected: None,
            moves: String::new(),
            clocks: [0; 2],
            stamp: 0,
            status: "Local practice".into(),
        }
    }
}
impl Game {
    pub fn apply(&mut self, value: &Value, account: &str, now: u64) -> Result<(), &'static str> {
        let full = value["type"] == "gameFull";
        if !full && value["type"] != "gameState" {
            return Ok(());
        }
        if !full && self.color.is_none() {
            return Err("Reconnect to load the full game.");
        }
        let mut initial = self.initial.clone();
        let mut color = self.color;
        let mut id = self.id.clone();
        if full {
            if value["variant"]["key"] != "standard" {
                return Err("Only standard chess is supported.");
            }
            let fen = value["initialFen"].as_str().unwrap_or("startpos");
            initial = if fen == "startpos" {
                Board::default()
            } else {
                Board::from_fen(fen, false).map_err(|_| "Invalid starting position.")?
            };
            color = if value["white"]["id"].as_str() == Some(account) {
                Some(Color::White)
            } else if value["black"]["id"].as_str() == Some(account) {
                Some(Color::Black)
            } else {
                return Err("This account is not a player in this game.");
            };
            id = Some(value["id"].as_str().ok_or("Missing game ID.")?.into());
        }
        let state = if full { &value["state"] } else { value };
        let moves = state["moves"].as_str().ok_or("Missing moves.")?;
        let mut board = initial.clone();
        for text in moves.split_whitespace() {
            let mv = parse_uci_move(&board, text).map_err(|_| "Invalid move stream.")?;
            board.try_play(mv).map_err(|_| "Illegal move in stream.")?;
        }
        let status = state["status"].as_str().ok_or("Missing game status.")?;
        self.board = board;
        self.initial = initial;
        self.color = color;
        self.id = id;
        self.active = status == "started" || status == "created";
        self.connected = true;
        // Heartbeats or draw offers must not clear a move awaiting acknowledgement.
        if self.moves != moves || !self.active || full {
            self.pending = false;
            self.selected = None;
        }
        self.moves = moves.into();
        self.clocks = [
            state["wtime"].as_u64().unwrap_or(0),
            state["btime"].as_u64().unwrap_or(0),
        ];
        self.stamp = now;
        self.status = if self.active {
            if self.board.side_to_move() == color.unwrap() {
                "Your turn".into()
            } else {
                "Opponent’s turn".into()
            }
        } else {
            format!(
                "Game ended: {status}{}",
                state["winner"]
                    .as_str()
                    .map(|s| format!(" — {s} wins"))
                    .unwrap_or_default()
            )
        };
        Ok(())
    }
    pub fn choose(&mut self, square: Square, promotion: Piece) -> Option<String> {
        if !self.active
            || !self.connected
            || self.pending
            || self.color.is_some_and(|c| c != self.board.side_to_move())
        {
            return None;
        }
        if let Some(from) = self.selected {
            let suffix = if self.board.piece_on(from) == Some(Piece::Pawn)
                && matches!(
                    square.rank(),
                    cozy_chess::Rank::First | cozy_chess::Rank::Eighth
                ) {
                promotion.to_string()
            } else {
                String::new()
            };
            let uci = format!("{from}{square}{suffix}");
            if let Ok(mv) = parse_uci_move(&self.board, &uci) {
                let mut after = self.board.clone();
                if after.try_play(mv).is_ok() {
                    self.selected = None;
                    if self.id.is_some() {
                        self.pending = true;
                    } else {
                        self.board = after;
                        self.status =
                            format!("Local practice — {:?} to move", self.board.side_to_move());
                    }
                    return Some(uci);
                }
            }
        }
        self.selected =
            (self.board.color_on(square) == Some(self.board.side_to_move())).then_some(square);
        None
    }
    pub fn tiles(&self) -> Vec<Tile> {
        let mut targets = Vec::new();
        if let Some(from) = self.selected {
            self.board.generate_moves(|moves| {
                for mv in moves {
                    if mv.from == from {
                        let uci =
                            format!("{}", cozy_chess::util::display_uci_move(&self.board, mv));
                        if let Ok(sq) = uci[2..4].parse::<Square>() {
                            targets.push(sq);
                        }
                    }
                }
                false
            });
        }
        (0..64)
            .map(|index| {
                let square = Square::index(index ^ 56);
                let piece = self.board.piece_on(square);
                let color = self.board.color_on(square);
                Tile {
                    caption: square.to_string(),
                    name: format!(
                        "{square}{}",
                        piece
                            .map(|p| format!(" {:?} {:?}", color.unwrap(), p))
                            .unwrap_or_default()
                    ),
                    icon: piece.map(|p| icon(p, color.unwrap())),
                    highlighted: targets.contains(&square),
                }
            })
            .collect()
    }
    pub fn clock_text(&self, now: u64) -> String {
        let mut clocks = self.clocks;
        if self.active && self.connected && self.id.is_some() {
            let i = self.board.side_to_move() as usize;
            clocks[i] = clocks[i].saturating_sub(now.saturating_sub(self.stamp));
        }
        format!(
            "White {}:{:02}   Black {}:{:02}",
            clocks[0] / 60000,
            clocks[0] / 1000 % 60,
            clocks[1] / 60000,
            clocks[1] / 1000 % 60
        )
    }
}
fn icon(piece: Piece, color: Color) -> RgbaPicture {
    // Source, author and CC BY-SA 3.0 terms: assets/cburnett/ATTRIBUTION.md.
    // The SVG originals are rasterized offline, so native builds need no SVG library.
    let bytes: &'static [u8] = match (piece, color) {
        (Piece::Pawn, Color::White) => include_bytes!("../assets/cburnett/Chess_plt45.rgba"),
        (Piece::Knight, Color::White) => include_bytes!("../assets/cburnett/Chess_nlt45.rgba"),
        (Piece::Bishop, Color::White) => include_bytes!("../assets/cburnett/Chess_blt45.rgba"),
        (Piece::Rook, Color::White) => include_bytes!("../assets/cburnett/Chess_rlt45.rgba"),
        (Piece::Queen, Color::White) => include_bytes!("../assets/cburnett/Chess_qlt45.rgba"),
        (Piece::King, Color::White) => include_bytes!("../assets/cburnett/Chess_klt45.rgba"),
        (Piece::Pawn, Color::Black) => include_bytes!("../assets/cburnett/Chess_pdt45.rgba"),
        (Piece::Knight, Color::Black) => include_bytes!("../assets/cburnett/Chess_ndt45.rgba"),
        (Piece::Bishop, Color::Black) => include_bytes!("../assets/cburnett/Chess_bdt45.rgba"),
        (Piece::Rook, Color::Black) => include_bytes!("../assets/cburnett/Chess_rdt45.rgba"),
        (Piece::Queen, Color::Black) => include_bytes!("../assets/cburnett/Chess_qdt45.rgba"),
        (Piece::King, Color::Black) => include_bytes!("../assets/cburnett/Chess_kdt45.rgba"),
    };
    RgbaPicture::from_static(128, 128, bytes).expect("checked-in RGBA piece dimensions")
}
