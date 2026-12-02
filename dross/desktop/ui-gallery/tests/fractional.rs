//! Fractional scales, as Windows' 125%, 150% and 175%: what's drawn meets with no gaps, a one-pixel edge is as wide
//! everywhere, and a press lands on the control drawn where it was.
mod harness;
use harness::{drain, later, text};
use oscar_intl::Intl;
use oscar_ui::{
    AnyId, Event, Headless, Input, Rect, Scale, Ui, UiOptions,
    widgets::{Button, Label, Row},
};
use oscar_ui_gallery::m;

const FRACTIONS: [u32; 3] = [150, 180, 210];
/// Widths that put the edges between them at every fraction of a physical pixel.
const WIDTHS: [u32; 5] = [61, 67, 73, 79, 83];

fn open(scale: Scale, width: u32, height: u32) -> Ui<Headless> {
    let options = UiOptions { width, height, scale, text: text(), intl: Intl::new(&["en"]) };
    Ui::open(Headless::default(), options).unwrap()
}

/// Buttons side by side with nothing between them, and where each was drawn, in physical pixels.
fn buttons(scale: Scale) -> (Ui<Headless>, Vec<(AnyId, Rect)>) {
    let mut ui = open(scale, 700, 120);
    let root = ui.root();
    let row = ui.add(root, Row::new().gap(0));
    let ids: Vec<AnyId> = WIDTHS
        .iter()
        .map(|width| {
            let button = ui.add(row, Button::new(m::save()));
            ui.set_min_size(button, *width, 0);
            button.into()
        })
        .collect();
    ui.frame().unwrap();
    drain(&mut ui);
    let described = ui.describe();
    let drawn = ids
        .into_iter()
        .map(|id| {
            let info = described.iter().find(|i| i.id == id).unwrap();
            (id, scale.rect(info.rect))
        })
        .collect();
    (ui, drawn)
}

fn pixel(ui: &Ui<Headless>, x: i32, y: i32) -> u32 {
    let canvas = ui.canvas();
    canvas.pixels()[y as usize * canvas.width() as usize + x as usize]
}

#[test]
fn buttons_that_meet_are_drawn_meeting_with_even_edges() {
    for n in FRACTIONS {
        let scale = Scale::from_120ths(n);
        let (ui, drawn) = buttons(scale);
        let theme = *ui.theme();
        let line = scale.line() as i32;
        for pair in drawn.windows(2) {
            let ((_, a), (_, b)) = (pair[0], pair[1]);
            assert_eq!(a.x + a.w as i32, b.x, "at {n}: a gap or an overlap between buttons");
            // Below the top edge, clear of the words.
            let y = a.y + line + 1;
            let edge = b.x;
            assert_eq!(pixel(&ui, edge - 1, y), theme.shadow, "at {n}: the right edge of the button before {edge}");
            assert_eq!(pixel(&ui, edge - 1 - line, y), theme.face, "at {n}: a right edge wider than a line at {edge}");
            assert_eq!(pixel(&ui, edge, y), theme.light, "at {n}: the left edge of the button at {edge}");
            assert_eq!(pixel(&ui, edge + line, y), theme.face, "at {n}: a left edge wider than a line at {edge}");
        }
        // Each top edge is a line deep, wherever the button starts.
        for (_, rect) in &drawn {
            let x = rect.x + rect.w as i32 / 2;
            assert_eq!(pixel(&ui, x, rect.y + line - 1), theme.light, "at {n}");
            assert_eq!(pixel(&ui, x, rect.y + line), theme.face, "at {n}");
            let bottom = rect.y + rect.h as i32;
            assert_eq!(pixel(&ui, x, bottom - 1), theme.shadow, "at {n}");
            assert_eq!(pixel(&ui, x, bottom - 1 - line), theme.face, "at {n}");
        }
        assert_eq!(ui.backend().pixels, ui.canvas().pixels(), "at {n}: stale pixels");
    }
}

#[test]
fn a_press_lands_on_the_button_drawn_where_it_was() {
    for n in FRACTIONS {
        let scale = Scale::from_120ths(n);
        let (mut ui, drawn) = buttons(scale);
        let (first, last) = (drawn[0].1, drawn[drawn.len() - 1].1);
        let y = first.y + first.h as i32 / 2;
        // Every physical column, and one past the end, where there's nothing to press.
        for x in first.x..last.x + last.w as i32 + 1 {
            later(&mut ui, 1_000_000_000);
            ui.input(Input::Pointer { x, y, down: true });
            ui.input(Input::Pointer { x, y, down: false });
            let expected: Vec<Event> =
                drawn.iter().filter(|(_, r)| r.contains(x, y)).map(|(id, _)| Event::Activated(*id)).collect();
            assert_eq!(drain(&mut ui), expected, "at {n}, physical x {x}");
        }
        // And every row down one button, and one past its bottom.
        let (id, rect) = drawn[2];
        let x = rect.x + rect.w as i32 / 2;
        for y in rect.y..rect.y + rect.h as i32 + 1 {
            later(&mut ui, 1_000_000_000);
            ui.input(Input::Pointer { x, y, down: true });
            ui.input(Input::Pointer { x, y, down: false });
            let expected = if rect.contains(x, y) { vec![Event::Activated(id)] } else { vec![] };
            assert_eq!(drain(&mut ui), expected, "at {n}, physical y {y}");
        }
    }
}

#[test]
fn a_window_of_any_size_is_painted_to_its_edges() {
    for n in FRACTIONS {
        let scale = Scale::from_120ths(n);
        for (width, height) in [(301, 200), (302, 203), (307, 211)] {
            let mut ui = open(scale, width, height);
            let root = ui.root();
            ui.add(root, Label::new(m::save()));
            ui.frame().unwrap();
            let face = ui.theme().face;
            let canvas = ui.canvas();
            assert_eq!((canvas.width(), canvas.height()), (width, height));
            for y in 40..height as i32 {
                assert_eq!(pixel(&ui, width as i32 - 1, y), face, "at {n}, {width}x{height}: the last column, row {y}");
            }
            for x in 0..width as i32 {
                assert_eq!(pixel(&ui, x, height as i32 - 1), face, "at {n}, {width}x{height}: the last row, column {x}");
            }
            assert_eq!(ui.backend().pixels, ui.canvas().pixels(), "at {n}: stale pixels");
        }
    }
}

#[test]
fn text_is_set_at_the_scale_and_fits_its_control() {
    let mut heights = Vec::new();
    for n in [120, 150, 180, 210, 240] {
        let scale = Scale::from_120ths(n);
        let mut ui = open(scale, 600, 200);
        let root = ui.root();
        let label = ui.add(root, Label::new(m::save()));
        ui.frame().unwrap();
        let rect = ui.describe().into_iter().find(|i| i.id == label).unwrap().rect;
        heights.push((n, rect.h, scale.rect(rect).h));
    }
    let (_, logical, _) = heights[0];
    for (n, h, physical) in heights {
        // The same logical size, give or take the rounding of a font size, and the physical one grows with the scale.
        assert!(h.abs_diff(logical) <= 1, "at {n}: {h} logical pixels tall, against {logical} at 1x");
        assert!(physical.abs_diff(logical * n / 120) <= 2, "at {n}: {physical} physical pixels tall");
    }
}

/// After a change of scale the input method hears where the caret is now, as from a window opened at that scale.
#[test]
fn the_input_method_hears_where_the_caret_moved() {
    let make = |scale: Scale| {
        let mut ui = open(scale, scale.size(400), scale.size(120));
        let root = ui.root();
        let field = ui.add(root, oscar_ui::widgets::TextArea::field());
        ui.focus(field);
        ui.frame().unwrap();
        ui.type_text("where the caret is");
        drain(&mut ui);
        ui.frame().unwrap();
        ui
    };
    let carets = |ui: &Ui<Headless>| {
        let backend = ui.backend();
        (backend.text_states.last().map(|s| s.caret_rect), backend.text_input.as_ref().map(|s| s.caret))
    };
    let mut ui = make(Scale::ONE);
    for n in [180, 120] {
        let scale = Scale::from_120ths(n);
        ui.set_scale(scale, scale.size(400), scale.size(120)).unwrap();
        ui.frame().unwrap();
        drain(&mut ui);
        let fresh = make(scale);
        let (state, input) = carets(&ui);
        assert!(state.is_some_and(|r| r.h > 0) && input.is_some_and(|r| r.h > 0), "at {n}: no caret {state:?} {input:?}");
        assert_eq!((state, input), carets(&fresh), "at {n}");
        assert_eq!(ui.canvas().pixels(), fresh.canvas().pixels(), "at {n}");
    }
}
