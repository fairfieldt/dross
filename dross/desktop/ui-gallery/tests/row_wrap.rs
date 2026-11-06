//! A row whose children flow onto more lines.
mod harness;
use harness::open;
use oscar_ui::{
    BackendEvent, Cx, Headless, Id, Proposal, Rect, Role, Size, Ui, Widget,
    widgets::{Align, Button, Label, Row, TextArea},
};
use oscar_ui_gallery::{WIDTH, m};

/// A box of a set size, so that these tests don't depend on a font.
struct Block(u32, u32);
impl Widget for Block {
    fn measure(&mut self, _cx: &mut Cx, _proposal: Proposal) -> Size {
        Size { width: self.0, height: self.1 }
    }
}
fn rect_of<T>(ui: &mut Ui<Headless>, id: Id<T>) -> Rect {
    ui.describe().into_iter().find(|i| i.id == id).unwrap().rect
}
/// A wrapping row with a box per width, in a column that gives it the window's width.
fn wrapped(ui: &mut Ui<Headless>, row: Row, widths: &[u32], height: u32) -> (Id<Row>, Vec<Id<Block>>) {
    let root = ui.root();
    let id = ui.add(root, row);
    let blocks = widths.iter().map(|w| ui.add(id, Block(*w, height))).collect();
    (id, blocks)
}

#[test]
fn what_fits_stays_on_one_line() {
    let mut ui = open("en");
    let (row, blocks) = wrapped(&mut ui, Row::new().wrap().gap(10), &[100, 100], 20);
    assert_eq!(rect_of(&mut ui, blocks[0]), Rect::new(0, 0, 100, 20));
    assert_eq!(rect_of(&mut ui, blocks[1]), Rect::new(110, 0, 100, 20));
    assert_eq!(rect_of(&mut ui, row).h, 20);
}

#[test]
fn what_doesnt_fit_goes_on_the_next_line_with_the_gap_both_ways() {
    let mut ui = open("en");
    let w = WIDTH / 2;
    let (row, blocks) = wrapped(&mut ui, Row::new().wrap().gap(10), &[w, w, w], 20);
    assert_eq!(rect_of(&mut ui, blocks[0]), Rect::new(0, 0, w, 20));
    assert_eq!(rect_of(&mut ui, blocks[1]), Rect::new(0, 30, w, 20), "the gap counts, so it's too wide for line one");
    assert_eq!(rect_of(&mut ui, blocks[2]), Rect::new(0, 60, w, 20));
    assert_eq!(rect_of(&mut ui, row).h, 80);
}

#[test]
fn exactly_full_stays_on_the_line() {
    let mut ui = open("en");
    let w = (WIDTH - 10) / 2;
    let (row, blocks) = wrapped(&mut ui, Row::new().wrap().gap(10), &[w, w], 20);
    assert_eq!(rect_of(&mut ui, blocks[1]).y, 0);
    assert_eq!(rect_of(&mut ui, row).h, 20);
}

#[test]
fn it_reports_its_height_for_the_width_it_gets_which_moves_what_is_below() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new().wrap().gap(10));
    for _ in 0..4 {
        ui.add(row, Block(100, 20));
    }
    let below = ui.add(root, Button::plain("Below"));
    assert_eq!(rect_of(&mut ui, row).h, 20);
    let wide = rect_of(&mut ui, below).y;
    ui.backend_mut().pending.push_back(BackendEvent::Resize { width: 230, height: 300 });
    harness::drain(&mut ui);
    assert_eq!(rect_of(&mut ui, row).h, 50, "two lines of two");
    assert_eq!(rect_of(&mut ui, below).y, wide + 30);
}

#[test]
fn a_child_wider_than_the_room_has_a_line_of_its_own_and_is_held_to_it() {
    let mut ui = open("en");
    let (_, blocks) = wrapped(&mut ui, Row::new().wrap().gap(10), &[50, WIDTH * 2, 50], 20);
    assert_eq!(rect_of(&mut ui, blocks[0]).y, 0);
    assert_eq!(rect_of(&mut ui, blocks[1]), Rect::new(0, 30, WIDTH, 20));
    assert_eq!(rect_of(&mut ui, blocks[2]).y, 60);
}

#[test]
fn a_long_label_wraps_inside_the_room() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new().wrap().gap(10));
    let long = "Words enough that they can't fit on one line of this window, however the font's widths come out, since there are so many of them.";
    let label = ui.add(row, Label::plain(long));
    let rect = rect_of(&mut ui, label);
    assert!(rect.w <= WIDTH, "{rect:?}");
    let line = ui.text_system().layout("Mg", &oscar_text::Style::default(), None).height();
    assert!(rect.h > line, "{rect:?}");
    assert_eq!(rect_of(&mut ui, row).h, rect.h);
}

#[test]
fn padding_counts_on_every_side() {
    let mut ui = open("en");
    let w = (WIDTH - 16 - 4) / 2;
    let (row, blocks) = wrapped(&mut ui, Row::new().wrap().gap(4).padding(8), &[w, w, w], 20);
    assert_eq!(rect_of(&mut ui, blocks[0]), Rect::new(8, 8, w, 20));
    assert_eq!(rect_of(&mut ui, blocks[1]).y, 8, "two fit in what the padding leaves");
    assert_eq!(rect_of(&mut ui, blocks[1]).x, 8 + w as i32 + 4);
    assert_eq!(rect_of(&mut ui, blocks[2]), Rect::new(8, 32, w, 20));
    assert_eq!(rect_of(&mut ui, row).h, 8 + 20 + 4 + 20 + 8);
}

#[test]
fn it_mirrors_line_by_line() {
    let mut ui = open("ar");
    let w = WIDTH / 2;
    let (_, blocks) = wrapped(&mut ui, Row::new().wrap().gap(10), &[100, w, w], 20);
    let right = WIDTH as i32;
    assert_eq!(rect_of(&mut ui, blocks[0]), Rect::new(right - 100, 0, 100, 20));
    assert_eq!(rect_of(&mut ui, blocks[1]), Rect::new(right - 100 - 10 - w as i32, 0, w, 20));
    assert_eq!(rect_of(&mut ui, blocks[2]), Rect::new(right - w as i32, 30, w, 20));
}

#[test]
fn at_end_puts_each_line_at_the_end() {
    let mut ui = open("en");
    let w = WIDTH / 2;
    let (_, blocks) = wrapped(&mut ui, Row::new().wrap().gap(10).at_end(), &[w, w], 20);
    assert_eq!(rect_of(&mut ui, blocks[0]).x, (WIDTH - w) as i32);
    assert_eq!(rect_of(&mut ui, blocks[1]).x, (WIDTH - w) as i32);
}

#[test]
fn each_line_aligns_its_own_children() {
    let mut ui = open("en");
    let row = Row::new().wrap().gap(10).align(Align::Center);
    let root = ui.root();
    let id = ui.add(root, row);
    let tall = ui.add(id, Block(10, 40));
    let short = ui.add(id, Block(10, 20));
    let far = ui.add(id, Block(WIDTH, 10));
    let _ = tall;
    assert_eq!(rect_of(&mut ui, short).y, 10, "centered on its line");
    assert_eq!(rect_of(&mut ui, far).y, 50, "the next line is below the tallest");
}

#[test]
fn text_shares_a_baseline_on_its_line_by_default() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new().wrap());
    let label = ui.add(row, Label::plain("Label"));
    let button = ui.add(row, Button::plain("Button"));
    let (l, b) = (rect_of(&mut ui, label), rect_of(&mut ui, button));
    assert!(l.y > b.y, "{l:?} {b:?}");
    assert_eq!(rect_of(&mut ui, row).h, b.h);
}

#[test]
fn hidden_children_take_no_room_or_gap() {
    let mut ui = open("en");
    let w = WIDTH / 2;
    let (row, blocks) = wrapped(&mut ui, Row::new().wrap().gap(10), &[w, w, w], 20);
    assert_eq!(rect_of(&mut ui, row).h, 80);
    ui.set_visible(blocks[1], false);
    assert_eq!(rect_of(&mut ui, row).h, 50);
    assert_eq!(rect_of(&mut ui, blocks[2]).y, 30);
    ui.set_visible(blocks[2], false);
    assert_eq!(rect_of(&mut ui, row).h, 20);
    ui.set_visible(blocks[0], false);
    assert_eq!(rect_of(&mut ui, row).h, 0, "nothing left");
}

#[test]
fn a_field_takes_a_line_of_its_own() {
    let mut ui = open("en");
    let root = ui.root();
    let row = ui.add(root, Row::new().wrap());
    ui.add(row, Button::plain("First"));
    let field = ui.add(row, TextArea::field().label(m::name()));
    ui.add(row, Button::plain("Last"));
    assert_eq!(rect_of(&mut ui, field).w, WIDTH);
    assert!(ui.find(Role::Button, "Last").unwrap().rect.y > rect_of(&mut ui, field).y);
}

#[test]
fn unconstrained_it_stays_on_one_line() {
    let mut ui = open("en");
    let root = ui.root();
    let outer = ui.add(root, Row::new());
    let inner = ui.add(outer, Row::new().wrap().gap(10));
    ui.add(inner, Block(WIDTH, 20));
    let b = ui.add(inner, Block(10, 20));
    assert_eq!(rect_of(&mut ui, b).y, 0);
}
