//! Inline formatting, the clipboard and undo, driven as a user would.
mod support;
use oscar_ui::{Key, Mods};
use support::*;

#[test]
fn a_format_chosen_before_a_space_carries_on_after_it() {
    let mut world = World::new();
    world.type_text("Hello");
    world.shortcut('b');
    world.type_text(" ");
    assert!(on(&mut world, "Bold"), "the space can't be bold, but what follows it will be");
    world.type_text("world");
    assert_eq!(world.app.text(), "Hello **world**");
    // In a heading and a list item too.
    let mut world = World::new();
    world.open("a.md", "# Title\n\n- item\n");
    world.press(Key::End, 0);
    world.shortcut('i');
    world.type_text(" it");
    world.press(Key::Down, 0);
    world.press(Key::End, 0);
    world.shortcut('b');
    world.type_text(" bee");
    assert_eq!(world.app.text(), "# Title *it*\n\n- item **bee**\n");
}

#[test]
fn typing_over_a_selection_keeps_its_formatting() {
    let mut world = World::new();
    world.open("a.md", "a ***bold*** c\n");
    world.press(Key::Home, 0);
    world.press(Key::Right, 0);
    world.press(Key::Right, 0);
    for _ in 0..4 {
        world.press(Key::Right, Mods::SHIFT);
    }
    world.type_text("strong");
    assert_eq!(world.app.text(), "a ***strong*** c\n");
    assert_eq!(selection(&world), (place(0, 8), place(0, 8)));
    // Plain text selected stays plain.
    world.press(Key::End, 0);
    world.press(Key::Left, Mods::SHIFT);
    world.type_text("d");
    assert_eq!(world.app.text(), "a ***strong*** d\n");
}
