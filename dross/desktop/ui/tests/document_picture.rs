//! How large a `Document` shows a picture (2.9). The default is what every existing golden was
//! laid out with; a program whose pictures are the content asks for more room.

use oscar_ui::{
    Headless, Intl, Scale, TextSystem, Ui, UiOptions,
    widgets::{Block, Document, Picture, Scroll, Section},
};
use std::sync::Arc;

fn open(width: u32) -> Ui<Headless> {
    let mut text = TextSystem::new(1 << 20);
    let font = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../fonts/NotoSans-Regular.ttf")).unwrap();
    text.register(Box::leak(font.into_boxed_slice()));
    Ui::open(Headless::default(), UiOptions { width, height: 600, scale: Scale::ONE, text, intl: Intl::new(&["en"]) }).unwrap()
}

/// A flat picture of the size a post said it was.
fn flat(width: u32, height: u32) -> Arc<Picture> {
    Arc::new(Picture::new(width, height, vec![0x33_66_99; (width * height) as usize]).unwrap())
}

/// The height a document gives a picture of this size in a window this wide.
fn shown(width: u32, bounds: Option<(u32, u32)>, picture: Arc<Picture>) -> u32 {
    let mut ui = open(width);
    let scroll = ui.add(ui.root(), Scroll::new());
    let document = ui.add(
        scroll,
        match bounds {
            None => Document::new(),
            Some((w, h)) => Document::new().picture_bounds(w, h),
        },
    );
    ui.update(document, |document, cx| {
        document.set_sections(vec![Section {
            key: "p".into(),
            blocks: vec![Block { image: Some(picture), image_key: Some("p".into()), ..Block::default() }],
        }]);
        let _ = cx;
    });
    ui.frame().unwrap();
    let rect = ui.get(document).unwrap().section_rect("p").expect("the section is laid out");
    rect.h
}

#[test]
fn a_picture_is_limited_to_the_room_a_document_is_given() {
    // The default is the thumbnail a document has always used, so nothing that showed a picture
    // before changes.
    let small = shown(900, None, flat(960, 300));
    assert!(small <= 242, "a 960-wide picture in a 900-wide window: {small}");
    assert!(small > 100, "it is still shown, not clipped away");
    // Asked for more, it takes it: the same picture at the width the text has.
    let large = shown(900, Some((960, 480)), flat(960, 300));
    assert!(large > small * 2, "{large} is not much more than {small}");
    assert!(large <= 482, "and never past what it was given");
}

/// The height a document gives one line that asks for room whether or not its text fills it.
fn stood(height: u32) -> u32 {
    let mut ui = open(600);
    let scroll = ui.add(ui.root(), Scroll::new());
    let document = ui.add(scroll, Document::new());
    ui.update(document, |document, cx| {
        document.set_sections(vec![Section {
            key: "p".into(),
            blocks: vec![Block { text: "Loading picture…".into(), min_height: height, ..Block::default() }],
        }]);
        let _ = cx;
    });
    ui.frame().unwrap();
    ui.get(document).unwrap().section_rect("p").expect("the section is laid out").h
}

#[test]
fn a_block_can_ask_for_room_before_it_has_anything_in_it() {
    // A line of text on its own.
    let one = stood(0);
    // The same line, standing where a picture of 200 pixels will go, so that the text below it
    // doesn't jump when the picture comes.
    assert!(stood(200) > one + 150, "it didn't take the room");
    // And it never takes less than the text needs.
    assert!(stood(10) >= one);
}

#[test]
fn a_picture_is_never_enlarged() {
    // A 64×48 picture shows at 64×48, however much room there is.
    let small = shown(900, Some((960, 480)), flat(64, 48));
    let bare = shown(900, Some((960, 480)), flat(1, 1));
    assert!(small < bare + 60, "a 64×48 picture took {small} of its room");
}
