//! `%`: the partner of the bracket under or after the cursor, skipping what's inside quotes as Vim does.
use super::Vim;
use crate::buffer::Pos;

const PAIRS: [(u8, u8); 3] = [(b'(', b')'), (b'{', b'}'), (b'[', b']')];

fn partner(c: u8) -> Option<(u8, bool)> {
    for (open, close) in PAIRS {
        if c == open {
            return Some((close, false));
        }
        if c == close {
            return Some((open, true));
        }
    }
    None
}

/// The same, with `<` and `>`, which only a text object looks for: `%` doesn't pair them, as `matchpairs` leaves them out.
fn asked_partner(c: u8) -> Option<(u8, bool)> {
    match c {
        b'<' => Some((b'>', false)),
        b'>' => Some((b'<', true)),
        _ => partner(c),
    }
}

fn backslashes_before(line: &[u8], col: usize) -> usize {
    line[..col].iter().rev().take_while(|b| **b == b'\\').count()
}

/// Whether a line's quotes come in pairs, and whether `col` is inside them so far.
struct Quotes {
    even: bool,
    at_start: bool,
}

fn quotes(line: &[u8], stop_at: usize) -> Quotes {
    let mut count = 0usize;
    let mut at_start = 0;
    let mut at = 0;
    while at < line.len() {
        if at == stop_at {
            at_start = count & 1;
        }
        if line[at] == b'"' && (at == 0 || line[at - 1] != b'\'' || line.get(at + 1) != Some(&b'\'')) {
            count += 1;
        }
        if line[at] == b'\\' && at + 1 < line.len() {
            at += 1;
        }
        at += 1;
    }
    Quotes { even: count & 1 == 0, at_start: at_start == 1 }
}

impl Vim {
    /// Where the match is. With `which`, the bracket that opens or closes around the cursor, for `[(` and the like.
    pub(super) fn find_match(&self, which: Option<char>) -> Option<Pos> {
        self.find_match_quoted(which, false)
    }

    /// The next `open` after the cursor, for a text object with nothing around the cursor. Quotes don't count.
    pub(super) fn find_forward(&self, open: char) -> Option<Pos> {
        let close = asked_partner(open as u8)?.0;
        let buffer = self.buffer();
        let cursor = self.cursor();
        let mut line_no = cursor.line;
        let mut line = buffer.line(line_no);
        let mut col = cursor.col;
        let mut closes = 0usize;
        loop {
            if col >= line.len() {
                if line_no + 1 >= buffer.line_count() {
                    return None;
                }
                line_no += 1;
                line = buffer.line(line_no);
                col = 0;
            } else {
                col += 1;
            }
            let c = line.as_bytes().get(col).copied().unwrap_or(0);
            if c == close {
                closes += 1;
            } else if c == open as u8 {
                if closes == 0 {
                    return Some(Pos::new(line_no, col));
                }
                closes -= 1;
            }
        }
    }

    /// As `find_match`. With `ignore_quotes`, what's in quotes counts like anything else.
    pub(super) fn find_match_quoted(&self, which: Option<char>, ignore_quotes: bool) -> Option<Pos> {
        let buffer = self.buffer();
        let cursor = self.cursor();
        let mut line_no = cursor.line;
        let mut line = buffer.line(line_no);
        let mut col = cursor.col.min(line.len());
        let (init, find, backward);
        let mut match_escaped = false;
        let mut comment = 0i32;
        match which {
            Some(c) => {
                let (other, goes_back) = asked_partner(c as u8)?;
                // `[(` looks back for `(` and counts `)`. `])` looks on for `)` and counts `(`.
                init = other;
                find = c as u8;
                backward = !goes_back;
            }
            None => {
                let bytes = line.as_bytes();
                // Comment ends match each other.
                if bytes.get(col) == Some(&b'/') {
                    if bytes.get(col + 1) == Some(&b'*') {
                        comment = 1;
                        col += 1;
                    } else if col > 0 && bytes[col - 1] == b'*' {
                        comment = -1;
                        col -= 1;
                    }
                } else if bytes.get(col) == Some(&b'*') {
                    if bytes.get(col + 1) == Some(&b'/') {
                        comment = -1;
                    } else if col > 0 && bytes[col - 1] == b'/' {
                        comment = 1;
                    }
                }
                if comment != 0 {
                    (init, find, backward) = (0, 0, comment < 0);
                } else {
                    if col >= bytes.len() && col > 0 {
                        col -= 1;
                    }
                    let (start, other, back) = loop {
                        let c = *bytes.get(col)?;
                        if let Some((other, back)) = partner(c) {
                            break (c, other, back);
                        }
                        col += 1;
                    };
                    (init, find, backward) = (start, other, back);
                    match_escaped = backslashes_before(bytes, col) & 1 == 1;
                }
            }
        }
        let mut count = 0usize;
        let mut do_quotes: Option<bool> = None;
        let mut in_quote = false;
        let mut start_in_quotes: Option<bool> = None;
        let mut comment_match: Option<Pos> = None;
        loop {
            // The next position, not stopping at a character boundary: everything looked for is ASCII.
            if backward {
                if col == 0 {
                    if line_no == 0 {
                        break;
                    }
                    line_no -= 1;
                    line = buffer.line(line_no);
                    col = line.len();
                    do_quotes = None;
                } else {
                    col -= 1;
                }
            } else if col >= line.len() {
                if line_no + 1 >= buffer.line_count() {
                    break;
                }
                line_no += 1;
                line = buffer.line(line_no);
                col = 0;
                do_quotes = None;
            } else {
                col += 1;
            }
            let bytes = line.as_bytes();
            if comment > 0 {
                if bytes.get(col) == Some(&b'*') && bytes.get(col + 1) == Some(&b'/') {
                    return Some(Pos::new(line_no, col + 1));
                }
                continue;
            }
            if comment < 0 {
                if col == 0 {
                    continue;
                }
                if bytes[col - 1] == b'/' && bytes.get(col) == Some(&b'*') && (col == 1 || bytes[col - 2] != b'*') {
                    count += 1;
                    comment_match = Some(Pos::new(line_no, col - 1));
                } else if bytes[col - 1] == b'*' && bytes.get(col) == Some(&b'/') {
                    if count > 0 {
                        return comment_match;
                    }
                    if col > 1 && bytes[col - 2] == b'/' {
                        return Some(Pos::new(line_no, col - 2));
                    }
                    return None;
                }
                continue;
            }
            if ignore_quotes {
                do_quotes = Some(false);
            } else if do_quotes.is_none() {
                let looked = quotes(bytes, col + usize::from(backward));
                let mut use_quotes = looked.even;
                if !looked.even {
                    in_quote = false;
                    if bytes.last() == Some(&b'\\') {
                        use_quotes = true;
                        if start_in_quotes.is_none() {
                            in_quote = true;
                            start_in_quotes = Some(true);
                        } else if backward {
                            in_quote = true;
                        }
                    }
                    if line_no > 0 && buffer.line(line_no - 1).as_bytes().last() == Some(&b'\\') {
                        use_quotes = true;
                        if start_in_quotes.is_none() {
                            in_quote = looked.at_start;
                            if in_quote {
                                start_in_quotes = Some(true);
                            }
                        } else if !backward {
                            in_quote = true;
                        }
                    }
                }
                do_quotes = Some(use_quotes);
            }
            if start_in_quotes.is_none() {
                start_in_quotes = Some(false);
            }
            let c = bytes.get(col).copied().unwrap_or(0);
            match c {
                0 => {
                    if col == 0 || bytes[col - 1] != b'\\' {
                        in_quote = false;
                        start_in_quotes = Some(false);
                    }
                }
                b'"' => {
                    if do_quotes == Some(true) && backslashes_before(bytes, col) & 1 == 0 {
                        in_quote = !in_quote;
                        start_in_quotes = Some(false);
                    }
                }
                _ => {
                    if c == b'\'' && !ignore_quotes {
                        // Skip 'x' and '\x', minding that a single quote can stand alone, as in jon's.
                        if backward {
                            if col > 1 {
                                if bytes[col - 2] == b'\'' {
                                    col -= 2;
                                    continue;
                                }
                                if bytes[col - 2] == b'\\' && col > 2 && bytes[col - 3] == b'\'' {
                                    col -= 3;
                                    continue;
                                }
                            }
                        } else if col + 1 < bytes.len() {
                            if bytes[col + 1] == b'\\' && col + 2 < bytes.len() && bytes.get(col + 3) == Some(&b'\'') {
                                col += 3;
                                continue;
                            }
                            if bytes.get(col + 2) == Some(&b'\'') {
                                col += 2;
                                continue;
                            }
                        }
                    }
                    if (!in_quote || start_in_quotes == Some(true)) && (c == init || c == find) {
                        let escaped = backslashes_before(bytes, col) & 1 == 1;
                        if escaped == match_escaped {
                            if c == init {
                                count += 1;
                            } else {
                                if count == 0 {
                                    return Some(Pos::new(line_no, col));
                                }
                                count -= 1;
                            }
                        }
                    }
                }
            }
        }
        if comment < 0 && count > 0 {
            return comment_match;
        }
        None
    }
}
