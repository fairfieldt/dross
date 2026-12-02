//! What a list promises, driven as a user would, through semantics.
mod harness;
use harness::{center, click, drain, key, key_with, later, open, type_text};
use oscar_ui::{
    Action, BackendEvent, Event, Headless, Id, Input, Item, Key, Mods, Role, Scale, Ui,
    widgets::{Column, Icon, List, ListRow, Mark, RichLine, Scroll},
};
use oscar_ui_gallery::{HEIGHT, WIDTH, m};
use std::time::Instant;

fn in_scroll(ui: &mut Ui<Headless>) -> (Id<Scroll>, Id<List>) {
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new());
    ui.set_flex(scroll, 1);
    let list = ui.add(scroll, List::new().label(m::name()));
    (scroll, list)
}
fn show(ui: &mut Ui<Headless>, list: Id<List>, rows: Vec<ListRow>) {
    ui.update(list, |list, cx| list.set_rows(cx, rows));
    ui.frame().unwrap();
}
fn listed(ui: &mut Ui<Headless>, rows: Vec<ListRow>) -> Id<List> {
    let (_, list) = in_scroll(ui);
    show(ui, list, rows);
    ui.focus(list);
    list
}
fn items(ui: &mut Ui<Headless>, list: Id<List>) -> Vec<Item> {
    ui.describe().into_iter().find(|i| i.id == list).unwrap().items
}
fn item(ui: &mut Ui<Headless>, list: Id<List>, key: &str) -> Item {
    items(ui, list).into_iter().find(|row| row.value == key).unwrap()
}
fn click_row(ui: &mut Ui<Headless>, list: Id<List>, key: &str) {
    let (x, y) = center(item(ui, list, key).rect);
    click(ui, x, y);
    // So that the next click on it isn't a double click.
    later(ui, 1_000_000_000);
}
fn numbered(count: usize) -> Vec<ListRow> {
    (0..count).map(|i| ListRow::item(format!("k{i}"), format!("Row {i}"))).collect()
}
/// Which row events came out, as keys.
fn chosen(ui: &mut Ui<Headless>, list: Id<List>) -> Vec<String> {
    let events = drain(ui);
    let keys = events.iter().filter_map(|event| match event {
        Event::RowChosen(id, row) if *id == list => ui.get(list).unwrap().key_of(*row).map(String::from),
        _ => None,
    });
    keys.collect()
}
fn selected(ui: &Ui<Headless>, list: Id<List>) -> Option<String> {
    ui.get(list).unwrap().selected_key().map(String::from)
}
/// Across, where this color first shows on the highest row of this rectangle that has it.
fn color_in(ui: &Ui<Headless>, rect: oscar_ui::Rect, color: u32) -> Option<i32> {
    (rect.y..rect.y + rect.h as i32).find_map(|y| color_at(ui, y, color))
}
/// The first column of pixels in this row and this color, from either side.
fn color_at(ui: &Ui<Headless>, y: i32, color: u32) -> Option<i32> {
    let width = ui.canvas().width() as usize;
    let line = &ui.canvas().pixels()[y as usize * width..(y as usize + 1) * width];
    line.iter().position(|p| *p == color).map(|x| x as i32)
}

#[test]
fn clicking_a_row_chooses_and_selects_it_but_a_heading_or_message_does_nothing() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![
        ListRow::heading("h", "Group"),
        ListRow::item("a", "One"),
        ListRow::message("m", "No items"),
    ]);
    click_row(&mut ui, list, "h");
    click_row(&mut ui, list, "m");
    assert!(chosen(&mut ui, list).is_empty());
    assert_eq!(selected(&ui, list), None);
    click_row(&mut ui, list, "a");
    assert_eq!(chosen(&mut ui, list), ["a"]);
    assert_eq!(selected(&ui, list).as_deref(), Some("a"));
}

#[test]
fn up_and_down_stop_at_the_ends_and_skip_headings_and_messages() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![
        ListRow::heading("h", "Group"),
        ListRow::item("a", "One"),
        ListRow::message("m", "Nothing here"),
        ListRow::item("b", "Two"),
    ]);
    key(&mut ui, Key::Down);
    assert_eq!(chosen(&mut ui, list), ["a"]);
    key(&mut ui, Key::Down);
    assert_eq!(chosen(&mut ui, list), ["b"]);
    key(&mut ui, Key::Down);
    assert!(chosen(&mut ui, list).is_empty(), "stops at the end");
    assert_eq!(selected(&ui, list).as_deref(), Some("b"));
    key(&mut ui, Key::Up);
    assert_eq!(chosen(&mut ui, list), ["a"]);
    key(&mut ui, Key::Up);
    assert!(chosen(&mut ui, list).is_empty(), "stops at the start, not on the heading");
}

#[test]
fn home_and_end_go_to_the_first_and_last_rows_that_can_be_reached() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![
        ListRow::heading("h", "Group"),
        ListRow::item("a", "One"),
        ListRow::item("b", "Two"),
        ListRow::message("m", "Nothing more"),
    ]);
    key(&mut ui, Key::End);
    assert_eq!(chosen(&mut ui, list), ["b"]);
    key(&mut ui, Key::Home);
    assert_eq!(chosen(&mut ui, list), ["a"]);
}

#[test]
fn enter_uses_the_selected_row() {
    let mut ui = open("en");
    let list = listed(&mut ui, numbered(3));
    key(&mut ui, Key::Enter);
    assert!(!drain(&mut ui).iter().any(|e| matches!(e, Event::RowActivated(..))), "nothing selected");
    key(&mut ui, Key::Down);
    drain(&mut ui);
    key(&mut ui, Key::Enter);
    assert!(drain(&mut ui).contains(&Event::RowActivated(list.into(), 0)));
}

#[test]
fn a_double_click_activates_after_the_first_clicks_choice() {
    let mut ui = open("en");
    let list = listed(&mut ui, numbered(3));
    let (x, y) = center(item(&mut ui, list, "k1").rect);
    click(&mut ui, x, y);
    click(&mut ui, x, y);
    let events: Vec<Event> = drain(&mut ui).into_iter().filter(|e| matches!(e, Event::RowChosen(..) | Event::RowActivated(..))).collect();
    assert_eq!(events, [Event::RowChosen(list.into(), 1), Event::RowActivated(list.into(), 1)]);
}

#[test]
fn a_double_click_doesnt_activate_a_row_that_moved_under_the_pointer() {
    let mut ui = open("en");
    let list = listed(&mut ui, numbered(3));
    let (x, y) = center(item(&mut ui, list, "k1").rect);
    click(&mut ui, x, y);
    drain(&mut ui);
    // The rows change between the clicks, and another is where the first was.
    let mut changed = numbered(3);
    changed.swap(0, 1);
    changed.swap(1, 2);
    show(&mut ui, list, changed);
    click(&mut ui, x, y);
    let events = drain(&mut ui);
    assert!(!events.iter().any(|e| matches!(e, Event::RowActivated(..))), "{events:?}");
    assert!(events.iter().any(|e| matches!(e, Event::RowChosen(..))), "{events:?}");
}

#[test]
fn an_action_row_runs_without_moving_the_selection_or_the_view() {
    let mut ui = open("en");
    let mut rows = numbered(100);
    rows.push(ListRow::action("more", "Show more"));
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new());
    ui.set_flex(scroll, 1);
    let list = ui.add(scroll, List::new());
    show(&mut ui, list, rows);
    ui.update(list, |list, cx| {
        list.select_key("k99");
        list.ensure_visible(cx, "more");
    });
    ui.frame().unwrap();
    let offset = ui.get(scroll).unwrap().offset();
    assert!(offset > 0);
    click_row(&mut ui, list, "more");
    let events = drain(&mut ui);
    assert!(events.contains(&Event::RowActivated(list.into(), 100)), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, Event::RowChosen(..))), "{events:?}");
    assert_eq!(selected(&ui, list).as_deref(), Some("k99"));
    ui.frame().unwrap();
    assert_eq!(ui.get(scroll).unwrap().offset(), offset);
}

#[test]
fn the_keyboard_can_reach_an_action_row_and_enter_runs_it_with_the_selection_kept() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::item("a", "One"), ListRow::action("more", "Show more")]);
    key(&mut ui, Key::Down);
    assert_eq!(chosen(&mut ui, list), ["a"]);
    key(&mut ui, Key::Down);
    assert!(chosen(&mut ui, list).is_empty());
    assert_eq!(selected(&ui, list).as_deref(), Some("a"));
    key(&mut ui, Key::Enter);
    assert!(drain(&mut ui).contains(&Event::RowActivated(list.into(), 1)));
    assert_eq!(selected(&ui, list).as_deref(), Some("a"));
}

#[test]
fn space_runs_an_action_row_too() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::action("more", "Show more")]);
    key(&mut ui, Key::Down);
    type_text(&mut ui, " ");
    assert!(drain(&mut ui).contains(&Event::RowActivated(list.into(), 0)));
}

#[test]
fn a_disclosure_toggles_by_click_and_isnt_selected() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::disclosure("d", "Group", false)]);
    click_row(&mut ui, list, "d");
    let events = drain(&mut ui);
    assert!(events.contains(&Event::RowToggled(list.into(), 0)), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, Event::RowChosen(..))));
    assert_eq!(selected(&ui, list), None);
}

#[test]
fn right_opens_and_left_closes_a_disclosure() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::disclosure("d", "Group", false)]);
    key(&mut ui, Key::Down);
    key(&mut ui, Key::Left);
    assert!(!drain(&mut ui).iter().any(|e| matches!(e, Event::RowToggled(..))), "already closed");
    key(&mut ui, Key::Right);
    assert!(drain(&mut ui).contains(&Event::RowToggled(list.into(), 0)));
    show(&mut ui, list, vec![ListRow::disclosure("d", "Group", true)]);
    key(&mut ui, Key::Right);
    assert!(!drain(&mut ui).iter().any(|e| matches!(e, Event::RowToggled(..))), "already open");
    key(&mut ui, Key::Left);
    assert!(drain(&mut ui).contains(&Event::RowToggled(list.into(), 0)));
}

#[test]
fn left_and_right_swap_when_mirrored() {
    let mut ui = open("ar");
    let list = listed(&mut ui, vec![ListRow::disclosure("d", "Group", false)]);
    key(&mut ui, Key::Down);
    key(&mut ui, Key::Right);
    assert!(!drain(&mut ui).iter().any(|e| matches!(e, Event::RowToggled(..))), "right closes, and it's closed");
    key(&mut ui, Key::Left);
    assert!(drain(&mut ui).contains(&Event::RowToggled(list.into(), 0)));
}

#[test]
fn left_and_right_with_alt_are_for_the_program() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::disclosure("d", "Group", false)]);
    key(&mut ui, Key::Down);
    let alt = Mods(Mods::ALT);
    key_with(&mut ui, Key::Right, alt);
    let events = drain(&mut ui);
    assert!(!events.contains(&Event::RowToggled(list.into(), 0)), "{events:?}");
    assert!(events.iter().any(|e| matches!(e, Event::UnhandledKey { key: Key::Right, .. })), "{events:?}");
}

#[test]
fn a_chevron_only_disclosure_toggles_at_its_chevron_and_selects_elsewhere() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::disclosure("d", "Webb", false).chevron_only(), ListRow::item("a", "Other")]);
    click_row(&mut ui, list, "a");
    drain(&mut ui);
    let rect = item(&mut ui, list, "d").rect;
    click(&mut ui, rect.x + 12, rect.y + rect.h as i32 / 2);
    later(&mut ui, 1_000_000_000);
    let events = drain(&mut ui);
    assert!(events.contains(&Event::RowToggled(list.into(), 0)), "{events:?}");
    assert_eq!(selected(&ui, list).as_deref(), Some("a"), "the selection stays");
    click(&mut ui, rect.x + 100, rect.y + rect.h as i32 / 2);
    assert_eq!(chosen(&mut ui, list), ["d"]);
    assert_eq!(selected(&ui, list).as_deref(), Some("d"));
}

#[test]
fn the_chevron_is_on_the_other_side_when_mirrored() {
    let mut ui = open("ar");
    let list = listed(&mut ui, vec![ListRow::disclosure("d", "Webb", false).chevron_only()]);
    let rect = item(&mut ui, list, "d").rect;
    click(&mut ui, rect.x + rect.w as i32 - 12, rect.y + rect.h as i32 / 2);
    assert!(drain(&mut ui).contains(&Event::RowToggled(list.into(), 0)));
}

#[test]
fn the_selection_follows_its_key_when_rows_are_replaced() {
    let mut ui = open("en");
    let list = listed(&mut ui, numbered(5));
    ui.update(list, |list, _| list.select_key("k3"));
    let mut rows = numbered(5);
    rows.reverse();
    show(&mut ui, list, rows);
    assert_eq!(ui.get(list).unwrap().selected(), Some(1));
    assert_eq!(selected(&ui, list).as_deref(), Some("k3"));
    assert!(item(&mut ui, list, "k3").state.selected);
}

#[test]
fn a_row_filtered_out_clears_the_highlight_and_it_comes_back_with_the_row() {
    let mut ui = open("en");
    let list = listed(&mut ui, numbered(3));
    ui.update(list, |list, _| list.select_key("k1"));
    show(&mut ui, list, vec![ListRow::item("k0", "Row 0")]);
    assert_eq!(selected(&ui, list), None);
    show(&mut ui, list, numbered(3));
    assert_eq!(selected(&ui, list).as_deref(), Some("k1"));
    assert!(drain(&mut ui).is_empty(), "the program did this, so nothing's raised");
}

#[test]
fn a_row_can_be_selected_before_it_arrives() {
    let mut ui = open("en");
    let list = listed(&mut ui, Vec::new());
    ui.update(list, |list, _| list.select_key("k1"));
    show(&mut ui, list, numbered(3));
    assert_eq!(selected(&ui, list).as_deref(), Some("k1"));
}

#[test]
fn only_what_can_be_selected_is() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::heading("h", "Group"), ListRow::action("a", "More")]);
    ui.update(list, |list, _| list.select_key("h"));
    assert_eq!(selected(&ui, list), None);
    ui.update(list, |list, _| list.select_key("a"));
    assert_eq!(selected(&ui, list), None);
}

#[test]
fn a_waiting_event_follows_its_row_when_rows_are_replaced() {
    let mut ui = open("en");
    let list = listed(&mut ui, numbered(4));
    ui.invoke(list.into(), Action::Choose(2));
    let mut rows = numbered(4);
    rows.insert(0, ListRow::item("new", "New"));
    ui.update(list, |list, cx| list.set_rows(cx, rows));
    let events = drain(&mut ui);
    assert!(events.contains(&Event::RowChosen(list.into(), 3)), "{events:?}");
    assert_eq!(ui.get(list).unwrap().key_of(3), Some("k2"));
}

#[test]
fn a_waiting_event_goes_if_its_row_went() {
    let mut ui = open("en");
    let list = listed(&mut ui, numbered(4));
    ui.invoke(list.into(), Action::Choose(2));
    ui.update(list, |list, cx| list.set_rows(cx, vec![ListRow::item("k0", "Row 0")]));
    assert!(!drain(&mut ui).iter().any(|e| matches!(e, Event::RowChosen(..))));
}

#[test]
fn replacing_rows_leaves_other_controls_waiting_events_alone() {
    let mut ui = open("en");
    let root = ui.root();
    let other = ui.add(root, List::new());
    let list = ui.add(root, List::new());
    show(&mut ui, other, numbered(3));
    show(&mut ui, list, numbered(3));
    ui.invoke(other.into(), Action::Choose(2));
    ui.update(list, |list, cx| list.set_rows(cx, Vec::new()));
    assert!(drain(&mut ui).contains(&Event::RowChosen(other.into(), 2)));
}

#[test]
fn the_other_button_asks_for_a_context_menu_on_the_row() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::heading("h", "Group"), ListRow::item("a", "One")]);
    let rect = item(&mut ui, list, "a").rect;
    let (x, y) = center(rect);
    ui.input(Input::SecondaryPress { x, y });
    let origin = ui.describe().into_iter().find(|i| i.id == list).unwrap().rect;
    let events = drain(&mut ui);
    let want = Event::ContextMenu { id: list.into(), row: Some(1), x: x - origin.x, y: y - origin.y };
    assert!(events.contains(&want), "{events:?}");
    assert_eq!(selected(&ui, list), None, "the selection stays");
    let (x, y) = center(item(&mut ui, list, "h").rect);
    ui.input(Input::SecondaryPress { x, y });
    assert!(drain(&mut ui).iter().any(|e| matches!(e, Event::ContextMenu { row: None, .. })), "a heading has no menu");
}

#[test]
fn what_is_at_the_top_stays_there_when_rows_are_added_above_it() {
    let mut ui = open("en");
    let (scroll, list) = in_scroll(&mut ui);
    show(&mut ui, list, numbered(200));
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 1000));
    ui.frame().unwrap();
    let top = ui.get(list).unwrap().visible_keys()[0].to_string();
    let place = item(&mut ui, list, &top).rect.y;
    let mut rows = numbered(200);
    for i in 0..30 {
        rows.insert(0, ListRow::item(format!("new{i}"), "New"));
    }
    show(&mut ui, list, rows);
    assert_eq!(ui.get(list).unwrap().visible_keys()[0], top);
    assert_eq!(item(&mut ui, list, &top).rect.y, place);
    assert!(ui.get(scroll).unwrap().offset() > 1000);
}

#[test]
fn if_the_top_row_goes_the_next_one_there_takes_its_place() {
    let mut ui = open("en");
    let (scroll, list) = in_scroll(&mut ui);
    show(&mut ui, list, numbered(200));
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 1000));
    ui.frame().unwrap();
    let keys: Vec<String> = ui.get(list).unwrap().visible_keys().iter().map(|k| k.to_string()).collect();
    let (top, next) = (keys[0].clone(), keys[1].clone());
    let place = item(&mut ui, list, &next).rect.y;
    let rows = numbered(200).into_iter().filter(|r| r.key != top).collect();
    show(&mut ui, list, rows);
    assert_eq!(item(&mut ui, list, &next).rect.y, place);
}

#[test]
fn a_list_with_none_of_its_rows_left_starts_from_its_top() {
    let mut ui = open("en");
    let (scroll, list) = in_scroll(&mut ui);
    show(&mut ui, list, numbered(200));
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 1000));
    ui.frame().unwrap();
    let rows = (0..200).map(|i| ListRow::item(format!("other{i}"), "Other")).collect();
    show(&mut ui, list, rows);
    assert_eq!(ui.get(scroll).unwrap().offset(), 0);
}

#[test]
fn a_list_at_its_top_stays_at_its_top_as_rows_arrive_above() {
    let mut ui = open("en");
    let (scroll, list) = in_scroll(&mut ui);
    show(&mut ui, list, numbered(50));
    let mut rows = numbered(50);
    rows.insert(0, ListRow::item("new", "New"));
    show(&mut ui, list, rows);
    assert_eq!(ui.get(scroll).unwrap().offset(), 0);
    assert_eq!(ui.get(list).unwrap().visible_keys()[0], "new");
}

#[test]
fn keys_bring_the_row_they_reach_into_view() {
    let mut ui = open("en");
    let list = listed(&mut ui, numbered(200));
    key(&mut ui, Key::End);
    ui.frame().unwrap();
    assert!(ui.get(list).unwrap().visible_keys().contains(&"k199"));
    let rect = item(&mut ui, list, "k199").rect;
    assert!(rect.y + rect.h as i32 <= HEIGHT as i32, "all of it shows: {rect:?}");
    key(&mut ui, Key::Home);
    ui.frame().unwrap();
    assert_eq!(ui.get(list).unwrap().visible_keys()[0], "k0");
}

#[test]
fn ensure_visible_brings_a_row_into_view_by_key() {
    let mut ui = open("en");
    let (scroll, list) = in_scroll(&mut ui);
    show(&mut ui, list, numbered(200));
    ui.update(list, |list, cx| list.ensure_visible(cx, "k150"));
    ui.frame().unwrap();
    assert!(ui.get(list).unwrap().visible_keys().contains(&"k150"));
    let offset = ui.get(scroll).unwrap().offset();
    ui.update(list, |list, cx| list.ensure_visible(cx, "k150"));
    ui.frame().unwrap();
    assert_eq!(ui.get(scroll).unwrap().offset(), offset, "already there, so nothing moves");
}

#[test]
fn ensure_visible_works_for_rows_just_set() {
    let mut ui = open("en");
    let (_, list) = in_scroll(&mut ui);
    ui.frame().unwrap();
    ui.update(list, |list, cx| {
        list.set_rows(cx, numbered(200));
        list.ensure_visible(cx, "k150");
    });
    ui.frame().unwrap();
    assert!(ui.get(list).unwrap().visible_keys().contains(&"k150"));
}

#[test]
fn visible_keys_are_the_rows_showing_and_none_when_hidden() {
    let mut ui = open("en");
    let (scroll, list) = in_scroll(&mut ui);
    show(&mut ui, list, numbered(200));
    let keys = ui.get(list).unwrap().visible_keys().len();
    assert!(keys > 5 && keys < 40, "{keys}");
    assert_eq!(ui.get(list).unwrap().visible_keys()[0], "k0");
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 2000));
    ui.frame().unwrap();
    assert_ne!(ui.get(list).unwrap().visible_keys()[0], "k0");
    ui.set_visible(scroll, false);
    ui.frame().unwrap();
    assert!(ui.get(list).unwrap().visible_keys().is_empty());
}

#[test]
fn only_rows_that_show_are_shaped() {
    let mut ui = open("en");
    let (scroll, list) = in_scroll(&mut ui);
    show(&mut ui, list, numbered(2000));
    let first = ui.get(list).unwrap().shaped();
    assert!(first > 5 && first < 40, "{first}");
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 5000));
    ui.frame().unwrap();
    let more = ui.get(list).unwrap().shaped();
    assert!(more > first && more < first * 3, "{more}");
}

#[test]
fn what_is_already_shaped_stays_when_rows_are_replaced() {
    let mut ui = open("en");
    let (_, list) = in_scroll(&mut ui);
    show(&mut ui, list, numbered(2000));
    let first = ui.get(list).unwrap().shaped();
    let mut rows = numbered(2000);
    rows[1].title = String::from("Changed");
    show(&mut ui, list, rows);
    assert_eq!(ui.get(list).unwrap().shaped(), first);
    assert_eq!(item(&mut ui, list, "k1").name, "Changed");
}

/// What a long list costs. Rerun with
/// `cargo test --release -p oscar-ui-gallery --test list long_list_cost -- --nocapture --ignored`.
/// On an M3 Ultra, in milliseconds: the first `set_rows` and frame 1.68, against 30.8 for the list that
/// shaped every row (with less in each row); one row changing 0.53 for `set_rows` and 0.75 with its
/// frame, against 1.21 and 1.50; a resize 0.21, against 0.22. The target has no such processor, and
/// TOOLKIT.md's label timings suggest about ten times these.
#[test]
#[ignore = "prints what a long list costs"]
fn long_list_cost() {
    let row = |i: usize, title: &str| {
        let detail = RichLine::new().push("project", Some(0x336699)).push(" · machine · Claude · Thinking", None);
        ListRow::item(format!("session-{i:08}"), format!("#{i} {title}")).mark(Mark::Dot(0x2255aa)).trailing("5m").detail(detail)
    };
    let rows = |changed: usize, title: &str| -> Vec<ListRow> {
        (0..2000).map(|i| row(i, if i == changed { title } else { "Fix the display stalling when a command finishes" })).collect()
    };
    let median = |mut samples: Vec<f64>| {
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    };
    let ms = |from: Instant| from.elapsed().as_secs_f64() * 1000.0;
    let mut first = Vec::new();
    let mut one_call = Vec::new();
    let mut one_frame = Vec::new();
    let mut same_call = Vec::new();
    let mut wheel = Vec::new();
    let mut resize = Vec::new();
    let mut all_shaped = Vec::new();
    for round in 0..15 {
        let mut ui = open("en");
        let (scroll, list) = in_scroll(&mut ui);
        ui.frame().unwrap();
        let start = Instant::now();
        let fresh = rows(usize::MAX, "");
        ui.update(list, |list, cx| list.set_rows(cx, fresh));
        ui.frame().unwrap();
        first.push(ms(start));
        // One row in view changes, as a live event does.
        let changed = rows(3, "Fix something else entirely");
        let start = Instant::now();
        ui.update(list, |list, cx| list.set_rows(cx, changed));
        one_call.push(ms(start));
        ui.frame().unwrap();
        one_frame.push(ms(start));
        let same = rows(3, "Fix something else entirely");
        let start = Instant::now();
        ui.update(list, |list, cx| list.set_rows(cx, same));
        same_call.push(ms(start));
        ui.frame().unwrap();
        // A notch of the wheel into rows not yet shaped.
        let start = Instant::now();
        ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, 3000 + round * 400));
        ui.frame().unwrap();
        wheel.push(ms(start));
        let start = Instant::now();
        ui.backend_mut().pending.push_back(BackendEvent::Resize { width: WIDTH - 40, height: HEIGHT });
        drain(&mut ui);
        resize.push(ms(start));
        // What shaping every row up front would have cost, by scrolling through them.
        if round == 0 {
            let start = Instant::now();
            let mut offset = 0;
            while offset < ui.get(scroll).unwrap().offset() + 100_000 && ui.get(list).unwrap().shaped() < 2000 {
                offset += HEIGHT;
                ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, offset));
                ui.frame().unwrap();
            }
            all_shaped.push(ms(start));
        }
    }
    println!("2000 rows of title, dot, age and colored detail, median of 15 (ms):");
    println!("  first set_rows and frame     {:.2}", median(first));
    println!("  one row changes: set_rows    {:.2}, and frame {:.2}", median(one_call), median(one_frame));
    println!("  nothing changes: set_rows    {:.2}", median(same_call));
    println!("  scroll to unshaped rows      {:.2}", median(wheel));
    println!("  resize                       {:.2}", median(resize));
    println!("  scrolling through all of it, shaping each row once and drawing each view: {:.2}", all_shaped[0]);
}

#[test]
fn a_long_title_wraps_to_its_limit() {
    let long = "A title long enough that it has to wrap at least once in a window of this width, and then a good deal more so that it needs three lines at least, whatever the font's widths are.";
    let mut ui = open("en");
    let list = listed(&mut ui, vec![
        ListRow::item("one", long),
        ListRow::item("two", long).title_lines(2),
        ListRow::item("free", long).title_lines(0),
    ]);
    let one = item(&mut ui, list, "one").rect.h;
    let two = item(&mut ui, list, "two").rect.h;
    let free = item(&mut ui, list, "free").rect.h;
    assert!(two > one, "{one} {two}");
    assert!(free > two, "{two} {free}");
}

#[test]
fn a_short_title_needs_only_its_own_line_whatever_its_limit() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![
        ListRow::item("one", "Short"),
        ListRow::item("two", "Short").title_lines(2),
        ListRow::item("free", "Short").title_lines(0),
    ]);
    let one = item(&mut ui, list, "one").rect.h;
    assert_eq!(item(&mut ui, list, "two").rect.h, one);
    assert_eq!(item(&mut ui, list, "free").rect.h, one);
}

#[test]
fn rows_wrap_again_at_a_new_width() {
    let long = "Words that fill the width of this window and then some more words, so that a narrower one needs more lines to hold them all, and a good deal more.";
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::item("free", long).title_lines(0)]);
    let wide = item(&mut ui, list, "free").rect.h;
    ui.backend_mut().pending.push_back(BackendEvent::Resize { width: 200, height: HEIGHT });
    drain(&mut ui);
    let narrow = item(&mut ui, list, "free").rect;
    assert!(narrow.h > wide, "{wide} {narrow:?}");
    assert!(narrow.w < 200);
}

#[test]
fn detail_lines_limit_how_much_detail_shows() {
    let long = "Detail long enough that it has to wrap at least once in a window of this width, and then a good deal more so that it can't be mistaken for one line, whatever the widths are in this font.";
    let mut ui = open("en");
    let list = listed(&mut ui, vec![
        ListRow::item("none", "T"),
        ListRow::item("one", "T").detail(long),
        ListRow::item("two", "T").detail(long).detail_lines(2),
        ListRow::item("free", "T").detail(long).detail_lines(0),
        ListRow::item("lines", "T").detail("a").detail("b").detail("c").detail_lines(2),
    ]);
    let h = |ui: &mut Ui<Headless>, key| item(ui, list, key).rect.h;
    let (none, one, two, free) = (h(&mut ui, "none"), h(&mut ui, "one"), h(&mut ui, "two"), h(&mut ui, "free"));
    assert!(none < one && one < two && two < free, "{none} {one} {two} {free}");
    assert_eq!(h(&mut ui, "lines"), two, "two lines, however they're made up");
}

#[test]
fn a_row_with_an_icon_is_tall_enough_for_it() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::item("a", "x").mark(Mark::Icon(Icon([0xffff; 16]), 0x123456))]);
    assert!(item(&mut ui, list, "a").rect.h >= 16);
}

#[test]
fn semantics_say_what_each_row_is_without_parsing_anything() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![
        ListRow::heading("h", "Group"),
        ListRow::item("a", "One"),
        ListRow::disclosure("open", "Open", true),
        ListRow::disclosure("closed", "Closed", false),
        ListRow::action("more", "More"),
        ListRow::message("m", "Nothing"),
    ]);
    ui.update(list, |list, _| list.select_key("a"));
    let info = ui.find(Role::List, "File name").expect("found by its label");
    assert_eq!(info.value, "One");
    let got: Vec<(Role, &str, &str, bool, bool, bool)> = info
        .items
        .iter()
        .map(|i| (i.role, i.name.as_str(), i.value.as_str(), i.state.selected, i.state.expanded, i.enabled))
        .collect();
    assert_eq!(got, [
        (Role::Heading, "Group", "h", false, false, false),
        (Role::ListItem, "One", "a", true, false, true),
        (Role::Disclosure, "Open", "open", false, true, true),
        (Role::Disclosure, "Closed", "closed", false, false, true),
        (Role::Button, "More", "more", false, false, true),
        (Role::Label, "Nothing", "m", false, false, false),
    ]);
    // Rectangles are in the window, stacked.
    let (a, b) = (info.items[0].rect, info.items[1].rect);
    assert_eq!(a.y + a.h as i32, b.y);
    assert_eq!(a.x, info.rect.x);
}

#[test]
fn rows_can_be_chosen_toggled_and_used_as_assistive_technology_would() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![
        ListRow::item("a", "One"),
        ListRow::disclosure("d", "Group", false),
        ListRow::action("more", "More"),
        ListRow::heading("h", "Heading"),
    ]);
    ui.invoke(list.into(), Action::Choose(0));
    ui.invoke(list.into(), Action::ToggleRow(1));
    ui.invoke(list.into(), Action::ActivateRow(2));
    // None of these do anything.
    ui.invoke(list.into(), Action::ActivateRow(3));
    ui.invoke(list.into(), Action::ToggleRow(0));
    ui.invoke(list.into(), Action::Choose(99));
    let id = list.into();
    assert_eq!(drain(&mut ui), [Event::RowChosen(id, 0), Event::RowToggled(id, 1), Event::RowActivated(id, 2)]);
}

#[test]
fn typing_finds_a_row_by_its_title_whatever_the_case() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::item("a", "Apple"), ListRow::item("b", "Banana"), ListRow::heading("h", "Cherries"), ListRow::item("c", "cherry")]);
    type_text(&mut ui, "c");
    assert_eq!(chosen(&mut ui, list), ["c"], "not the heading");
    later(&mut ui, 2_000_000_000);
    drain(&mut ui);
    type_text(&mut ui, "B");
    assert_eq!(chosen(&mut ui, list), ["b"]);
}

#[test]
fn more_letters_narrow_it_down_and_a_pause_starts_over() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::item("a", "Apple"), ListRow::item("b", "Apricot"), ListRow::item("c", "Banana")]);
    type_text(&mut ui, "a");
    assert_eq!(chosen(&mut ui, list), ["a"]);
    type_text(&mut ui, "p");
    assert!(chosen(&mut ui, list).is_empty(), "still fits");
    type_text(&mut ui, "r");
    assert_eq!(chosen(&mut ui, list), ["b"]);
    later(&mut ui, 2_000_000_000);
    drain(&mut ui);
    type_text(&mut ui, "b");
    assert_eq!(chosen(&mut ui, list), ["c"]);
}

#[test]
fn the_same_letter_again_goes_on_to_the_next_row_it_starts() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::item("a", "Apple"), ListRow::item("x", "Pear"), ListRow::item("b", "Apricot")]);
    type_text(&mut ui, "a");
    assert_eq!(chosen(&mut ui, list), ["a"]);
    type_text(&mut ui, "a");
    assert_eq!(chosen(&mut ui, list), ["b"]);
    type_text(&mut ui, "a");
    assert_eq!(chosen(&mut ui, list), ["a"], "and round");
}

#[test]
fn a_letter_no_row_starts_goes_to_the_program() {
    let mut ui = open("en");
    let _ = listed(&mut ui, vec![ListRow::item("a", "Apple")]);
    type_text(&mut ui, "z");
    assert!(drain(&mut ui).iter().any(|e| matches!(e, Event::UnhandledKey { key: Key::Character('z'), .. })));
}

#[test]
fn without_type_ahead_every_letter_goes_to_the_program() {
    let mut ui = open("en");
    let root = ui.root();
    let list = ui.add(root, List::new().without_type_ahead());
    show(&mut ui, list, vec![ListRow::item("j", "Jump")]);
    ui.focus(list);
    type_text(&mut ui, "j");
    let events = drain(&mut ui);
    assert!(events.iter().any(|e| matches!(e, Event::UnhandledKey { key: Key::Character('j'), .. })), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, Event::RowChosen(..))));
}

#[test]
fn a_row_says_its_tooltip_when_the_pointer_rests_on_it() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![
        ListRow::item("a", "One").tooltip("About one"),
        ListRow::item("b", "Two").tooltip("About two"),
        ListRow::item("c", "Three"),
    ]);
    let rest = |ui: &mut Ui<Headless>, x: i32, y: i32| {
        ui.input(Input::Pointer { x, y, down: false });
        ui.backend_mut().clock += 700_000_000;
        drain(ui);
    };
    let a = item(&mut ui, list, "a").rect;
    let (x, y) = center(a);
    rest(&mut ui, x, y);
    assert_eq!(ui.tooltip(), Some("About one"));
    let (x2, y2) = center(item(&mut ui, list, "b").rect);
    ui.input(Input::Pointer { x: x2, y: y2, down: false });
    assert_eq!(ui.tooltip(), None, "another row, so it waits again");
    ui.backend_mut().clock += 700_000_000;
    drain(&mut ui);
    assert_eq!(ui.tooltip(), Some("About two"));
    let (x3, y3) = center(item(&mut ui, list, "c").rect);
    rest(&mut ui, x3, y3);
    assert_eq!(ui.tooltip(), None, "that row has nothing to say");
}

#[test]
fn a_rows_tooltip_goes_under_the_row_not_the_list() {
    let mut ui = open("en");
    let list = listed(&mut ui, numbered(3).into_iter().map(|r| r.tooltip("Tip")).collect());
    let rect = item(&mut ui, list, "k0").rect;
    let (x, y) = center(rect);
    ui.input(Input::Pointer { x, y, down: false });
    ui.backend_mut().clock += 700_000_000;
    drain(&mut ui);
    assert_eq!(ui.tooltip(), Some("Tip"));
    // The tip's color starts just under the row.
    assert!(color_at(&ui, rect.y + rect.h as i32 + 5, ui.theme().tooltip).is_some());
    assert!(color_at(&ui, HEIGHT as i32 - 2, ui.theme().tooltip).is_none());
}

#[test]
fn marks_badges_and_trailing_text_sit_at_their_ends_and_mirror() {
    const DOT: u32 = 0xaa1122;
    for (locale, mirrored) in [("en", false), ("ar", true)] {
        let mut ui = open(locale);
        let list = listed(&mut ui, vec![ListRow::item("a", "Title").mark(Mark::Dot(DOT)).badge(12).trailing("5m")]);
        ui.frame().unwrap();
        let rect = item(&mut ui, list, "a").rect;
        let dot = color_in(&ui, rect, DOT).expect("dot");
        let badge = color_in(&ui, rect, ui.theme().accent).expect("badge");
        let half = rect.x + rect.w as i32 / 2;
        if mirrored {
            assert!(dot > half && badge < half, "{dot} {badge}");
        } else {
            assert!(dot < half && badge > half, "{dot} {badge}");
        }
    }
}

#[test]
fn depth_indents_from_the_start_edge_and_stops_growing() {
    const DOT: u32 = 0xaa1122;
    let dot_at = |locale: &str, depth: u8| {
        let mut ui = open(locale);
        let list = listed(&mut ui, vec![ListRow::item("a", "Title").mark(Mark::Dot(DOT)).depth(depth)]);
        ui.frame().unwrap();
        let rect = item(&mut ui, list, "a").rect;
        color_in(&ui, rect, DOT).expect("dot")
    };
    assert_eq!(dot_at("en", 2) - dot_at("en", 0), 32);
    assert_eq!(dot_at("en", 8), dot_at("en", 200));
    assert_eq!(dot_at("ar", 0) - dot_at("ar", 2), 32);
}

#[test]
fn a_badge_grows_with_its_digits() {
    let width_of = |count: u32| {
        let mut ui = open("en");
        let list = listed(&mut ui, vec![ListRow::item("a", "T").badge(count)]);
        ui.frame().unwrap();
        let y = item(&mut ui, list, "a").rect.y + 10;
        let accent = ui.theme().accent;
        let line_start = y as usize * ui.canvas().width() as usize;
        let line = &ui.canvas().pixels()[line_start..line_start + ui.canvas().width() as usize];
        line.iter().filter(|p| **p == accent).count()
    };
    assert!(width_of(12345) > width_of(1));
}

#[test]
fn detail_can_have_colored_parts() {
    const RED: u32 = 0xee0000;
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::item("a", "T").detail(RichLine::new().push("WWWW", Some(RED)).push(" rest", None))]);
    ui.frame().unwrap();
    let rect = item(&mut ui, list, "a").rect;
    let found = (rect.y..rect.y + rect.h as i32).any(|y| color_at(&ui, y, RED).is_some());
    assert!(found);
}

#[test]
fn a_selected_row_takes_the_highlight_and_a_bold_title_takes_more_ink() {
    let mut ui = open("en");
    let list = listed(&mut ui, vec![ListRow::item("a", "Title words"), ListRow::item("b", "Title words").bold()]);
    ui.frame().unwrap();
    let ink_in = |ui: &mut Ui<Headless>, key: &str| {
        let rect = item(ui, list, key).rect;
        let width = ui.canvas().width() as i32;
        let dark = |p: u32| (p & 0xff) < 0x80;
        let pixels = ui.canvas().pixels();
        let mut count = 0;
        for y in rect.y..rect.y + rect.h as i32 {
            for x in rect.x..rect.x + rect.w as i32 {
                if dark(pixels[(y * width + x) as usize]) {
                    count += 1;
                }
            }
        }
        count
    };
    assert!(ink_in(&mut ui, "b") > ink_in(&mut ui, "a"));
    ui.update(list, |list, _| list.select_key("a"));
    ui.frame().unwrap();
    let rect = item(&mut ui, list, "a").rect;
    let width = ui.canvas().width() as i32;
    let pixel = ui.canvas().pixels()[((rect.y + 2) * width + rect.x + rect.w as i32 - 3) as usize];
    assert_eq!(pixel, ui.theme().selection);
}

#[test]
fn a_latin_title_starts_at_the_start_of_a_mirrored_row() {
    let mut ui = open("ar");
    let (_, list) = in_scroll(&mut ui);
    show(&mut ui, list, vec![ListRow::item("a", "Hi")]);
    let rect = item(&mut ui, list, "a").rect;
    let width = ui.canvas().width() as i32;
    let pixels = ui.canvas().pixels();
    let face = ui.theme().face;
    let middle = rect.x + rect.w as i32 / 2;
    let inked = |from: i32, to: i32| (rect.y..rect.y + rect.h as i32).any(|y| (from..to).any(|x| pixels[(y * width + x) as usize] != face));
    assert!(inked(middle, rect.x + rect.w as i32) && !inked(rect.x, middle));
}

#[test]
fn an_arabic_title_starts_at_the_start_of_a_row_that_isnt_mirrored() {
    let mut ui = open("en");
    let (_, list) = in_scroll(&mut ui);
    show(&mut ui, list, vec![ListRow::item("a", "مرحبا")]);
    let rect = item(&mut ui, list, "a").rect;
    let width = ui.canvas().width() as i32;
    let pixels = ui.canvas().pixels();
    let face = ui.theme().face;
    let middle = rect.x + rect.w as i32 / 2;
    let inked = |from: i32, to: i32| (rect.y..rect.y + rect.h as i32).any(|y| (from..to).any(|x| pixels[(y * width + x) as usize] != face));
    assert!(inked(rect.x, middle) && !inked(middle, rect.x + rect.w as i32));
}

#[test]
fn a_list_with_no_scroll_around_it_shapes_what_it_has_room_for_and_grows_to_fit() {
    let mut ui = open("en");
    let root = ui.root();
    let column = ui.add(root, Column::new());
    let list = ui.add(column, List::new());
    let long = "Words that fill the width of this window and then some more words, so that it takes a good many lines to hold them all, and then a good deal more besides that.";
    show(&mut ui, list, vec![ListRow::item("a", long).title_lines(0), ListRow::item("b", "Short")]);
    let (a, b) = (item(&mut ui, list, "a").rect, item(&mut ui, list, "b").rect);
    assert!(a.h > b.h);
    let info = ui.describe().into_iter().find(|i| i.id == list).unwrap();
    assert_eq!(info.rect.h, a.h + b.h);
}

#[test]
fn a_list_survives_having_nothing_duplicates_and_hostile_text() {
    let mut ui = open("en");
    let list = listed(&mut ui, Vec::new());
    key(&mut ui, Key::Down);
    key(&mut ui, Key::Home);
    type_text(&mut ui, "a");
    click(&mut ui, 10, 10);
    ui.invoke(list.into(), Action::Choose(0));
    show(&mut ui, list, vec![
        ListRow::item("same", "First"),
        ListRow::item("same", "Second"),
        ListRow::item("evil", "photo\u{202e}gpj.exe\u{7}\n\u{fffe}").detail("a\u{0}b").trailing("\u{202e}x").tooltip("\u{7}"),
        ListRow::item("empty", ""),
    ]);
    show(&mut ui, list, vec![ListRow::item("same", "First"), ListRow::item("same", "Second")]);
    assert_eq!(items(&mut ui, list).len(), 2);
    drain(&mut ui);
}

#[test]
fn a_list_works_at_double_scale() {
    let options = oscar_ui::UiOptions {
        width: WIDTH * 2,
        height: HEIGHT * 2,
        scale: Scale::whole(2),
        text: harness::text(),
        intl: oscar_intl::Intl::new(&["en"]),
    };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let long = "A title long enough that it has to wrap at least once in a window of this width, and then a good deal more besides.";
    let list = listed(&mut ui, vec![ListRow::item("a", long).title_lines(2).badge(3).trailing("5m"), ListRow::item("b", "Short")]);
    ui.frame().unwrap();
    let (a, b) = (item(&mut ui, list, "a").rect, item(&mut ui, list, "b").rect);
    assert!(a.h > b.h && a.w <= WIDTH);
    let (x, y) = center(b);
    click(&mut ui, x * 2, y * 2);
    assert_eq!(chosen(&mut ui, list), ["b"]);
}

#[test]
fn a_press_after_rows_changed_goes_to_what_is_there_now() {
    let mut ui = open("en");
    let list = listed(&mut ui, numbered(3));
    let (x, y) = center(item(&mut ui, list, "k1").rect);
    // No frame between the change and the press.
    let rows = vec![ListRow::item("new", "New"), ListRow::item("other", "Other"), ListRow::item("k2", "Row 2")];
    ui.update(list, |list, cx| list.set_rows(cx, rows));
    click(&mut ui, x, y);
    assert_eq!(chosen(&mut ui, list), ["other"]);
}

#[test]
fn going_to_the_end_of_rows_taller_than_guessed_gets_all_the_way_there() {
    let long = "Words that fill the width of this window and then some more words, so that it takes a good many lines to hold them all, and then a good deal more besides that.";
    let mut ui = open("en");
    let (_, list) = in_scroll(&mut ui);
    let rows = (0..300).map(|i| ListRow::item(format!("k{i}"), long).title_lines(0)).collect();
    show(&mut ui, list, rows);
    ui.focus(list);
    key(&mut ui, Key::End);
    ui.frame().unwrap();
    let last = item(&mut ui, list, "k299").rect;
    assert!(last.y >= 0 && last.y + last.h as i32 <= HEIGHT as i32, "{last:?}");
}

#[test]
fn scrolling_up_into_rows_taller_than_guessed_keeps_what_shows_in_place() {
    let long = "Words that fill the width of this window and then some more words, so that it takes a good many lines to hold them all, and then a good deal more besides that.";
    let mut ui = open("en");
    let (scroll, list) = in_scroll(&mut ui);
    let rows = (0..300).map(|i| ListRow::item(format!("k{i}"), long).title_lines(0)).collect();
    show(&mut ui, list, rows);
    ui.update(list, |list, cx| list.ensure_visible(cx, "k200"));
    ui.frame().unwrap();
    let place = item(&mut ui, list, "k200").rect.y;
    let offset = ui.get(scroll).unwrap().offset();
    // Up a little: a row comes in at the top, gets its real height, and what was showing doesn't move
    // by more than the scroll did.
    ui.update(scroll, |scroll, cx| scroll.scroll_to(cx, offset - 10));
    ui.frame().unwrap();
    assert_eq!(item(&mut ui, list, "k200").rect.y, place + 10);
}

#[test]
fn a_row_with_no_dot_can_line_up_with_those_that_have_one() {
    let mut ui = open("en");
    const DOT: u32 = 0x2255aa;
    let list = listed(&mut ui, vec![
        ListRow::item("dot", "Title").mark(Mark::Dot(DOT)),
        ListRow::item("room", "Title").mark(Mark::NoDot),
        ListRow::item("none", "Title"),
    ]);
    let ink = ui.theme().ink;
    let rect = |ui: &mut Ui<Headless>, key: &str| item(ui, list, key).rect;
    let first_ink = |ui: &mut Ui<Headless>, key: &str| {
        let rect = rect(ui, key);
        (0..rect.h as i32).filter_map(|down| color_at(ui, rect.y + down, ink)).min()
    };
    assert_eq!(first_ink(&mut ui, "dot"), first_ink(&mut ui, "room"), "the same start");
    assert!(first_ink(&mut ui, "none") < first_ink(&mut ui, "room"), "and it's more than none");
    let room = rect(&mut ui, "room");
    assert!((0..room.h as i32).all(|down| color_at(&ui, room.y + down, DOT).is_none()), "with nothing in it");
}

/// Where a row's text starts, as what's drawn says: the first ink past its marks.
fn text_start(ui: &mut Ui<Headless>, list: Id<List>, key: &str) -> i32 {
    ui.frame().unwrap();
    let row = item(ui, list, key).rect;
    let width = ui.canvas().width() as i32;
    let pixels = ui.canvas().pixels();
    let y_range = row.y..row.y + row.h as i32;
    let paper = pixels[(row.y * width + row.x + row.w as i32 - 1) as usize];
    let inked = |x: i32| y_range.clone().any(|y| pixels[(y * width + x) as usize] != paper);
    (row.x..row.x + row.w as i32).find(|x| inked(*x)).unwrap()
}

#[test]
fn rows_can_keep_room_for_what_they_do_not_have_so_their_titles_line_up() {
    let mut ui = open("en");
    let dot = Mark::Dot(0xff0000);
    let rows = vec![
        ListRow::disclosure("a", "M", false).chevron_only().mark(dot),
        ListRow::item("b", "M").chevron_room().mark(Mark::NoDot),
        ListRow::item("c", "M").chevron_room().mark(dot),
        ListRow::item("d", "M"),
    ];
    let (_, list) = in_scroll(&mut ui);
    show(&mut ui, list, rows);
    let no_dot = text_start(&mut ui, list, "b");
    // What's before the title of the others is the chevron or the dot.
    assert!(text_start(&mut ui, list, "a") < no_dot);
    assert!(text_start(&mut ui, list, "c") < no_dot);
    assert_eq!(no_dot, text_start(&mut ui, list, "d") + 14 + 8 + 4, "after the chevron's room and the dot's");
}

#[test]
fn a_list_for_getting_around_says_so() {
    let mut ui = open("en");
    let root = ui.root();
    let list = ui.add(root, List::new().label(m::name()).navigation());
    assert!(ui.describe().iter().any(|i| i.id == list && i.role == Role::Navigation));
}

#[test]
fn a_list_says_whether_the_keyboard_chose_its_row() {
    let mut ui = open("en");
    let list = listed(&mut ui, numbered(3));
    key(&mut ui, Key::Down);
    assert!(ui.get(list).unwrap().chosen_by_key());
    click_row(&mut ui, list, "k2");
    assert!(!ui.get(list).unwrap().chosen_by_key());
    key(&mut ui, Key::Up);
    assert!(ui.get(list).unwrap().chosen_by_key());
    ui.invoke(list.into(), Action::Choose(2));
    assert!(!ui.get(list).unwrap().chosen_by_key(), "Choose stands for a click");
}

#[test]
fn a_scroll_can_go_somewhere_that_only_new_rows_make_room_for() {
    let mut ui = open("en");
    let (scroll, list) = in_scroll(&mut ui);
    show(&mut ui, list, numbered(3));
    ui.update(list, |list, cx| list.set_rows(cx, numbered(500)));
    ui.update(scroll, |scroll, cx| scroll.scroll_to_when_placed(cx, 2000));
    ui.frame().unwrap();
    assert_eq!(ui.get(scroll).unwrap().offset(), 2000);
}

#[test]
fn rows_in_the_users_scripts_are_one_height_and_only_a_taller_one_grows() {
    let rows = || vec![ListRow::item("latin", "report.txt"), ListRow::item("arabic", "مرحبا بالعالم.txt"), ListRow::item("more", "notes.md")];
    let heights = |ui: &mut Ui<Headless>| -> Vec<u32> {
        let info = ui.describe().into_iter().find(|i| i.role == Role::List).unwrap();
        info.items.iter().map(|item| item.rect.h).collect()
    };
    let mut ui = open("ar");
    listed(&mut ui, rows());
    let arabic = heights(&mut ui);
    assert!(arabic[0] == arabic[1] && arabic[1] == arabic[2], "{arabic:?}");
    // Nothing has to settle: the height it guessed for a row is the height it has.
    let total: u32 = arabic.iter().sum();
    let list = ui.describe().into_iter().find(|i| i.role == Role::List).unwrap();
    assert_eq!(list.rect.h, total);

    let mut ui = open("en");
    listed(&mut ui, rows());
    let latin = heights(&mut ui);
    assert_eq!(latin[0], latin[2]);
    assert!(latin[1] > latin[0], "{latin:?}: text taller than the strut grows the line rather than clipping it");
    assert_eq!(latin[1], arabic[1]);
}

/// A list told the least a row is gives a short row that much — and gives a row that's already
/// taller nothing, because it was never short. This is for a list a thumb is aimed at (Rag's
/// 1.13), where a row of two lines of text is a row a finger misses.
#[test]
fn a_row_told_its_least_height_is_that_tall_and_a_taller_row_is_left_as_it_is() {
    let rows = || {
        let long = "a long title that wraps over more than one line ".repeat(6);
        vec![ListRow::item("short", "One"), ListRow::item("tall", "Two").detail(long).detail_lines(0)]
    };
    let heights = |least: u32| -> Vec<u32> {
        let mut ui = open("en");
        let scroll = ui.add(ui.root(), Scroll::new());
        ui.set_flex(scroll, 1);
        let list = ui.add(scroll, List::new().label(m::name()).row_least(least));
        show(&mut ui, list, rows());
        let list = ui.describe().into_iter().find(|i| i.role == Role::List).unwrap();
        list.items.iter().map(|item| item.rect.h).collect()
    };

    let plain = heights(0);
    let thumb = heights(56);
    assert!(plain[0] < 56, "the point of the test: {plain:?} was already tall enough");
    assert_eq!(thumb[0], 56, "a short row is given the room it was asked for");
    assert_eq!(thumb[1], plain[1], "a row with more in it is as tall as its content, not less");
}
