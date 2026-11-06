//! Places in a document: where its sections are, what's at the top of the view and going back to it.
mod harness;
use harness::{center, click, drain, key, open};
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
