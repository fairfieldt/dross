//! Text that's trying to break it, or to fool whoever's reading: lines too long for anything, bytes that aren't text, characters that
//! reorder what's around them, and random keys on all of that. Nothing here may panic.
mod common;
use common::World;
use oscar_six::{
    Failure, lsp,
    project::places_in_output,
    vim::{Vim, keys},
};
use six_run::{Ask, Tell};

fn shown(world: &mut World, line: usize) -> String {
    world.app.shown_line(&mut world.ui, line).unwrap_or_default()
}

/// Some cheap random numbers, the same each run.
fn numbers(mut seed: u64) -> impl FnMut(u64) -> u64 {
    move |limit| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % limit
    }
}

#[test]
fn a_line_of_a_mebibyte_opens_edits_and_saves() {
    let mut world = World::new();
    let long = "a".repeat(1 << 20);
    world.open("long.txt", &format!("{long}\nshort\n"));
    world.keys("$");
    assert_eq!(world.cursor().1, (1 << 20) - 1);
    world.keys("xA!<Esc>0iB<Esc>");
    let saved = {
        world.keys(":w<CR>");
        world.disk["long.txt"].clone()
    };
    assert_eq!(saved.len(), (1 << 20) + 2 + 6);
    assert_eq!(&saved[..3], b"Baa");
    assert_eq!(&saved[(1 << 20) - 1..(1 << 20) + 2], b"a!\n");
    // Only a window of it is drawn.
    let text = shown(&mut world, 0);
    assert!(text.len() < 1 << 17, "{}", text.len());
}

#[test]
fn a_line_of_a_mebibyte_of_han_opens_and_scrolls() {
    let mut world = World::new();
    let long = "日本語".repeat((1 << 20) / 9);
    world.open("han.txt", &format!("{long}\nshort\n"));
    world.keys("$");
    world.keys("x");
    world.keys("0");
    world.keys("wbj");
    assert_eq!(world.cursor().0, 1);
    world.keys("k$");
    world.ui.frame().unwrap();
    assert!(shown(&mut world, 0).len() < 1 << 17);
}

#[test]
fn one_long_line_of_joined_marks_doesnt_stall_or_panic() {
    let mut world = World::new();
    let text = format!("a{}\nb\n", "\u{301}".repeat(1 << 16));
    world.open("marks.txt", &text);
    world.keys("x");
    assert_eq!(world.lines()[0], "");
    world.keys("u$jk");
}

#[test]
fn what_isnt_utf8_is_refused_in_plain_words() {
    let mut world = World::new();
    for (name, bytes) in [("latin1", b"caf\xe9\n".to_vec()), ("cut", vec![b'a', 0xe6, 0x97]), ("surrogate", vec![0xed, 0xa0, 0x80]), ("over", vec![0xc0, 0x80])] {
        world.disk.insert(String::from(name), bytes);
        world.keys(&format!(":e {name}<CR>"));
        assert!(world.status_says("not a text file"), "{name}");
        assert_eq!(world.lines(), [""], "{name}");
    }
}

#[test]
fn nul_bytes_stay_and_show() {
    let mut world = World::new();
    world.open("nul.txt", "a\0b\nc\n");
    assert_eq!(world.lines()[0], "a\0b");
    assert_eq!(shown(&mut world, 0), "a^@b");
    world.keys("Ax<Esc>:w<CR>");
    assert_eq!(world.disk["nul.txt"], b"a\0bx\nc\n");
}

#[test]
fn what_reorders_text_shows_as_itself_and_is_saved_as_it_was() {
    let mut world = World::new();
    // The Trojan Source shape: an override that'd make this read differently from what runs.
    let text = "if access_level != \"user\u{202E} \u{2066}// Check if admin\u{2069} \u{2066}\" {\nisolate\u{2067}x\u{2069}\u{200f}\u{200e}\u{61c}\nbell\u{7}\tesc\u{1b}\n";
    world.open("trojan.rs", text);
    let line = shown(&mut world, 0);
    assert!(line.contains("<202e>"), "{line}");
    assert!(line.contains("<2066>"), "{line}");
    assert!(line.contains("<2069>"), "{line}");
    assert!(!line.contains('\u{202E}'), "{line}");
    let line = shown(&mut world, 1);
    for code in ["<2067>", "<2069>", "<200f>", "<200e>", "<061c>"] {
        assert!(line.contains(code), "{code} in {line}");
    }
    assert_eq!(shown(&mut world, 2), "bell^G  esc^[");
    world.keys(":w<CR>");
    assert_eq!(world.disk["trojan.rs"], text.as_bytes());
}

#[test]
fn a_line_ending_that_cant_be_kept_exactly_isnt_changed() {
    let mut world = World::new();
    world.open("mixed.txt", "a\r\nb\r\nc\n");
    world.keys(":w<CR>");
    assert_eq!(world.disk["mixed.txt"], b"a\r\nb\r\nc\n");
    world.open("cr.txt", "a\rb\n");
    assert_eq!(world.lines()[0], "a\rb");
    world.keys(":w<CR>");
    assert_eq!(world.disk["cr.txt"], b"a\rb\n");
}

#[test]
fn a_file_too_big_or_unreadable_says_so() {
    let mut world = World::new();
    let id = world.app.vim.buffer_id();
    world.app.read_done(&mut world.ui, id, "big", Err(Failure::TooLarge));
    world.settle();
    assert!(world.status_says("too large"));
    world.app.read_done(&mut world.ui, id, "gone", Err(Failure::Other(String::from("Can't read it."))));
    world.settle();
    assert!(world.status_says("Can't read it."));
}

#[test]
fn random_keys_on_hard_text_cant_panic() {
    let hard = format!("{}\n日本語 e\u{301} \u{1F600}\u{200D}\u{1F4BB}\n\u{202E}x\u{7}\0\tq\n\n{}\n", "x y ".repeat(5000), "한글".repeat(300));
    let mut next = numbers(0x1234_5678_9abc_def1);
    let pieces: Vec<&str> = "h j k l w b e W B E 0 $ ^ G gg { } ( ) % f t ; , x X d c y p P u <C-r> . ~ J gJ r v V <C-v> <Esc> i a o O A I R <CR> <BS> <Del> <Tab> 日 e\u{301} \u{1F600} z 1 9 iw aw ip i( a\" ib gv gu gU g? g~ > < = gq * # n N m ' ` q @ : / <C-o> <C-a> <C-x> <C-w> <C-u> <C-d> <C-f> <C-b> <C-e> <C-y> <C-t> <C-g> zz zt zb".split(' ').collect();
    for seed in 0..40 {
        let mut vim = Vim::new();
        vim.set_text(&hard);
        for _ in 0..600 {
            let piece = pieces[next(pieces.len() as u64) as usize];
            for key in keys::parse(piece) {
                vim.feed(key);
            }
        }
        // It's still in a state that can be read and saved.
        let text = vim.buffer().text();
        assert!(text.ends_with('\n'), "{seed}");
    }
}

#[test]
fn random_keys_through_the_window_on_hard_text_cant_panic() {
    let mut world = World::new();
    world.open("hard.txt", &format!("{}\n日本語 e\u{301}\n\u{202E}x\u{7}\n", "x y ".repeat(5000)));
    let mut next = numbers(0xdead_beef_1234_5678);
    let pieces: Vec<&str> = "h j k l w b $ 0 G gg x u <C-r> v V <C-v> <Esc> i A o <CR> <BS> 日 z <C-d> <C-u> <C-f> <C-b> dd yy p / : <Esc>".split(' ').collect();
    for _ in 0..1500 {
        let piece = pieces[next(pieces.len() as u64) as usize];
        world.keys(piece);
        if world.app.closed {
            world.app.closed = false;
        }
    }
    world.ui.frame().unwrap();
}

#[test]
fn the_helpers_messages_refuse_what_isnt_one() {
    let mut next = numbers(0x0bad_cafe_0bad_cafe);
    // Whatever arrives, reading it only says yes or no.
    for _ in 0..50_000 {
        let length = next(40) as usize;
        let bytes: Vec<u8> = (0..length).map(|_| if next(3) == 0 { next(20) as u8 } else { next(256) as u8 }).collect();
        let _ = Ask::decode(&bytes);
        let _ = Tell::decode(&bytes);
    }
    assert_eq!(Ask::decode(&[]), None);
    assert_eq!(Tell::decode(&[16]), None);
    // A length that claims more than there is.
    let mut start = vec![1, 1, 0, 0, 0, 80, 0, 24, 0];
    start.extend_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(Ask::decode(&start), None);
    // A word count that claims more than could fit.
    let mut start = vec![1, 1, 0, 0, 0, 80, 0, 24, 0, 0, 0, 0, 0];
    start.extend_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(Ask::decode(&start), None);
    // No words, a NUL in a word, and something after the last.
    let good = Ask::Start { process: 1, terminal: None, directory: String::from("/"), argv: vec![String::from("x")] };
    assert_eq!(Ask::decode(&good.encode()), Some(good.clone()));
    let mut extra = good.encode();
    extra.push(0);
    assert_eq!(Ask::decode(&extra), None);
    let bad = Ask::Start { process: 1, terminal: None, directory: String::from("/"), argv: vec![String::from("a\0b")] };
    assert_eq!(Ask::decode(&bad.encode()), None);
    let none = Ask::Start { process: 1, terminal: None, directory: String::from("/"), argv: Vec::new() };
    assert_eq!(Ask::decode(&none.encode()), None);
}

#[test]
fn each_of_the_helpers_messages_comes_through_as_it_went() {
    let asks = [
        Ask::Start { process: 7, terminal: Some((80, 24)), directory: String::from("/src"), argv: vec![String::from("cargo"), String::from("b")] },
        Ask::Input { process: 7, bytes: vec![0, 1, 255] },
        Ask::Resize { process: 7, cols: 100, rows: 30 },
        Ask::Signal { process: 7, signal: 15 },
        Ask::CloseInput { process: 7 },
    ];
    for ask in asks {
        assert_eq!(Ask::decode(&ask.encode()), Some(ask));
    }
    let tells = [Tell::Output { process: 7, error: true, bytes: vec![0, 255] }, Tell::Exit { process: 7, code: -1 }, Tell::Failed { process: 7, errno: 2 }];
    for tell in tells {
        assert_eq!(Tell::decode(&tell.encode()), Some(tell));
    }
}

#[test]
fn input_of_any_length_goes_in_pieces_a_channel_can_hold() {
    let bytes: Vec<u8> = (0..1 << 20).map(|n: u32| n as u8).collect();
    let pieces = Ask::Input { process: 7, bytes: bytes.clone() }.pieces();
    assert!(pieces.iter().all(|piece| piece.len() <= 65536 - 64));
    let mut joined = Vec::new();
    for piece in pieces {
        match Ask::decode(&piece) {
            Some(Ask::Input { process: 7, bytes }) => joined.extend(bytes),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(joined, bytes);
    assert_eq!(Ask::Signal { process: 1, signal: 15 }.pieces().len(), 1);
}

#[test]
fn a_language_server_that_makes_no_sense_cant_hurt() {
    let mut next = numbers(0xfeed_face_cafe_beef);
    let parts: [&[u8]; 12] = [b"Content-Length: ", b"12", b"99999999999999999999", b"\r\n\r\n", b"{\"method\":", b"\"textDocument/publishDiagnostics\"", b"\"params\":{\"uri\":\"file:///a\"", b"[[[[[[[[", b"\xff\xfe", b"}", b"\"\\u", b"Other: x\r\n"];
    for _ in 0..2000 {
        let mut client = lsp::Client::new();
        let mut bytes = Vec::new();
        for _ in 0..next(12) {
            bytes.extend_from_slice(parts[next(parts.len() as u64) as usize]);
        }
        let _ = client.feed(&bytes);
    }
    // Deep nesting doesn't run out of stack.
    let deep = "[".repeat(1 << 20);
    assert!(lsp::parse(deep.as_bytes()).is_none());
    let diagnostics = |uri: &str| {
        let body = format!("{{\"method\":\"textDocument/publishDiagnostics\",\"params\":{{\"uri\":\"{uri}\",\"diagnostics\":[]}}}}");
        format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
    };
    // A length past what it will hold is let go as it arrives, and what's after is still read.
    let mut client = lsp::Client::new();
    let (heard, _) = client.feed(b"Content-Length: 134217729\r\n\r\n");
    assert!(heard.is_empty());
    let piece = vec![b'x'; 1 << 20];
    for _ in 0..128 {
        assert!(client.feed(&piece).0.is_empty());
    }
    let mut last = vec![b'x'];
    last.extend(diagnostics("file:///after"));
    assert_eq!(client.feed(&last).0.len(), 1);
    // So is one longer than a 32-bit address reaches: what follows its head is its body, not a message.
    let mut client = lsp::Client::new();
    let mut bytes = b"Content-Length: 4294967296\r\n\r\n".to_vec();
    bytes.extend(diagnostics("file:///inside"));
    assert!(client.feed(&bytes).0.is_empty());
    // Junk among the messages costs only itself.
    let mut client = lsp::Client::new();
    let mut bytes = diagnostics("file:///one");
    bytes.extend_from_slice(b"Some log line without an end\n");
    bytes.extend(diagnostics("file:///two"));
    bytes.extend_from_slice(b"junk\r\n\r\n");
    bytes.extend(diagnostics("file:///three"));
    assert_eq!(client.feed(&bytes).0.len(), 3);
    // A diagnostic with what it should have, split wherever it arrives.
    let body = b"{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{\"uri\":\"file:///a.rs\",\"diagnostics\":[{\"range\":{\"start\":{\"line\":4294967295,\"character\":-1},\"end\":{\"line\":1,\"character\":1}},\"severity\":99,\"message\":\"m\"}]}}";
    let whole = [format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes(), body.to_vec()].concat();
    let mut client = lsp::Client::new();
    let mut heard = Vec::new();
    for piece in whole.chunks(7) {
        heard.extend(client.feed(piece).0);
    }
    assert_eq!(heard.len(), 1);
}

#[test]
fn places_in_build_output_are_found_and_nonsense_isnt() {
    let cargo = "\x1b[1m\x1b[31merror[E0308]\x1b[0m: mismatched types\n  --> src/main.rs:12:9\n   |\n";
    let hits = places_in_output(cargo);
    assert_eq!(hits.len(), 1);
    assert_eq!((hits[0].path.as_str(), hits[0].line, hits[0].col), ("src/main.rs", 11, 8));
    assert!(hits[0].text.starts_with("error"));
    let hits = places_in_output("src/a.c:3:4: error: no\nsrc/b.c:5:6: warning: maybe\n");
    assert_eq!(hits.len(), 2);
    assert_eq!((hits[1].path.as_str(), hits[1].line, hits[1].col), ("src/b.c", 4, 5));
    for nonsense in ["--> :1:1", "--> a:b:c", ": error", "error", "--> a:0:0x", "a:99999999999999999999:1: error: x", "\x1b[", "\x1b", "--> a b:1:1"] {
        assert!(places_in_output(nonsense).is_empty(), "{nonsense}");
    }
    assert_eq!(places_in_output("--> a:0:0").first().map(|hit| (hit.line, hit.col)), Some((0, 0)));
}
