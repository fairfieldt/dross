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

fn select_from_start(world: &mut World, skip: usize, take: usize) {
    world.press(Key::Home, Mods::CTRL);
    for _ in 0..skip {
        world.press(Key::Right, 0);
    }
    for _ in 0..take {
        world.press(Key::Right, Mods::SHIFT);
    }
}

#[test]
fn copying_paragraphs_keeps_a_heading_and_closes_emphasis() {
    let mut world = World::new();
    world.open("a.md", "# Head\n\none **two** three\n");
    // From the start of the heading to the middle of "two".
    world.press(Key::Home, Mods::CTRL);
    world.press(Key::Down, Mods::SHIFT);
    for _ in 0..6 {
        world.press(Key::Right, Mods::SHIFT);
    }
    assert_eq!(selection(&world), (place(0, 0), place(1, 6)));
    world.shortcut('c');
    world.press(Key::End, Mods::CTRL);
    world.press(Key::Enter, 0);
    world.shortcut('v');
    assert_eq!(
        runs(&world),
        "Heading(1):\"Head\" | Paragraph:\"one \"+\"two\"[B]+\" three\" | Heading(1):\"Head\" | Paragraph:\"one \"+\"tw\"[B]"
    );
    assert_eq!(selection(&world), (place(3, 6), place(3, 6)));
    // One undo takes the whole paste away.
    world.shortcut('z');
    assert_eq!(runs(&world), "Heading(1):\"Head\" | Paragraph:\"one \"+\"two\"[B]+\" three\" | Paragraph:");
}

#[test]
fn pasting_inside_formatted_text_keeps_both_formatting() {
    let mut world = World::new();
    world.open("a.md", "**two** **bold**\n");
    select_from_start(&mut world, 0, 3);
    world.shortcut('c');
    select_from_start(&mut world, 6, 0);
    world.shortcut('v');
    assert_eq!(runs(&world), "Paragraph:\"two\"[B]+\" \"+\"botwold\"[B]");
    assert_eq!(world.app.text(), "**two** **botwold**\n");
    // Plain text copied into bold stays plain, and the bold either side of it stays bold.
    let mut world = World::new();
    world.open("a.md", "plain **bold**\n");
    select_from_start(&mut world, 0, 5);
    world.shortcut('c');
    select_from_start(&mut world, 8, 0);
    world.shortcut('v');
    assert_eq!(runs(&world), "Paragraph:\"plain \"+\"bo\"[B]+\"plain\"+\"ld\"[B]");
}

#[test]
fn pasting_paragraphs_inside_a_word_splits_it_cleanly() {
    let mut world = World::new();
    world.open("a.md", "# Head\n\nnext\n\n**bold**\n");
    world.shortcut('a');
    world.shortcut('c');
    world.press(Key::End, Mods::CTRL);
    world.press(Key::Left, 0);
    world.press(Key::Left, 0);
    world.shortcut('v');
    assert_eq!(
        runs(&world),
        "Heading(1):\"Head\" | Paragraph:\"next\" | Paragraph:\"bo\"[B]+\"Head\" | Paragraph:\"next\" | Paragraph:\"boldld\"[B]"
    );
    // The caret is after what was pasted, before the rest of the word.
    assert_eq!(selection(&world), (place(4, 4), place(4, 4)));
    world.shortcut('z');
    assert_eq!(world.app.text(), "# Head\n\nnext\n\n**bold**\n");
}

#[test]
fn each_line_pasted_from_another_program_is_a_paragraph() {
    let mut world = World::with_clipboard();
    world.type_text("x");
    world.copied_elsewhere("line one\nline two\n\npara two\r\nwindows line");
    world.shortcut('v');
    assert_eq!(world.app.text(), "xline one\n\nline two\n\npara two\n\nwindows line");
    assert_eq!(selection(&world), (place(3, 12), place(3, 12)));
    // Into a heading, the first line joins it and the rest follow as paragraphs.
    let mut world = World::with_clipboard();
    world.open("a.md", "# Head\n");
    world.press(Key::End, 0);
    world.copied_elsewhere(" more\nnext line");
    world.shortcut('v');
    assert_eq!(world.app.text(), "# Head more\n\nnext line\n");
    // Into a list item, each line is an item.
    let mut world = World::with_clipboard();
    world.open("a.md", "1. item\n");
    world.press(Key::End, 0);
    world.copied_elsewhere(" a\nb\nc");
    world.shortcut('v');
    assert_eq!(world.app.text(), "1. item a\n2. b\n3. c\n");
    world.shortcut('z');
    assert_eq!(world.app.text(), "1. item\n");
    // Text that looks like Markdown stays as it was typed.
    let mut world = World::with_clipboard();
    world.copied_elsewhere("**not bold** # and *this*");
    world.shortcut('v');
    assert_eq!(page(&mut world), "**not bold** # and *this*");
}

#[test]
fn one_copied_character_pastes_with_its_formatting() {
    for system in [false, true] {
        let mut world = if system { World::with_clipboard() } else { World::new() };
        world.open("a.md", "a **b** c\n");
        select_from_start(&mut world, 2, 1);
        world.shortcut('c');
        world.press(Key::End, 0);
        world.shortcut('v');
        assert_eq!(runs(&world), "Paragraph:\"a \"+\"b\"[B]+\" c\"+\"b\"[B]", "system clipboard: {system}");
        // Typing that character isn't a paste.
        world.shortcut('b');
        world.type_text("b");
        assert_eq!(runs(&world), "Paragraph:\"a \"+\"b\"[B]+\" c\"+\"b\"[B]+\"b\"", "system clipboard: {system}");
    }
}
