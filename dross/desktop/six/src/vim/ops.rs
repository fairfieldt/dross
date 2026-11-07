//! Operators and the commands that work like them, in the order Vim's `do_pending_operator` takes things, since so much of how
//! Vim feels is in those rules.
use super::{
    Key, Mode, RegKind, Register, Vim, VisualKind,
    motion::{Context, Moved},
    objects::Object,
    Redo,
};
use crate::{
    buffer::Pos,
    chars::{cells, grapheme_cells, next_grapheme, prev_grapheme, vcol_of},
    m,
};
use alloc::{format, string::String, vec, vec::Vec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Delete,
    Change,
    Yank,
    ShiftLeft,
    ShiftRight,
    Indent,
    Swap,
    Lower,
    Upper,
    Rot13,
    Format { keep_cursor: bool },
    Join { spaces: bool },
    Replace,
    /// Visual mode's `i` and `a`, which only change what's selected.
    SelectObject,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Motion(super::motion::Motion),
    Object(Object),
    Lines,
    SearchPrompt { backward: bool },
}

#[derive(Clone, Debug)]
pub struct OpRequest {
    pub op: Op,
    pub register: Option<char>,
    pub count: usize,
    pub force: Option<VisualKind>,
    pub target: Target,
    /// A pattern, if the target is a search typed for it.
    pub argument: Option<String>,
}

/// What an operator works on, once it's all been worked out.
#[derive(Clone, Copy, Debug)]
pub(super) struct Region {
    pub op: Op,
    pub start: Pos,
    pub end: Pos,
    pub linewise: bool,
    pub inclusive: bool,
    pub block: bool,
    pub start_vcol: usize,
    pub end_vcol: usize,
    pub is_visual: bool,
    pub empty: bool,
    pub end_adjusted: bool,
    pub big_delete: bool,
    pub forced: bool,
    pub line_count: usize,
    pub to_end: bool,
    /// `I` and `A` in a block see its lines differently.
    pub inserting: bool,
    pub appending: bool,
}

/// One line of a block: where the block falls in it. See Vim's `block_prep`.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct BlockLine {
    pub startspaces: usize,
    pub endspaces: usize,
    pub textlen: usize,
    pub textcol: usize,
    pub start_vcol: usize,
    pub end_vcol: usize,
    pub is_short: bool,
    pub start_char_vcols: usize,
    pub end_char_vcols: usize,
    pub pre_white: usize,
}

fn bytes_of_char(line: &str, col: usize) -> usize {
    next_grapheme(line, col) - col
}

fn cell_width(line: &str, col: usize, vcol: usize, tabstop: usize) -> usize {
    let end = next_grapheme(line, col);
    grapheme_cells(&line[col..end], vcol, tabstop)
}

impl Vim {
    /// Runs an operator on a motion or object from the cursor.
    pub(super) fn run_operator(&mut self, request: OpRequest) {
        let OpRequest { op, register, count, force, target, argument } = request;
        // A search typed for an operator comes back here with the pattern.
        if let Target::SearchPrompt { backward } = target
            && argument.is_none()
        {
            self.start_search_prompt(backward, count, register, Some((op, force)));
            return;
        }
        let start = self.cursor();
        self.op_cursor = start;
        let count1 = count.max(1);
        let cx = Context {
            count0: count,
            count1,
            pending: true,
            delete_or_change: matches!(op, Op::Delete | Op::Change),
            change: op == Op::Change,
        };
        let (moved, region_start) = match &target {
            Target::Lines => (self.line_operator_motion(op, count1, force), start),
            Target::Object(object) => match self.object_range(*object, count1) {
                Some(range) => (
                    Some(Moved { linewise: range.linewise, inclusive: range.inclusive, ..Moved::default() }),
                    range.start,
                ),
                None => (None, start),
            },
            Target::Motion(motion) => (self.do_motion(*motion, cx, None), start),
            Target::SearchPrompt { backward } => (
                self.do_motion(super::motion::Motion::Search { backward: *backward }, cx, argument.as_deref()),
                start,
            ),
        };
        let Some(moved) = moved else {
            self.set_cursor(start);
            self.building = None;
            self.fail();
            return;
        };
        let mut moved = moved;
        self.no_adjust_end = moved.no_adjust;
        let mut region = self.begin_region(op, region_start, &mut moved, force);
        self.finish_region(&mut region, register, count1);
    }

    /// `dd` and friends: as the `_` motion, leaving the cursor somewhere that suits the operator.
    fn line_operator_motion(&mut self, op: Op, count: usize, force: Option<VisualKind>) -> Option<Moved> {
        let lines = self.line_count();
        let cursor = self.cursor();
        if count > 1 {
            if cursor.line + 1 >= lines {
                return None;
            }
            self.window_mut().cursor.line = (cursor.line + count - 1).min(lines - 1);
        }
        self.update_curswant();
        let want = self.window().curswant;
        self.col_advance(want);
        let delete = op == Op::Delete && !matches!(force, Some(VisualKind::Char | VisualKind::Block));
        if delete || matches!(op, Op::ShiftLeft | Op::ShiftRight) {
            self.begin_line_sol();
        } else if op != Op::Yank {
            self.begin_line(true, true);
        }
        Some(Moved { linewise: true, ..Moved::default() })
    }

    /// Fixes up a motion's result into a region, as far as `v`, `V` and Ctrl-V after an operator go.
    fn begin_region(&mut self, op: Op, start: Pos, moved: &mut Moved, force: Option<VisualKind>) -> Region {
        let mut block = false;
        let mut linewise = moved.linewise;
        let mut inclusive = moved.inclusive;
        match force {
            Some(VisualKind::Char) => {
                if linewise {
                    inclusive = false;
                } else {
                    inclusive = !inclusive;
                }
                linewise = false;
            }
            Some(VisualKind::Line) => linewise = true,
            Some(VisualKind::Block) => {
                block = true;
                linewise = false;
            }
            None => {}
        }
        let cursor = self.cursor();
        let (first, last) = if start < cursor { (start, cursor) } else { (cursor, start) };
        self.set_cursor(first);
        Region {
            op,
            start: first,
            end: last,
            linewise,
            inclusive,
            block,
            start_vcol: 0,
            end_vcol: 0,
            is_visual: false,
            empty: false,
            end_adjusted: false,
            big_delete: moved.big_delete,
            forced: force.is_some(),
            line_count: last.line - first.line + 1,
            to_end: false,
            inserting: false,
            appending: false,
        }
    }

    /// The rest of Vim's `do_pending_operator`, common to a motion and to what Visual mode selected.
    fn finish_region(&mut self, region: &mut Region, register: Option<char>, count1: usize) {
        let moved_no_adjust = false;
        // A multi-byte end character counts whole, when inclusive.
        self.want_curswant();
        let end_on_nul = {
            let line = self.line(region.end.line);
            region.end.col >= line.len()
        };
        region.empty = !region.linewise
            && (!region.inclusive || (region.op == Op::Yank && end_on_nul))
            && region.start == region.end;
        if region.block {
            self.block_columns(region);
        }
        // An exclusive motion ending in the first column stops at the end of the line before, or takes whole lines if it began
        // in the indent.
        if !region.linewise
            && !region.inclusive
            && !moved_no_adjust
            && !self.no_adjust_end
            && region.end.col == 0
            && !region.block
            && !region.is_visual
            && region.line_count > 1
        {
            region.end_adjusted = true;
            region.line_count -= 1;
            region.end.line -= 1;
            if self.cursor_in_indent() {
                region.linewise = true;
            } else {
                let line = self.line(region.end.line);
                let len = line.len();
                if len > 0 {
                    region.end.col = prev_grapheme(&line, len);
                    region.inclusive = true;
                } else {
                    region.end.col = 0;
                }
            }
        }
        self.no_adjust_end = false;
        match region.op {
            Op::Delete => {
                self.op_delete(region, register);
            }
            Op::Yank => {
                self.op_yank(region, register, true);
            }
            Op::Change => self.op_change(region, register),
            Op::ShiftLeft | Op::ShiftRight => self.op_shift(region, if region.is_visual { count1 } else { 1 }),
            Op::Indent => self.op_indent(region),
            Op::Swap | Op::Lower | Op::Upper | Op::Rot13 => self.op_case(region),
            Op::Format { keep_cursor } => self.op_format(region, keep_cursor),
            Op::Join { spaces } => {
                let lines = region.line_count.max(2);
                self.set_cursor(region.start);
                if region.start.line + lines > self.line_count() {
                    self.fail();
                } else {
                    self.join_lines(lines, spaces);
                }
            }
            Op::Replace | Op::SelectObject => {}
        }
        if !self.options.startofline
            && region.linewise
            && !region.end_adjusted
            && matches!(region.op, Op::ShiftLeft | Op::ShiftRight | Op::Delete)
        {
            self.update_curswant();
            let want = self.window().curswant;
            self.col_advance(want);
        }
    }

    fn cursor_in_indent(&self) -> bool {
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count() >= cursor.col
    }

    /// An operator on what Visual mode has selected.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_visual_operator(
        &mut self,
        op: Op,
        register: Option<char>,
        count: usize,
        whole_lines: bool,
        to_end: bool,
        replace: Option<char>,
        body: &[Key],
    ) {
        let Mode::Visual(kind) = self.mode else { return };
        let visual = self.redo_visual_info();
        if op != Op::Yank {
            self.building = Some(Redo { register, count, keys: body.to_vec(), visual });
        }
        let cursor = self.cursor();
        let visual_start = self.visual_start;
        let curswant_end = self.window().curswant == usize::MAX && !self.window().set_curswant;
        self.buffer_mut().visual = Some((visual_start, cursor, super::normal::kind_number(kind)));
        self.op_cursor = cursor;
        let (first, last) = if visual_start < cursor { (visual_start, cursor) } else { (cursor, visual_start) };
        let kind = if whole_lines { VisualKind::Line } else { kind };
        let line_kind = kind == VisualKind::Line;
        let block = kind == VisualKind::Block;
        let first = if line_kind { Pos::new(first.line, 0) } else { first };
        let mut region = Region {
            op,
            start: first,
            end: last,
            linewise: line_kind,
            inclusive: true,
            block,
            start_vcol: 0,
            end_vcol: 0,
            is_visual: true,
            empty: false,
            end_adjusted: false,
            big_delete: false,
            forced: false,
            line_count: last.line - first.line + 1,
            to_end: to_end || (block && curswant_end),
            inserting: false,
            appending: false,
        };
        if block {
            let saved = self.mode;
            self.block_columns_visual(&mut region, visual_start, cursor);
            self.mode = saved;
        }
        self.set_cursor(first);
        // Yanks and the like, on a line's last place, take its line break too.
        if !line_kind && !block {
            let line = self.line(region.end.line);
            if region.end.col >= line.len() {
                region.inclusive = false;
                let on_lines = matches!(op, Op::ShiftLeft | Op::ShiftRight | Op::Indent | Op::Format { .. } | Op::Join { .. });
                drop(line);
                if !on_lines && region.end.line + 1 < self.line_count() {
                    region.end = Pos::new(region.end.line + 1, 0);
                    region.line_count += 1;
                }
            }
        }
        self.mode = Mode::Normal;
        self.fix_cursor_for_op(if line_kind { Pos::new(first.line, 0) } else { first });
        match op {
            Op::Replace => {
                if let Some(c) = replace {
                    self.op_replace(&region, c);
                }
                self.want_curswant();
                self.finish_redo();
            }
            _ => self.finish_region(&mut region, register, count.max(1)),
        }
    }

    fn fix_cursor_for_op(&mut self, first: Pos) {
        self.set_cursor(first);
    }

    fn block_columns(&mut self, region: &mut Region) {
        let (start, end) = (region.start, region.end);
        self.block_columns_visual(region, start, end);
    }

    /// The columns a block spans, from two corners.
    fn block_columns_visual(&mut self, region: &mut Region, a: Pos, b: Pos) {
        let tabstop = self.options.tabstop;
        let spans = |vim: &Vim, pos: Pos| -> (usize, usize) {
            let line = vim.line(pos.line);
            let start = vcol_of(&line, pos.col, tabstop);
            let width = if pos.col < line.len() { cell_width(&line, pos.col, start, tabstop).max(1) } else { 1 };
            (start, start + width - 1)
        };
        let (a_start, a_end) = spans(self, a);
        let (b_start, b_end) = spans(self, b);
        let (a_first, a_last) = (a_start.min(b_start), a_end.max(b_end));
        region.start_vcol = a_first;
        region.end_vcol = a_last;
        if region.to_end {
            // To the longest line's end.
            let mut most = a_last;
            for line_no in region.start.line..=region.end.line {
                let line = self.line(line_no);
                most = most.max(vcol_of(&line, line.len(), tabstop));
            }
            region.end_vcol = most;
        }
        // The start and end of the block's top and bottom lines.
        let col_of = |vim: &Vim, line_no: usize, vcol: usize| -> usize {
            let line = vim.line(line_no);
            let mut col = 0;
            let mut at = 0;
            while col < line.len() {
                let width = cell_width(&line, col, at, tabstop);
                if at + width > vcol {
                    break;
                }
                at += width;
                col = next_grapheme(&line, col);
            }
            col
        };
        region.start = Pos::new(region.start.line, col_of(self, region.start.line, a_first));
        region.end = Pos::new(region.end.line, col_of(self, region.end.line, region.end_vcol));
    }

    /// Where a block falls in a line.
    pub(super) fn block_prep(&self, region: &Region, line_no: usize, is_del: bool) -> BlockLine {
        let tabstop = self.options.tabstop;
        let text = self.line(line_no);
        let line = text.as_ref();
        let mut bd = BlockLine::default();
        let (mut col, mut vcol, mut incr) = (0, 0, 0);
        let mut prev_start = 0;
        while vcol < region.start_vcol && col < line.len() {
            incr = cell_width(line, col, vcol, tabstop);
            vcol += incr;
            if matches!(line.as_bytes()[col], b' ' | b'\t') {
                bd.pre_white += incr;
            } else {
                bd.pre_white = 0;
            }
            prev_start = col;
            col = next_grapheme(line, col);
        }
        bd.start_vcol = vcol;
        let mut pstart = col;
        bd.start_char_vcols = incr;
        if bd.start_vcol < region.start_vcol {
            bd.end_vcol = bd.start_vcol;
            bd.is_short = true;
            if !is_del || region.appending {
                bd.endspaces = region.end_vcol - region.start_vcol + 1;
            }
        } else {
            bd.startspaces = bd.start_vcol - region.start_vcol;
            if is_del && bd.startspaces > 0 {
                bd.startspaces = bd.start_char_vcols - bd.startspaces;
            }
            let mut pend = pstart;
            bd.end_vcol = bd.start_vcol;
            if bd.end_vcol > region.end_vcol {
                if region.appending {
                    bd.startspaces += region.end_vcol - region.start_vcol + 1;
                    bd.endspaces = bd.start_char_vcols.saturating_sub(bd.startspaces);
                } else if region.inserting {
                    bd.endspaces = bd.start_char_vcols.saturating_sub(bd.startspaces);
                } else {
                    bd.startspaces = region.end_vcol - region.start_vcol + 1;
                    if is_del && region.op != Op::ShiftLeft {
                        bd.startspaces = bd.start_char_vcols - (bd.start_vcol - region.start_vcol);
                        bd.endspaces = bd.end_vcol - region.end_vcol - 1;
                    }
                }
            } else {
                let mut prev_end = pend;
                let mut at = bd.end_vcol;
                while at <= region.end_vcol && pend < line.len() {
                    prev_end = pend;
                    incr = cell_width(line, pend, at, tabstop);
                    at += incr;
                    pend = next_grapheme(line, pend);
                }
                bd.end_vcol = at;
                if bd.end_vcol <= region.end_vcol && (!is_del || region.appending || region.op == Op::Replace) {
                    bd.is_short = true;
                    bd.endspaces = if region.appending { region.end_vcol - bd.end_vcol + 1 } else { 0 };
                } else if bd.end_vcol > region.end_vcol {
                    bd.endspaces = bd.end_vcol - region.end_vcol - 1;
                    if !is_del && bd.endspaces > 0 {
                        bd.endspaces = incr - bd.endspaces;
                        if pend != pstart {
                            pend = prev_end;
                        }
                    }
                }
            }
            bd.end_char_vcols = incr;
            if is_del && bd.startspaces > 0 {
                pstart = prev_start;
            }
            bd.textlen = pend - pstart;
        }
        bd.textcol = pstart;
        bd
    }

    /// The text of a block, one string to a line.
    pub(super) fn block_lines(&self, a: Pos, b: Pos) -> Vec<String> {
        let (first, last) = if a <= b { (a, b) } else { (b, a) };
        let tabstop = self.options.tabstop;
        let vcol_a = vcol_of(&self.line(a.line), a.col, tabstop);
        let vcol_b = vcol_of(&self.line(b.line), b.col, tabstop);
        let region = Region {
            op: Op::Yank,
            start: first,
            end: last,
            linewise: false,
            inclusive: true,
            block: true,
            start_vcol: vcol_a.min(vcol_b),
            end_vcol: vcol_a.max(vcol_b),
            is_visual: true,
            empty: false,
            end_adjusted: false,
            big_delete: false,
            forced: false,
            line_count: last.line - first.line + 1,
            to_end: false,
            inserting: false,
            appending: false,
        };
        (first.line..=last.line)
            .map(|line_no| {
                let bd = self.block_prep(&region, line_no, false);
                let line = self.line(line_no);
                let mut out = String::new();
                for _ in 0..bd.startspaces {
                    out.push(' ');
                }
                out.push_str(&line[bd.textcol..bd.textcol + bd.textlen]);
                for _ in 0..bd.endspaces {
                    out.push(' ');
                }
                out
            })
            .collect()
    }

    /// The region's text as a register.
    fn region_register(&self, region: &Region) -> Register {
        if region.block {
            let mut lines = Vec::new();
            for line_no in region.start.line..=region.end.line {
                let bd = self.block_prep(region, line_no, false);
                let line = self.line(line_no);
                let mut out = String::new();
                for _ in 0..bd.startspaces {
                    out.push(' ');
                }
                out.push_str(&line[bd.textcol..bd.textcol + bd.textlen]);
                if !region.to_end {
                    for _ in 0..bd.endspaces {
                        out.push(' ');
                    }
                }
                lines.push(out);
            }
            let mut width = region.end_vcol - region.start_vcol;
            if region.to_end && width > 0 {
                width -= 1;
            }
            return Register { lines, kind: RegKind::Block(width) };
        }
        if region.linewise {
            let lines = (region.start.line..=region.end.line).map(|line| self.line(line).into_owned()).collect();
            return Register { lines, kind: RegKind::Line };
        }
        let end = self.inclusive_end(region);
        let text = self.buffer().slice(region.start, end);
        Register::char(&text)
    }

    /// The place just past a region's end.
    fn inclusive_end(&self, region: &Region) -> Pos {
        if !region.inclusive {
            return region.end;
        }
        let line = self.line(region.end.line);
        if region.end.col >= line.len() {
            return Pos::new(region.end.line, line.len());
        }
        Pos::new(region.end.line, next_grapheme(&line, region.end.col))
    }

    pub(super) fn op_yank(&mut self, region: &Region, register: Option<char>, mark: bool) {
        if register == Some('_') {
            return;
        }
        let mut value = self.region_register(region);
        // In a block, each line may have trailing room that a `$` didn't want.
        if region.block && value.lines.is_empty() {
            value.lines.push(String::new());
        }
        if matches!(register, Some('+' | '*')) {
            let text = value.text();
            self.effects.push(super::Effect::Copy(text));
            self.regs.yanked(None, value);
        } else if region.empty && value.lines.iter().all(String::is_empty) && !region.linewise {
            value = Register::char("");
            self.regs.yanked(register, value);
        } else {
            self.regs.yanked(register, value);
        }
        if mark {
            let buffer = self.buffer_mut();
            buffer.change_start = if region.linewise { Pos::new(region.start.line, 0) } else { region.start };
            buffer.change_end = if region.linewise {
                Pos::new(region.end.line, usize::MAX)
            } else {
                region.end
            };
        }
    }

    pub(super) fn op_delete(&mut self, region: &mut Region, register: Option<char>) {
        if self.buffer().no_lines {
            return;
        }
        if region.empty {
            return;
        }
        // Vi's way: a delete over more than one line that leaves a blank line takes the whole lines.
        if !region.linewise && !region.is_visual && !region.block && region.line_count > 1 && !region.forced && region.op == Op::Delete {
            let line = self.line(region.end.line);
            let mut after = region.end.col;
            if after < line.len() && region.inclusive {
                after = next_grapheme(&line, after);
            }
            let rest_blank = line.as_bytes()[after.min(line.len())..].iter().all(|b| matches!(b, b' ' | b'\t'));
            drop(line);
            if rest_blank && self.cursor_in_indent() {
                region.linewise = true;
            }
        }
        if !region.linewise
            && region.line_count == 1
            && region.op == Op::Delete
            && self.line(region.start.line).is_empty()
        {
            return;
        }
        // What's deleted goes to registers first.
        if register != Some('_') {
            let value = self.region_register(region);
            let big = region.linewise || region.line_count > 1 || region.big_delete;
            let within_line = !region.linewise && region.line_count == 1;
            if matches!(register, Some('+' | '*')) {
                self.effects.push(super::Effect::Copy(value.text()));
                self.regs.deleted(None, value, big, within_line);
            } else {
                self.regs.deleted(register, value, big, within_line);
            }
        }
        if region.block {
            self.delete_block(region);
        } else if region.linewise {
            if region.op == Op::Change {
                self.change_lines(region);
            } else {
                self.delete_lines(region.start.line, region.line_count);
                self.begin_line(true, true);
                self.buffer_mut().saved_line = None;
            }
        } else {
            let end = self.inclusive_end(region);
            let past_end = {
                let line = self.line(end.line);
                end.col >= line.len()
            };
            self.set_cursor(region.start);
            self.edit(region.start, end, "");
            // Taking off the last character of a line leaves the cursor on the character before.
            if past_end && region.line_count == 1 && region.start.col > 0 && !self.ins.restart {
                let line = self.line(region.start.line);
                let col = prev_grapheme(&line, region.start.col);
                drop(line);
                self.set_cursor(Pos::new(region.start.line, col));
            }
        }
        let buffer = self.buffer_mut();
        if region.block {
            buffer.change_end = Pos::new(region.end.line, region.start.col);
        } else {
            buffer.change_end = region.start;
        }
        buffer.change_start = region.start;
        self.note_change(region.start);
    }

    fn delete_block(&mut self, region: &mut Region) {
        let mut first = true;
        for line_no in region.start.line..=region.end.line {
            let bd = self.block_prep(region, line_no, true);
            if bd.textlen == 0 {
                continue;
            }
            if first || line_no == self.cursor().line {
                self.set_cursor(Pos::new(line_no, bd.textcol + bd.startspaces));
                first = false;
            }
            let spaces = " ".repeat(bd.startspaces + bd.endspaces);
            let start = Pos::new(line_no, bd.textcol);
            let end = Pos::new(line_no, bd.textcol + bd.textlen);
            self.edit(start, end, &spaces);
        }
        self.set_cursor(Pos::new(region.start.line, self.cursor().col));
        self.fix_cursor();
    }

    /// Takes these whole lines out. All of them leaves one empty line that counts as none.
    pub(super) fn delete_lines(&mut self, first: usize, count: usize) {
        let lines = self.line_count();
        let count = count.min(lines - first);
        if count == lines {
            self.set_cursor(Pos::new(0, 0));
            let end = Pos::new(lines, 0);
            self.edit(Pos::new(0, 0), end, "\n");
            self.buffer_mut().set_no_lines();
            return;
        }
        if first + count == lines {
            // The last lines: take the break before them instead, so that the text still ends in one.
            let previous = first - 1;
            let start = Pos::new(previous, self.buffer().line_len(previous));
            let end = Pos::new(first + count - 1, self.buffer().line_len(first + count - 1));
            self.set_cursor(Pos::new(first, 0));
            self.edit(start, end, "");
            self.window_mut().cursor.line = previous;
        } else {
            self.set_cursor(Pos::new(first, 0));
            self.edit(Pos::new(first, 0), Pos::new(first + count, 0), "");
        }
    }

    /// `cc`: empties the first line, keeping its indent if that's wanted, and removes the others.
    fn change_lines(&mut self, region: &Region) {
        let first = region.start.line;
        self.set_cursor(Pos::new(first, 0));
        if region.line_count > 1 {
            let lines = self.line_count();
            let stop = (first + region.line_count).min(lines);
            let end = Pos::new(stop - 1, self.buffer().line_len(stop - 1));
            let start = Pos::new(first, self.buffer().line_len(first));
            self.edit(start, end, "");
        }
        let line = self.line(first);
        let indent = if self.options.autoindent { line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count() } else { 0 };
        let len = line.len();
        drop(line);
        self.set_cursor(Pos::new(first, indent));
        self.edit(Pos::new(first, indent), Pos::new(first, len), "");
        self.ins.did_ai = self.options.autoindent;
        self.want_curswant();
    }

    fn op_change(&mut self, region: &mut Region, register: Option<char>) {
        let wanted_col = if region.linewise { 0 } else { region.start.col };
        if !self.buffer().no_lines {
            // Vim saves the lines below first, from the one below, and `u` comes back there.
            if region.linewise && region.line_count > 1 {
                let cursor = self.cursor();
                self.buffer_mut().begin_step(Pos::new(cursor.line + 1, cursor.col));
            }
            self.ins.restart = true;
            self.op_delete(region, register);
            self.ins.restart = false;
        }
        let cursor = self.cursor();
        if wanted_col > cursor.col && !self.buffer().is_line_empty(cursor.line) {
            let line = self.line(cursor.line);
            let col = next_grapheme(&line, cursor.col);
            drop(line);
            self.set_cursor(Pos::new(cursor.line, col));
        }
        if region.block && region.start.line != region.end.line {
            self.ins.block = Some(super::insert::BlockEdit {
                region: *region,
                line: region.start.line,
                col: region.start.col,
                before: self.buffer().line_len(region.start.line),
                append: false,
            });
        }
        self.start_insert_here(1);
    }

    /// `I` and `A` in a block.
    pub(super) fn block_insert_start(&mut self, append: bool, count: usize) {
        let Mode::Visual(kind) = self.mode else { return };
        let cursor = self.cursor();
        let visual_start = self.visual_start;
        if kind != VisualKind::Block {
            // On a selection that isn't a block, these only start typing at one of its ends.
            // Vim makes these line-wise first, which takes where the selection began to its line's start.
            let begun = Pos::new(visual_start.line, 0);
            let (first, last) = if begun < cursor { (begun, cursor) } else { (cursor, begun) };
            self.buffer_mut().visual = Some((visual_start, cursor, super::normal::kind_number(kind)));
            self.mode = Mode::Normal;
            if append {
                let tabstop = self.options.tabstop;
                let line = self.line(last.line);
                let col = if last.col >= line.len() { prev_grapheme(&line, line.len()) } else { last.col };
                let next = next_grapheme(&line, col);
                // After the end, unless what's there is one cell at the line's very start.
                let col = if vcol_of(&line, next, tabstop) > 1 { next } else { col };
                drop(line);
                self.set_cursor(Pos::new(last.line, col));
            } else {
                self.set_cursor(first);
            }
            self.start_insert_here(count);
            return;
        }
        let to_end = self.window().curswant == usize::MAX && !self.window().set_curswant;
        let (first, last) = if visual_start < cursor { (visual_start, cursor) } else { (cursor, visual_start) };
        let mut region = Region {
            op: Op::Change,
            start: first,
            end: last,
            linewise: false,
            inclusive: true,
            block: true,
            start_vcol: 0,
            end_vcol: 0,
            is_visual: true,
            empty: false,
            end_adjusted: false,
            big_delete: false,
            forced: false,
            line_count: last.line - first.line + 1,
            to_end,
            inserting: !append,
            appending: append,
        };
        self.block_columns_visual(&mut region, visual_start, cursor);
        self.buffer_mut().visual = Some((visual_start, cursor, 2));
        self.mode = Mode::Normal;
        self.set_cursor(region.start);
        let bd = self.block_prep(&region, region.start.line, true);
        if append {
            let line = self.line(region.start.line);
            let len = line.len();
            drop(line);
            // To the character right of the block. A line that's too short is made long enough.
            let col = (bd.textcol + bd.textlen).min(len);
            self.set_cursor(Pos::new(region.start.line, col));
            if bd.is_short && !to_end && bd.endspaces > 0 {
                let spaces = " ".repeat(bd.endspaces);
                let at = Pos::new(region.start.line, col);
                self.edit(at, at, &spaces);
                self.set_cursor(Pos::new(region.start.line, col + spaces.len()));
            }
        } else {
            self.set_cursor(Pos::new(region.start.line, bd.textcol));
        }
        let at = self.cursor();
        self.ins.block = Some(super::insert::BlockEdit {
            region,
            line: at.line,
            col: at.col,
            before: self.buffer().line_len(at.line),
            append,
        });
        self.start_insert_here(count);
    }

    /// Copies what was typed in a block's first line to its others, once Insert mode ends: Vim's `block_insert`.
    pub(super) fn finish_block_insert(&mut self, edit: super::insert::BlockEdit, inserted: &str) {
        let region = edit.region;
        for line_no in region.start.line + 1..=region.end.line {
            let bd = self.block_prep(&region, line_no, true);
            if bd.is_short && !edit.append {
                continue;
            }
            let line = self.line(line_no).into_owned();
            let (ts_val, spaces, mut count, mut offset);
            if !edit.append {
                ts_val = bd.start_char_vcols;
                spaces = bd.startspaces;
                count = if spaces != 0 { ts_val.saturating_sub(1) } else { 0 };
                offset = bd.textcol;
            } else if !bd.is_short {
                ts_val = bd.end_char_vcols;
                spaces = if bd.endspaces != 0 { ts_val.saturating_sub(bd.endspaces) } else { 0 };
                count = if spaces != 0 { ts_val.saturating_sub(1) } else { 0 };
                offset = bd.textcol + bd.textlen - usize::from(spaces != 0);
            } else {
                ts_val = bd.end_char_vcols;
                // With `$`, just to the end of the line.
                spaces = if region.to_end { 0 } else { (region.end_vcol + 1).saturating_sub(bd.end_vcol) };
                count = spaces;
                offset = bd.textcol + bd.textlen;
            }
            if spaces > 0 && !line.is_char_boundary(offset) {
                offset = crate::chars::grapheme_start(&line, offset);
            }
            let offset_start = offset.min(line.len());
            let mut text = " ".repeat(spaces);
            text.push_str(inserted);
            let mut removed = 0;
            if spaces > 0 && !bd.is_short {
                if line.as_bytes().get(offset_start) == Some(&b'\t') {
                    // A tab is cut in two.
                    text.push_str(&" ".repeat(ts_val.saturating_sub(spaces)));
                    removed = 1;
                    count += 1;
                } else {
                    count = spaces;
                }
            }
            let _ = count;
            self.edit(Pos::new(line_no, offset_start), Pos::new(line_no, offset_start + removed), &text);
        }
        self.set_cursor(Pos::new(region.start.line, region.start.col.min(self.buffer().line_len(region.start.line))));
    }

    fn op_replace(&mut self, region: &Region, with: char) {
        let mut replaced = false;
        let mut one = [0; 4];
        let with_text: &str = if with == '\r' { "\n" } else { with.encode_utf8(&mut one) };
        if with == '\r' && region.block {
            return;
        }
        if region.block {
            for line_no in region.start.line..=region.end.line {
                let bd = self.block_prep(region, line_no, true);
                if bd.textlen == 0 {
                    continue;
                }
                let line = self.line(line_no);
                let piece = &line[bd.textcol..bd.textcol + bd.textlen];
                let count = if bd.startspaces == 0 && bd.endspaces == 0 && !piece.contains('\t') {
                    // A grapheme for each cell it had is what Vim does for a wide character: one for one.
                    let mut at = 0;
                    let mut number = 0;
                    while at < piece.len() {
                        at = next_grapheme(piece, at);
                        number += 1;
                    }
                    number
                } else {
                    region.end_vcol - region.start_vcol + 1
                };
                let has_tab = piece.contains('\t');
                let startspaces = if has_tab { bd.startspaces } else { 0 };
                let endspaces = if has_tab { bd.endspaces } else { 0 };
                let mut text = " ".repeat(startspaces);
                let cells_wanted = if has_tab { region.end_vcol.saturating_sub(region.start_vcol) + 1 } else { count };
                text.push_str(&with_text.repeat(cells_wanted));
                text.push_str(&" ".repeat(endspaces));
                drop(line);
                let start = Pos::new(line_no, bd.textcol);
                let end = Pos::new(line_no, bd.textcol + bd.textlen);
                self.edit(start, end, &text);
                replaced = true;
            }
        } else if region.linewise {
            for line_no in region.start.line..=region.end.line {
                let line = self.line(line_no);
                let graphemes = count_graphemes(&line);
                let len = line.len();
                drop(line);
                if len > 0 {
                    self.edit(Pos::new(line_no, 0), Pos::new(line_no, len), &with_text.repeat(graphemes));
                    replaced = true;
                }
            }
        } else {
            for line_no in region.start.line..=region.end.line {
                let line = self.line(line_no);
                let from = if line_no == region.start.line { region.start.col } else { 0 };
                let to = if line_no == region.end.line {
                    if region.inclusive { next_grapheme(&line, region.end.col.min(line.len())) } else { region.end.col }
                } else {
                    line.len()
                };
                let to = to.min(line.len());
                if from >= to {
                    continue;
                }
                let graphemes = count_graphemes(&line[from..to]);
                drop(line);
                self.edit(Pos::new(line_no, from), Pos::new(line_no, to), &with_text.repeat(graphemes));
                replaced = true;
            }
        }
        if replaced {
            self.set_cursor(region.start);
            self.buffer_mut().change_start = region.start;
            self.buffer_mut().change_end = region.end;
            self.note_change(region.start);
        } else {
            self.set_cursor(region.start);
        }
    }

    fn op_shift(&mut self, region: &mut Region, amount: usize) {
        let left = region.op == Op::ShiftLeft;
        let block_col = self.cursor().col;
        for line_no in region.start.line..=region.end.line {
            let empty = self.buffer().is_line_empty(line_no);
            if empty {
                continue;
            }
            if region.block {
                self.shift_block(region, line_no, amount, left);
            } else {
                self.shift_line(line_no, left, amount);
            }
        }
        if region.block {
            self.set_cursor(Pos::new(region.start.line, block_col));
        } else {
            self.set_cursor(Pos::new(region.start.line, 0));
            self.begin_line_sol();
        }
        let buffer = self.buffer_mut();
        buffer.change_start = region.start;
        buffer.change_end = Pos::new(region.end.line, 0);
        self.note_change(Pos::new(region.start.line, 0));
    }

    /// The indent a width takes, in tabs and spaces as the options say.
    pub(super) fn indent_text(&self, width: usize) -> String {
        if self.options.expandtab {
            return " ".repeat(width);
        }
        let tabstop = self.options.tabstop;
        let mut text = "\t".repeat(width / tabstop);
        text.push_str(&" ".repeat(width % tabstop));
        text
    }

    /// Sets a line's indent to this width.
    pub(super) fn set_indent(&mut self, line_no: usize, width: usize) {
        let line = self.line(line_no);
        let old = line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        let same = line.as_bytes()[..old] == *self.indent_text(width).as_bytes();
        drop(line);
        if !same {
            let text = self.indent_text(width);
            self.edit(Pos::new(line_no, 0), Pos::new(line_no, old), &text);
        }
    }

    pub(super) fn shift_line(&mut self, line_no: usize, left: bool, amount: usize) {
        let sw = self.options.shiftwidth.max(1);
        let mut count = self.line_indent(line_no);
        if self.options.shiftround {
            let mut steps = count / sw;
            let rest = count % sw;
            let mut amount = amount;
            if rest > 0 && left {
                amount = amount.saturating_sub(1);
            }
            if left {
                steps = steps.saturating_sub(amount);
            } else {
                steps += amount;
            }
            count = steps * sw;
        } else if left {
            count = count.saturating_sub(sw * amount);
        } else {
            count += sw * amount;
        }
        self.set_indent(line_no, count);
    }

    fn shift_block(&mut self, region: &Region, line_no: usize, amount: usize, left: bool) {
        let bd = self.block_prep(region, line_no, true);
        if bd.is_short {
            return;
        }
        let sw = self.options.shiftwidth.max(1);
        let tabstop = self.options.tabstop;
        let total = amount * sw;
        let line = self.line(line_no).into_owned();
        let bytes = line.as_bytes();
        // From where the block starts, what white there is.
        let text_start = bd.textcol;
        let mut after = text_start;
        let mut white = 0;
        let mut vcol = bd.start_vcol;
        while matches!(bytes.get(after), Some(b' ' | b'\t')) {
            let width = cell_width(&line, after, vcol, tabstop);
            white += width;
            vcol += width;
            after += 1;
        }
        if left {
            let remove = total.min(white);
            let keep = white - remove;
            let text = if self.options.expandtab { " ".repeat(keep) } else {
                let start = bd.start_vcol;
                let tabs_end = start + keep;
                let tabs = tabs_end / tabstop - start / tabstop;
                if tabs > 0 {
                    let mut text = "\t".repeat(tabs);
                    text.push_str(&" ".repeat(tabs_end % tabstop));
                    text
                } else {
                    " ".repeat(keep)
                }
            };
            self.edit(Pos::new(line_no, text_start), Pos::new(line_no, after), &text);
        } else {
            let start = bd.start_vcol.saturating_sub(bd.pre_white);
            let whole = total + white + bd.pre_white;
            let from = text_start - bytes[..text_start].iter().rev().take_while(|b| matches!(b, b' ' | b'\t')).count();
            let text = if self.options.expandtab {
                " ".repeat(whole)
            } else {
                let tabs = (start % tabstop + whole) / tabstop;
                if tabs > 0 {
                    let mut text = "\t".repeat(tabs);
                    text.push_str(&" ".repeat((start % tabstop + whole) % tabstop));
                    text
                } else {
                    " ".repeat(whole)
                }
            };
            self.edit(Pos::new(line_no, from), Pos::new(line_no, after), &text);
        }
    }

    /// `=`: indents by how deep braces and brackets go. Vim's own needs its C indenter, which this doesn't try to be.
    fn op_indent(&mut self, region: &Region) {
        let sw = self.options.shiftwidth.max(1);
        // How deep the first line is, from what's before it: the indent of the nearest line above with text, and what that
        // opens.
        let mut depth = 0isize;
        let mut base = 0usize;
        let mut line_no = region.start.line;
        while line_no > 0 {
            line_no -= 1;
            let text = self.line(line_no);
            if !text.trim().is_empty() {
                base = self.line_indent(line_no);
                depth = bracket_balance(&text);
                break;
            }
        }
        for line_no in region.start.line..=region.end.line {
            let text = self.line(line_no).into_owned();
            let trimmed = text.trim_start();
            if trimmed.is_empty() {
                let old = text.len();
                self.edit(Pos::new(line_no, 0), Pos::new(line_no, old), "");
                continue;
            }
            let closes = trimmed.bytes().take_while(|b| matches!(b, b')' | b']' | b'}')).count() as isize;
            let width = (base as isize + (depth.max(-closes) - closes.min(depth.max(0))) * sw as isize).max(0) as usize;
            let width = if depth > 0 { base + ((depth - closes).max(0) as usize) * sw } else { width.min(base) };
            self.set_indent(line_no, width);
            base = width;
            depth = bracket_balance(trimmed) + closes;
            if closes > 0 && depth <= 0 {
                depth = bracket_balance(trimmed);
            }
        }
        self.set_cursor(Pos::new(region.start.line, 0));
        self.begin_line(true, true);
        let buffer = self.buffer_mut();
        buffer.change_start = Pos::new(region.start.line, 0);
        buffer.change_end = Pos::new(region.end.line, 0);
        self.note_change(Pos::new(region.start.line, 0));
    }

    fn op_case(&mut self, region: &Region) {
        let mut changed = false;
        if region.block {
            for line_no in region.start.line..=region.end.line {
                let bd = self.block_prep(region, line_no, false);
                if bd.textlen > 0 {
                    changed |= self.case_range(region.op, Pos::new(line_no, bd.textcol), Pos::new(line_no, bd.textcol + bd.textlen));
                }
            }
            self.set_cursor(region.start);
        } else if region.linewise {
            for line_no in region.start.line..=region.end.line {
                let len = self.buffer().line_len(line_no);
                changed |= self.case_range(region.op, Pos::new(line_no, 0), Pos::new(line_no, len));
            }
            if region.is_visual {
                self.set_cursor(Pos::new(region.start.line, 0));
            }
        } else {
            // As Vim's: an exclusive end steps back a character first, which on nothing at all has these effects.
            let last = if region.inclusive { region.end } else { self.decl_step(region.end) };
            if last < region.start {
                if last.line < region.start.line {
                    let len = self.buffer().line_len(region.start.line);
                    changed |= self.case_range(region.op, region.start, Pos::new(region.start.line, len));
                }
            } else {
                let line = self.line(last.line);
                let past = next_grapheme(&line, last.col);
                drop(line);
                let end = Pos::new(last.line, past);
                for line_no in region.start.line..=end.line {
                    let from = if line_no == region.start.line { region.start.col } else { 0 };
                    let to = if line_no == end.line { end.col } else { self.buffer().line_len(line_no) };
                    changed |= self.case_range(region.op, Pos::new(line_no, from), Pos::new(line_no, to));
                }
            }
            self.set_cursor(region.start);
        }
        if changed {
            self.note_change(region.start);
        } else {
            // Vim has saved the lines by now, so even this takes a `u`.
            let cursor = self.cursor();
            self.buffer_mut().empty_step(cursor);
        }
        let buffer = self.buffer_mut();
        buffer.change_start = if region.linewise { Pos::new(region.start.line, 0) } else { region.start };
        buffer.change_end = region.end;
    }

    /// One step back, as `dec` does, or the same place at the start of the file.
    fn decl_step(&self, pos: Pos) -> Pos {
        let mut walker = super::walk::Walker::new(self.buffer(), pos);
        walker.dec();
        walker.pos
    }

    fn case_range(&mut self, op: Op, start: Pos, end: Pos) -> bool {
        let text = self.buffer().slice(start, end);
        let new = convert_case(&text, op);
        if new == text {
            return false;
        }
        self.edit(start, end, &new);
        true
    }

    /// `~`: changes case as it moves, stopping at the end of the line.
    pub(super) fn swap_chars(&mut self, count: usize) {
        let cursor = self.cursor();
        let line = self.line(cursor.line).into_owned();
        if line.is_empty() {
            self.building = None;
            self.fail();
            return;
        }
        let mut col = cursor.col;
        for _ in 0..count {
            if col >= line.len() {
                break;
            }
            col = next_grapheme(&line, col);
        }
        let new = convert_case(&line[cursor.col..col], Op::Swap);
        if new != line[cursor.col..col] {
            self.edit(cursor, Pos::new(cursor.line, col), &new);
            self.note_change(cursor);
        } else {
            self.buffer_mut().empty_step(cursor);
        }
        let new_col = cursor.col + new.len();
        self.set_cursor(Pos::new(cursor.line, new_col));
        self.want_curswant();
    }

    /// `r`: replaces this many characters. With a line break, just one takes their place.
    pub(super) fn replace_char(&mut self, c: char, count: usize) {
        let cursor = self.cursor();
        let line = self.line(cursor.line).into_owned();
        let mut end = cursor.col;
        for _ in 0..count {
            if end >= line.len() {
                self.building = None;
                self.fail();
                return;
            }
            end = next_grapheme(&line, end);
        }
        if c == '\r' {
            // Goes through Insert mode for its indent.
            self.edit(cursor, Pos::new(cursor.line, end), "");
            self.start_insert_here(1);
            self.building = None;
            self.queue.push_front(Key::Esc);
            self.queue.push_front(Key::Enter);
            return;
        }
        let mut one = [0; 4];
        let text = c.encode_utf8(&mut one).repeat(count);
        self.edit(cursor, Pos::new(cursor.line, end), &text);
        let col = cursor.col + text.len() - c.len_utf8();
        self.set_cursor(Pos::new(cursor.line, col));
        self.want_curswant();
        self.buffer_mut().change_start = cursor;
        self.buffer_mut().change_end = Pos::new(cursor.line, col);
        self.note_change(Pos::new(cursor.line, col));
        let mut one = [0; 4];
        self.regs.inserted = Register::char(c.encode_utf8(&mut one));
    }

    /// Joins lines from the cursor's. With `spaces`, a space goes where one's wanted and the next line's indent goes.
    pub(super) fn join_lines(&mut self, count: usize, spaces: bool) {
        let first = self.cursor().line;
        let joined_first_len = self.buffer().line_len(first);
        let mut sum = joined_first_len;
        let mut col_result = 0;
        let (mut end1, mut end2) = (None, None);
        {
            let first_line = self.line(first);
            let mut tail = first_line.chars().rev();
            if spaces && !first_line.is_empty() {
                end1 = tail.next();
                end2 = tail.next();
            }
        }
        let mut pieces: Vec<(usize, String)> = Vec::new();
        for offset in 1..count {
            let text = self.line(first + offset).into_owned();
            let skipped = if spaces { text.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count() } else { 0 };
            let rest = &text[skipped..];
            let mut gap = 0;
            if spaces {
                let starts = rest.as_bytes().first().copied();
                if starts.is_some() && starts != Some(b')') && sum != 0 {
                    if matches!(end1, Some(' ' | '\t')) {
                        end1 = end2;
                    } else {
                        gap += 1;
                    }
                    if self.options.joinspaces && matches!(end1, Some('.' | '?' | '!')) {
                        gap += 1;
                    }
                }
            }
            pieces.push((gap, String::from(rest)));
            sum += gap + rest.len();
            col_result = sum - rest.len() - gap;
            end1 = None;
            end2 = None;
            if spaces && !rest.is_empty() {
                let mut tail = rest.chars().rev();
                end1 = tail.next();
                end2 = tail.next();
            }
        }
        let mut text = String::new();
        for (gap, piece) in &pieces {
            text.push_str(&" ".repeat(*gap));
            text.push_str(piece);
        }
        let start = Pos::new(first, joined_first_len);
        let end_line = first + count - 1;
        let end = Pos::new(end_line, self.buffer().line_len(end_line));
        self.edit(start, end, &text);
        self.set_cursor(Pos::new(first, col_result));
        self.fix_cursor();
        self.want_curswant();
        self.buffer_mut().change_start = start;
        self.buffer_mut().change_end = Pos::new(first, sum.saturating_sub(1));
        // The last thing a join does is take the lines away, so that's where the change is said to be.
        self.note_change(Pos::new(first + 1, 0));
    }

    /// `p`, by way of the system clipboard if that's the register.
    pub(super) fn put_with_clipboard(&mut self, register: Option<char>, before: bool, count: usize, cursor_after: bool) {
        if matches!(register, Some('+' | '*')) && !self.clipboard_ready() {
            let mut keys = vec![Key::Char('"'), Key::Char('+')];
            let digits = format!("{count}");
            keys.extend(digits.chars().map(Key::Char));
            if cursor_after {
                keys.push(Key::Char('g'));
            }
            keys.push(Key::Char(if before { 'P' } else { 'p' }));
            self.wait_for_clipboard(keys);
            return;
        }
        let cursor = self.cursor();
        self.buffer_mut().change_start = cursor;
        self.buffer_mut().change_end = cursor;
        let Some(value) = self.register_for_put(register) else {
            self.building = None;
            self.buffer_mut().empty_step(cursor);
            self.fail_note(m::register_empty());
            return;
        };
        self.do_put(&value, before, count, cursor_after, PutFlags::default());
    }

    fn register_for_put(&mut self, register: Option<char>) -> Option<Register> {
        let value = match register {
            None => self.regs.get('"').cloned(),
            Some('+' | '*') => {
                let text = core::mem::take(&mut self.clipboard);
                self.clipboard_used = true;
                Some(clipboard_register(&text))
            }
            Some('.' | ':' | '/' | '%') => {
                let name = register.unwrap_or('.');
                self.read_special_register(name)
            }
            Some(name) => self.regs.get(name).cloned(),
        };
        value.filter(|value| !value.lines.is_empty())
    }

    pub(super) fn read_special_register(&self, name: char) -> Option<Register> {
        match name {
            '/' => Some(Register::char(&self.search.text)),
            '%' => Some(Register::char(self.buffer().path.as_deref().unwrap_or(""))),
            _ => self.regs.get(name).cloned(),
        }
    }

    /// Whether the clipboard's text has just arrived and can be used.
    pub(super) fn clipboard_ready(&self) -> bool {
        !self.clipboard_used
    }

    pub(super) fn wait_for_clipboard(&mut self, keys: Vec<Key>) {
        self.clipboard_used = false;
        self.waiting_clipboard = keys;
        self.effects.push(super::Effect::Paste);
    }

    /// Vim's `do_put`, without `:put`'s own place for the cursor.
    pub(super) fn do_put(&mut self, value: &Register, before: bool, count: usize, cursor_after: bool, flags: PutFlags) {
        let mut before = before;
        let kind = if flags.as_lines { RegKind::Line } else { value.kind };
        let lines = &value.lines;
        if lines.is_empty() {
            return;
        }
        if kind == RegKind::Line {
            if flags.split_line {
                let cursor = self.cursor();
                let line = self.line(cursor.line);
                let col = if before || cursor.col >= line.len() { cursor.col } else { next_grapheme(&line, cursor.col) };
                drop(line);
                self.edit(Pos::new(cursor.line, col), Pos::new(cursor.line, col), "\n");
                before = false;
            }
            if flags.below_block {
                let end = self.buffer().visual.map_or(self.cursor(), |(a, b, _)| a.max(b));
                self.set_cursor(end);
                before = false;
            }
        }
        let empty_buffer = self.buffer().no_lines;
        match kind {
            RegKind::Block(width) => self.put_block(lines, width, before, count, cursor_after),
            RegKind::Char if lines.len() == 1 => self.put_short(&lines[0], before, count, cursor_after),
            RegKind::Char => self.put_lines_in_line(lines, before, count, cursor_after),
            RegKind::Line => self.put_lines(lines, before, count, cursor_after, empty_buffer),
        }
    }

    fn put_short(&mut self, text: &str, before: bool, count: usize, cursor_after: bool) {
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        let col = if !before && cursor.col < line.len() { next_grapheme(&line, cursor.col) } else { cursor.col };
        drop(line);
        let at = Pos::new(cursor.line, col);
        if text.is_empty() {
            return;
        }
        let total = text.len().saturating_mul(count);
        let many = text.repeat(count.min(usize::MAX / text.len().max(1)));
        self.set_cursor(if text.is_empty() { cursor } else { at });
        self.edit(at, at, &many);
        let end = col + total;
        let line = self.line(cursor.line);
        let last = prev_grapheme(&line, end);
        drop(line);
        self.buffer_mut().change_start = at;
        self.buffer_mut().change_end = Pos::new(cursor.line, last);
        self.set_cursor(Pos::new(cursor.line, if cursor_after || self.ins.restart { end } else { last }));
        self.want_curswant();
        self.note_change(Pos::new(cursor.line, last));
    }

    fn put_lines_in_line(&mut self, lines: &[String], before: bool, count: usize, cursor_after: bool) {
        let cursor = self.cursor();
        let line = self.line(cursor.line);
        let col = if !before && cursor.col < line.len() { next_grapheme(&line, cursor.col) } else { cursor.col };
        drop(line);
        let at = Pos::new(cursor.line, col);
        let piece = lines.join("\n");
        let text = piece.repeat(count);
        self.edit(at, at, &text);
        let added = text.bytes().filter(|b| *b == b'\n').count();
        let last_len = lines[lines.len() - 1].len();
        let last_line = cursor.line + added;
        self.buffer_mut().change_start = at;
        self.buffer_mut().change_end = Pos::new(last_line, last_len.saturating_sub(1));
        if cursor_after {
            self.set_cursor(Pos::new(last_line, last_len));
        } else {
            self.set_cursor(at);
        }
        self.want_curswant();
        self.note_change(at);
    }

    fn put_lines(&mut self, lines: &[String], before: bool, count: usize, cursor_after: bool, empty_buffer: bool) {
        let cursor = self.cursor();
        let insert_line = if before { cursor.line } else { cursor.line + 1 };
        let mut text = String::new();
        for _ in 0..count {
            for line in lines {
                text.push_str(line);
                text.push('\n');
            }
        }
        let added = lines.len() * count;
        let at = Pos::new(insert_line, 0);
        if insert_line >= self.line_count() {
            // After the last line, the rope's last line feed already ends what's there.
            let last = self.line_count() - 1;
            let end = Pos::new(last, self.buffer().line_len(last));
            let mut joined = String::from("\n");
            joined.push_str(text.strip_suffix('\n').unwrap_or(&text));
            self.edit(end, end, &joined);
        } else {
            self.edit(at, at, &text);
        }
        let _ = empty_buffer;
        let last_new = insert_line + added - 1;
        let last_len = lines[lines.len() - 1].len();
        self.buffer_mut().change_start = Pos::new(insert_line, 0);
        self.buffer_mut().change_end = Pos::new(last_new, last_len.saturating_sub(1));
        if cursor_after {
            if last_new + 1 >= self.line_count() {
                self.set_cursor(Pos::new(self.line_count() - 1, 0));
            } else {
                self.set_cursor(Pos::new(last_new + 1, 0));
            }
            self.want_curswant();
        } else {
            self.set_cursor(Pos::new(insert_line, 0));
            self.begin_line(true, true);
        }
        self.note_change(Pos::new(insert_line, 0));
    }

    fn put_block(&mut self, lines: &[String], width: usize, before: bool, count: usize, cursor_after: bool) {
        let tabstop = self.options.tabstop;
        let start_cursor = self.cursor();
        let line_no = start_cursor.line;
        let line = self.line(line_no);
        let on_char = start_cursor.col < line.len();
        let vcol_here = vcol_of(&line, start_cursor.col, tabstop);
        let col = if !before && on_char {
            // Just after the character's last cell.
            let width_here = cell_width(&line, start_cursor.col, vcol_here, tabstop);
            let next = next_grapheme(&line, start_cursor.col);
            drop(line);
            self.set_cursor(Pos::new(line_no, next));
            vcol_here + width_here
        } else {
            drop(line);
            vcol_here
        };
        let mut last_col = 0;
        let mut total_last = 0;
        let mut first_startspaces = 0;
        for (index, piece) in lines.iter().enumerate() {
            let target = line_no + index;
            if target >= self.line_count() {
                let last = self.line_count() - 1;
                let end = Pos::new(last, self.buffer().line_len(last));
                self.edit(end, end, "\n");
            }
            let old = self.line(target).into_owned();
            let mut vcol = 0;
            let mut at = 0;
            let mut incr = 0;
            while vcol < col && at < old.len() {
                incr = cell_width(&old, at, vcol, tabstop);
                vcol += incr;
                at = next_grapheme(&old, at);
            }
            let short = vcol < col || (vcol == col && at >= old.len());
            let mut startspaces = 0;
            let mut endspaces = 0;
            let mut textcol = at;
            let mut delcount = 0;
            if vcol < col {
                startspaces = col - vcol;
            } else if vcol > col {
                endspaces = vcol - col;
                startspaces = incr - endspaces;
                textcol = prev_grapheme(&old, at);
                delcount = at - textcol;
                if old.as_bytes().get(textcol) != Some(&b'\t') {
                    delcount = 0;
                    endspaces = 0;
                }
            }
            let piece_cells: usize = piece.chars().map(|c| if c == '\t' { tabstop } else { cells(c) }).sum();
            let spaces = (width + 1).saturating_sub(piece_cells);
            let mut text = " ".repeat(startspaces);
            for each in 0..count {
                text.push_str(piece);
                if (each + 1 < count || !short) && spaces > 0 {
                    text.push_str(&" ".repeat(spaces));
                }
            }
            text.push_str(&" ".repeat(endspaces));
            self.edit(Pos::new(target, textcol), Pos::new(target, textcol + delcount), &text);
            if index == 0 {
                first_startspaces = startspaces;
            }
            last_col = textcol;
            total_last = text.len();
        }
        let final_line = line_no + lines.len() - 1;
        let top_col = self.cursor().col + first_startspaces;
        self.buffer_mut().change_start = Pos::new(line_no, top_col);
        self.buffer_mut().change_end = Pos::new(final_line, (last_col + total_last).saturating_sub(1));
        if cursor_after {
            let len = self.buffer().line_len(final_line);
            self.set_cursor(Pos::new(final_line, (last_col + total_last).min(len)));
        } else {
            self.set_cursor(Pos::new(line_no, top_col));
        }
        self.want_curswant();
        self.note_change(Pos::new(line_no, top_col));
    }

    /// `p` over a selection: what's selected goes, and the register takes its place.
    pub(super) fn visual_put(&mut self, register: Option<char>, count: usize, before: bool, cursor_after: bool, body: &[Key]) {
        let Mode::Visual(kind) = self.mode else { return };
        if matches!(register, Some('+' | '*')) && !self.clipboard_ready() {
            let mut keys = vec![Key::Char('"'), Key::Char('+')];
            keys.extend_from_slice(body);
            self.wait_for_clipboard(keys);
            return;
        }
        // What's put is read first, as the delete could write to it. Nothing there, and the delete still happens.
        let value = self.register_for_put(register);
        let visual = self.redo_visual_info();
        let redo = Redo { register, count, keys: body.to_vec(), visual };
        let saved = self.regs.get('"').cloned();
        let saved_name = self.regs.unnamed;
        // `P` keeps the registers as they were.
        let keep = before;
        self.run_visual_operator(Op::Delete, if keep { Some('_') } else { None }, 0, false, false, None, &[Key::Char('d')]);
        self.building = None;
        let Some(value) = value else {
            self.fail_note(m::register_empty());
            return;
        };
        let was_empty = self.buffer().no_lines;
        let start = self.buffer().change_start;
        let cursor = self.cursor();
        let forward = match kind {
            VisualKind::Line => cursor.line < start.line,
            _ => cursor.col < start.col,
        };
        let mut flags = PutFlags::default();
        match kind {
            VisualKind::Line => flags.as_lines = true,
            VisualKind::Char => flags.split_line = value.kind == RegKind::Line,
            VisualKind::Block => flags.below_block = value.kind == RegKind::Line && !before,
        }
        let _ = saved;
        let _ = saved_name;
        self.do_put(&value, !forward, count, cursor_after, flags);
        // All of it was selected: the empty line that's left goes.
        if was_empty {
            let last = self.line_count() - 1;
            if self.buffer().is_line_empty(last) && last > 0 {
                let cursor = self.cursor();
                self.delete_lines(last, 1);
                let lines = self.line_count();
                if cursor.line >= lines {
                    self.set_cursor(Pos::new(lines - 1, 0));
                    self.col_advance(usize::MAX);
                } else {
                    self.set_cursor(cursor);
                }
            }
        }
        self.redo = redo;
    }

    /// Ctrl-A and Ctrl-X: changes the next number on the line. False if there's none.
    pub(super) fn add_number(&mut self, delta: i64) -> bool {
        let cursor = self.cursor();
        let line = self.line(cursor.line).into_owned();
        match adjust_number(&line, cursor.col, line.len(), delta, true) {
            Some((start, end, text)) => {
                self.edit(Pos::new(cursor.line, start), Pos::new(cursor.line, end), &text);
                let last = start + text.len() - 1;
                self.set_cursor(Pos::new(cursor.line, last));
                self.want_curswant();
                self.note_change(Pos::new(cursor.line, start));
                self.buffer_mut().change_start = Pos::new(cursor.line, start);
                self.buffer_mut().change_end = Pos::new(cursor.line, last);
                true
            }
            None => {
                // Vim has saved the line by now, so even this takes a `u`.
                self.buffer_mut().empty_step(cursor);
                false
            }
        }
    }

    pub(super) fn visual_add_number(&mut self, delta: i64, progressive: bool) {
        let Mode::Visual(kind) = self.mode else { return };
        let cursor = self.cursor();
        let visual_start = self.visual_start;
        let (first, last) = if visual_start < cursor { (visual_start, cursor) } else { (cursor, visual_start) };
        let tabstop = self.options.tabstop;
        let vcol_a = vcol_of(&self.line(visual_start.line), visual_start.col, tabstop);
        let vcol_b = vcol_of(&self.line(cursor.line), cursor.col, tabstop);
        let (low_vcol, high_vcol) = (vcol_a.min(vcol_b), vcol_a.max(vcol_b));
        self.buffer_mut().visual = Some((visual_start, cursor, super::normal::kind_number(kind)));
        self.mode = Mode::Normal;
        let mut amount = delta;
        for line_no in first.line..=last.line {
            let line = self.line(line_no).into_owned();
            let (from, to) = match kind {
                VisualKind::Line => (0, line.len()),
                VisualKind::Char => {
                    let from = if line_no == first.line { first.col } else { 0 };
                    let to = if line_no == last.line { next_grapheme(&line, last.col.min(line.len())) } else { line.len() };
                    (from, to)
                }
                VisualKind::Block => {
                    let from = crate::chars::col_at_vcol(&line, low_vcol, tabstop);
                    let high = crate::chars::col_at_vcol(&line, high_vcol, tabstop);
                    (from, next_grapheme(&line, high.min(line.len())).min(line.len()))
                }
            };
            if from >= line.len() {
                continue;
            }
            if let Some((start, end, text)) = adjust_number(&line, from, to, amount, false) {
                self.edit(Pos::new(line_no, start), Pos::new(line_no, end), &text);
                if progressive {
                    amount += delta;
                }
            }
        }
        self.set_cursor(if kind == VisualKind::Line { Pos::new(first.line, 0) } else { first });
        self.want_curswant();
    }

    /// `gq` and `gw`: fills lines to the text width, which for this editor is 79 columns.
    /// `gq` and `gw`: joins each paragraph's lines and breaks them where they're too long, leaving the spacing inside a line alone.
    fn op_format(&mut self, region: &Region, keep_cursor: bool) {
        let saved = self.op_cursor;
        let width = 79usize;
        let tabstop = self.options.tabstop;
        let first_line = region.start.line;
        let last = region.end.line;
        let mut out: Vec<String> = Vec::new();
        let mut saved_after = None;
        let mut line_no = first_line;
        while line_no <= last {
            let text = self.line(line_no).into_owned();
            if text.trim().is_empty() {
                if line_no == saved.line {
                    saved_after = Some(Pos::new(out.len(), saved.col.min(text.len())));
                }
                out.push(text);
                line_no += 1;
                continue;
            }
            // One line, with how far each source line's first kept byte is along it.
            let mut joined = text;
            let mut saved_at = (line_no == saved.line).then_some(saved.col);
            line_no += 1;
            while line_no <= last {
                let piece = self.line(line_no);
                if piece.trim().is_empty() {
                    break;
                }
                let rest = piece.trim_start_matches([' ', '\t']);
                let skipped = piece.len() - rest.len();
                if line_no == saved.line {
                    saved_at = Some(joined.len() + saved.col.saturating_sub(skipped));
                }
                if !joined.ends_with([' ', '\t']) {
                    joined.push(' ');
                }
                joined.push_str(rest);
                drop(piece);
                line_no += 1;
            }
            // Breaking at the last white that keeps the line in width, or else at the first there is.
            let indent = if self.options.autoindent {
                let white = joined.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
                self.indent_text(vcol_of(&joined, white, tabstop))
            } else {
                String::new()
            };
            let mut consumed = 0;
            let mut current = joined;
            loop {
                let lead = current.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
                let (mut fit, mut cells_used, mut any) = (None, 0, None);
                for (at, c) in current.char_indices() {
                    cells_used += if c == '\t' { tabstop - cells_used % tabstop } else { cells(c) };
                    if at >= lead && matches!(c, ' ' | '\t') {
                        if any.is_none() {
                            any = Some(at);
                        }
                        if cells_used <= width + 1 {
                            fit = Some(at);
                        }
                    }
                    if cells_used > width && any.is_some() {
                        break;
                    }
                }
                let too_wide = cells_used > width;
                let Some(at) = fit.or(any).filter(|_| too_wide) else {
                    if let Some(place) = saved_at.filter(|_| saved_after.is_none()) {
                        saved_after = Some(Pos::new(out.len(), place.saturating_sub(consumed).min(current.len())));
                    }
                    out.push(current);
                    break;
                };
                let kept = current[..at].trim_end_matches([' ', '\t']).len();
                let rest = current[at..].trim_start_matches([' ', '\t']);
                let next_start = current.len() - rest.len();
                if let Some(place) = saved_at.filter(|place| saved_after.is_none() && *place < consumed + next_start) {
                    saved_after = Some(Pos::new(out.len(), place.saturating_sub(consumed).min(kept)));
                }
                out.push(String::from(&current[..kept]));
                consumed += next_start;
                consumed = consumed.saturating_sub(indent.len());
                current = alloc::format!("{indent}{rest}");
            }
        }
        let start = Pos::new(first_line, 0);
        let old_end = Pos::new(last, self.buffer().line_len(last));
        let new_lines = out.len();
        let text = out.join("\n");
        self.edit(start, old_end, &text);
        if keep_cursor {
            let place = match saved_after {
                Some(place) => Pos::new(first_line + place.line, place.col),
                None => saved,
            };
            self.set_cursor(Pos::new(place.line.min(self.line_count() - 1), place.col));
            self.fix_cursor();
        } else {
            let line = (first_line + new_lines).saturating_sub(1).min(self.line_count() - 1);
            self.set_cursor(Pos::new(line, 0));
            self.begin_line(true, true);
        }
        self.note_change(start);
    }
}

/// How `p` takes a register that doesn't suit what's being replaced.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PutFlags {
    pub as_lines: bool,
    pub split_line: bool,
    pub below_block: bool,
}

/// What the clipboard's text is as a register: lines if it ends in a line break.
pub(super) fn clipboard_register(text: &str) -> Register {
    match text.strip_suffix('\n') {
        Some(rest) => Register { lines: rest.split('\n').map(String::from).collect(), kind: RegKind::Line },
        None => Register::char(text),
    }
}

fn count_graphemes(text: &str) -> usize {
    let mut at = 0;
    let mut count = 0;
    while at < text.len() {
        at = next_grapheme(text, at);
        count += 1;
    }
    count
}

fn bracket_balance(text: &str) -> isize {
    let mut depth = 0;
    let mut in_string = false;
    let mut previous = 0u8;
    for b in text.bytes() {
        if in_string {
            if b == b'"' && previous != b'\\' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => in_string = true,
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'/' if previous == b'/' => break,
                _ => {}
            }
        }
        previous = b;
    }
    depth
}

/// Changes case by scalar, as Vim does: `ß` stays one character, so it doesn't become `SS`.
fn convert_case(text: &str, op: Op) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let new = match op {
            Op::Rot13 => match c {
                'a'..='m' | 'A'..='M' => char::from_u32(c as u32 + 13).unwrap_or(c),
                'n'..='z' | 'N'..='Z' => char::from_u32(c as u32 - 13).unwrap_or(c),
                _ => c,
            },
            Op::Lower => single(c.to_lowercase(), c),
            Op::Upper => single(c.to_uppercase(), c),
            _ => {
                if c.is_uppercase() {
                    single(c.to_lowercase(), c)
                } else {
                    single(c.to_uppercase(), c)
                }
            }
        };
        out.push(new);
    }
    out
}

fn single(mut mapped: impl Iterator<Item = char>, original: char) -> char {
    match (mapped.next(), mapped.next()) {
        (Some(c), None) => c,
        _ => original,
    }
}

/// Finds a number at or after `col`, up to `limit`, and adds to it. Understands `0x` and `0b`, which keep their case and
/// width, and a leading minus. Returns what to replace and with what.
fn adjust_number(line: &str, col: usize, limit: usize, delta: i64, may_look_back: bool) -> Option<(usize, usize, String)> {
    let bytes = line.as_bytes();
    let limit = limit.min(bytes.len());
    let mut at = col.min(bytes.len());
    // On a number's digits, go back to its start.
    if may_look_back {
        // Inside a hex or binary number, go back to its prefix.
        let mut scan = at;
        while scan > 0 && bytes[scan.min(bytes.len() - 1)].is_ascii_hexdigit() && bytes[scan - 1].is_ascii_hexdigit() {
            scan -= 1;
        }
        if scan > 0 && matches!(bytes[scan], b'0'..=b'9') && scan < bytes.len() {
            // Nothing: a plain digit run is found below.
        }
        if scan >= 1 && matches!(bytes.get(scan), Some(b'x' | b'X' | b'b' | b'B')) && bytes[scan - 1] == b'0' {
            at = scan - 1;
        } else if scan + 1 < bytes.len() && bytes[scan] == b'0' && matches!(bytes[scan + 1], b'x' | b'X') && bytes.get(scan + 2).is_some_and(u8::is_ascii_hexdigit) && at <= scan + 2 + hex_run(&bytes[scan + 2..]) {
            at = scan;
        } else if at >= 2 && bytes.get(at).is_some_and(u8::is_ascii_hexdigit) {
            let mut back = at;
            while back > 0 && bytes[back - 1].is_ascii_hexdigit() {
                back -= 1;
            }
            if back >= 2 && matches!(bytes[back - 1], b'x' | b'X') && bytes[back - 2] == b'0' {
                at = back - 2;
            } else if bytes[at].is_ascii_digit() {
                while at > 0 && bytes[at - 1].is_ascii_digit() {
                    at -= 1;
                }
            }
        } else if bytes.get(at).is_some_and(u8::is_ascii_digit) {
            while at > 0 && bytes[at - 1].is_ascii_digit() {
                at -= 1;
            }
        }
    }
    while at < limit && !bytes[at].is_ascii_digit() {
        at += 1;
    }
    if at >= limit {
        return None;
    }
    // Hex and binary.
    if bytes[at] == b'0' && at + 2 < bytes.len() && at + 1 < limit.max(at + 2) {
        let prefix = bytes[at + 1];
        if matches!(prefix, b'x' | b'X') && bytes[at + 2].is_ascii_hexdigit() {
            let digits = hex_run(&bytes[at + 2..]);
            let text = &line[at + 2..at + 2 + digits];
            let value = u64::from_str_radix(text, 16).ok()?;
            let new = value.wrapping_add(delta as u64);
            let upper = text.bytes().any(|b| b.is_ascii_uppercase());
            let body = if upper { format!("{new:0digits$X}") } else { format!("{new:0digits$x}") };
            return Some((at, at + 2 + digits, format!("0{}{}", prefix as char, body)));
        }
        if matches!(prefix, b'b' | b'B') && matches!(bytes[at + 2], b'0' | b'1') {
            let digits = bytes[at + 2..].iter().take_while(|b| matches!(b, b'0' | b'1')).count();
            let value = u64::from_str_radix(&line[at + 2..at + 2 + digits], 2).ok()?;
            let new = value.wrapping_add(delta as u64);
            return Some((at, at + 2 + digits, format!("0{}{new:0digits$b}", prefix as char)));
        }
    }
    let digits = bytes[at..].iter().take_while(|b| b.is_ascii_digit()).count();
    let end = at + digits;
    let negative = at > 0 && bytes[at - 1] == b'-';
    let start = if negative { at - 1 } else { at };
    let value: i128 = line[at..end].parse::<u64>().map(i128::from).unwrap_or(u64::MAX as i128);
    let value = if negative { -value } else { value };
    let new = value + i128::from(delta);
    let new = new.clamp(i128::from(i64::MIN), i128::from(i64::MAX));
    Some((start, end, format!("{new}")))
}

fn hex_run(bytes: &[u8]) -> usize {
    bytes.iter().take_while(|b| b.is_ascii_hexdigit()).count()
}

// Only bytes_of_char's callers care that graphemes can be many bytes.
#[allow(dead_code)]
fn _unused(line: &str, col: usize) -> usize {
    bytes_of_char(line, col)
}
