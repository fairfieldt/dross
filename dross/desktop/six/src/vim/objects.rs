//! Text objects: `iw`, `ap`, `i(`, `a"` and the rest. In Visual mode they grow the selection, otherwise they say what an
//! operator works on.
use super::{Mode, Vim, VisualKind, walk::{Step, Walker}};
use crate::buffer::Pos;
use crate::chars::{next_grapheme, prev_grapheme};
use alloc::{string::String, vec::Vec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    Word { big: bool, inner: bool },
    Sentence { inner: bool },
    Paragraph { inner: bool },
    Block { open: char, close: char, inner: bool },
    Quote { quote: char, inner: bool },
    Tag { inner: bool },
}

impl Object {
    pub fn from_key(key: char, inner: bool) -> Option<Self> {
        Some(match key {
            'w' => Object::Word { big: false, inner },
            'W' => Object::Word { big: true, inner },
            's' => Object::Sentence { inner },
            'p' => Object::Paragraph { inner },
            '(' | ')' | 'b' => Object::Block { open: '(', close: ')', inner },
            '[' | ']' => Object::Block { open: '[', close: ']', inner },
            '{' | '}' | 'B' => Object::Block { open: '{', close: '}', inner },
            '<' | '>' => Object::Block { open: '<', close: '>', inner },
            '"' | '\'' | '`' => Object::Quote { quote: key, inner },
            't' => Object::Tag { inner },
            _ => return None,
        })
    }
}

/// What an operator works on, with the cursor left at its end.
#[derive(Clone, Copy, Debug)]
pub struct ObjectRange {
    pub start: Pos,
    pub linewise: bool,
    pub inclusive: bool,
}

fn is_white(c: char) -> bool {
    matches!(c, ' ' | '\t')
}

impl Vim {
    fn visual_now(&self) -> bool {
        matches!(self.mode, Mode::Visual(_))
    }

    fn char_at(&self, pos: Pos) -> char {
        self.line(pos.line).get(pos.col..).and_then(|rest| rest.chars().next()).unwrap_or('\0')
    }

    fn class_here(&self, big: bool) -> u32 {
        Walker::new(self.buffer(), self.cursor()).big(big).class()
    }

    fn inc_cursor(&mut self) -> Step {
        let mut walker = Walker::new(self.buffer(), self.cursor());
        let step = walker.inc();
        let pos = walker.pos;
        self.set_cursor(pos);
        step
    }

    fn dec_cursor(&mut self) -> Step {
        let mut walker = Walker::new(self.buffer(), self.cursor());
        let step = walker.dec();
        let pos = walker.pos;
        self.set_cursor(pos);
        step
    }

    pub(super) fn incl_pos(&self, pos: Pos) -> (Pos, Step) {
        let mut walker = Walker::new(self.buffer(), pos);
        let mut step = walker.inc();
        if step != Step::Moved && step != Step::Stuck && walker.pos.col != 0 {
            step = walker.inc();
        }
        (walker.pos, step)
    }

    pub(super) fn decl_pos(&self, pos: Pos) -> (Pos, Step) {
        let mut walker = Walker::new(self.buffer(), pos);
        let mut step = walker.dec();
        if step == Step::Crossed && walker.pos.col != 0 {
            step = walker.dec();
        }
        (walker.pos, step)
    }

    fn incl_cursor(&mut self) -> Step {
        let (pos, step) = self.incl_pos(self.cursor());
        self.set_cursor(pos);
        step
    }

    fn decl_cursor(&mut self) -> Step {
        let (pos, step) = self.decl_pos(self.cursor());
        self.set_cursor(pos);
        step
    }

    fn one_left(&mut self) -> bool {
        let cursor = self.cursor();
        if cursor.col == 0 {
            return false;
        }
        let line = self.line(cursor.line);
        let col = prev_grapheme(&line, cursor.col);
        drop(line);
        self.set_cursor(Pos::new(cursor.line, col));
        true
    }

    fn back_in_line(&mut self, big: bool) {
        let start = self.class_here(big);
        loop {
            if self.cursor().col == 0 {
                break;
            }
            self.dec_cursor();
            if self.class_here(big) != start {
                self.inc_cursor();
                break;
            }
        }
    }

    fn walk_end_word(&mut self, big: bool, stop: bool, empty: bool) -> bool {
        let mut walker = Walker::new(self.buffer(), self.cursor()).big(big);
        let done = walker.end_word(1, stop, empty);
        let pos = walker.pos;
        self.set_cursor(pos);
        done
    }

    fn walk_forward_word(&mut self, big: bool) -> bool {
        let mut walker = Walker::new(self.buffer(), self.cursor()).big(big);
        let done = walker.forward_word(1, true);
        let pos = walker.pos;
        self.set_cursor(pos);
        done
    }

    fn walk_back_word(&mut self, big: bool) -> bool {
        let mut walker = Walker::new(self.buffer(), self.cursor()).big(big);
        let done = walker.back_word(1, true);
        let pos = walker.pos;
        self.set_cursor(pos);
        done
    }

    /// In Visual mode: grows the selection by an object. False if there's none.
    pub(super) fn select_object(&mut self, object: Object, count: usize) -> bool {
        self.object_range(object, count).is_some()
    }

    /// Finds an object. In Visual mode it also changes the selection, and the result says nothing.
    pub(super) fn object_range(&mut self, object: Object, count: usize) -> Option<ObjectRange> {
        let saved = self.cursor();
        let found = match object {
            Object::Word { big, inner } => self.object_word(count, !inner, big),
            Object::Sentence { inner } => self.object_sentence(count, !inner),
            Object::Paragraph { inner } => self.object_paragraph(count, !inner),
            Object::Block { open, close, inner } => self.object_block(count, !inner, open, close),
            Object::Quote { quote, inner } => self.object_quote(count, !inner, quote),
            Object::Tag { inner } => self.object_tag(count, !inner),
        };
        if found.is_none() {
            self.set_cursor(saved);
        } else {
            self.want_curswant();
        }
        found
    }

    fn object_word(&mut self, count: usize, include: bool, big: bool) -> Option<ObjectRange> {
        let mut count = count;
        let visual = self.visual_now();
        let mut inclusive = true;
        let mut include_white = false;
        let mut start = Pos::default();
        let mut result_start = self.cursor();
        if !visual || self.cursor() == self.visual_start {
            self.back_in_line(big);
            start = self.cursor();
            if (self.class_here(big) == 0) == include {
                if !self.walk_end_word(big, true, true) {
                    return None;
                }
            } else {
                self.walk_forward_word(big);
                if self.cursor().col == 0 {
                    self.decl_cursor();
                } else {
                    self.one_left();
                }
                if include {
                    include_white = true;
                }
            }
            if visual {
                self.visual_start = start;
            } else {
                result_start = start;
            }
            count -= 1;
        }
        while count > 0 {
            inclusive = true;
            if visual && self.cursor() < self.visual_start {
                if self.decl_cursor() == Step::Stuck {
                    return None;
                }
                if !self.walk_back_word(big) {
                    return None;
                }
                if !include {
                    self.incl_cursor();
                }
            } else {
                if self.incl_cursor() == Step::Stuck {
                    return None;
                }
                if include {
                    if !self.walk_forward_word(big) && count > 1 {
                        return None;
                    }
                    if self.cursor().col == 0 {
                        self.decl_cursor();
                    } else {
                        self.one_left();
                    }
                } else if self.class_here(big) == 0 {
                    // White space is an object of its own, up to the next word or the end of its line.
                    loop {
                        let here = self.cursor();
                        let line = self.line(here.line);
                        let next = next_grapheme(&line, here.col);
                        if next >= line.len() || !line[next..].starts_with([' ', '\t']) {
                            break;
                        }
                        drop(line);
                        self.set_cursor(Pos::new(here.line, next));
                    }
                } else if !self.walk_end_word(big, true, true) {
                    return None;
                }
            }
            count -= 1;
        }
        if include_white && (self.class_here(big) != 0 || (self.cursor().col == 0 && !inclusive)) {
            let end = self.cursor();
            self.set_cursor(start);
            if self.one_left() {
                self.back_in_line(big);
                if self.class_here(big) == 0 && self.cursor().col > 0 {
                    let here = self.cursor();
                    if visual {
                        self.visual_start = here;
                    } else {
                        result_start = here;
                    }
                }
            }
            self.set_cursor(end);
        }
        if visual && self.mode == Mode::Visual(VisualKind::Line) {
            self.mode = Mode::Visual(VisualKind::Char);
        }
        Some(ObjectRange { start: result_start, linewise: false, inclusive })
    }

    fn find_first_blank(&self, pos: Pos) -> Pos {
        let mut pos = pos;
        loop {
            let (back, step) = self.decl_pos(pos);
            if step == Step::Stuck {
                return pos;
            }
            pos = back;
            if !is_white(self.char_at(pos)) {
                return self.incl_pos(pos).0;
            }
        }
    }

    fn sentence_step(&mut self, forward: bool) {
        if let Some(at) = self.find_sentence_pub(forward) {
            self.set_cursor(at);
        }
    }

    fn sentence_forward(&mut self, count: usize, at_start: bool) {
        let mut at_start = at_start;
        for left in (0..count).rev() {
            self.sentence_step(true);
            if at_start {
                let blank = self.find_first_blank(self.cursor());
                self.set_cursor(blank);
            }
            if left == 0 || at_start {
                self.decl_cursor();
            }
            at_start = !at_start;
        }
    }

    fn sentence_extend(&mut self, start: Pos, mut pos: Pos, count: usize, include: bool) {
        let mut count = count;
        if start < self.visual_start {
            let mut at_start = true;
            pos = self.decl_pos(pos).0;
            while pos < self.cursor() {
                if !is_white(self.char_at(pos)) {
                    at_start = false;
                    break;
                }
                pos = self.incl_pos(pos).0;
            }
            if !at_start {
                self.sentence_step(false);
                if self.cursor() == start {
                    at_start = true;
                } else {
                    self.sentence_step(true);
                }
            }
            if include {
                count *= 2;
            }
            for _ in 0..count {
                if at_start {
                    let blank = self.find_first_blank(self.cursor());
                    self.set_cursor(blank);
                }
                let here = self.char_at(self.cursor());
                if !at_start || (!include && !is_white(here)) {
                    self.sentence_step(false);
                }
                at_start = !at_start;
            }
        } else {
            pos = self.incl_pos(pos).0;
            let mut at_start = true;
            if pos != self.cursor() {
                at_start = false;
                while pos < self.cursor() {
                    if !is_white(self.char_at(pos)) {
                        at_start = true;
                        break;
                    }
                    pos = self.incl_pos(pos).0;
                }
                if at_start {
                    self.sentence_step(false);
                } else {
                    self.set_cursor(start);
                }
            }
            if include {
                count *= 2;
            }
            self.sentence_forward(count, at_start);
        }
    }

    fn object_sentence(&mut self, count: usize, include: bool) -> Option<ObjectRange> {
        let visual = self.visual_now();
        let mut start = self.cursor();
        let mut pos = start;
        self.sentence_step(true);
        if visual && start != self.visual_start {
            self.sentence_extend(start, pos, count, include);
            return Some(ObjectRange { start, linewise: false, inclusive: true });
        }
        while is_white(self.char_at(pos)) {
            pos = self.incl_pos(pos).0;
        }
        let start_blank = pos == self.cursor();
        if start_blank {
            start = self.find_first_blank(start);
        } else {
            self.sentence_step(false);
            start = self.cursor();
        }
        let wanted = if include {
            count * 2
        } else if start_blank {
            count - 1
        } else {
            count
        };
        if wanted > 0 {
            self.sentence_forward(wanted, true);
        } else {
            self.decl_cursor();
        }
        if include {
            if start_blank {
                let blank = self.find_first_blank(self.cursor());
                self.set_cursor(blank);
                if is_white(self.char_at(self.cursor())) {
                    self.decl_cursor();
                }
            } else if !is_white(self.char_at(self.cursor())) {
                start = self.find_first_blank(start);
            }
        }
        if visual {
            if start == self.cursor() {
                self.sentence_extend(start, pos, count, include);
                return Some(ObjectRange { start, linewise: false, inclusive: true });
            }
            self.visual_start = start;
            self.mode = Mode::Visual(VisualKind::Char);
            return Some(ObjectRange { start, linewise: false, inclusive: true });
        }
        let inclusive = self.incl_cursor() == Step::Stuck;
        Some(ObjectRange { start, linewise: false, inclusive })
    }

    fn line_white(&self, line: usize) -> bool {
        self.line(line).bytes().all(|b| matches!(b, b' ' | b'\t'))
    }

    fn object_paragraph(&mut self, count: usize, include: bool) -> Option<ObjectRange> {
        let visual = self.visual_now();
        let lines = self.line_count();
        let mut start_line = self.cursor().line;
        if visual && start_line != self.visual_start.line {
            let forward = start_line >= self.visual_start.line;
            let mut ok = true;
            'count: for _ in 0..count {
                if start_line == if forward { lines - 1 } else { 0 } {
                    ok = false;
                    break 'count;
                }
                let mut previous_white = None;
                for _ in 0..2 {
                    start_line = if forward { start_line + 1 } else { start_line - 1 };
                    let white = self.line_white(start_line);
                    if previous_white == Some(white) {
                        start_line = if forward { start_line - 1 } else { start_line + 1 };
                        break;
                    }
                    loop {
                        if start_line == if forward { lines - 1 } else { 0 } {
                            break;
                        }
                        let next = if forward { start_line + 1 } else { start_line - 1 };
                        let boundary = if forward { start_line + 1 } else { start_line };
                        if white != self.line_white(next) || (!white && self.starts_paragraph_pub(boundary)) {
                            break;
                        }
                        start_line = next;
                    }
                    if !include || start_line == if forward { lines - 1 } else { 0 } {
                        break;
                    }
                    previous_white = Some(white);
                }
            }
            self.set_cursor(Pos::new(start_line, 0));
            return ok.then_some(ObjectRange { start: Pos::new(start_line, 0), linewise: true, inclusive: false });
        }
        let white_in_front = self.line_white(start_line);
        while start_line > 0 {
            if white_in_front {
                if !self.line_white(start_line - 1) {
                    break;
                }
            } else if self.line_white(start_line - 1) || self.starts_paragraph_pub(start_line) {
                break;
            }
            start_line -= 1;
        }
        let mut end_line = start_line;
        while end_line < lines && self.line_white(end_line) {
            end_line += 1;
        }
        // In Vim's numbers, this is the line before the first that isn't white.
        let mut last = end_line as isize - 1;
        let mut left = count;
        if !include && white_in_front {
            left -= 1;
        }
        let final_line = lines as isize - 1;
        while left > 0 {
            left -= 1;
            if last == final_line {
                return None;
            }
            let do_white = !include && self.line_white((last + 1) as usize);
            if include || !do_white {
                last += 1;
                while last < final_line && !self.line_white((last + 1) as usize) && !self.starts_paragraph_pub((last + 1) as usize) {
                    last += 1;
                }
            }
            if left == 0 && white_in_front && include {
                break;
            }
            if include || do_white {
                while last < final_line && self.line_white((last + 1) as usize) {
                    last += 1;
                }
            }
        }
        if !white_in_front && last >= 0 && !self.line_white(last as usize) && include {
            while start_line > 0 && self.line_white(start_line - 1) {
                start_line -= 1;
            }
        }
        let last = last.max(0) as usize;
        if visual {
            self.visual_start = Pos::new(start_line, 0);
            self.mode = Mode::Visual(VisualKind::Line);
        }
        self.set_cursor(Pos::new(last, 0));
        Some(ObjectRange { start: Pos::new(start_line, 0), linewise: true, inclusive: false })
    }

    fn in_indent(&self, extra: usize) -> bool {
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        let white = line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        white >= cursor.col + extra
    }

    fn object_block(&mut self, count: usize, include: bool, open: char, close: char) -> Option<ObjectRange> {
        let visual = self.visual_now();
        let old_pos = self.cursor();
        let (mut old_start, mut old_end) = (old_pos, old_pos);
        if !visual || self.visual_start == old_pos {
            self.set_previous_mark();
            if open == '{' {
                while self.in_indent(1) {
                    if self.inc_cursor() != Step::Moved {
                        break;
                    }
                }
            }
            if self.char_at(self.cursor()) == open {
                let mut cursor = self.cursor();
                cursor.col += 1;
                self.set_cursor(cursor);
            }
        } else if self.visual_start < old_pos {
            old_start = self.visual_start;
            self.set_cursor(self.visual_start);
        } else {
            old_end = self.visual_start;
        }
        let mut start = Pos::default();
        let mut found = false;
        if self.find_match_quoted(Some(open), true).is_some() {
            for _ in 0..count {
                match self.find_match_quoted(Some(open), true) {
                    Some(pos) => {
                        self.set_cursor(pos);
                        start = pos;
                        found = true;
                    }
                    None => {
                        found = false;
                        break;
                    }
                }
            }
        } else {
            // Nothing around the cursor, so the next block after it.
            for _ in 0..count {
                match self.find_forward(open) {
                    Some(pos) => {
                        self.set_cursor(pos);
                        start = pos;
                        found = true;
                    }
                    None => {
                        found = false;
                        break;
                    }
                }
            }
        }
        if !found {
            return None;
        }
        let mut end = self.find_match(Some(close))?;
        self.set_cursor(end);
        let mut sol = false;
        loop {
            if include {
                break;
            }
            start = self.incl_pos(start).0;
            sol = self.cursor().col == 0;
            self.decl_cursor();
            while self.in_indent(1) {
                sol = true;
                if self.decl_cursor() != Step::Moved {
                    break;
                }
            }
            if start >= old_start && old_end >= self.cursor() && start != self.cursor() && visual {
                self.set_cursor(old_start);
                self.decl_cursor();
                let outer = self.find_match(Some(open))?;
                start = outer;
                self.set_cursor(outer);
                end = self.find_match(Some(close))?;
                self.set_cursor(end);
            } else {
                break;
            }
        }
        if visual {
            // Nothing inside brackets leaves the selection alone.
            if start > self.cursor() {
                self.set_cursor(old_pos);
                return None;
            }
            if sol && self.char_at(self.cursor()) != '\0' {
                self.inc_cursor();
            }
            self.visual_start = start;
            self.mode = Mode::Visual(VisualKind::Char);
            return Some(ObjectRange { start, linewise: false, inclusive: true });
        }
        let mut inclusive = false;
        if sol {
            self.incl_cursor();
        } else if start <= self.cursor() {
            inclusive = true;
        } else {
            self.set_cursor(start);
        }
        Some(ObjectRange { start, linewise: false, inclusive })
    }

    fn object_quote(&mut self, count: usize, include: bool, quote: char) -> Option<ObjectRange> {
        let visual = self.visual_now();
        let cursor = self.cursor();
        let text: String = self.line(cursor.line).into_owned();
        let line = text.as_bytes();
        let at = |col: usize| line.get(col).copied().unwrap_or(0);
        let quote_byte = quote as u8;
        let mut vis_empty = true;
        let mut vis_before = false;
        if visual {
            if self.visual_start.line != cursor.line {
                return None;
            }
            vis_before = self.visual_start < cursor;
            vis_empty = self.visual_start == cursor;
        }
        let visual_col = self.visual_start.col;
        let mut inside_quotes = false;
        let mut selected_quote = false;
        if !vis_empty {
            let (first, last);
            if vis_before {
                inside_quotes = visual_col > 0 && at(visual_col - 1) == quote_byte && at(cursor.col) != 0 && at(cursor.col + 1) == quote_byte;
                first = visual_col;
                last = cursor.col;
            } else {
                inside_quotes = cursor.col > 0 && at(cursor.col - 1) == quote_byte && at(visual_col) != 0 && at(visual_col + 1) == quote_byte;
                first = cursor.col;
                last = visual_col;
            }
            let mut i = first;
            while i <= last && at(i) != 0 {
                if at(i) == quote_byte {
                    selected_quote = true;
                    break;
                }
                i += 1;
            }
        }
        let next_quote = |from: usize, escape: bool| -> Option<usize> {
            let mut col = from;
            loop {
                let c = *line.get(col)?;
                if escape && c == b'\\' {
                    col += 1;
                    line.get(col)?;
                } else if c == quote_byte {
                    return Some(col);
                }
                col = next_grapheme(&text, col);
            }
        };
        let prev_quote = |from: usize, escape: bool| -> usize {
            let mut col = from;
            while col > 0 {
                col = prev_grapheme(&text, col);
                let mut n = 0;
                if escape {
                    while col > n && line[col - n - 1] == b'\\' {
                        n += 1;
                    }
                }
                if n & 1 == 1 {
                    col -= n;
                } else if line[col] == quote_byte {
                    break;
                }
            }
            col
        };
        let mut col_start = cursor.col;
        let mut col_end;
        if !vis_empty && at(col_start) == quote_byte {
            if vis_before {
                col_start = next_quote(col_start + 1, false)?;
                match next_quote(col_start + 1, true) {
                    Some(end) => col_end = end,
                    None => {
                        col_end = col_start;
                        col_start = cursor.col;
                    }
                }
            } else {
                col_end = prev_quote(col_start, false);
                if at(col_end) != quote_byte {
                    return None;
                }
                col_start = prev_quote(col_end, true);
                if at(col_start) != quote_byte {
                    col_start = col_end;
                    col_end = cursor.col;
                }
            }
        } else if at(col_start) == quote_byte || !vis_empty {
            let mut first_col = col_start;
            if !vis_empty {
                first_col = if vis_before { next_quote(col_start, false)? } else { prev_quote(col_start, false) };
            }
            col_start = 0;
            loop {
                col_start = next_quote(col_start, false)?;
                if col_start > first_col {
                    return None;
                }
                col_end = next_quote(col_start + 1, true)?;
                if col_start <= first_col && first_col <= col_end {
                    break;
                }
                col_start = col_end + 1;
            }
        } else {
            col_start = prev_quote(col_start, true);
            if at(col_start) != quote_byte {
                col_start = next_quote(col_start, false)?;
            }
            col_end = next_quote(col_start + 1, true)?;
        }
        if include {
            if matches!(at(col_end + 1), b' ' | b'\t') {
                while matches!(at(col_end + 1), b' ' | b'\t') {
                    col_end += 1;
                }
            } else {
                while col_start > 0 && matches!(at(col_start - 1), b' ' | b'\t') {
                    col_start -= 1;
                }
            }
        }
        if !include && count < 2 && (vis_empty || !inside_quotes) {
            col_start += 1;
        }
        let line_no = cursor.line;
        let start = Pos::new(line_no, col_start);
        if visual
            && (vis_empty
                || (vis_before
                    && !selected_quote
                    && (inside_quotes || (at(visual_col) != quote_byte && (visual_col == 0 || at(visual_col - 1) != quote_byte)))))
        {
            self.visual_start = start;
        }
        self.set_cursor(Pos::new(line_no, col_end));
        let mut inclusive = false;
        if (include || count > 1 || (!vis_empty && inside_quotes)) && self.inc_cursor() == Step::AtLineEnd {
            inclusive = true;
        }
        if visual {
            if vis_empty || vis_before {
                self.dec_cursor();
            } else {
                if inside_quotes || (!selected_quote && at(visual_col) != quote_byte && (at(visual_col) == 0 || at(visual_col + 1) != quote_byte)) {
                    self.dec_cursor();
                    self.visual_start = self.cursor();
                }
                self.set_cursor(start);
            }
            if self.mode == Mode::Visual(VisualKind::Line) {
                self.mode = Mode::Visual(VisualKind::Char);
            }
        }
        Some(ObjectRange { start, linewise: false, inclusive })
    }

    /// `it` and `at`: a tag pair around the cursor. Looks through a whole text, as tags can span lines.
    fn object_tag(&mut self, count: usize, include: bool) -> Option<ObjectRange> {
        let buffer = self.buffer();
        let text = buffer.text();
        let bytes = text.as_bytes();
        let visual = self.visual_now();
        let cursor = buffer.offset(self.cursor());
        // Each tag in the text: where it is, its name, and whether it closes.
        let mut stack: Vec<(usize, usize, String)> = Vec::new();
        let mut pairs: Vec<(usize, usize, usize, usize)> = Vec::new();
        let mut at = 0;
        while let Some(found) = memchr::memchr(b'<', &bytes[at..]) {
            let start = at + found;
            let Some(close) = memchr::memchr(b'>', &bytes[start..]) else { break };
            let end = start + close + 1;
            let inside = &text[start + 1..end - 1];
            if let Some(name) = inside.strip_prefix('/') {
                let name = name.trim();
                if let Some(open_at) = stack.iter().rposition(|(_, _, open)| open == name) {
                    let (open_start, open_end, _) = stack[open_at].clone();
                    stack.truncate(open_at);
                    pairs.push((open_start, open_end, start, end));
                }
            } else if !inside.ends_with('/') && !inside.is_empty() && !inside.starts_with(['!', '?']) {
                let name = inside.split([' ', '\t', '\n']).next().unwrap_or("");
                stack.push((start, end, String::from(name)));
            }
            at = end;
        }
        let (mut low, mut high) = (cursor, cursor);
        if visual && self.visual_start != self.cursor() {
            let other = buffer.offset(self.visual_start);
            low = low.min(other);
            high = high.max(other);
        }
        pairs.sort_by_key(|pair| pair.3 - pair.0);
        let mut left = count;
        let mut chosen = None;
        for pair in pairs {
            let (from, to) = if include { (pair.0, pair.3 - 1) } else { (pair.1, pair.2.saturating_sub(1)) };
            let contains = pair.0 <= low && high < pair.3;
            let grows = !visual || low == high || from < low || to > high;
            if contains && grows {
                left -= 1;
                if left == 0 {
                    chosen = Some((from, to, pair));
                    break;
                }
            }
        }
        let (from, to, pair) = chosen?;
        let empty = pair.1 == pair.2;
        let start = buffer.pos_at(if empty && !include { pair.1 } else { from });
        let end = buffer.pos_at(if empty && !include { pair.1 } else { to });
        if visual {
            self.visual_start = start;
            self.mode = Mode::Visual(VisualKind::Char);
            self.set_cursor(end);
            return Some(ObjectRange { start, linewise: false, inclusive: true });
        }
        self.set_cursor(end);
        Some(ObjectRange { start, linewise: false, inclusive: !(empty && !include) })
    }
}
