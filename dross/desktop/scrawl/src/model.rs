//! The document: its Markdown text, what that parses to, and every way of changing it. Each change
//! rewrites only the bytes it has to, and one undo history covers them all.
use crate::doc::{
    self, Alignment, Attr, Block, Doc, Kind, Marker, Run, RunKind, Style, from_source, new_run, normalized,
    parse, split_runs, style_at, to_source, write,
};
use alloc::{format, string::String, vec, vec::Vec};
use core::ops::Range;
use oscar_ui::widgets::Place;

/// A selection: where it starts and where the caret is.
pub type Selection = (Place, Place);

const UNDO_STEPS: usize = 1024;
const UNDO_BYTES: usize = 4 << 20;

struct Change {
    at: usize,
    removed: String,
    inserted: String,
    before: Selection,
    after: Selection,
    typing: bool,
    /// Typing that ended with a space, which ends the word: what's typed next is another step.
    ended_word: bool,
}

/// Which heading a paragraph is, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Body,
    Heading(u8),
}

/// One replacement in the text.
type Edit = (Range<usize>, String);

pub struct Model {
    source: String,
    doc: Doc,
    undo: Vec<Change>,
    redo: Vec<Change>,
}

fn caret(block: usize, byte: usize) -> Selection {
    let place = Place { block, byte };
    (place, place)
}

/// Applies replacements that don't overlap.
/// The numbered items after block `index` in the same list (numbered items following it as deep in lists), written
/// with the numbers the page shows them with: the file keeps whatever digits it had, so splitting an item would
/// leave two items with one number.
fn renumbered_after(source: &str, index: usize) -> String {
    let doc = parse(source);
    let Some(depth) = doc.blocks.get(index).filter(|b| matches!(b.marker, Some(Marker::Number(_)))).map(|b| b.depth) else {
        return String::from(source);
    };
    let mut edits = Vec::new();
    for block in &doc.blocks[index + 1..] {
        if block.depth != depth {
            break;
        }
        let Some(Marker::Number(shown)) = block.marker else {
            break;
        };
        let prefix = &source[block.source.start..block.inline.start];
        let Some(first) = prefix.find(|c: char| c.is_ascii_digit()) else {
            break;
        };
        let len = prefix[first..].find(|c: char| !c.is_ascii_digit()).unwrap_or(prefix.len() - first);
        let written = &prefix[first..first + len];
        let wanted = format!("{shown}");
        if written != wanted {
            let at = block.source.start + first;
            edits.push((at..at + len, wanted));
        }
    }
    applied(source, edits)
}

fn applied(source: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(source.len());
    let mut at = 0;
    for (range, text) in edits {
        if range.start < at {
            continue;
        }
        out.push_str(&source[at..range.start]);
        out.push_str(&text);
        at = range.end;
    }
    out.push_str(&source[at..]);
    out
}

/// Where two texts differ: the first byte, what the first has there and what the second has instead.
fn difference(old: &str, new: &str) -> (usize, String, String) {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let mut start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let room = a.len().min(b.len()) - start;
    let mut tail = a.iter().rev().zip(b.iter().rev()).take(room).take_while(|(x, y)| x == y).count();
    while !old.is_char_boundary(a.len() - tail) || !new.is_char_boundary(b.len() - tail) {
        tail -= 1;
    }
    (start, String::from(&old[start..a.len() - tail]), String::from(&new[start..b.len() - tail]))
}

impl Model {
    pub fn new(source: &str) -> Self {
        Self {
            source: String::from(source),
            doc: parse(source),
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }
    pub fn source(&self) -> &str {
        &self.source
    }
    pub fn doc(&self) -> &Doc {
        &self.doc
    }
    /// Replaces everything, forgetting the history, as opening a file does.
    pub fn load(&mut self, source: &str) {
        *self = Self::new(source);
    }

    /// Makes `next` the text. The history keeps only what differs.
    fn commit(&mut self, next: String, before: Selection, after: Selection, typing: bool) {
        let doc = parse(&next);
        self.commit_parsed(next, doc, before, after, typing);
    }
    fn commit_parsed(&mut self, next: String, doc: Doc, before: Selection, after: Selection, typing: bool) {
        let ended_word = typing
            && doc
                .blocks
                .get(after.1.block)
                .and_then(|b| b.text().get(..after.1.byte).and_then(|t| t.chars().last()))
                .is_some_and(char::is_whitespace);
        // A word typed undoes as one step; a space ends the word. Typing inside emphasis goes between its markers,
        // not after what was typed last, so it's the caret carrying on from where the last letter left it that
        // makes it the same word.
        let mut earlier = None;
        if typing
            && let Some(last) = self.undo.last()
            && last.typing
            && !last.ended_word
            && last.after == before
        {
            let mut text = self.source.clone();
            text.replace_range(last.at..last.at + last.inserted.len(), &last.removed);
            earlier = Some(text);
        }
        let merging = earlier.is_some();
        let base = earlier.unwrap_or_else(|| self.source.clone());
        let (start, removed, inserted) = difference(&base, &next);
        self.source = next;
        self.doc = doc;
        if !merging && removed.is_empty() && inserted.is_empty() {
            return;
        }
        self.redo.clear();
        if merging && let Some(last) = self.undo.last_mut() {
            last.at = start;
            last.removed = removed;
            last.inserted = inserted;
            last.after = after;
            last.ended_word = ended_word;
            return;
        }
        self.undo.push(Change {
            at: start,
            removed,
            inserted,
            before,
            after,
            typing,
            ended_word,
        });
        let mut bytes: usize = self.undo.iter().map(|c| c.removed.len() + c.inserted.len()).sum();
        while self.undo.len() > UNDO_STEPS || (bytes > UNDO_BYTES && self.undo.len() > 1) {
            let gone = self.undo.remove(0);
            bytes -= gone.removed.len() + gone.inserted.len();
        }
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo(&mut self) -> Option<Selection> {
        let change = self.undo.pop()?;
        self.source.replace_range(change.at..change.at + change.inserted.len(), &change.removed);
        self.doc = parse(&self.source);
        let selection = change.before;
        self.redo.push(change);
        Some(selection)
    }
    pub fn redo(&mut self) -> Option<Selection> {
        let change = self.redo.pop()?;
        self.source.replace_range(change.at..change.at + change.removed.len(), &change.inserted);
        self.doc = parse(&self.source);
        let selection = change.after;
        self.undo.push(change);
        Some(selection)
    }

    /// The place that shows this byte of the file.
    pub fn place_of(&self, at: usize) -> Place {
        let (block, byte) = from_source(&self.doc, at);
        Place { block, byte }
    }
    /// The byte of the file at this place.
    pub fn offset_of(&self, place: Place) -> usize {
        self.doc
            .blocks
            .get(place.block)
            .map_or(self.source.len(), |block| to_source(block, place.byte))
    }

    /// Whether this text parsed as these blocks, with a block now showing what it should.
    fn check(&self, next: &str, block: usize, expected: &str) -> Option<Doc> {
        let doc = parse(next);
        let same = doc.blocks.len() == self.doc.blocks.len()
            && doc.blocks.get(block).is_some_and(|b| b.text() == expected);
        same.then_some(doc)
    }

    /// A block's text written anew from runs. What marks it as a heading or list item stays.
    fn rewrite(&self, block: usize, runs: Vec<Run>) -> (Edit, Vec<Run>) {
        let target = &self.doc.blocks[block];
        let single_line = matches!(target.kind, Kind::Heading(_));
        let runs = normalized(runs);
        ((target.inline.clone(), write(&runs, single_line, false)), runs)
    }
    /// As `rewrite`, giving emphasis the span spelling where CommonMark misreads the usual one: only on the runs
    /// that need it, so that the rest of the paragraph keeps `**` and `*`, which every Markdown reader shows.
    fn rewrite_checked(&self, block: usize, runs: Vec<Run>) -> Edit {
        let (edit, runs) = self.rewrite(block, runs);
        let single_line = matches!(self.doc.blocks[block].kind, Kind::Heading(_));
        let wrongness = |written: &str| -> usize {
            let next = applied(&self.source, vec![(edit.0.clone(), String::from(written))]);
            parse(&next).blocks.get(block).map_or(usize::MAX, |b| misread(&runs, &b.runs))
        };
        let mut best = (wrongness(&edit.1), edit.1.clone());
        if best.0 == 0 {
            return edit;
        }
        // Each emphasised run in turn takes the span spelling, kept if it reads better.
        let mut spanned = vec![false; runs.len()];
        let emphasised = runs.iter().enumerate().filter(|(_, r)| r.style.bold || r.style.italic || r.style.strike);
        for (at, _) in emphasised.take(16) {
            spanned[at] = true;
            let written = doc::write_spanning(&runs, single_line, &|i| spanned[i]);
            let wrong = wrongness(&written);
            if wrong == 0 {
                return (edit.0, written);
            }
            if wrong < best.0 {
                best = (wrong, written);
            } else {
                spanned[at] = false;
            }
        }
        (edit.0, write(&runs, single_line, true))
    }

    /// What's typing, pasting or deleting. `style` is what new text should look like, when the user
    /// chose it ahead of typing.
    pub fn replace(&mut self, from: Place, to: Place, text: &str, style: Option<Style>) -> Selection {
        let before = (from, to);
        if text.contains('\n') {
            return self.replace_lines(from, to, text);
        }
        if from.block == to.block {
            self.replace_in_block(from, to, text, style, before)
        } else {
            self.replace_across(from, to, text, before)
        }
    }
    /// Whether the last block is one that can't be typed after (code, a picture or a line), so that the page shows an
    /// empty paragraph after it to go to, which the file gets when something is typed there.
    pub fn ends_closed(&self) -> bool {
        self.doc.blocks.last().is_some_and(|b| !b.is_inline())
    }
    /// Writes the empty paragraph `ends_closed` shows, after the last block, and returns the caret in it.
    pub fn open_end(&mut self) -> Selection {
        let Some(last) = self.doc.blocks.last().filter(|b| !b.is_inline()) else {
            return self.selection_at(self.source.len());
        };
        let index = self.doc.blocks.len();
        let before = caret(index, 0);
        let mut next = String::from(&self.source[..last.source.end]);
        next.push_str("\n\n\n");
        self.commit(next, before, before, false);
        before
    }
    /// Backspace (`forward` false) or Delete took this stretch away. They differ only where two blocks meet: Backspace
    /// at the start of a heading, list item or quote takes its mark away first, while Delete at the end of the
    /// paragraph before it brings its text up into that paragraph.
    pub fn delete(&mut self, from: Place, to: Place, forward: bool) -> Selection {
        if forward && from.block != to.block {
            return self.replace_across_marks(from, to, "", (from, to), false);
        }
        self.replace(from, to, "", None)
    }

    fn replace_in_block(&mut self, from: Place, to: Place, text: &str, style: Option<Style>, before: Selection) -> Selection {
        let Some(block) = self.doc.blocks.get(from.block).cloned() else {
            return before;
        };
        let index = from.block;
        // What's typed over a selection looks like what it replaces: its first character.
        let style = style.or_else(|| {
            let first = block.text().get(from.byte..to.byte)?.chars().next()?;
            (!text.is_empty()).then(|| style_at(&block, from.byte + first.len_utf8()))
        });
        match block.kind {
            Kind::Picture { .. } | Kind::Rule => {
                if from.byte != to.byte {
                    let edit = self.removal(&block);
                    let at = edit.0.start;
                    let mut next = applied(&self.source, vec![edit]);
                    if !text.is_empty() {
                        next.insert_str(at, text);
                    }
                    let after_at = at + text.len();
                    self.commit(next, before, before, false);
                    return self.selection_at(after_at);
                }
                // Typing beside a picture starts a paragraph on that side of it.
                let (at, piece) = if from.byte == 0 {
                    (block.source.start, format!("{text}\n\n"))
                } else {
                    (block.source.end, format!("\n\n{text}"))
                };
                let mut next = self.source.clone();
                next.insert_str(at, &piece);
                let landed = if from.byte == 0 { at + text.len() } else { at + piece.len() };
                self.commit(next, before, before, false);
                self.selection_at(landed)
            }
            Kind::Code | Kind::Raw => {
                let (start, end) = (to_source(&block, from.byte), to_source(&block, to.byte));
                let mut next = self.source.clone();
                next.replace_range(start..end, text);
                let landed = start + text.len();
                self.commit(next, before, before, true);
                self.selection_at(landed)
            }
            _ => {
                let shown = block.text();
                let expected = format!("{}{}{}", &shown[..from.byte], text, &shown[to.byte..]);
                let after = caret(index, from.byte + text.len());
                let (start, end) = (to_source(&block, from.byte), to_source(&block, to.byte));
                // The bytes themselves, if that's still what it says afterward.
                let selected = &shown[from.byte..to.byte];
                if style.is_none() && self.source.get(start..end) == Some(selected) {
                    // An empty list item or heading may have lost the space after its marker.
                    let needs_space = (block.marker.is_some() || matches!(block.kind, Kind::Heading(_)))
                        && block.runs.is_empty()
                        && !self.source[..start].ends_with([' ', '\t']);
                    let mut next = self.source.clone();
                    let piece = if needs_space { format!(" {text}") } else { String::from(text) };
                    next.replace_range(start..end, &piece);
                    if let Some(doc) = self.check(&next, index, &expected) {
                        let typing = selected.is_empty();
                        self.commit_parsed(next, doc, before, after, typing);
                        return after;
                    }
                }
                // Otherwise written out with whatever escapes it needs.
                let new_style = style.unwrap_or_else(|| style_at(&block, from.byte));
                let (mut runs, _) = split_runs(&block.runs, from.byte);
                let (_, right) = split_runs(&block.runs, to.byte);
                runs.push(new_run(text, new_style));
                runs.extend(right);
                let edit = self.rewrite_checked(index, runs);
                let next = applied(&self.source, vec![edit]);
                self.commit(next, before, after, text.len() == 1);
                after
            }
        }
    }

    /// What takes a picture or a line out of the file, with the blank line after it.
    fn removal(&self, block: &Block) -> Edit {
        let mut range = block.source.clone();
        let rest = &self.source[range.end..];
        if rest.starts_with("\n\n") {
            range.end += 2;
        } else if rest.starts_with('\n') {
            range.end += 1;
        }
        (range, String::new())
    }

    fn selection_at(&self, at: usize) -> Selection {
        let place = self.place_of(at);
        (place, place)
    }

    fn replace_across(&mut self, from: Place, to: Place, text: &str, before: Selection) -> Selection {
        self.replace_across_marks(from, to, text, before, true)
    }
    /// With `marks_first`, a join at the start of a heading, list item or quote takes its mark away instead.
    fn replace_across_marks(&mut self, from: Place, to: Place, text: &str, before: Selection, marks_first: bool) -> Selection {
        let (Some(first), Some(last)) = (
            self.doc.blocks.get(from.block).cloned(),
            self.doc.blocks.get(to.block).cloned(),
        ) else {
            return before;
        };
        // Backspace at the start of a heading or a list item takes that away first.
        let joining = text.is_empty()
            && to.block == from.block + 1
            && to.byte == 0
            && from.byte == first.len();
        if marks_first && joining && (last.marker.is_some() || matches!(last.kind, Kind::Heading(_)) || last.quote > 0) {
            return self.strip_prefix(to.block, before);
        }
        // All of it: what was typed is the whole text. The page setup isn't text, so it stays.
        let last_block = self.doc.blocks.len() - 1;
        if from == Place::default() && to.block == last_block && to.byte >= last.len() {
            let mut body = self.doc.front.as_ref().map_or(0, |f| f.range.end);
            body += self.source[body..].len() - self.source[body..].trim_start_matches('\n').len();
            let mut next = String::from(&self.source[..body]);
            if !text.is_empty() {
                next.push_str(&write(&[new_run(text, style_at(&first, 0))], false, false));
                if self.source.ends_with('\n') {
                    next.push('\n');
                }
            }
            let after = caret(0, text.len());
            self.commit(next, before, after, false);
            return after;
        }
        // A selection running into the footnotes: the notes it covers go, apart from the body's part.
        let notes = self.doc.blocks.iter().position(|b| b.footnote.is_some()).unwrap_or(self.doc.blocks.len());
        let mut note_edits = Vec::new();
        let (to, last) = if from.block < notes && to.block >= notes {
            note_edits = self.note_removals(notes, to);
            let end = notes - 1;
            let block = self.doc.blocks[end].clone();
            (Place { block: end, byte: block.len() }, block)
        } else {
            (to, last)
        };
        if from.block == to.block {
            // Only the end of one block and some notes.
            let block = &self.doc.blocks[from.block];
            let mut edits = note_edits;
            let (mut runs, _) = split_runs(&block.runs, from.byte);
            if !text.is_empty() {
                runs.push(new_run(text, style_at(block, from.byte)));
            }
            edits.push(self.rewrite_checked(from.block, normalized(runs)));
            let next = applied(&self.source, edits);
            let after = caret(from.block, from.byte + text.len());
            self.commit(next, before, after, false);
            return after;
        }
        let mergeable = (from.block..=to.block).all(|index| {
            let block = &self.doc.blocks[index];
            block.footnote.is_none()
        }) && first.is_inline()
            && last.is_inline();
        if mergeable {
            let (mut runs, _) = split_runs(&first.runs, from.byte);
            if !text.is_empty() {
                runs.push(new_run(text, style_at(&first, from.byte)));
            }
            let (_, right) = split_runs(&last.runs, to.byte);
            runs.extend(right);
            let runs = normalized(runs);
            let single_line = matches!(first.kind, Kind::Heading(_));
            let end = if matches!(last.kind, Kind::Heading(_)) {
                last.source.end.max(last.inline.end)
            } else {
                last.inline.end
            };
            let written = write(&runs, single_line, false);
            let mut edits = note_edits;
            edits.push((first.inline.start..end, written));
            let next = applied(&self.source, edits);
            let after = caret(from.block, from.byte + text.len());
            self.commit(next, before, after, false);
            return after;
        }
        // Blocks that can't run together, such as code: the ends lose what was selected of them,
        // and what's wholly between goes.
        let mut edits = note_edits;
        for index in from.block..=to.block {
            let block = &self.doc.blocks[index];
            let start = if index == from.block { from.byte } else { 0 };
            let end = if index == to.block { to.byte } else { block.len() };
            if start == end {
                continue;
            }
            if index != from.block && index != to.block && block.footnote.is_none() {
                edits.push(self.removal(block));
                continue;
            }
            match block.kind {
                Kind::Picture { .. } | Kind::Rule => edits.push(self.removal(block)),
                Kind::Code | Kind::Raw => {
                    edits.push((to_source(block, start)..to_source(block, end), String::new()));
                }
                _ => {
                    let (mut runs, _) = split_runs(&block.runs, start);
                    let (_, right) = split_runs(&block.runs, end);
                    runs.extend(right);
                    edits.push(self.rewrite_checked(index, runs));
                }
            }
        }
        // Nothing to take away, as for Backspace just after a picture or a line: only the caret moves.
        if edits.is_empty() && text.is_empty() {
            return (from, from);
        }
        let start = edits.iter().filter(|e| e.0.start >= first.source.start).map(|e| e.0.start).min().unwrap_or(0);
        let mut next = applied(&self.source, edits);
        if !text.is_empty() {
            next.insert_str(start, text);
        }
        self.commit(next, before, before, false);
        self.selection_at(start + text.len())
    }

    /// Edits that take away the footnotes from block `notes` (the first note) to `to`: those
    /// wholly selected go with their labels, and the note `to` ends in loses its start.
    fn note_removals(&self, notes: usize, to: Place) -> Vec<Edit> {
        let blocks = &self.doc.blocks;
        let mut edits = Vec::new();
        let mut index = notes;
        while index < blocks.len() && index <= to.block {
            // A note is its first block and the `Some(0)` blocks after it.
            let mut end = index + 1;
            while end < blocks.len() && blocks[end].footnote == Some(0) {
                end += 1;
            }
            let whole = end - 1 < to.block || (end - 1 == to.block && to.byte >= blocks[to.block].len());
            if whole {
                let first = &blocks[index];
                let line = self.source[..first.source.start].rfind('\n').map_or(0, |at| at + 1);
                let start = if self.source[line..].starts_with("[^") { line } else { first.source.start };
                let mut stop = blocks[end - 1].source.end.max(blocks[end - 1].inline.end);
                stop += self.source[stop..].len() - self.source[stop..].trim_start_matches('\n').len();
                let mut start = start;
                if stop == self.source.len() {
                    // The last thing in the file: the blank line before it goes too.
                    start -= self.source[..start].len() - self.source[..start].trim_end_matches('\n').len();
                    if self.source.ends_with('\n') && start < stop {
                        edits.push((start..stop, String::from("\n")));
                        index = end;
                        continue;
                    }
                }
                edits.push((start..stop, String::new()));
            } else {
                for (part, block) in blocks.iter().enumerate().take(to.block.min(end - 1) + 1).skip(index) {
                    let cut = if part == to.block { to.byte } else { block.len() };
                    let (_, right) = split_runs(&block.runs, cut);
                    edits.push(self.rewrite_checked(part, right));
                }
            }
            index = end;
        }
        edits
    }

    /// Makes a block a plain paragraph, leaving its text and the caret at its start.
    fn strip_prefix(&mut self, index: usize, before: Selection) -> Selection {
        let block = &self.doc.blocks[index];
        let mut edits = if block.marker.is_some() {
            self.unlist(&[index])
        } else {
            vec![(block.source.start..block.inline.start, String::new())]
        };
        if matches!(block.kind, Kind::Heading(_)) && block.source.end > block.inline.end {
            edits.push((block.inline.end..block.source.end, String::new()));
        }
        let next = applied(&self.source, edits);
        let after = caret(index, 0);
        self.commit(next, before, after, false);
        after
    }

    /// Text with line breaks in it, as pasted from another program: each line a paragraph, as each line of a
    /// plain text file is one, however many blank lines are between them.
    fn replace_lines(&mut self, from: Place, to: Place, text: &str) -> Selection {
        let mark = self.undo.len();
        let start = self.replace(from, to, "", None).1;
        let code = self
            .doc
            .blocks
            .get(start.block)
            .is_some_and(|b| matches!(b.kind, Kind::Code | Kind::Raw));
        if code {
            let after = self.insert_markdown(start, text);
            self.squash(mark, (from, to));
            return after;
        }
        let lines: Vec<String> = text
            .split('\n')
            .filter(|line| !line.trim().is_empty())
            .map(|line| write(&[new_run(line, Style::default())], false, false))
            .collect();
        // Into a list item, each line after the first is an item of that list.
        let marker = self.doc.blocks.get(start.block).and_then(|b| b.marker.clone());
        let markdown = match marker {
            Some(mut marker) => {
                // The first as an item too, as an ordered list can't interrupt a paragraph unless it starts at 1.
                let mut out = match &marker {
                    Marker::Bullet => String::from("- "),
                    Marker::Number(n) => format!("{n}. "),
                };
                for (at, line) in lines.iter().enumerate() {
                    if at > 0 {
                        out.push('\n');
                        out.push_str(&doc::next_marker(&marker));
                        if let Marker::Number(n) = &mut marker {
                            *n += 1;
                        }
                    }
                    out.push_str(line);
                }
                out
            }
            None => lines.join("\n\n"),
        };
        let after = self.paste_markdown(start, start, &markdown);
        self.squash(mark, (from, to));
        after
    }

    /// Pastes Markdown that Scrawl copied, keeping its formatting. The first and last of what's pasted join the
    /// paragraph it lands in, on either side of the caret, and the paragraphs between go in whole. Written out
    /// from runs, so that markup in what's pasted and around the caret can't run together.
    pub fn paste_markdown(&mut self, from: Place, to: Place, markdown: &str) -> Selection {
        let mark = self.undo.len();
        let start = if from == to { from } else { self.replace(from, to, "", None).1 };
        let after = self.paste_at(start, markdown);
        self.squash(mark, (from, to));
        after
    }
    fn paste_at(&mut self, start: Place, markdown: &str) -> Selection {
        let before = (start, start);
        // A space escaped only because it began a line is plain text once it joins one.
        let joined = |runs: &[Run]| -> Vec<Run> {
            runs.iter()
                .cloned()
                .map(|mut run| {
                    if matches!(run.kind, RunKind::Atom(_)) && run.text.chars().all(|c| c == ' ' || c == '\t') {
                        run.kind = RunKind::Text;
                    }
                    run
                })
                .collect()
        };
        let pasted = parse(markdown);
        let blocks = &pasted.blocks;
        let (Some(target), Some(first), Some(last)) =
            (self.doc.blocks.get(start.block).cloned(), blocks.first(), blocks.last())
        else {
            return self.insert_markdown(start, markdown);
        };
        if !target.is_inline() || target.footnote.is_some() {
            return self.insert_markdown(start, markdown);
        }
        let (left, right) = split_runs(&target.runs, start.byte);
        let heading = matches!(target.kind, Kind::Heading(_));
        if blocks.len() == 1 && first.is_inline() {
            let landed = start.byte + first.len();
            let mut runs = left;
            runs.extend(joined(&first.runs));
            runs.extend(right);
            let edit = self.rewrite_checked(start.block, runs);
            let next = applied(&self.source, vec![edit]);
            let after = caret(start.block, landed);
            self.commit(next, before, after, false);
            return after;
        }
        let own_prefix = &self.source[target.source.start..target.inline.start];
        // Pasted at the start of a plain paragraph, the first paragraph pasted keeps what made it a heading.
        let takes_first = start.byte == 0 && own_prefix.is_empty() && first.is_inline();
        let (head, middle_from) = if first.is_inline() {
            let (prefix, single_line) = if takes_first {
                (&markdown[first.source.start..first.inline.start], matches!(first.kind, Kind::Heading(_)))
            } else {
                (own_prefix, heading)
            };
            let mut runs = left;
            runs.extend(joined(&first.runs));
            (format!("{prefix}{}", write(&normalized(runs), single_line, false)), first.source.end.max(first.inline.end))
        } else if left.is_empty() {
            (String::new(), first.source.start)
        } else {
            (format!("{own_prefix}{}\n\n", write(&normalized(left), heading, false)), first.source.start)
        };
        let joins_last = blocks.len() > 1 && last.is_inline();
        let (tail, middle_to) = if joins_last {
            let prefix = &markdown[last.source.start..last.inline.start];
            let mut runs = joined(&last.runs);
            runs.extend(right.iter().cloned());
            let written = write(&normalized(runs), matches!(last.kind, Kind::Heading(_)), false);
            (format!("{prefix}{written}"), last.source.start)
        } else if right.is_empty() {
            (String::new(), markdown.trim_end_matches('\n').len())
        } else {
            (format!("\n\n{}", write(&normalized(right.clone()), false, false)), markdown.trim_end_matches('\n').len())
        };
        let middle = markdown.get(middle_from..middle_to.max(middle_from)).unwrap_or("");
        let written = format!("{head}{middle}{tail}");
        let end = target.source.end.max(target.inline.end);
        let next = applied(&self.source, vec![(target.source.start..end, written)]);
        let count = self.doc.blocks.len();
        let doc = parse(&next);
        let index = (start.block + doc.blocks.len()).saturating_sub(count);
        let byte = if joins_last {
            last.len()
        } else if !right.is_empty() {
            0
        } else {
            doc.blocks.get(index).map_or(0, Block::len)
        };
        let after = caret(index, byte);
        self.commit_parsed(next, doc, before, after, false);
        after
    }

    /// Makes what was committed since the history was `mark` long one step, undone at once.
    fn squash(&mut self, mark: usize, before: Selection) {
        if self.undo.len() <= mark + 1 {
            return;
        }
        let mut earlier = self.source.clone();
        for change in self.undo[mark..].iter().rev() {
            earlier.replace_range(change.at..change.at + change.inserted.len(), &change.removed);
        }
        let after = self.undo.last().map_or(before, |c| c.after);
        self.undo.truncate(mark);
        let now = core::mem::replace(&mut self.source, earlier);
        self.commit(now, before, after, false);
    }

    /// Inserts Markdown as it is, as a paste of what Scrawl itself copied is.
    pub fn insert_markdown(&mut self, at: Place, markdown: &str) -> Selection {
        let offset = self.offset_of(at);
        let mut next = self.source.clone();
        next.insert_str(offset, markdown);
        let before = (at, at);
        self.commit(next, before, before, false);
        self.selection_at(offset + markdown.len())
    }

    /// Enter, or with `hard` a line break inside the paragraph.
    pub fn break_at(&mut self, from: Place, to: Place, hard: bool) -> Selection {
        let start = if from == to { from } else { self.replace(from, to, "", None).1 };
        let before = (start, start);
        let Some(block) = self.doc.blocks.get(start.block).cloned() else {
            return before;
        };
        let at = to_source(&block, start.byte);
        match block.kind {
            Kind::Picture { .. } | Kind::Rule => {
                let spot = if start.byte == 0 { block.source.start } else { block.source.end };
                let mut next = self.source.clone();
                next.insert_str(spot, "\n\n");
                let landed = spot + 2;
                self.commit(next, before, before, false);
                return self.selection_at(landed);
            }
            Kind::Code | Kind::Raw => {
                // Enter on an empty last line of fenced code leaves it, for a paragraph after it.
                let fenced = self.source[block.source.clone()].trim_start().starts_with(['`', '~']);
                if !hard && fenced && start.byte == block.len() && block.text().ends_with('\n') {
                    let mut next = self.source.clone();
                    next.insert_str(block.source.end, "\n\n");
                    next.remove(at - 1);
                    let after = caret(start.block + 1, 0);
                    self.commit(next, before, after, false);
                    return after;
                }
                let mut next = self.source.clone();
                next.insert(at, '\n');
                self.commit(next, before, before, false);
                return self.selection_at(at + 1);
            }
            _ => {}
        }
        // Enter on an empty list item ends the list.
        if !hard && block.marker.is_some() && block.runs.is_empty() {
            let landed = block.source.start + 1;
            // With more of the list on the next line, the empty paragraph needs a blank line on
            // either side of its own to be one.
            let rest = &self.source[block.inline.start..];
            let more_below = rest.strip_prefix('\n').is_some_and(|r| !r.is_empty() && !r.starts_with('\n'));
            let gap = if more_below { "\n\n" } else { "\n" };
            let next = applied(&self.source, vec![(block.source.start..block.inline.start, String::from(gap))]);
            self.commit(next, before, before, false);
            return self.selection_at(landed);
        }
        // Enter at the start of a heading opens an empty line above it: the heading stays a heading.
        if !hard && start.byte == 0 && matches!(block.kind, Kind::Heading(_)) && !block.runs.is_empty() {
            let mut next = self.source.clone();
            next.insert_str(block.source.start, "\n\n");
            let after = caret(start.block + 1, 0);
            self.commit(next, before, after, false);
            return after;
        }
        // Enter on an empty line of a quote ends the quote there, as on an empty list item.
        if !hard && block.quote > 0 && block.runs.is_empty() && block.marker.is_none() {
            let line_start = self.source[..block.inline.start].rfind('\n').map_or(0, |n| n + 1);
            // The lone ">" line that Enter wrote before it goes too, leaving one blank line.
            let above = self.source[..line_start.saturating_sub(1)].rfind('\n').map_or(0, |n| n + 1);
            let lone = line_start > 0 && self.source[above..line_start - 1].trim() == ">".repeat(block.quote as usize).as_str();
            let (start, piece) = if lone { (above, "\n") } else { (line_start, "") };
            let next = applied(&self.source, vec![(start..block.inline.start, String::from(piece))]);
            self.commit(next, before, before, false);
            return self.selection_at(start + piece.len());
        }
        let separator = if hard {
            String::from("\\\n")
        } else if block.footnote.is_some() {
            String::from("\n\n    ")
        } else if let Some(marker) = &block.marker {
            let line_start = self.source[..block.source.start].rfind('\n').map_or(0, |n| n + 1);
            let indent = &self.source[line_start..block.source.start];
            format!("\n{indent}{}", doc::next_marker(marker))
        } else if block.quote > 0 {
            let prefix: String = core::iter::repeat_n("> ", block.quote as usize).collect();
            format!("\n{}\n{prefix}", prefix.trim_end())
        } else {
            String::from("\n\n")
        };
        // Inside emphasis, the markers must close before the break and open again after it.
        let numbered = matches!(block.marker, Some(Marker::Number(_))) && !hard;
        let renumber = |next: String| if numbered { renumbered_after(&next, start.block + 1) } else { next };
        if self.at_plain_boundary(&block, start.byte) {
            let mut next = self.source.clone();
            next.insert_str(at, &separator);
            self.commit(renumber(next), before, before, false);
            return self.selection_at(at + separator.len());
        }
        let (left, right) = split_runs(&block.runs, start.byte);
        let single_line = matches!(block.kind, Kind::Heading(_));
        let left_text = write(&normalized(left), single_line, false);
        let right_text = write(&normalized(right), false, false);
        let written = format!("{left_text}{separator}{right_text}");
        let landed = block.inline.start + left_text.len() + separator.len();
        let next = applied(&self.source, vec![(block.inline.clone(), written)]);
        self.commit(renumber(next), before, before, false);
        self.selection_at(landed)
    }
    /// Whether a place has only unstyled text around it, so that bytes can go there as they are.
    fn at_plain_boundary(&self, block: &Block, byte: usize) -> bool {
        let (left, right) = split_runs(&block.runs, byte);
        let plain = |run: Option<&Run>| run.is_none_or(|r| r.style == Style::default());
        plain(left.last()) && plain(right.first())
    }

    /// Whether every selected character has this, for toggling it.
    fn all_have(&self, from: Place, to: Place, attr: &Attr) -> bool {
        let mut any = false;
        for index in from.block..=to.block {
            let Some(block) = self.doc.blocks.get(index).filter(|b| b.is_inline()) else {
                continue;
            };
            let start = if index == from.block { from.byte } else { 0 };
            let end = if index == to.block { to.byte } else { block.len() };
            let (_, rest) = split_runs(&block.runs, start);
            let (middle, _) = split_runs(&rest, end - start);
            for run in middle.iter().filter(|r| !r.text.trim().is_empty()) {
                any = true;
                if !attr.is_on(&run.style) {
                    return false;
                }
            }
        }
        any
    }
    /// Turns something on or off across a selection, or sets a font or size on it. The text doesn't
    /// change, so the selection stays where it is.
    pub fn format(&mut self, from: Place, to: Place, attr: &Attr) {
        let on = !attr.toggles() || !self.all_have(from, to, attr);
        let mut edits = Vec::new();
        for index in from.block..=to.block {
            let Some(block) = self.doc.blocks.get(index).filter(|b| b.is_inline()) else {
                continue;
            };
            let start = if index == from.block { from.byte } else { 0 };
            let end = if index == to.block { to.byte } else { block.len() };
            if start == end {
                continue;
            }
            let (mut runs, rest) = split_runs(&block.runs, start);
            let (mut middle, right) = split_runs(&rest, end - start);
            for run in &mut middle {
                attr.apply(&mut run.style, on);
            }
            runs.extend(middle);
            runs.extend(right);
            edits.push(self.rewrite_checked(index, runs));
        }
        let next = applied(&self.source, edits);
        self.commit(next, (from, to), (from, to), false);
    }
    /// Makes selected paragraphs body text or a heading.
    pub fn set_level(&mut self, from: Place, to: Place, level: Level) {
        let mut edits = Vec::new();
        for index in from.block..=to.block {
            let Some(block) = self.doc.blocks.get(index) else {
                continue;
            };
            if !block.is_inline() || block.footnote.is_some() {
                continue;
            }
            let prefix = match level {
                Level::Body => String::new(),
                Level::Heading(n) => {
                    let marks: String = core::iter::repeat_n('#', n as usize).collect();
                    format!("{marks} ")
                }
            };
            let single_line = level != Level::Body;
            let text = write(&normalized(block.runs.clone()), single_line, false);
            let end = block.source.end.max(block.inline.end);
            // In a list item or a quote the marks go after its bullet or "> ", replacing any it has.
            let start = if block.marker.is_some() || block.quote > 0 {
                let before = &self.source[..block.inline.start];
                if matches!(block.kind, Kind::Heading(_)) {
                    before.trim_end_matches([' ', '\t']).trim_end_matches('#').len()
                } else {
                    block.inline.start
                }
            } else {
                block.source.start
            };
            // A paragraph over several lines in a quote needs its "> " on each; leave those as they are.
            if block.quote > 0 && text.contains('\n') {
                continue;
            }
            edits.push((start..end, format!("{prefix}{text}")));
        }
        let next = applied(&self.source, edits);
        self.commit(next, (from, to), (from, to), false);
    }
    /// What takes these list items' markers away. Each becomes a paragraph of its own: a line right
    /// above or below one would otherwise run into it, as Markdown joins lines without a blank one.
    fn unlist(&self, indices: &[usize]) -> Vec<Edit> {
        let bytes = self.source.as_bytes();
        let mut edits = Vec::new();
        for &index in indices {
            let block = &self.doc.blocks[index];
            let start = block.source.start;
            let above = start >= 2 && bytes[start - 1] == b'\n' && bytes[start - 2] != b'\n';
            edits.push((start..block.inline.start, String::from(if above { "\n" } else { "" })));
            let end = block.source.end;
            let below = bytes.get(end) == Some(&b'\n') && bytes.get(end + 1).is_some_and(|b| *b != b'\n');
            if below && !indices.contains(&(index + 1)) {
                edits.push((end..end, String::from("\n")));
            }
        }
        edits
    }
    /// Makes selected paragraphs list items, or plain again if they're already that kind.
    pub fn toggle_list(&mut self, from: Place, to: Place, numbered: bool) {
        let chosen = |marker: &Option<Marker>| match marker {
            Some(Marker::Bullet) => !numbered,
            Some(Marker::Number(_)) => numbered,
            None => false,
        };
        let selected = || (from.block..=to.block).filter_map(|i| self.doc.blocks.get(i)).filter(|b| b.is_inline() && b.footnote.is_none());
        let all_on = selected().all(|b| chosen(&b.marker));
        let mut number = 0;
        let mut edits = Vec::new();
        if all_on {
            let indices: Vec<usize> = (from.block..=to.block)
                .filter(|i| self.doc.blocks.get(*i).is_some_and(|b| b.is_inline() && b.footnote.is_none()))
                .collect();
            edits = self.unlist(&indices);
        } else {
            for block in selected() {
                number += 1;
                let prefix = if numbered { format!("{number}. ") } else { String::from("- ") };
                edits.push((block.source.start..block.inline.start, prefix));
            }
        }
        let next = applied(&self.source, edits);
        self.commit(next, (from, to), (from, to), false);
    }
    /// Aligns selected blocks by writing the fences around them. A fence takes in the blocks next to
    /// it only if they stay as they are.
    pub fn set_alignment(&mut self, from: Place, to: Place, alignment: Alignment) {
        let fits = |block: &Block| block.footnote.is_none() && block.depth == 0 && block.quote == 0;
        let mut edits: Vec<Edit> = Vec::new();
        // Each div the selection touches is written again, with its other blocks kept as they were.
        let mut done: Vec<usize> = Vec::new();
        for index in from.block..=to.block {
            let Some(block) = self.doc.blocks.get(index).filter(|b| fits(b)) else {
                continue;
            };
            let div = self.doc.divs.iter().position(|d| {
                d.open.end <= block.source.start
                    && d.close.as_ref().is_none_or(|c| block.source.start < c.start)
            });
            match div {
                Some(div) if done.contains(&div) => {}
                Some(div) => {
                    done.push(div);
                    edits.push(self.rewrite_div(div, from, to, alignment));
                }
                None => {
                    if alignment != Alignment::Left {
                        let open = fence_open(alignment);
                        let text = &self.source[block.source.clone()];
                        edits.push((block.source.clone(), format!("{open}\n{text}\n:::")));
                    }
                }
            }
        }
        let next = applied(&self.source, edits);
        self.commit(next, (from, to), (from, to), false);
    }
    fn rewrite_div(&self, div: usize, from: Place, to: Place, alignment: Alignment) -> Edit {
        let fence = &self.doc.divs[div];
        let end = fence.close.as_ref().map_or(self.source.len(), |c| c.end);
        let mut groups: Vec<(Alignment, Range<usize>)> = Vec::new();
        for (index, block) in self.doc.blocks.iter().enumerate() {
            if block.source.start < fence.open.end || block.source.end > end || block.footnote.is_some() {
                continue;
            }
            let wanted = if index >= from.block && index <= to.block { alignment } else { fence.align };
            match groups.last_mut() {
                Some((align, range)) if *align == wanted => range.end = block.source.end,
                _ => groups.push((wanted, block.source.clone())),
            }
        }
        let parts: Vec<String> = groups
            .into_iter()
            .map(|(align, range)| {
                let text = &self.source[range];
                if align == Alignment::Left {
                    String::from(text)
                } else {
                    format!("{}\n{text}\n:::", fence_open(align))
                }
            })
            .collect();
        (fence.open.start..end, parts.join("\n\n"))
    }

    /// Adds a picture: in an empty paragraph, or as a new paragraph after this one.
    pub fn insert_picture(&mut self, at: Place, dest: &str, alt: &str) -> Selection {
        self.insert_block(at, &format!("![{alt}]({dest})"))
    }
    /// Adds a line across the page, as a new paragraph after this one.
    pub fn insert_rule(&mut self, at: Place) -> Selection {
        self.insert_block(at, "---")
    }
    fn insert_block(&mut self, at: Place, markdown: &str) -> Selection {
        let before = (at, at);
        let Some(block) = self.doc.blocks.get(at.block) else {
            return before;
        };
        let (spot, piece, landed) = if block.is_inline() && block.runs.is_empty() && block.marker.is_none() {
            (block.inline.start, String::from(markdown), markdown.len())
        } else {
            let piece = format!("\n\n{markdown}");
            let landed = piece.len();
            (block.source.end, piece, landed)
        };
        let mut next = self.source.clone();
        next.insert_str(spot, &piece);
        self.commit(next, before, before, false);
        self.selection_at(spot + landed)
    }
    /// Adds a footnote here and goes to it, at the end of the document.
    pub fn insert_footnote(&mut self, at: Place) -> Selection {
        let before = (at, at);
        let mut number = 1;
        while self.source.contains(&format!("[^{number}]")) {
            number += 1;
        }
        let reference = format!("[^{number}]");
        let offset = self.offset_of(at);
        let mut next = self.source.clone();
        next.insert_str(offset, &reference);
        let trimmed = next.trim_end_matches('\n').len();
        next.truncate(trimmed);
        next.push_str(&format!("\n\n[^{number}]: "));
        let end = next.len();
        self.commit(next, before, before, false);
        self.selection_at(end)
    }

    /// Sets a line in the metadata block, making the block if there isn't one.
    fn set_front(&mut self, key: &str, value: &str, before: Selection) {
        let line = format!("{key}: {value}");
        let next = match &self.doc.front {
            Some(front) => {
                let block = &self.source[front.range.clone()];
                let found = block.lines().scan(0, |at, text| {
                    let start = *at;
                    *at += text.len() + 1;
                    Some((start, text))
                }).find(|(_, text)| text.split_once(':').is_some_and(|(k, _)| k.trim() == key));
                match found {
                    Some((start, text)) => applied(&self.source, vec![(start..start + text.len(), line)]),
                    None => applied(&self.source, vec![(4..4, format!("{line}\n"))]),
                }
            }
            None => format!("---\n{line}\n---\n\n{}", self.source),
        };
        self.commit(next, before, before, false);
    }
    /// The document's margins, in thousandths of an inch.
    pub fn set_margins(&mut self, left: u32, right: u32, before: Selection) {
        let page = self.doc.front.as_ref().map(|f| f.page).unwrap_or_default();
        let size = if (page.width, page.height) == (8268, 11693) {
            "a4"
        } else if page.height == 14000 {
            "legal"
        } else {
            "letter"
        };
        let value = format!(
            "{{ size: {size}, left: {}in, right: {}in, top: {}in, bottom: {}in }}",
            doc::inches(left),
            doc::inches(right),
            doc::inches(page.top),
            doc::inches(page.bottom)
        );
        self.set_front("page", &value, before);
    }
    /// The font and size of everything not set otherwise.
    pub fn set_default_font(&mut self, name: &str, size: u32, before: Selection) {
        self.set_front("font", &format!("{name} {size}"), before);
    }

    /// Replaces bytes of the file, as the Markdown pane does.
    pub fn edit_source(&mut self, range: Range<usize>, text: &str, before: Selection) -> usize {
        let mut next = self.source.clone();
        next.replace_range(range.clone(), text);
        let landed = range.start + text.len();
        self.commit(next, before, before, range.is_empty());
        landed
    }

    /// A selection as Markdown, for pasting back with its formatting.
    pub fn markdown_of(&self, from: Place, to: Place) -> String {
        if from.block == to.block
            && let Some(block) = self.doc.blocks.get(from.block)
        {
            if !block.is_inline() {
                let (start, end) = (to_source(block, from.byte), to_source(block, to.byte));
                return String::from(self.source.get(start..end).unwrap_or(""));
            }
            let (_, rest) = split_runs(&block.runs, from.byte);
            let (middle, _) = split_runs(&rest, to.byte - from.byte);
            return write(&normalized(middle), false, false);
        }
        let (Some(first), Some(last)) = (self.doc.blocks.get(from.block), self.doc.blocks.get(to.block)) else {
            return String::new();
        };
        // Whole blocks go as they are in the file. Where the selection starts or ends inside one, that part is
        // written out on its own, so that no emphasis is left open; a block taken from its start keeps what makes
        // it a heading or a list item.
        let head = if first.is_inline() {
            let prefix = if from.byte == 0 { &self.source[first.source.start..first.inline.start] } else { "" };
            let (_, rest) = split_runs(&first.runs, from.byte);
            format!("{prefix}{}", write(&normalized(rest), matches!(first.kind, Kind::Heading(_)), false))
        } else {
            String::from(self.source.get(to_source(first, from.byte)..first.source.end).unwrap_or(""))
        };
        let between = self.source.get(first.source.end.max(first.inline.end)..last.source.start).unwrap_or("");
        if to.byte == 0 {
            return format!("{head}{}", between.trim_end_matches('\n'));
        }
        let tail = if last.is_inline() {
            let (left, _) = split_runs(&last.runs, to.byte);
            let prefix = &self.source[last.source.start..last.inline.start];
            format!("{prefix}{}", write(&normalized(left), matches!(last.kind, Kind::Heading(_)), false))
        } else {
            String::from(self.source.get(last.source.start..to_source(last, to.byte)).unwrap_or(""))
        };
        format!("{head}{between}{tail}")
    }
    /// What the toolbar shows for the caret.
    pub fn style_of(&self, place: Place) -> Style {
        self.doc
            .blocks
            .get(place.block)
            .map(|block| style_at(block, place.byte))
            .unwrap_or_default()
    }
}

/// How far `parsed` is from showing `runs`: how many letters it shows in another style, or far more if it shows
/// other text, such as asterisks that were meant as emphasis.
fn misread(runs: &[Run], parsed: &[Run]) -> usize {
    let letters = |runs: &[Run]| -> Vec<(char, Style)> {
        runs.iter()
            .flat_map(|run| run.text.chars().map(move |c| (c, run.style.clone())))
            .filter(|(c, _)| !c.is_whitespace())
            .collect()
    };
    let (want, got) = (letters(runs), letters(parsed));
    if want.len() != got.len() || want.iter().zip(&got).any(|(a, b)| a.0 != b.0) {
        return 1000 + want.len().abs_diff(got.len());
    }
    want.iter().zip(&got).filter(|(a, b)| a.1 != b.1).count()
}

fn fence_open(alignment: Alignment) -> String {
    let name = match alignment {
        Alignment::Left => "left",
        Alignment::Center => "center",
        Alignment::Right => "right",
    };
    format!("::: {{align={name}}}")
}
