//! What a long document promises: selecting, copying, using what's in it, and staying put when
//! the width changes. Driven as a user would, through input and semantics.
use oscar_intl::Intl;
use oscar_text::{Span, TextSystem};
use oscar_ui::{
    Action, BackendEvent, Event, Headless, Id, Input, Key, Mods, Rect, Role, Ui, UiOptions,
    widgets::{Activated, Align, Block, BlockRow, Cell, Column, Document, Picture, Row, Scroll, Section},
};
use std::{fs, path::Path, sync::Arc};

const W: u32 = 400;
const H: u32 = 200;

fn text() -> TextSystem {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut system = TextSystem::new(1 << 20);
    for name in ["fonts/NotoSans-Regular.ttf", "fonts/NotoSans-Bold.ttf", "fonts/NotoSansMono-Regular.ttf", "fonts/NotoSansArabic-Regular.ttf"] {
        system.register(Box::leak(fs::read(dir.join(name)).unwrap().into_boxed_slice()));
    }
    system
}

struct Page {
    ui: Ui<Headless>,
    doc: Id<Document>,
    scroll: Id<Scroll>,
    side: Id<Column>,
}
fn page_with(scroll: Scroll) -> Page {
    page_at(scroll, 1)
}
fn page_at(scroll: Scroll, scale: u32) -> Page {
    let options = UiOptions { width: W * scale, height: H * scale, scale, text: text(), intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let root = ui.root();
    let row = ui.add(root, Row::new().gap(0).align(Align::Stretch));
    ui.set_flex(row, 1);
    let side = ui.add(row, Column::new());
    let scroll = ui.add(row, scroll);
    ui.set_flex(scroll, 1);
    let doc = ui.add(scroll, Document::new());
    ui.frame().unwrap();
    Page { ui, doc, scroll, side }
}
fn page() -> Page {
    page_with(Scroll::new())
}
fn section(key: &str, blocks: Vec<Block>) -> Section {
    Section { key: key.into(), blocks }
}
fn para(text: &str) -> Block {
    Block { above: 4, ..Block::plain(text) }
}
fn words(n: usize) -> String {
    (0..n).map(|i| format!("word{i}")).collect::<Vec<_>>().join(" ")
}
impl Page {
    fn set(&mut self, sections: Vec<Section>) {
        self.ui.update(self.doc, |d, _| d.set_sections(sections));
        self.ui.frame().unwrap();
    }
    fn get(&self) -> &Document {
        self.ui.get(self.doc).unwrap()
    }
    fn origin(&mut self) -> (i32, i32) {
        let info = self.ui.describe().into_iter().find(|i| i.role == Role::Document).unwrap();
        (info.rect.x, info.rect.y)
    }
    /// The center of this text, in the window.
    fn point(&mut self, text: &str) -> (i32, i32) {
        self.ui.frame().unwrap();
        let (x, y) = self.origin();
        let r = self.get().text_rect(text).unwrap_or_else(|| panic!("no {text}"));
        (x + r.x + r.w as i32 / 2, y + r.y + r.h as i32 / 2)
    }
    fn at(&mut self, rect: Rect) -> (i32, i32) {
        let (x, y) = self.origin();
        (x + rect.x + rect.w as i32 / 2, y + rect.y + rect.h as i32 / 2)
    }
    fn press(&mut self, (x, y): (i32, i32)) {
        self.ui.input(Input::Pointer { x, y, down: true });
    }
    fn drag(&mut self, (x, y): (i32, i32)) {
        self.ui.input(Input::Pointer { x, y, down: true });
    }
    fn release(&mut self, (x, y): (i32, i32)) {
        self.ui.input(Input::Pointer { x, y, down: false });
    }
    fn click(&mut self, at: (i32, i32)) {
        self.ui.backend_mut().clock += 1_000_000_000;
        self.press(at);
        self.release(at);
    }
    fn select(&mut self, from: &str, to: &str) {
        let (a, b) = (self.point(from), self.point(to));
        self.ui.backend_mut().clock += 1_000_000_000;
        self.press(a);
        self.drag(b);
        self.release(b);
    }
    fn events(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        let now = self.ui.backend().clock;
        loop {
            match self.ui.wait(now).unwrap() {
                Event::Timeout => return out,
                event => out.push(event),
            }
        }
    }
    fn activated(&mut self) -> Option<Activated> {
        let events = self.events();
        assert!(events.iter().all(|e| matches!(e, Event::Activated(id) if *id == self.doc)), "{events:?}");
        self.ui.update(self.doc, |d, _| d.take_activated()).flatten()
    }
    fn key(&mut self, key: Key, mods: Mods) {
        self.ui.input(Input::Key { key, mods });
    }
    fn offset(&mut self) -> u32 {
        self.ui.frame().unwrap();
        self.ui.get(self.scroll).unwrap().offset()
    }
    fn top_text(&mut self) -> i32 {
        self.ui.frame().unwrap();
        self.origin().1
    }
    fn control(&self, name: &str) -> usize {
        let controls = self.get().controls();
        controls.iter().position(|c| c == name).unwrap_or_else(|| panic!("no {name} in {controls:?}"))
    }
    fn set_side_width(&mut self, width: u32) {
        self.ui.set_min_size(self.side, width, 0);
        self.ui.frame().unwrap();
    }
}
const CTRL: Mods = Mods(Mods::CTRL);

#[test]
fn its_text_is_described_in_order() {
    let mut p = page();
    let item = Block { marker: "•".into(), ..Block::plain("an item") };
    p.set(vec![section("a", vec![para("First")]), section("b", vec![para("Second"), item])]);
    let info = p.ui.describe().into_iter().find(|i| i.role == Role::Document).unwrap();
    assert_eq!(info.value, "First\nSecond\n• an item\n");
}

#[test]
fn dragging_selects_across_sections_and_copy_takes_it() {
    let mut p = page();
    p.set(vec![
        section("a", vec![para("alpha beta"), para("gamma")]),
        section("b", vec![para("delta epsilon")]),
    ]);
    p.select("beta", "delta");
    assert!(p.get().selected_text().contains("\n\ngamma\n\n"), "{:?}", p.get().selected_text());
    assert!(!p.get().selected_text().contains("epsilon"));
    assert!(!p.get().selected_text().contains("alpha"));
    p.key(Key::Character('c'), CTRL);
    assert_eq!(p.ui.clipboard(), p.get().selected_text());
    assert!(p.ui.clipboard().contains("\n\n"));
}

#[test]
fn tight_lines_copy_together() {
    let mut p = page();
    let tight = |t: &str| Block::plain(t);
    p.set(vec![section("a", vec![tight("one"), tight("two")])]);
    p.key(Key::Tab, Mods::default());
    p.ui.focus(p.doc);
    p.key(Key::Character('a'), CTRL);
    p.key(Key::Character('c'), CTRL);
    assert_eq!(p.ui.clipboard(), "one\ntwo");
    p.key(Key::Escape, Mods::default());
    assert_eq!(p.get().selected_text(), "");
}

#[test]
fn double_click_takes_a_word_and_triple_its_line() {
    let mut p = page();
    p.set(vec![section("a", vec![para("alpha beta gamma\nnext line")])]);
    let at = p.point("beta");
    p.press(at);
    p.release(at);
    p.press(at);
    assert!(p.get().selected_text().starts_with("beta"), "{:?}", p.get().selected_text());
    p.release(at);
    p.press(at);
    assert_eq!(p.get().selected_text().trim_end(), "alpha beta gamma");
    p.release(at);
}

#[test]
fn a_click_elsewhere_clears_the_selection() {
    let mut p = page();
    p.set(vec![section("a", vec![para("alpha beta"), para("gamma")])]);
    p.select("alpha", "beta");
    assert!(!p.get().selected_text().is_empty());
    let at = p.point("gamma");
    p.click(at);
    assert_eq!(p.get().selected_text(), "");
}

#[test]
fn a_selection_survives_what_arrives_after_it() {
    let mut p = page();
    p.set(vec![section("a", vec![para("alpha beta")]), section("b", vec![para("first")])]);
    p.select("alpha", "beta");
    let selected = p.get().selected_text();
    assert!(!selected.is_empty());
    // A later section changes and another arrives.
    p.ui.update(p.doc, |d, _| d.set_section(section("b", vec![para("first more")])));
    p.ui.update(p.doc, |d, _| d.set_section(section("c", vec![para("new")])));
    assert_eq!(p.get().selected_text(), selected);
    // Older sections arrive ahead of it, and the same text stays selected.
    let all = vec![
        section("z", vec![para("older")]),
        section("a", vec![para("alpha beta")]),
        section("b", vec![para("first more")]),
    ];
    p.set(all);
    assert_eq!(p.get().selected_text(), selected);
    // Its own text changing ends it.
    p.ui.update(p.doc, |d, _| d.set_section(section("a", vec![para("changed")])));
    assert_eq!(p.get().selected_text(), "");
}

#[test]
fn a_row_is_used_by_click_by_key_and_by_action() {
    let mut p = page();
    let row = |key: &str, text: &str| Block {
        row: Some(BlockRow { key: key.into(), open: Some(false) }),
        one_line: true,
        ..Block::plain(text)
    };
    p.set(vec![section("a", vec![row("one", "First row"), para("between"), row("two", "Second row")])]);
    assert_eq!(p.get().controls(), ["First row", "Second row"]);
    let at = p.point("First");
    p.click(at);
    assert_eq!(p.activated(), Some(Activated::Row("one".into())));
    p.ui.invoke(p.doc.into(), Action::Choose(1));
    assert_eq!(p.activated(), Some(Activated::Row("two".into())));
    p.ui.focus(p.doc);
    p.key(Key::Down, Mods::default());
    p.key(Key::Enter, Mods::default());
    assert_eq!(p.activated(), Some(Activated::Row("one".into())));
    p.key(Key::Down, Mods::default());
    p.key(Key::Enter, Mods::default());
    assert_eq!(p.activated(), Some(Activated::Row("two".into())));
    // Pressing on a row and dragging is selecting, not using it.
    let (a, b) = (p.point("First"), p.point("row"));
    p.press(a);
    p.drag((b.0 + 20, b.1));
    p.release((b.0 + 20, b.1));
    assert_eq!(p.activated(), None);
}

#[test]
fn a_link_reports_where_it_leads() {
    let mut p = page();
    let text = "see the docs here";
    let at = text.find("docs").unwrap();
    let block = Block {
        links: vec![(at..at + 4, "https://example.com/".into())],
        spans: vec![Span { range: at..at + 4, underline: true, ..Span::default() }],
        ..Block::plain(text)
    };
    p.set(vec![section("a", vec![block])]);
    assert_eq!(p.get().controls(), ["docs"]);
    let link = p.point("docs");
    p.click(link);
    assert_eq!(p.activated(), Some(Activated::Link("https://example.com/".into())));
    let other = p.point("here");
    p.click(other);
    assert_eq!(p.activated(), None);
}

#[test]
fn the_copy_button_copies_and_says_so_for_a_moment() {
    let mut p = page();
    let code = Block { mono: true, copy: Some("let x = 1;".into()), background: Some(0xeeeeee), ..Block::plain("let x = 1;") };
    p.set(vec![section("a", vec![code])]);
    let index = p.control("Copy");
    let rect = p.get().control_rect(index).unwrap();
    let at = p.at(rect);
    let shown = p.ui.canvas().pixels().to_vec();
    p.click(at);
    assert_eq!(p.ui.clipboard(), "let x = 1;");
    p.ui.frame().unwrap();
    assert!(p.ui.canvas().pixels() != &shown[..], "the button changes to say it copied");
    // Copied goes back to Copy, and the press selected nothing.
    assert_eq!(p.get().selected_text(), "");
    let later = p.ui.backend().clock + 2_000_000_000;
    while !matches!(p.ui.wait(later).unwrap(), Event::Timeout) {}
    p.ui.frame().unwrap();
    assert!(p.ui.canvas().pixels() == &shown[..], "and then back");
}

#[test]
fn a_narrower_window_rewraps_and_holds_what_was_at_the_top() {
    let mut p = page();
    let sections: Vec<Section> = (0..30).map(|i| section(&format!("s{i}"), vec![para(&format!("marker{i} {}", words(30)))])).collect();
    p.set(sections);
    let tall = p.get().text_rect("marker29").unwrap().y;
    let target = p.get().text_rect("marker20").unwrap().y;
    p.ui.update(p.scroll, |s, cx| s.scroll_to(cx, target as u32));
    assert_eq!(p.offset() as i32, target);

    p.set_side_width(150);
    let narrower = p.get().text_rect("marker29").unwrap().y;
    assert!(narrower > tall, "it wraps into more lines: {narrower} {tall}");
    let new_target = p.get().text_rect("marker20").unwrap().y;
    assert!(new_target > target);
    assert_eq!(p.offset() as i32, new_target, "marker20 stays at the top of the view");
    assert_eq!(p.top_text(), -new_target);

    // And back again, to the same place as before.
    p.set_side_width(0);
    assert_eq!(p.get().text_rect("marker20").unwrap().y, target);
    assert_eq!(p.offset() as i32, target);
    assert_eq!(p.get().text_rect("marker29").unwrap().y, tall);
}

#[test]
fn resizing_the_window_rewraps_and_holds_what_was_at_the_top() {
    let mut p = page();
    let sections: Vec<Section> = (0..30).map(|i| section(&format!("s{i}"), vec![para(&format!("marker{i} {}", words(30)))])).collect();
    p.set(sections);
    let target = p.get().text_rect("marker20").unwrap().y;
    p.ui.update(p.scroll, |s, cx| s.scroll_to(cx, target as u32));
    assert_eq!(p.offset() as i32, target);
    let resize = |p: &mut Page, width, height| {
        p.ui.backend_mut().pending.push_back(BackendEvent::Resize { width, height });
        let events = p.events();
        assert!(events.contains(&Event::Resized { width, height }), "{events:?}");
        p.ui.frame().unwrap();
    };
    resize(&mut p, W / 2, H);
    let narrow = p.get().text_rect("marker20").unwrap().y;
    assert!(narrow > target);
    assert_eq!(p.offset() as i32, narrow, "marker20 stays at the top of the view");
    assert_eq!(p.top_text(), -narrow);
    // A taller or wider window draws the rest, and a selection still works where things now are.
    resize(&mut p, W * 2, H * 2);
    let wide = p.get().text_rect("marker20").unwrap().y;
    assert!(wide < target);
    assert_eq!(p.offset() as i32, wide);
    let (a, b) = (p.point("marker20"), p.point("marker21"));
    p.ui.backend_mut().clock += 1_000_000_000;
    p.press(a);
    p.drag(b);
    p.release(b);
    let selected = p.get().selected_text();
    assert!(selected.contains("word29") && !selected.contains("marker19"), "{selected}");
}

#[test]
fn a_followed_transcript_stays_at_its_end_at_any_width() {
    let mut p = page_with(Scroll::new().follow_end());
    let sections: Vec<Section> = (0..30).map(|i| section(&format!("s{i}"), vec![para(&words(30))])).collect();
    p.set(sections);
    let end = |p: &mut Page| {
        let info = p.ui.describe().into_iter().find(|i| i.role == Role::ScrollArea).unwrap();
        let (offset, max) = info.value.split_once('/').unwrap();
        (offset.parse::<u32>().unwrap(), max.parse::<u32>().unwrap())
    };
    let (offset, max) = end(&mut p);
    assert_eq!(offset, max);
    assert!(max > 0);
    p.set_side_width(120);
    let (offset, wider) = end(&mut p);
    assert_eq!(offset, wider);
    assert!(wider > max);
}

#[test]
fn holding_position_keeps_the_view_when_older_text_arrives_above() {
    let mut p = page();
    let later: Vec<Section> = (10..40).map(|i| section(&format!("s{i}"), vec![para(&format!("marker{i}"))])).collect();
    p.set(later.clone());
    let target = p.get().text_rect("marker20").unwrap().y;
    p.ui.update(p.scroll, |s, cx| s.scroll_to(cx, target as u32));
    assert_eq!(p.offset() as i32, target);
    let mut all: Vec<Section> = (0..10).map(|i| section(&format!("s{i}"), vec![para(&format!("marker{i}"))])).collect();
    all.extend(later);
    p.ui.update(p.scroll, |s, cx| s.hold_position(cx));
    p.set(all);
    let moved = p.get().text_rect("marker20").unwrap().y;
    assert!(moved > target);
    assert_eq!(p.offset() as i32, moved);
}

#[test]
fn a_selection_is_still_right_after_rewrapping() {
    let mut p = page();
    let long = format!("start {} finish", words(40));
    p.set(vec![section("a", vec![para(&long)])]);
    p.select("start", "finish");
    let selected = p.get().selected_text();
    p.set_side_width(100);
    assert_eq!(p.get().selected_text(), selected);
    let at = p.point("finish");
    assert!(at.1 < H as i32 * 4);
}

#[test]
fn dragging_past_the_view_scrolls_it() {
    let mut p = page();
    let sections: Vec<Section> = (0..40).map(|i| section(&format!("s{i}"), vec![para(&format!("marker{i}"))])).collect();
    p.set(sections);
    let start = p.point("marker1");
    p.press(start);
    let below = (start.0, H as i32 + 30);
    p.drag(below);
    let mut last = 0;
    for _ in 0..3 {
        let later = p.ui.backend().clock + 60_000_000;
        while !matches!(p.ui.wait(later).unwrap(), Event::Timeout) {}
        let offset = p.offset();
        assert!(offset > last, "{offset} {last}");
        last = offset;
    }
    p.release(below);
    let selected = p.get().selected_text();
    assert!(selected.contains("marker2"), "{selected}");
    // It stops when released.
    let later = p.ui.backend().clock + 500_000_000;
    while !matches!(p.ui.wait(later).unwrap(), Event::Timeout) {}
    assert_eq!(p.offset(), last);
}

#[test]
fn up_and_down_bring_what_they_reach_into_view() {
    let mut p = page();
    let row = |i: usize| Block {
        row: Some(BlockRow { key: format!("r{i}"), open: None }),
        above: 40,
        ..Block::plain(format!("row{i}"))
    };
    p.set(vec![section("a", (0..20).map(row).collect())]);
    p.ui.focus(p.doc);
    for _ in 0..20 {
        p.key(Key::Down, Mods::default());
    }
    p.ui.frame().unwrap();
    let (_, y) = p.point("row19");
    assert!(y > 0 && y < H as i32, "row19 at {y}");
    assert!(p.offset() > 0);
    p.key(Key::Enter, Mods::default());
    assert_eq!(p.activated(), Some(Activated::Row("r19".into())));
}

#[test]
fn a_single_line_stays_one_line_however_long() {
    let mut p = page();
    let long = words(200);
    p.set(vec![section("a", vec![Block { one_line: true, ..Block::plain(&long) }, para("after")])]);
    let first = p.get().text_rect("word0").unwrap();
    let after = p.get().text_rect("after").unwrap();
    assert!(after.y < first.y + first.h as i32 * 2);
}

#[test]
fn only_what_shows_is_selected_on_screen_in_its_colors() {
    let mut p = page();
    let bold = Span { range: 0..5, bold: true, ..Span::default() };
    let colored = Span { range: 6..10, color: Some(0xff0000), ..Span::default() };
    p.set(vec![section("a", vec![Block { spans: vec![bold, colored], ..Block::plain("alpha beta gamma") }])]);
    let pixels = |p: &Page, c: u32| p.ui.canvas().pixels().iter().filter(|v| (**v & 0xffffff) == c).count();
    assert!(pixels(&p, 0xff0000) > 0);
    let selection = p.ui.theme().selection;
    assert_eq!(pixels(&p, selection), 0);
    p.ui.focus(p.doc);
    p.select("alpha", "gamma");
    p.ui.frame().unwrap();
    assert!(pixels(&p, selection) > 0, "selected text has its background");
    assert_eq!(pixels(&p, 0xff0000), 0, "selected text is all one color");
}

#[test]
fn stale_places_in_replaced_content_are_harmless() {
    let mut p = page();
    p.set(vec![section("a", vec![para("alpha beta"), para("gamma")])]);
    let at = p.point("beta");
    p.press(at);
    p.ui.update(p.doc, |d, _| d.clear());
    p.drag((at.0 + 10, at.1));
    p.release((at.0 + 10, at.1));
    p.ui.frame().unwrap();
    assert_eq!(p.get().selected_text(), "");
    p.key(Key::Down, Mods::default());
    p.key(Key::Enter, Mods::default());
    p.ui.frame().unwrap();
    // An empty document can be pressed, copied from and selected in.
    p.click((10, 10));
    p.ui.focus(p.doc);
    p.key(Key::Character('a'), CTRL);
    p.key(Key::Character('c'), CTRL);
    assert_eq!(p.get().selected_text(), "");
}

#[test]
fn places_are_right_at_double_scale() {
    let mut p = page_at(Scroll::new(), 2);
    let text = "see the docs here";
    let at = text.find("docs").unwrap();
    let block = Block { links: vec![(at..at + 4, "u".into())], ..Block::plain(text) };
    p.set(vec![section("a", vec![block])]);
    let (x, y) = p.point("docs");
    p.click((x * 2, y * 2));
    assert_eq!(p.activated(), Some(Activated::Link("u".into())));
    let (from, to) = (p.point("see"), p.point("here"));
    p.ui.backend_mut().clock += 1_000_000_000;
    p.press((from.0 * 2, from.1 * 2));
    p.drag((to.0 * 2, to.1 * 2));
    p.release((to.0 * 2, to.1 * 2));
    let selected = p.get().selected_text();
    assert!(selected.contains("the docs"), "{selected}");
    assert!(!selected.ends_with("here"), "{selected}");
}

#[test]
fn right_to_left_text_sits_on_its_own_side_and_selects_by_word() {
    let mut p = page();
    let item = Block { marker: "•".into(), indent: 1, ..Block::plain("مرحبا بالعالم") };
    p.set(vec![section("a", vec![item, Block::plain("left")])]);
    let (arabic, left) = (p.point("بالعالم"), p.point("left"));
    assert!(arabic.0 > left.0 + 100, "{arabic:?} {left:?}");
    p.press(arabic);
    p.release(arabic);
    p.press(arabic);
    assert_eq!(p.get().selected_text().trim(), "بالعالم");
    p.release(arabic);
}

#[test]
fn copy_buttons_show_only_on_what_the_pointer_is_over() {
    let mut p = page();
    let copyable = |t: &str| Block { copy: Some(t.into()), ..Block::plain(t) };
    p.set(vec![section("a", vec![copyable("first")]), section("b", vec![copyable("second")])]);
    let clean = p.ui.canvas().pixels().to_vec();
    let at = p.point("second");
    p.ui.input(Input::Pointer { x: at.0, y: at.1, down: false });
    p.ui.frame().unwrap();
    assert!(p.ui.canvas().pixels() != &clean[..], "hovering shows the button");
    let far = p.point("first");
    p.ui.input(Input::Pointer { x: far.0, y: far.1, down: false });
    p.ui.frame().unwrap();
    assert!(p.ui.canvas().pixels() != &clean[..]);
    // The keyboard reaches a button without the pointer.
    assert_eq!(p.get().controls().len(), 2);
    p.ui.focus(p.doc);
    p.key(Key::Down, Mods::default());
    p.key(Key::Enter, Mods::default());
    assert_eq!(p.ui.clipboard(), "first");
}

/// Random content changing under random input: nothing may panic, and what's selected stays text
/// that exists.
#[test]
fn nothing_done_to_it_can_break_it() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |limit: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % limit
    };
    let mut p = page();
    for round in 0..4000 {
        match next(12) {
            0 | 1 => {
                let key = format!("s{}", next(6));
                let blocks: Vec<Block> = (0..next(4))
                    .map(|i| {
                        let text = "مرحبا word é ".repeat(next(9) as usize + 1);
                        let reach = text.len();
                        let image = (next(5) == 0).then(|| picture(next(50) as u32 + 1, next(50) as u32 + 2));
                        let cell = (next(4) == 0).then(|| Cell { column: next(4) as u32, columns: next(3) as u32 });
                        Block {
                            image,
                            cell,
                            links: vec![(0..reach.min(6), "u".into())],
                            copy: (next(3) == 0).then(|| "c".to_string()),
                            row: (next(3) == 0).then(|| BlockRow { key: format!("r{i}"), open: Some(next(2) == 0) }),
                            one_line: next(3) == 0,
                            background: (next(3) == 0).then_some(0xeeeeee),
                            flush: next(2) == 0,
                            mono: next(2) == 0,
                            indent: next(3) as u32,
                            quote: next(3) as u32,
                            marker: if next(2) == 0 { "•".into() } else { String::new() },
                            rule: next(9) == 0,
                            above: next(6) as u32,
                            ..Block::plain(text)
                        }
                    })
                    .collect();
                p.ui.update(p.doc, |d, _| d.set_section(section(&key, blocks)));
            }
            2 => {
                let sections = (0..next(5)).map(|i| section(&format!("s{i}"), vec![para("again")])).collect();
                p.ui.update(p.doc, |d, _| d.set_sections(sections));
            }
            3 => {
                if next(8) == 0 {
                    p.ui.update(p.doc, |d, _| d.clear());
                }
            }
            4 => p.set_side_width(next(300) as u32),
            5 | 6 => p.ui.input(Input::Pointer { x: next(420) as i32 - 10, y: next(240) as i32 - 20, down: next(2) == 0 }),
            7 => p.key([Key::Up, Key::Down, Key::Enter, Key::Escape][next(4) as usize], Mods::default()),
            8 => p.key(Key::Character(['a', 'c'][next(2) as usize]), CTRL),
            9 => p.ui.focus(p.doc),
            10 => {
                let controls = p.get().controls().len() as u64 + 2;
                p.ui.invoke(p.doc.into(), Action::Choose(next(controls) as usize));
                let _ = p.ui.update(p.doc, |d, _| d.take_activated());
            }
            _ => {
                p.ui.backend_mut().clock += next(3_000_000_000);
                let now = p.ui.backend().clock;
                while !matches!(p.ui.wait(now).unwrap(), Event::Timeout) {}
            }
        }
        p.ui.frame().unwrap();
        let _ = (p.get().selected_text(), round);
    }
}

fn table(rows: &[&[&str]]) -> Vec<Block> {
    let mut blocks = Vec::new();
    for row in rows {
        for (column, text) in row.iter().enumerate() {
            blocks.push(Block {
                cell: Some(Cell { column: column as u32, columns: row.len() as u32 }),
                ..Block::plain(*text)
            });
        }
    }
    blocks
}

#[test]
fn a_table_has_equal_columns_and_rows_as_tall_as_their_tallest_cell() {
    let mut p = page();
    let long = format!("start {} finish", words(40));
    let rows: &[&[&str]] = &[&["alpha", "beta", "gamma"], &["one", &long, "three"], &["four", "five", "six"]];
    let mut blocks = vec![para("before")];
    blocks.extend(table(rows));
    blocks.push(para("after"));
    p.set(vec![section("a", blocks)]);
    let at = |p: &Page, text: &str| p.get().text_rect(text).unwrap();
    let (alpha, beta, gamma) = (at(&p, "alpha"), at(&p, "beta"), at(&p, "gamma"));
    assert_eq!(alpha.y, beta.y);
    assert_eq!(beta.y, gamma.y);
    assert_eq!(beta.x - alpha.x, gamma.x - beta.x, "columns are equal");
    let (one, three, four) = (at(&p, "one"), at(&p, "three"), at(&p, "four"));
    assert_eq!(one.y, three.y);
    assert_eq!(one.x, alpha.x);
    let (start, finish) = (at(&p, "start"), at(&p, "finish"));
    assert!(finish.y > start.y + 40, "a long cell wraps");
    assert!(finish.x < gamma.x, "inside its own column");
    assert!(four.y > finish.y, "the next row is below the tallest cell");
    assert!(at(&p, "after").y > four.y);
    assert!(at(&p, "before").y < alpha.y);
}

#[test]
fn a_table_is_described_a_row_to_a_line() {
    let mut p = page();
    p.set(vec![section("a", table(&[&["a", "b"], &["1", "2"]]))]);
    let info = p.ui.describe().into_iter().find(|i| i.role == Role::Document).unwrap();
    assert_eq!(info.value, "a\tb\n1\t2\n");
}

#[test]
fn selecting_in_a_table_copies_tabs_and_lines_and_keeps_empty_cells() {
    let mut p = page();
    let mut blocks = vec![para("before")];
    blocks.extend(table(&[&["alpha", "", "gamma"], &["one", "two", "three"]]));
    blocks[1].above = 4;
    p.set(vec![section("a", blocks), section("b", vec![para("after")])]);
    p.ui.focus(p.doc);
    p.key(Key::Character('a'), CTRL);
    p.key(Key::Character('c'), CTRL);
    assert_eq!(p.ui.clipboard(), "before\n\nalpha\t\tgamma\none\ttwo\tthree\n\nafter");
    // A click lands in the column under it, and a word can be taken there.
    p.key(Key::Escape, Mods::default());
    let at = p.point("two");
    p.press(at);
    p.release(at);
    p.press(at);
    assert_eq!(p.get().selected_text().trim(), "two");
    p.release(at);
    // Dragging across a row takes its cells in order.
    p.select("one", "three");
    let selected = p.get().selected_text();
    assert!(selected.contains("\ttwo\t"), "{selected:?}");
}

#[test]
fn a_table_rewraps_when_the_window_narrows() {
    let mut p = page();
    let long = format!("start {} finish", words(30));
    p.set(vec![section("a", table(&[&["a", &long], &["next", "row"]]))]);
    let (start, finish) = (p.get().text_rect("start").unwrap(), p.get().text_rect("finish").unwrap());
    let tall = finish.y - start.y;
    p.set_side_width(200);
    let (start, finish) = (p.get().text_rect("start").unwrap(), p.get().text_rect("finish").unwrap());
    assert!(finish.y - start.y > tall);
    let next = p.get().text_rect("next").unwrap();
    assert!(next.y > finish.y);
    assert_eq!(p.get().text_rect("a").unwrap().x, next.x);
    assert!(start.x > next.x);
    assert!(start.x + start.w as i32 <= (W - 200) as i32);
}

#[test]
fn a_link_in_a_cell_works() {
    let mut p = page();
    let mut blocks = table(&[&["left", "see docs"]]);
    blocks[1].links = vec![(4..8, "u".into())];
    p.set(vec![section("a", blocks)]);
    let at = p.point("docs");
    p.click(at);
    assert_eq!(p.activated(), Some(Activated::Link("u".into())));
}

fn picture(width: u32, height: u32) -> Arc<Picture> {
    // Red above green: scaling keeps which is where.
    let pixels = (0..height).flat_map(|y| (0..width).map(move |_| if y < height / 2 { 0xff0000 } else { 0x00ff00 })).collect();
    Arc::new(Picture::new(width, height, pixels).unwrap())
}
fn image(name: &str, picture: Arc<Picture>) -> Block {
    Block { image: Some(picture), ..Block::plain(name) }
}
fn pixels(p: &Page, color: u32) -> usize {
    p.ui.canvas().pixels().iter().filter(|v| (**v & 0xffffff) == color).count()
}

#[test]
fn a_picture_shows_scaled_to_fit_and_its_shape_kept() {
    let mut p = page();
    p.set(vec![section("a", vec![para("above"), image("wide.png", picture(1000, 100)), para("below")])]);
    let (name, rect) = p.get().pictures()[0].clone();
    assert_eq!(name, "wide.png");
    assert!(rect.w <= 320 && rect.w <= W);
    assert_eq!(rect.h * 10, rect.w);
    assert!(pixels(&p, 0xff0000) > 0 && pixels(&p, 0x00ff00) > 0);
    assert!(p.get().text_rect("above").unwrap().y < rect.y);
    assert!(p.get().text_rect("below").unwrap().y >= rect.y + rect.h as i32);
    // Its name is what's described and copied.
    let info = p.ui.describe().into_iter().find(|i| i.role == Role::Document).unwrap();
    assert_eq!(info.value, "above\nwide.png\nbelow\n");
    p.ui.focus(p.doc);
    p.key(Key::Character('a'), CTRL);
    assert!(p.get().selected_text().contains("wide.png"));
}

#[test]
fn a_tall_picture_is_held_to_the_thumbnail_height_and_a_small_one_never_grows() {
    let mut p = page();
    p.set(vec![section("a", vec![image("tall", picture(100, 2000)), image("small", picture(10, 8))])]);
    let list = p.get().pictures();
    assert_eq!((list[0].1.w, list[0].1.h), (12, 240));
    assert_eq!((list[1].1.w, list[1].1.h), (10, 8));
}

#[test]
fn a_picture_follows_the_width_of_the_window() {
    let mut p = page();
    p.set(vec![section("a", vec![image("wide", picture(1000, 500)), para("below")])]);
    let before = p.get().pictures()[0].1;
    assert_eq!(before.w, 320);
    p.set_side_width(250);
    let narrow = p.get().pictures()[0].1;
    assert!(narrow.w < before.w && narrow.w <= W - 250);
    assert_eq!(narrow.h * 2, narrow.w);
    assert!(p.get().text_rect("below").unwrap().y < before.h as i32, "what's below moves up");
    assert!(pixels(&p, 0xff0000) > 0, "and it's drawn at that size");
    p.set_side_width(0);
    assert_eq!(p.get().pictures()[0].1, before);
}

#[test]
fn a_picture_scales_at_double_density_in_physical_pixels() {
    let mut p = page_at(Scroll::new(), 2);
    p.set(vec![section("a", vec![image("big", picture(800, 400))])]);
    let rect = p.get().pictures()[0].1;
    assert_eq!((rect.w, rect.h), (320, 160));
    assert!(pixels(&p, 0xff0000) >= 620 * 150, "{}", pixels(&p, 0xff0000));
}

#[test]
fn a_selection_can_cross_a_picture() {
    let mut p = page();
    p.set(vec![section("a", vec![para("above"), image("shot", picture(100, 100)), para("below")])]);
    let edge = p.ui.theme().selection;
    let before = pixels(&p, edge);
    p.ui.focus(p.doc);
    p.select("above", "below");
    p.ui.frame().unwrap();
    assert!(p.get().selected_text().contains("shot"));
    assert!(pixels(&p, edge) > before + 300, "its frame says it's selected");
}

#[test]
fn a_picture_arriving_above_keeps_the_view_on_the_same_text() {
    let mut p = page();
    let later: Vec<Section> = (1..40).map(|i| section(&format!("s{i}"), vec![para(&format!("marker{i}"))])).collect();
    let mut all = vec![section("s0", vec![para("shot")])];
    all.extend(later);
    p.set(all);
    let target = p.get().text_rect("marker20").unwrap().y;
    p.ui.update(p.scroll, |s, cx| s.scroll_to(cx, target as u32));
    assert_eq!(p.offset() as i32, target);
    p.ui.update(p.scroll, |s, cx| s.hold_position(cx));
    p.ui.update(p.doc, |d, _| d.set_section(section("s0", vec![image("shot", picture(300, 200))])));
    p.ui.frame().unwrap();
    let moved = p.get().text_rect("marker20").unwrap().y;
    assert!(moved > target);
    assert_eq!(p.offset() as i32, moved);
}

#[test]
fn scaling_averages_and_can_shrink_anything_to_one_pixel() {
    let half = Picture::new(2, 1, vec![0x000000, 0xffffff]).unwrap();
    let small = Picture::from_scaled(2, 1, 1, 1, |x, y| half.pixels()[(y * 2 + x) as usize]).unwrap();
    assert_eq!(small.pixels(), [0x7f7f7f]);
    assert!(Picture::new(2, 2, vec![0; 3]).is_none());
    assert!(Picture::new(0, 2, vec![]).is_none());
    assert!(Picture::from_scaled(0, 2, 1, 1, |_, _| 0).is_none());
    assert_eq!(oscar_ui::widgets::fit(4000, 1, 320, 240), (320, 1));
    assert_eq!(oscar_ui::widgets::fit(1, 4000, 320, 240), (1, 240));
}
