//! Motions. Each moves the cursor and says how an operator should take that: by lines, and whether the last character counts.
use super::{Mode, Vim, walk::Walker};
use crate::{
    buffer::Pos,
    chars::{next_grapheme, prev_grapheme, vcol_of},
};
use alloc::string::String;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// `h`, or Backspace if it may go to the line above.
    Left { wrap: bool },
    /// `l`, or Space if it may go to the line below.
    Right { wrap: bool },
    Up,
    Down,
    /// `+`, Enter.
    DownFirst,
    /// `-`.
    UpFirst,
    /// `_`.
    LineFirst,
    /// `0`.
    LineStart,
    /// `^`.
    FirstNonBlank,
    /// `$`.
    LineEnd,
    /// `g_`.
    LastNonBlank,
    /// `|`.
    Column,
    Word { big: bool },
    WordBack { big: bool },
    WordEnd { big: bool },
    WordEndBack { big: bool },
    /// `f`, `F`, `t` or `T`, with the character.
    Find { command: char, target: char },
    /// `;` and `,`.
    RepeatFind { reverse: bool },
    /// `G`.
    GotoLine,
    /// `gg`.
    GotoFirstLine,
    /// `go`.
    GotoByte,
    ParagraphForward,
    ParagraphBack,
    SentenceForward,
    SentenceBack,
    /// `[[`, `]]`, `[]` and `][`.
    Section { forward: bool, brace: char },
    /// `%`.
    Match,
    /// `[(`, `[{`, `])` and `]}`.
    Unmatched(char),
    /// `` ` `` and `'`.
    Mark { name: char, line: bool },
    /// `n` and `N`.
    SearchNext { reverse: bool },
    /// `*`, `#`, `g*` and `g#`.
    SearchWord { backward: bool, whole: bool },
    /// `H`, `M` and `L`.
    WindowTop,
    WindowMiddle,
    WindowBottom,
    /// `g0`, `g^`, `g$`, `gm`: with no wrapping, the same line by the screen.
    ScreenStart,
    ScreenFirstNonBlank,
    ScreenEnd,
    ScreenMiddle,
    /// A search just typed, whose pattern is the argument.
    Search { backward: bool },
}

/// How an operator takes what a motion did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moved {
    pub linewise: bool,
    pub inclusive: bool,
    /// Don't move the end to the previous line when it's in the first column.
    pub no_adjust: bool,
    /// A delete over this goes to register 1 even within a line, as Vi did.
    pub big_delete: bool,
}

impl Moved {
    fn char(inclusive: bool) -> Self {
        Self { inclusive, ..Self::default() }
    }
    fn line() -> Self {
        Self { linewise: true, ..Self::default() }
    }
}

/// What the motion runs for.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    /// The count typed, or 0.
    pub count0: usize,
    pub count1: usize,
    /// An operator is waiting.
    pub pending: bool,
    pub delete_or_change: bool,
    pub change: bool,
}

impl Vim {
    fn cursor_down(&mut self, count: usize, pending: bool) -> bool {
        let _ = pending;
        // From the line it's on, whose columns are the ones that count.
        self.update_curswant();
        let cursor = self.cursor();
        let lines = self.line_count();
        if count > 0 {
            if cursor.line + 1 >= lines {
                return false;
            }
            self.window_mut().cursor.line = (cursor.line + count).min(lines - 1);
        }
        let want = self.window().curswant;
        self.col_advance(want);
        true
    }

    fn cursor_up(&mut self, count: usize) -> bool {
        self.update_curswant();
        let cursor = self.cursor();
        if count > 0 {
            if cursor.line == 0 {
                return false;
            }
            self.window_mut().cursor.line = cursor.line.saturating_sub(count);
        }
        let want = self.window().curswant;
        self.col_advance(want);
        true
    }

    fn visual_active(&self) -> bool {
        matches!(self.mode, Mode::Visual(_))
    }

    /// Don't leave the cursor just past the end of a line, unless Visual mode allows it. An operator now includes the last
    /// character.
    fn adjust_past_end(&mut self, moved: &mut Moved) {
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        if cursor.col > 0 && cursor.col >= line.len() && !self.visual_active() {
            let col = prev_grapheme(&line, line.len());
            drop(line);
            self.set_cursor(Pos::new(cursor.line, col));
            moved.inclusive = true;
        }
    }

    /// Remembers where the cursor is as the place to come back to.
    pub(super) fn set_previous_mark(&mut self) {
        let buffer = self.buffer_id();
        let cursor = self.cursor();
        let window = self.window_mut();
        window.before_previous = Some(window.previous);
        window.previous = cursor;
        window.jumps.retain(|(b, p)| *b != buffer || p.line != cursor.line);
        window.jumps.push((buffer, cursor));
        if window.jumps.len() > 100 {
            window.jumps.remove(0);
        }
        window.jump_at = window.jumps.len();
    }

    /// A command that said it was going somewhere and didn't leaves the place to come back to as it was.
    pub(super) fn check_previous_mark(&mut self) {
        let cursor = self.cursor();
        let window = self.window_mut();
        if let Some(before) = window.before_previous.take()
            && window.previous == cursor
        {
            window.previous = before;
        }
    }

    /// Runs a motion. `None` if it couldn't go, which ends a macro and an operator. The cursor may have moved by then, as it
    /// can in Vim, and it's for the caller to put back.
    pub(super) fn do_motion(&mut self, motion: Motion, cx: Context, argument: Option<&str>) -> Option<Moved> {
        let Context { count0, count1, pending, .. } = cx;
        match motion {
            Motion::Left { wrap } => self.motion_left(wrap, cx),
            Motion::Right { wrap } => self.motion_right(wrap, cx),
            Motion::Down => self.cursor_down(count1, pending).then(Moved::line),
            Motion::Up => self.cursor_up(count1).then(Moved::line),
            Motion::DownFirst => {
                if !self.cursor_down(count1, pending) {
                    return None;
                }
                self.begin_line(true, true);
                Some(Moved::line())
            }
            Motion::UpFirst => {
                if !self.cursor_up(count1) {
                    return None;
                }
                self.begin_line(true, true);
                Some(Moved::line())
            }
            Motion::LineFirst => {
                if !self.cursor_down(count1 - 1, pending) {
                    return None;
                }
                self.begin_line(true, true);
                Some(Moved::line())
            }
            Motion::LineStart => {
                self.begin_line(false, false);
                Some(Moved::char(false))
            }
            Motion::FirstNonBlank => {
                self.begin_line(true, true);
                Some(Moved::char(false))
            }
            Motion::Column => {
                self.begin_line(false, false);
                let window = self.window_mut();
                window.set_curswant = false;
                if count0 > 0 {
                    window.curswant = count0 - 1;
                    self.col_advance(count0 - 1);
                } else {
                    window.curswant = 0;
                }
                Some(Moved::char(false))
            }
            Motion::LineEnd => {
                let window = self.window_mut();
                window.curswant = usize::MAX;
                window.set_curswant = false;
                self.cursor_down(count1 - 1, pending).then_some(Moved::char(true))
            }
            Motion::LastNonBlank => {
                let window = self.window_mut();
                window.curswant = usize::MAX;
                window.set_curswant = false;
                if !self.cursor_down(count1 - 1, pending) {
                    return None;
                }
                let cursor = self.cursor();
                let line = self.line(cursor.line);
                let bytes = line.as_bytes();
                let mut col = cursor.col;
                if col > 0 && col >= bytes.len() {
                    col = prev_grapheme(&line, bytes.len());
                }
                while col > 0 && matches!(bytes.get(col), Some(b' ' | b'\t')) {
                    col = prev_grapheme(&line, col);
                }
                drop(line);
                self.set_cursor(Pos::new(cursor.line, col));
                self.want_curswant();
                Some(Moved::char(true))
            }
            Motion::Word { big } => self.motion_word(big, cx),
            Motion::WordBack { big } => {
                self.want_curswant();
                let mut walker = Walker::new(self.buffer(), self.cursor()).big(big);
                let done = walker.back_word(count1, false);
                let pos = walker.pos;
                drop(walker);
                self.set_cursor(pos);
                done.then_some(Moved::char(false))
            }
            Motion::WordEnd { big } => {
                self.want_curswant();
                let mut walker = Walker::new(self.buffer(), self.cursor()).big(big);
                let done = walker.end_word(count1, false, false);
                let pos = walker.pos;
                drop(walker);
                self.set_cursor(pos);
                let mut moved = Moved::char(true);
                self.adjust_past_end(&mut moved);
                (done || pending).then_some(moved)
            }
            Motion::WordEndBack { big } => {
                self.want_curswant();
                let mut walker = Walker::new(self.buffer(), self.cursor()).big(big);
                let done = walker.back_end_word(count1, false);
                let pos = walker.pos;
                drop(walker);
                self.set_cursor(pos);
                done.then_some(Moved::char(true))
            }
            Motion::Find { command, target } => {
                self.last_find = Some((command, target));
                self.motion_find(command, target, count1, true)
            }
            Motion::RepeatFind { reverse } => {
                let (command, target) = self.last_find?;
                let command = if reverse {
                    match command {
                        'f' => 'F',
                        'F' => 'f',
                        't' => 'T',
                        _ => 't',
                    }
                } else {
                    command
                };
                self.motion_find(command, target, count1, count1 > 1 || !matches!(command, 't' | 'T'))
            }
            Motion::GotoLine | Motion::GotoFirstLine => {
                let lines = self.line_count();
                let default = if motion == Motion::GotoLine { lines } else { 1 };
                let line = if count0 > 0 { count0 } else { default }.clamp(1, lines);
                self.set_previous_mark();
                self.window_mut().cursor.line = line - 1;
                self.begin_line_sol();
                Some(Moved { inclusive: true, ..Moved::line() })
            }
            Motion::GotoByte => {
                self.set_previous_mark();
                let offset = count0.saturating_sub(1);
                let buffer = self.buffer();
                let total = buffer.rope().len_bytes();
                let pos = buffer.pos_at(offset.min(total.saturating_sub(1)));
                self.set_cursor(pos);
                self.want_curswant();
                Some(Moved::char(false))
            }
            Motion::ParagraphForward | Motion::ParagraphBack => {
                let forward = motion == Motion::ParagraphForward;
                let mut inclusive = false;
                if !self.find_paragraph(&mut inclusive, forward, count1, '\0', false) {
                    return None;
                }
                self.want_curswant();
                Some(Moved { inclusive, big_delete: true, ..Moved::default() })
            }
            Motion::SentenceForward | Motion::SentenceBack => {
                self.want_curswant();
                let at = self.find_sentence(motion == Motion::SentenceForward, count1)?;
                self.set_previous_mark();
                self.set_cursor(at);
                let mut moved = Moved { big_delete: true, ..Moved::default() };
                self.adjust_past_end(&mut moved);
                Some(moved)
            }
            Motion::Section { forward, brace } => {
                let mut inclusive = false;
                let what = brace;
                let both = what == '}' && pending;
                if !self.find_paragraph(&mut inclusive, forward, count1, what, both) {
                    return None;
                }
                self.begin_line(true, true);
                self.want_curswant();
                Some(Moved { inclusive, big_delete: true, ..Moved::default() })
            }
            Motion::Match => {
                if count0 > 0 {
                    if count0 > 100 {
                        return None;
                    }
                    self.set_previous_mark();
                    let lines = self.line_count();
                    let line = (lines * count0 + 99) / 100;
                    self.window_mut().cursor.line = line.clamp(1, lines) - 1;
                    self.begin_line_sol();
                    return Some(Moved { inclusive: true, ..Moved::line() });
                }
                let at = self.find_match(None)?;
                self.set_previous_mark();
                self.set_cursor(at);
                self.want_curswant();
                Some(Moved { inclusive: true, big_delete: true, ..Moved::default() })
            }
            Motion::Unmatched(which) => {
                let mut at = self.cursor();
                let mut found = false;
                for _ in 0..count1 {
                    self.set_cursor(at);
                    match self.find_match(Some(which)) {
                        Some(pos) => {
                            at = pos;
                            found = true;
                        }
                        None => break,
                    }
                }
                if !found {
                    return None;
                }
                self.set_previous_mark();
                self.set_cursor(at);
                self.want_curswant();
                Some(Moved::char(false))
            }
            Motion::Mark { name, line } => {
                let pos = self.mark(name)?;
                if pos.0 != self.buffer_id() {
                    self.switch_to_buffer(pos.0);
                }
                self.set_previous_mark();
                self.set_cursor(pos.1);
                if line {
                    self.begin_line(true, true);
                }
                self.want_curswant();
                Some(Moved { linewise: line, big_delete: !line, ..Moved::default() })
            }
            Motion::SearchNext { reverse } => self.search_next(reverse, count1),
            Motion::SearchWord { backward, whole } => self.search_word(backward, whole, count1),
            Motion::Search { backward } => self.search_motion(backward, argument.unwrap_or(""), count1),
            Motion::WindowTop | Motion::WindowMiddle | Motion::WindowBottom => {
                let lines = self.line_count();
                let (top, rows) = (self.window().top, self.window().rows.max(1));
                let bottom = (top + rows - 1).min(lines - 1);
                let used = bottom - top + 1;
                let line = match motion {
                    Motion::WindowTop => (top + count1 - 1).min(bottom),
                    Motion::WindowMiddle => top + (used - 1) / 2,
                    _ => bottom.saturating_sub(count1 - 1).max(top),
                };
                self.set_previous_mark();
                self.window_mut().cursor.line = line;
                self.begin_line_sol();
                Some(Moved::line())
            }
            Motion::ScreenStart => {
                self.begin_line(false, false);
                Some(Moved::char(false))
            }
            Motion::ScreenFirstNonBlank => {
                self.begin_line(true, true);
                Some(Moved::char(false))
            }
            Motion::ScreenEnd => {
                let window = self.window_mut();
                window.curswant = usize::MAX;
                window.set_curswant = false;
                self.cursor_down(count1 - 1, pending).then_some(Moved::char(true))
            }
            Motion::ScreenMiddle => {
                let vcol = self.window().cols / 2;
                self.col_advance(vcol);
                self.want_curswant();
                Some(Moved::char(false))
            }
        }
    }

    fn motion_left(&mut self, wrap: bool, cx: Context) -> Option<Moved> {
        let mut moved = Moved::char(false);
        for n in (1..=cx.count1).rev() {
            let cursor = self.cursor();
            if cursor.col > 0 {
                let line = self.line(cursor.line);
                let col = prev_grapheme(&line, cursor.col);
                drop(line);
                self.set_cursor(Pos::new(cursor.line, col));
                self.want_curswant();
                continue;
            }
            if wrap && cursor.line > 0 {
                self.window_mut().cursor.line = cursor.line - 1;
                self.col_advance(usize::MAX);
                self.want_curswant();
                // The line break before the first character is what's deleted: the cursor goes just past the line above.
                if cx.delete_or_change && !self.buffer().is_line_empty(cursor.line - 1) {
                    let at = self.cursor();
                    let line = self.line(at.line);
                    let col = next_grapheme(&line, at.col);
                    drop(line);
                    self.set_cursor(Pos::new(at.line, col));
                    moved.no_adjust = true;
                }
                continue;
            }
            if !cx.pending && n == cx.count1 {
                return None;
            }
            break;
        }
        Some(moved)
    }

    fn motion_right(&mut self, wrap: bool, cx: Context) -> Option<Moved> {
        let mut moved = Moved::char(false);
        let past_line = self.visual_active();
        for n in (1..=cx.count1).rev() {
            let cursor = self.cursor();
            let line = self.line(cursor.line);
            let next = next_grapheme(&line, cursor.col);
            let on_nul = cursor.col >= line.len();
            let failed = if past_line { on_nul } else { on_nul || next >= line.len() };
            let empty = line.is_empty();
            drop(line);
            if failed {
                if wrap && cursor.line + 1 < self.line_count() {
                    // With an operator, the line break counts as a character: the last character first, then past it.
                    if cx.pending && !moved.inclusive && !on_nul {
                        moved.inclusive = true;
                    } else {
                        self.set_cursor(Pos::new(cursor.line + 1, 0));
                        self.want_curswant();
                        moved.inclusive = false;
                    }
                    continue;
                }
                if !cx.pending {
                    if n == cx.count1 {
                        return None;
                    }
                } else if !empty {
                    moved.inclusive = true;
                }
                break;
            }
            self.set_cursor(Pos::new(cursor.line, next));
            self.want_curswant();
        }
        Some(moved)
    }

    fn motion_word(&mut self, big: bool, cx: Context) -> Option<Moved> {
        let start = self.cursor();
        let mut moved = Moved::char(false);
        let mut word_end = false;
        let mut stop = false;
        // `cw` on a word is `ce`, but on the end of a word it changes only that character.
        if cx.change {
            let line = self.line(start.line);
            if let Some(&c) = line.as_bytes().get(start.col)
                && !matches!(c, b' ' | b'\t')
            {
                moved.inclusive = true;
                word_end = true;
                stop = true;
            }
        }
        self.want_curswant();
        let mut walker = Walker::new(self.buffer(), start).big(big);
        let done = if word_end {
            walker.end_word(cx.count1, stop, false)
        } else {
            walker.forward_word(cx.count1, cx.pending)
        };
        let pos = walker.pos;
        drop(walker);
        self.set_cursor(pos);
        if start < self.cursor() {
            self.adjust_past_end(&mut moved);
        }
        (done || cx.pending).then_some(moved)
    }

    fn motion_find(&mut self, command: char, target: char, count: usize, stop_first: bool) -> Option<Moved> {
        let cursor = self.cursor();
        let forward = matches!(command, 'f' | 't');
        let until = matches!(command, 't' | 'T');
        let line = self.line(cursor.line);
        let mut col = cursor.col;
        let mut stop = stop_first;
        for _ in 0..count {
            loop {
                if forward {
                    col = next_grapheme(&line, col);
                    if col >= line.len() {
                        return None;
                    }
                } else {
                    if col == 0 {
                        return None;
                    }
                    col = prev_grapheme(&line, col);
                }
                let here = line[col..].chars().next();
                if here == Some(target) && stop {
                    break;
                }
                stop = true;
            }
        }
        if until {
            col = if forward { prev_grapheme(&line, col) } else { next_grapheme(&line, col) };
        }
        drop(line);
        self.set_cursor(Pos::new(cursor.line, col));
        self.want_curswant();
        Some(Moved::char(forward))
    }

    fn starts_paragraph(&self, line: usize, what: char, both: bool) -> bool {
        let text = self.line(line);
        let first = text.as_bytes().first().copied().unwrap_or(0);
        if first == what as u8 || first == 0x0c || (both && first == b'}') {
            return true;
        }
        if first == b'.' {
            let macro_name = &text.as_bytes()[1..];
            let in_list = |list: &[u8]| {
                list.chunks(2).any(|pair| {
                    let (a, b) = (pair[0], pair.get(1).copied().unwrap_or(b' '));
                    macro_name.first() == Some(&a) && (macro_name.get(1) == Some(&b) || (b == b' ' && macro_name.len() < 2))
                })
            };
            return in_list(b"SHNHH HUnhsh") || (what != '\0' && false) || (what == '\0' && in_list(b"IPLPPPQPP TPHPLIPpLpItpplpipbp"));
        }
        false
    }

    /// Vim's `findpar`: the next line that starts a paragraph or, with `what`, a section. `what` is the character that opens one.
    fn find_paragraph(&mut self, inclusive: &mut bool, forward: bool, count: usize, what: char, both: bool) -> bool {
        let lines = self.line_count() as isize;
        let step: isize = if forward { 1 } else { -1 };
        let mut current = self.cursor().line as isize;
        for left in (0..count).rev() {
            let mut did_skip = false;
            let mut first = true;
            loop {
                if !self.buffer().is_line_empty(current as usize) {
                    did_skip = true;
                }
                if !first && did_skip && self.starts_paragraph(current as usize, what, both) {
                    break;
                }
                first = false;
                current += step;
                if current < 0 || current >= lines {
                    if left > 0 {
                        return false;
                    }
                    current -= step;
                    break;
                }
            }
        }
        self.set_previous_mark();
        let mut line = current as usize;
        if both && self.line(line).as_bytes().first() == Some(&b'}') {
            line += 1;
        }
        let last = line as isize == lines - 1 && what != '}' && forward;
        let col = if last {
            let text = self.line(line);
            if text.is_empty() {
                0
            } else {
                *inclusive = true;
                prev_grapheme(&text, text.len())
            }
        } else {
            0
        };
        self.set_cursor(Pos::new(line, col));
        true
    }

    // One step, skipping the place just past the end of a line that has anything on it.
    fn incl(walker: &mut Walker) -> super::walk::Step {
        use super::walk::Step;
        let step = walker.inc();
        if step != Step::Moved && step != Step::Stuck && walker.pos.col != 0 { walker.inc() } else { step }
    }
    fn decl(walker: &mut Walker) -> super::walk::Step {
        use super::walk::Step;
        let step = walker.dec();
        if step == Step::Crossed && walker.pos.col != 0 { walker.dec() } else { step }
    }

    pub(super) fn find_sentence_pub(&self, forward: bool) -> Option<Pos> {
        self.find_sentence(forward, 1)
    }

    pub(super) fn starts_paragraph_pub(&self, line: usize) -> bool {
        self.starts_paragraph(line, '\0', false)
    }

    /// Vim's `findsent`.
    fn find_sentence(&self, forward: bool, count: usize) -> Option<Pos> {
        use super::walk::Step;
        let buffer = self.buffer();
        let mut walker = Walker::new(buffer, self.cursor());
        let mut noskip = false;
        for left in (0..count).rev() {
            let mut found = false;
            if walker.at() == '\0' {
                loop {
                    let step = if forward { Self::incl(&mut walker) } else { Self::decl(&mut walker) };
                    if step == Step::Stuck || walker.at() != '\0' {
                        break;
                    }
                }
                if forward {
                    found = true;
                }
            } else if forward && walker.pos.col == 0 && self.starts_paragraph(walker.pos.line, '\0', false) {
                if walker.pos.line + 1 == buffer.line_count() {
                    return None;
                }
                walker = Walker::new(buffer, Pos::new(walker.pos.line + 1, 0));
                found = true;
            } else if !forward {
                Self::decl(&mut walker);
            }
            if !found {
                // Back to the previous character that's neither white nor punctuation.
                let mut found_dot = false;
                loop {
                    let c = walker.at();
                    if !(matches!(c, ' ' | '\t') || ".!?)]\"'".contains(c)) || c == '\0' {
                        break;
                    }
                    let mut back = Walker::new(buffer, walker.pos);
                    let step = Self::decl(&mut back);
                    if step == Step::Stuck || (buffer.is_line_empty(back.pos.line) && forward) {
                        break;
                    }
                    if found_dot {
                        break;
                    }
                    if ".!?".contains(c) {
                        found_dot = true;
                    }
                    if ")]\"'".contains(c) && !".!?)]\"'".contains(back.at()) {
                        break;
                    }
                    Self::decl(&mut walker);
                }
                let start_line = walker.pos.line;
                loop {
                    let c = walker.at();
                    if c == '\0' || (walker.pos.col == 0 && self.starts_paragraph(walker.pos.line, '\0', false)) {
                        if !forward && walker.pos.line != start_line {
                            walker = Walker::new(buffer, Pos::new(walker.pos.line + 1, walker.pos.col));
                        }
                        break;
                    }
                    if matches!(c, '.' | '!' | '?') {
                        let mut ahead = Walker::new(buffer, walker.pos);
                        let mut stuck = false;
                        loop {
                            if ahead.inc() == Step::Stuck {
                                stuck = true;
                                break;
                            }
                            if !")]\"'".contains(ahead.at()) || ahead.at() == '\0' {
                                break;
                            }
                        }
                        let after = ahead.at();
                        if stuck || matches!(after, ' ' | '\t' | '\0') {
                            walker = ahead;
                            if walker.at() == '\0' {
                                walker.inc();
                            }
                            break;
                        }
                    }
                    let step = if forward { Self::incl(&mut walker) } else { Self::decl(&mut walker) };
                    if step == Step::Stuck {
                        if left > 0 {
                            return None;
                        }
                        noskip = true;
                        break;
                    }
                }
            }
            while !noskip && matches!(walker.at(), ' ' | '\t') {
                if Self::incl(&mut walker) == Step::Stuck {
                    break;
                }
            }
        }
        Some(walker.pos)
    }

    /// A mark's buffer and place. A mark that doesn't exist fails the motion.
    pub(super) fn mark(&self, name: char) -> Option<(usize, Pos)> {
        let here = self.buffer_id();
        let buffer = self.buffer();
        let pos = match name {
            'a'..='z' => buffer.marks[name as usize - 'a' as usize]?,
            'A'..='Z' => return self.global_marks[name as usize - 'A' as usize],
            '\'' | '`' => self.window().previous,
            '[' => buffer.change_start,
            ']' => buffer.change_end,
            '<' => {
                let (start, end, kind) = buffer.visual?;
                let (start, end) = if start <= end { (start, end) } else { (end, start) };
                let _ = end;
                if kind == 1 { Pos::new(start.line, 0) } else { start }
            }
            '>' => {
                let (start, end, kind) = buffer.visual?;
                let (start, end) = if start <= end { (start, end) } else { (end, start) };
                let _ = start;
                if kind == 1 { Pos::new(end.line, buffer.line_len(end.line).saturating_sub(1)) } else { end }
            }
            '.' => buffer.last_change?,
            '^' => buffer.last_insert?,
            '"' => buffer.last_cursor,
            _ => return None,
        };
        let line = pos.line.min(buffer.line_count() - 1);
        let text = buffer.line(line);
        let col = pos.col.min(text.len());
        let col = if text.is_char_boundary(col) { col } else { crate::chars::grapheme_start(&text, col) };
        Some((here, Pos::new(line, col)))
    }

    /// Puts a mark where the cursor is.
    pub(super) fn set_mark(&mut self, name: char) -> bool {
        let cursor = self.cursor();
        let here = self.buffer_id();
        match name {
            'a'..='z' => self.buffer_mut().marks[name as usize - 'a' as usize] = Some(cursor),
            'A'..='Z' => self.global_marks[name as usize - 'A' as usize] = Some((here, cursor)),
            '\'' | '`' => self.window_mut().previous = cursor,
            '[' => self.buffer_mut().change_start = cursor,
            ']' => self.buffer_mut().change_end = cursor,
            '<' | '>' => {
                let buffer = self.buffer_mut();
                let (start, end, kind) = buffer.visual.unwrap_or((cursor, cursor, 0));
                buffer.visual = Some(if name == '<' { (cursor, end, kind) } else { (start, cursor, kind) });
            }
            _ => return false,
        }
        true
    }

    /// The word under the cursor for `*`: a keyword if one's here or later on the line, else the next non-blanks. The start
    /// byte and the text.
    pub(super) fn word_under_cursor(&self) -> Option<(usize, String)> {
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        let bytes = line.as_bytes();
        // Find the first keyword character at or after the cursor, or else the first non-blank.
        let is_word = |at: usize| line[at..].chars().next().is_some_and(crate::chars::is_keyword_or_wide);
        let mut at = cursor.col;
        let mut keyword = true;
        while at < bytes.len() && !is_word(at) {
            at = next_grapheme(&line, at);
        }
        if at >= bytes.len() {
            keyword = false;
            at = cursor.col;
            while at < bytes.len() && matches!(bytes[at], b' ' | b'\t') {
                at += 1;
            }
            if at >= bytes.len() {
                return None;
            }
        }
        let mut start = at;
        let mut end = at;
        if keyword {
            // One class only: `日本` and a Latin letter after it are two words.
            let word = |at: usize| line[at..].chars().next().map_or(0, crate::chars::class);
            let kind = word(at);
            while start > 0 {
                let before = prev_grapheme(&line, start);
                if word(before) != kind {
                    break;
                }
                start = before;
            }
            while end < bytes.len() && word(end) == kind {
                end = next_grapheme(&line, end);
            }
        } else {
            // Back only over its own kind: on the `.` of `end.`, it's the `.`.
            let kind = line[at..].chars().next().map_or(0, crate::chars::class);
            while start > 0 {
                let before = prev_grapheme(&line, start);
                if line[before..].chars().next().map_or(0, crate::chars::class) != kind {
                    break;
                }
                start = before;
            }
            while end < bytes.len() && !matches!(bytes[end], b' ' | b'\t') {
                end = next_grapheme(&line, end);
            }
        }
        Some((start, String::from(&line[start..end])))
    }
}
