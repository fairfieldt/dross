//! What a control draws after its page has gone away and come back. A page that isn't showing is laid out with no room, which
//! must leave nothing behind. Each compares what's drawn with what was drawn before.
mod harness;
use harness::{drain, open};
use oscar_ui::{
    BackendEvent, Headless, Id, Scale, Ui, UiOptions,
    widgets::{Block, Button, Checkbox, Column, Document, Frame, Label, List, ListRow, RadioGroup, RichBlock, RichEditor, Row, Scroll, Section, Split, Stack, TextArea},
};
use oscar_ui_gallery::{HEIGHT, m};

const WORDS: &str = "words that fit on one line while they have the room to, and that take a good many when they don't have much";

fn long_text() -> String {
    (0..200).map(|at| format!("Line {at}: {WORDS}.")).collect::<Vec<_>>().join("\n")
}

/// A window with a page to fill, and another page.
fn with_page(ui: &mut Ui<Headless>) -> (Id<Stack>, Id<Column>) {
    let root = ui.root();
    let pages = ui.add(root, Stack::new());
    ui.set_flex(pages, 1);
    let page = ui.add(pages, Column::new().gap(4));
    ui.add(pages, Label::plain("Elsewhere"));
    (pages, page)
}

fn away_and_back(ui: &mut Ui<Headless>, pages: Id<Stack>) {
    ui.update(pages, |pages, _| pages.show(1));
    ui.frame().unwrap();
    ui.update(pages, |pages, _| pages.show(0));
    ui.frame().unwrap();
}

/// Fills a page and checks that going away and coming back changes nothing on it.
fn unchanged_by_going_away(fill: impl FnOnce(&mut Ui<Headless>, Id<Column>)) {
    let mut ui = open("en");
    let (pages, page) = with_page(&mut ui);
    fill(&mut ui, page);
    ui.frame().unwrap();
    let before = ui.canvas().pixels().to_vec();
    away_and_back(&mut ui, pages);
    assert!(ui.canvas().pixels() == before.as_slice(), "it isn't drawn as it was");
}

#[test]
fn a_label_comes_back_as_it_left() {
    unchanged_by_going_away(|ui, page| {
        ui.add(page, Label::plain(WORDS));
    });
}

#[test]
fn check_boxes_and_radio_buttons_come_back_as_they_left() {
    unchanged_by_going_away(|ui, page| {
        ui.add(page, Checkbox::new(WORDS).detail(WORDS));
        ui.add(page, RadioGroup::new(m::name(), vec![WORDS.to_string(), WORDS.to_string()]));
    });
}

#[test]
fn a_list_comes_back_as_it_left() {
    unchanged_by_going_away(|ui, page| {
        let scroll = ui.add(page, Scroll::new());
        ui.set_flex(scroll, 1);
        let list = ui.add(scroll, List::new());
        let rows = (0..40).map(|at| ListRow::item(format!("{at}"), format!("{at} {WORDS}")).title_lines(2).detail(WORDS).detail_lines(2)).collect();
        ui.update(list, |list, cx| list.set_rows(cx, rows));
        ui.frame().unwrap();
        ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 300));
    });
}

#[test]
fn a_document_comes_back_where_it_was() {
    unchanged_by_going_away(|ui, page| {
        let scroll = ui.add(page, Scroll::new());
        ui.set_flex(scroll, 1);
        let document = ui.add(scroll, Document::new());
        let blocks = (0..80).map(|at| Block::plain(format!("{at} {WORDS} {WORDS} {WORDS}"))).collect();
        ui.update(document, |document, _| document.set_sections(vec![Section { key: "all".into(), blocks }]));
        ui.frame().unwrap();
        ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 700));
    });
}

#[test]
fn a_rich_editor_comes_back_as_it_left() {
    unchanged_by_going_away(|ui, page| {
        let editor = ui.add(page, RichEditor::new(m::name()));
        ui.set_flex(editor, 1);
        let blocks = (0..3).map(|_| RichBlock::text(WORDS, 14)).collect();
        ui.update(editor, |editor, _| editor.set_blocks(blocks));
    });
}

#[test]
fn a_field_comes_back_as_it_left() {
    unchanged_by_going_away(|ui, page| {
        let field = ui.add(page, TextArea::lines(1, 6));
        ui.update(field, |field, cx| field.set_text(cx, WORDS));
    });
}

#[test]
fn a_field_with_many_lines_keeps_its_scroll_while_away() {
    unchanged_by_going_away(|ui, page| {
        let field = ui.add(page, TextArea::lines(1, 3));
        ui.update(field, |field, cx| {
            field.set_text(cx, "1\n2\n3\n4\n5\n6\n7\n8");
            field.select(cx, 0..0);
        });
    });
}

#[test]
fn a_field_in_a_frame_comes_back_as_it_left() {
    unchanged_by_going_away(|ui, page| {
        let frame = ui.add(page, Frame::sunken());
        let field = ui.add(frame, TextArea::lines(2, 6));
        ui.update(field, |field, cx| field.set_text(cx, WORDS));
    });
}

#[test]
fn a_document_field_comes_back_where_it_was() {
    unchanged_by_going_away(|ui, page| {
        let field = ui.add(page, TextArea::document());
        ui.set_flex(field, 1);
        ui.update(field, |field, cx| {
            field.set_text(cx, &long_text());
            field.select(cx, 3000..3000);
        });
    });
}

#[test]
fn a_field_hidden_by_a_split_comes_back_as_it_left() {
    let mut ui = open("en");
    let root = ui.root();
    let split = ui.add(root, Split::side_by_side(200));
    ui.set_flex(split, 1);
    let left = ui.add(split, Label::plain("Left"));
    let right = ui.add(split, Column::new());
    let field = ui.add(right, TextArea::lines(2, 6));
    let _ = left;
    ui.update(field, |field, cx| field.set_text(cx, WORDS));
    ui.frame().unwrap();
    let before = ui.canvas().pixels().to_vec();
    ui.set_visible(right, false);
    ui.frame().unwrap();
    ui.set_visible(right, true);
    ui.frame().unwrap();
    assert!(ui.canvas().pixels() == before.as_slice());
}

#[test]
fn what_goes_with_a_field_measured_in_another_row_is_kept_when_the_row_narrows() {
    // Measuring at a width that isn't the one given says nothing of what's drawn.
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new().gap(4));
    let field = ui.add(row, TextArea::lines(1, 6));
    ui.set_flex(field, 1);
    let button = ui.add(row, Button::plain("Send"));
    ui.update(field, |field, cx| field.set_text(cx, WORDS));
    ui.frame().unwrap();
    let before = ui.canvas().pixels().to_vec();
    ui.set_visible(button, false);
    ui.frame().unwrap();
    ui.set_visible(button, true);
    ui.frame().unwrap();
    assert!(ui.canvas().pixels() == before.as_slice());
}

#[test]
fn a_field_resized_while_away_lays_out_as_a_new_one_does() {
    let mut ui = open("en");
    let (pages, page) = with_page(&mut ui);
    let field = ui.add(page, TextArea::lines(1, 6));
    ui.update(field, |field, cx| field.set_text(cx, WORDS));
    ui.frame().unwrap();
    ui.update(pages, |pages, _| pages.show(1));
    ui.frame().unwrap();
    ui.backend_mut().pending.push_back(BackendEvent::Resize { width: 300, height: HEIGHT });
    drain(&mut ui);
    ui.frame().unwrap();
    ui.backend_mut().acknowledge();
    drain(&mut ui);
    ui.frame().unwrap();
    ui.update(pages, |pages, _| pages.show(0));
    ui.frame().unwrap();
    let mut fresh = Ui::open(Headless::default(), UiOptions { width: 300, height: HEIGHT, scale: Scale::ONE, text: harness::text(), intl: oscar_intl::Intl::new(&["en"]) }).unwrap();
    let (_, page) = with_page(&mut fresh);
    let there = fresh.add(page, TextArea::lines(1, 6));
    fresh.update(there, |field, cx| field.set_text(cx, WORDS));
    fresh.frame().unwrap();
    assert!(ui.canvas().pixels() == fresh.canvas().pixels());
}

/// Gives the window a new width, as the user's dragging its edge does.
fn resize(ui: &mut Ui<Headless>, width: u32) {
    ui.backend_mut().pending.push_back(BackendEvent::Resize { width, height: HEIGHT });
    drain(ui);
    ui.frame().unwrap();
    ui.backend_mut().acknowledge();
    drain(ui);
    ui.frame().unwrap();
}

#[test]
fn a_field_narrowed_and_widened_again_draws_as_it_did() {
    let mut ui = open("en");
    let root = ui.root();
    let column = ui.add(root, Column::new());
    let field = ui.add(column, TextArea::lines(1, 6));
    ui.update(field, |field, cx| field.set_text(cx, WORDS));
    ui.frame().unwrap();
    let before = ui.canvas().pixels().to_vec();
    resize(&mut ui, 200);
    resize(&mut ui, oscar_ui_gallery::WIDTH);
    assert!(ui.canvas().pixels() == before.as_slice(), "the wrap is the width it was given");
}

#[test]
fn a_rich_editor_narrowed_and_widened_again_draws_as_it_did() {
    let mut ui = open("en");
    let root = ui.root();
    let column = ui.add(root, Column::new());
    let editor = ui.add(column, RichEditor::new(m::name()));
    ui.update(editor, |editor, _| editor.set_blocks(vec![RichBlock::text(WORDS, 14)]));
    ui.frame().unwrap();
    let before = ui.canvas().pixels().to_vec();
    resize(&mut ui, 200);
    resize(&mut ui, oscar_ui_gallery::WIDTH);
    assert!(ui.canvas().pixels() == before.as_slice(), "the wrap is the width it was given");
}

#[test]
fn a_control_on_a_page_never_shown_lays_out_when_it_shows() {
    let mut ui = open("en");
    let root = ui.root();
    let pages = ui.add(root, Stack::new());
    ui.set_flex(pages, 1);
    ui.add(pages, Label::plain("First"));
    let page = ui.add(pages, Column::new());
    let field = ui.add(page, TextArea::lines(1, 6));
    ui.update(field, |field, cx| field.set_text(cx, WORDS));
    ui.frame().unwrap();
    ui.update(pages, |pages, _| pages.show(1));
    ui.frame().unwrap();
    let mut fresh = open("en");
    let (_, page) = with_page(&mut fresh);
    let there = fresh.add(page, TextArea::lines(1, 6));
    fresh.update(there, |field, cx| field.set_text(cx, WORDS));
    fresh.frame().unwrap();
    assert!(ui.canvas().pixels() == fresh.canvas().pixels());
}

#[test]
fn text_set_while_away_is_there_on_coming_back() {
    let mut ui = open("en");
    let (pages, page) = with_page(&mut ui);
    let field = ui.add(page, TextArea::lines(1, 6));
    ui.update(field, |field, cx| field.set_text(cx, "before"));
    ui.frame().unwrap();
    ui.update(pages, |pages, _| pages.show(1));
    ui.frame().unwrap();
    ui.update(field, |field, cx| field.set_text(cx, WORDS));
    ui.frame().unwrap();
    ui.update(pages, |pages, _| pages.show(0));
    ui.frame().unwrap();
    let mut fresh = open("en");
    let (_, page) = with_page(&mut fresh);
    let there = fresh.add(page, TextArea::lines(1, 6));
    fresh.update(there, |field, cx| field.set_text(cx, WORDS));
    fresh.frame().unwrap();
    assert!(ui.canvas().pixels() == fresh.canvas().pixels());
}
