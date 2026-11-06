//! Places in a document: where its sections are, what's at the top of the view and going back to it.
mod harness;
use harness::{center, click, drain, key, key_with, open};
use oscar_ui::{
    Event, Headless, Id, Input, Key, Role, Ui,
    widgets::{Activated, Block, Document, Picture, Scroll, Section},
};
use oscar_ui_gallery::HEIGHT;
use std::sync::Arc;

fn section(key: &str, blocks: usize) -> Section {
    let blocks = (0..blocks).map(|i| Block::plain(format!("{key} block {i}"))).collect();
    Section { key: key.into(), blocks }
}
fn opened(ui: &mut Ui<Headless>, sections: Vec<Section>) -> (Id<Scroll>, Id<Document>) {
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new());
    ui.set_flex(scroll, 1);
    let document = ui.add(scroll, Document::new());
    ui.update(document, |d, _| d.set_sections(sections));
    ui.frame().unwrap();
    (scroll, document)
}
fn many(count: usize) -> Vec<Section> {
    (0..count).map(|i| section(&format!("s{i}"), 3)).collect()
}
fn picture() -> Arc<Picture> {
    Arc::new(Picture::new(40, 30, vec![0x336699; 40 * 30]).unwrap())
}

#[test]
fn section_rect_is_in_the_documents_heights_and_says_nothing_of_a_stranger() {
    let mut ui = open("en");
    let (scroll, document) = opened(&mut ui, many(40));
    let a = ui.get(document).unwrap().section_rect("s0").unwrap();
    let b = ui.get(document).unwrap().section_rect("s1").unwrap();
    assert!(a.h > 0 && b.y >= a.y + a.h as i32);
    // Scrolling doesn't change it.
    let far = ui.get(document).unwrap().section_rect("s30").unwrap();
    ui.update(scroll, |s, cx| s.scroll_to(cx, 500));
    ui.frame().unwrap();
    assert_eq!(ui.get(document).unwrap().section_rect("s30"), Some(far));
    assert_eq!(ui.get(document).unwrap().section_rect("nothing"), None);
}

#[test]
fn first_visible_says_what_is_at_the_top_of_the_view_and_how_far_into_it() {
    let mut ui = open("en");
    let (scroll, document) = opened(&mut ui, many(40));
    let first = ui.get(document).unwrap().first_visible().unwrap();
    assert_eq!((first.key.as_str(), first.offset), ("s0", 0));
    let rect = ui.get(document).unwrap().section_rect("s10").unwrap();
    ui.update(scroll, |s, cx| s.scroll_to(cx, rect.y as u32 + 7));
    ui.frame().unwrap();
    let place = ui.get(document).unwrap().first_visible().unwrap();
    assert_eq!((place.key.as_str(), place.offset), ("s10", 7));
}

#[test]
fn an_empty_document_has_no_first_section() {
    let mut ui = open("en");
    let (_, document) = opened(&mut ui, Vec::new());
    assert_eq!(ui.get(document).unwrap().first_visible(), None);
}

#[test]
fn a_place_can_be_gone_back_to_after_sections_above_it_change() {
    let mut ui = open("en");
    let (scroll, document) = opened(&mut ui, many(40));
    let rect = ui.get(document).unwrap().section_rect("s10").unwrap();
    ui.update(scroll, |s, cx| s.scroll_to(cx, rect.y as u32 + 7));
    ui.frame().unwrap();
    let place = ui.get(document).unwrap().first_visible().unwrap();
    // Away, the rows above it grow, and back.
    ui.update(scroll, |s, cx| s.scroll_to(cx, 0));
    ui.update(document, |d, _| d.set_section(section("s1", 30)));
    ui.frame().unwrap();
    ui.update(document, |d, cx| d.scroll_to_place(cx, &place));
    ui.frame().unwrap();
    assert_eq!(ui.get(document).unwrap().first_visible(), Some(place));
}

#[test]
fn scroll_to_section_puts_its_top_at_the_top_of_the_view() {
    let mut ui = open("en");
    let (scroll, document) = opened(&mut ui, many(40));
    ui.update(document, |d, cx| d.scroll_to_section(cx, "s20", false));
    ui.frame().unwrap();
    let rect = ui.get(document).unwrap().section_rect("s20").unwrap();
    assert_eq!(ui.get(scroll).unwrap().offset(), rect.y as u32);
}

#[test]
fn scroll_to_section_can_center_it() {
    let mut ui = open("en");
    let (scroll, document) = opened(&mut ui, many(40));
    ui.update(document, |d, cx| d.scroll_to_section(cx, "s20", true));
    ui.frame().unwrap();
    let rect = ui.get(document).unwrap().section_rect("s20").unwrap();
    let offset = ui.get(scroll).unwrap().offset() as i32;
    let on_screen = rect.y - offset + rect.h as i32 / 2;
    assert!((on_screen - HEIGHT as i32 / 2).abs() <= 1, "{on_screen}");
}

#[test]
fn scroll_to_section_works_for_a_section_just_added() {
    let mut ui = open("en");
    let (scroll, document) = opened(&mut ui, many(10));
    ui.update(document, |d, cx| {
        d.set_sections(many(40));
        d.scroll_to_section(cx, "s20", false);
    });
    ui.frame().unwrap();
    let rect = ui.get(document).unwrap().section_rect("s20").unwrap();
    assert_eq!(ui.get(scroll).unwrap().offset(), rect.y as u32);
}

#[test]
fn scrolling_to_a_stranger_does_nothing_and_the_end_stops_it() {
    let mut ui = open("en");
    let (scroll, document) = opened(&mut ui, many(40));
    ui.update(document, |d, cx| d.scroll_to_section(cx, "nothing", false));
    ui.frame().unwrap();
    assert_eq!(ui.get(scroll).unwrap().offset(), 0);
    ui.update(document, |d, cx| d.scroll_to_section(cx, "s39", false));
    ui.frame().unwrap();
    let info = ui.describe().into_iter().find(|i| i.role == Role::ScrollArea).unwrap();
    let (at, most) = info.value.split_once('/').unwrap();
    assert_eq!(at, most, "as far as it goes");
}

#[test]
fn clicking_a_picture_with_a_key_reports_it() {
    let mut ui = open("en");
    let image = Block { text: "shot.png".into(), image: Some(picture()), image_key: Some("blob".into()), ..Block::default() };
    let (_, document) = opened(&mut ui, vec![Section { key: "a".into(), blocks: vec![image] }]);
    let (_, rect) = ui.get(document).unwrap().pictures()[0].clone();
    let origin = ui.describe().into_iter().find(|i| i.id == document).unwrap().rect;
    let (x, y) = center(rect);
    click(&mut ui, origin.x + x, origin.y + y);
    assert!(drain(&mut ui).contains(&Event::Activated(document.into())));
    let used = ui.update(document, |d, _| d.take_activated()).flatten();
    assert_eq!(used, Some(Activated::Image("blob".into())));
}

#[test]
fn a_picture_with_no_key_is_just_something_to_select() {
    let mut ui = open("en");
    let image = Block { text: "shot.png".into(), image: Some(picture()), ..Block::default() };
    let (_, document) = opened(&mut ui, vec![Section { key: "a".into(), blocks: vec![image] }]);
    let (_, rect) = ui.get(document).unwrap().pictures()[0].clone();
    let origin = ui.describe().into_iter().find(|i| i.id == document).unwrap().rect;
    let (x, y) = center(rect);
    click(&mut ui, origin.x + x, origin.y + y);
    assert!(!drain(&mut ui).iter().any(|e| matches!(e, Event::Activated(..))));
}

#[test]
fn a_picture_with_a_key_can_be_reached_from_the_keyboard() {
    let mut ui = open("en");
    let image = Block { text: "shot.png".into(), image: Some(picture()), image_key: Some("blob".into()), ..Block::default() };
    let (_, document) = opened(&mut ui, vec![Section { key: "a".into(), blocks: vec![image] }]);
    assert_eq!(ui.get(document).unwrap().controls(), ["shot.png"]);
    ui.focus(document);
    key(&mut ui, Key::Down);
    key(&mut ui, Key::Enter);
    assert_eq!(ui.update(document, |d, _| d.take_activated()).flatten(), Some(Activated::Image("blob".into())));
}

#[test]
fn the_other_button_asks_for_a_context_menu_and_leaves_the_selection() {
    let mut ui = open("en");
    let (_, document) = opened(&mut ui, many(3));
    ui.focus(document);
    harness::key_with(&mut ui, Key::Character('a'), oscar_ui::Mods(oscar_ui::Mods::CTRL));
    let selected = ui.get(document).unwrap().selected_text();
    assert!(!selected.is_empty());
    let rect = ui.get(document).unwrap().section_rect("s1").unwrap();
    let origin = ui.describe().into_iter().find(|i| i.id == document).unwrap().rect;
    let (x, y) = (origin.x + 20, origin.y + rect.y + 2);
    ui.input(Input::SecondaryPress { x, y });
    let events = drain(&mut ui);
    let got = events.iter().find_map(|e| match e {
        Event::ContextMenu { id, row: None, x, y } if *id == document => Some((*x, *y)),
        _ => None,
    });
    let (at_x, at_y) = got.expect("asked");
    assert_eq!(at_x, 20);
    assert_eq!(ui.get(document).unwrap().section_at(at_y), Some("s1"));
    assert_eq!(ui.get(document).unwrap().section_at(-1), None);
    assert_eq!(ui.get(document).unwrap().selected_text(), selected);
}

#[test]
fn adding_to_a_section_shapes_only_what_changed() {
    let mut ui = open("en");
    let (_, document) = opened(&mut ui, many(300));
    let before = ui.get(document).unwrap().shaped();
    assert_eq!(before, 900);
    // A new block in the middle, then one that grows, as a message arrives.
    ui.update(document, |d, _| d.set_section(section("s150", 4)));
    ui.frame().unwrap();
    assert_eq!(ui.get(document).unwrap().shaped(), before + 1);
    let mut grown = section("s150", 4);
    grown.blocks[3].text.push_str(" and more");
    ui.update(document, |d, _| d.set_section(grown));
    ui.frame().unwrap();
    assert_eq!(ui.get(document).unwrap().shaped(), before + 2);
    // A new section at the end costs its own blocks.
    ui.update(document, |d, _| d.set_section(section("new", 2)));
    ui.frame().unwrap();
    assert_eq!(ui.get(document).unwrap().shaped(), before + 4);
}

#[test]
fn a_new_width_rewraps_and_shapes_nothing() {
    let mut ui = open("en");
    let (_, document) = opened(&mut ui, many(30));
    let before = ui.get(document).unwrap().shaped();
    ui.backend_mut().pending.push_back(oscar_ui::BackendEvent::Resize { width: 300, height: HEIGHT });
    drain(&mut ui);
    assert_eq!(ui.get(document).unwrap().shaped(), before);
}

#[test]
fn a_section_goes_in_before_another_and_keeps_its_place_when_it_changes() {
    let mut ui = open("en");
    let (_, document) = opened(&mut ui, many(3));
    ui.update(document, |d, _| d.insert_section(section("new", 1), "s1"));
    ui.frame().unwrap();
    let doc = ui.get(document).unwrap();
    let (a, new, b) = (doc.section_rect("s0").unwrap(), doc.section_rect("new").unwrap(), doc.section_rect("s1").unwrap());
    assert!(a.y < new.y && new.y < b.y);
    // Given its own key it stays where it is.
    ui.update(document, |d, _| d.insert_section(section("new", 2), ""));
    ui.frame().unwrap();
    let doc = ui.get(document).unwrap();
    assert!(doc.section_rect("new").unwrap().y < doc.section_rect("s1").unwrap().y);
    // Before nothing is at the end.
    ui.update(document, |d, _| d.insert_section(section("last", 1), "nothing"));
    ui.frame().unwrap();
    let doc = ui.get(document).unwrap();
    assert!(doc.section_rect("last").unwrap().y > doc.section_rect("s2").unwrap().y);
}

#[test]
fn a_section_goes_and_what_is_after_it_closes_up() {
    let mut ui = open("en");
    let (_, document) = opened(&mut ui, many(3));
    let second = ui.get(document).unwrap().section_rect("s1").unwrap();
    ui.update(document, |d, _| d.remove_section("s0"));
    ui.frame().unwrap();
    let doc = ui.get(document).unwrap();
    assert_eq!(doc.section_rect("s0"), None);
    assert!(doc.section_rect("s1").unwrap().y < second.y);
    // A key it doesn't have changes nothing.
    ui.update(document, |d, _| d.remove_section("nothing"));
    ui.frame().unwrap();
    assert!(ui.get(document).unwrap().section_rect("s2").is_some());
}

#[test]
fn a_selection_follows_its_text_as_sections_come_and_go_around_it() {
    let mut ui = open("en");
    let (_, document) = opened(&mut ui, many(2));
    let info = ui.describe().into_iter().find(|i| i.role == Role::Document).unwrap();
    ui.focus(info.id);
    key_with(&mut ui, Key::Character('a'), oscar_ui::Mods(oscar_ui::Mods::CTRL));
    drain(&mut ui);
    let selected = ui.get(document).unwrap().selected_text();
    assert!(selected.contains("s0 block 0") && selected.contains("s1 block 2"), "{selected}");
    ui.update(document, |d, _| d.insert_section(section("before", 1), "s0"));
    ui.frame().unwrap();
    assert_eq!(ui.get(document).unwrap().selected_text(), selected);
    ui.update(document, |d, _| d.remove_section("before"));
    ui.frame().unwrap();
    assert_eq!(ui.get(document).unwrap().selected_text(), selected);
    // Taking away what it holds lets it go.
    ui.update(document, |d, _| d.remove_section("s1"));
    ui.frame().unwrap();
    assert_eq!(ui.get(document).unwrap().selected_text(), "");
}

#[test]
fn renaming_a_section_keeps_what_is_shaped_and_where_it_is() {
    let mut ui = open("en");
    let (_, document) = opened(&mut ui, many(2));
    let rect = ui.get(document).unwrap().section_rect("s0").unwrap();
    let shaped = ui.get(document).unwrap().shaped();
    ui.update(document, |d, _| d.rename_section("s0", "renamed"));
    ui.update(document, |d, _| d.set_section(Section { key: "renamed".into(), blocks: (0..3).map(|i| Block::plain(format!("s0 block {i}"))).collect() }));
    ui.frame().unwrap();
    let doc = ui.get(document).unwrap();
    assert_eq!(doc.section_rect("renamed"), Some(rect));
    assert_eq!(doc.section_rect("s0"), None);
    assert_eq!(doc.shaped(), shaped);
}

#[test]
fn a_block_that_did_not_change_keeps_its_shaping_when_one_before_it_did() {
    let mut ui = open("en");
    let (_, document) = opened(&mut ui, many(2));
    let shaped = ui.get(document).unwrap().shaped();
    let blocks = vec![Block::plain("changed"), Block::plain("s0 block 1"), Block::plain("s0 block 2")];
    ui.update(document, |d, _| d.set_section(Section { key: "s0".into(), blocks }));
    ui.frame().unwrap();
    assert_eq!(ui.get(document).unwrap().shaped(), shaped + 1);
}

#[test]
fn a_block_says_more_when_the_pointer_rests_on_it() {
    let mut ui = open("en");
    let blocks = vec![Block { tip: Some("In full".into()), ..Block::plain("Short") }, Block::plain("No more to say")];
    let (_, document) = opened(&mut ui, vec![Section { key: "s".into(), blocks }]);
    let rest_on = |ui: &mut Ui<Headless>, text: &str| {
        let rect = ui.get(document).unwrap().text_rect(text).unwrap();
        let origin = ui.describe().into_iter().find(|i| i.role == Role::Document).unwrap().rect;
        ui.input(Input::Pointer { x: origin.x + rect.x + 2, y: origin.y + rect.y + 2, down: false });
        ui.backend_mut().clock += 700_000_000;
        drain(ui);
    };
    rest_on(&mut ui, "Short");
    assert_eq!(ui.tooltip(), Some("In full"));
    rest_on(&mut ui, "No more");
    assert_eq!(ui.tooltip(), None);
}

#[test]
fn a_place_under_a_column_holds_as_it_does_directly_under_the_view() {
    let mut ui = open("en");
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new());
    ui.set_flex(scroll, 1);
    let column = ui.add(scroll, oscar_ui::widgets::Column::new());
    let document = ui.add(column, Document::new());
    ui.update(document, |d, _| d.set_sections(many(40)));
    ui.frame().unwrap();
    let rect = ui.get(document).unwrap().section_rect("s10").unwrap();
    ui.update(scroll, |s, cx| s.scroll_to(cx, rect.y as u32 + 5));
    ui.frame().unwrap();
    // Sections above it grow, and it stays where it was, partway down a line.
    ui.update(scroll, |s, cx| s.hold_position(cx));
    ui.update(document, |d, _| d.set_section(section("s1", 30)));
    ui.frame().unwrap();
    let place = ui.get(document).unwrap().first_visible().unwrap();
    assert_eq!((place.key.as_str(), place.offset), ("s10", 5));
}

#[test]
fn a_scroll_view_can_say_that_it_moved() {
    let mut ui = open("en");
    let root = ui.root();
    let scroll = ui.add(root, Scroll::new().report_scrolling());
    ui.set_flex(scroll, 1);
    let document = ui.add(scroll, Document::new());
    ui.update(document, |d, _| d.set_sections(many(40)));
    ui.frame().unwrap();
    ui.update(scroll, |s, cx| s.scroll_to(cx, 100));
    assert!(drain(&mut ui).iter().any(|event| matches!(event, Event::Scrolled(id) if *id == scroll)));
    // Going nowhere isn't moving.
    ui.update(scroll, |s, cx| s.scroll_to(cx, 100));
    assert!(!drain(&mut ui).iter().any(|event| matches!(event, Event::Scrolled(_))));
    assert_eq!(ui.get(scroll).unwrap().view(), HEIGHT);
}
