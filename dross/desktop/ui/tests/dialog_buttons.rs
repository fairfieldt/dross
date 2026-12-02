//! The buttons a dialog is given beyond its two answers (2.9). A program that gives one of
//! them a key of its own, or a test that wants to use one, has to know which it is.

use oscar_ui::{Answer, Dialog, Event, Headless, Intl, Scale, TextSystem, Ui, UiOptions, widgets::Label};

fn open() -> Ui<Headless> {
    let mut text = TextSystem::new(1 << 20);
    let font = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../fonts/NotoSans-Regular.ttf")).unwrap();
    text.register(Box::leak(font.into_boxed_slice()));
    Ui::open(Headless::default(), UiOptions { width: 360, height: 500, scale: Scale::ONE, text, intl: Intl::new(&["en"]) })
        .unwrap()
}

static BUNDLE: oscar_intl::Bundle = oscar_intl::Bundle { name: "test", source: &[], translations: &[] };

fn msg() -> oscar_intl::Msg {
    oscar_intl::Msg::new(&BUNDLE, 0, vec![])
}

/// The dialog of an address a program can't show: the address, Copy beside the two it answers
/// with, and Close as the one it closes with.
fn asked(extra: usize) -> oscar_ui::OpenDialog {
    let mut ui = open();
    let mut form = Dialog::new(&ui, msg());
    for _ in 0..extra {
        form = form.other(msg());
    }
    let body = form.body();
    form.window().add(body, Label::new(msg()));
    form.dismiss(msg()).open(&mut ui).unwrap()
}

#[test]
fn a_dialog_reports_the_button_beside_its_answers() {
    let opened = asked(1);
    let beside = opened.others();
    assert_eq!(beside.len(), 1, "it has the one button it was given");
    // The id it gives back is the one that says "that other button", and not an answer.
    assert_eq!(opened.handle(&Event::Activated(beside[0].into())), Some(Answer::Other(0)));
}

#[test]
fn a_dialog_with_no_button_beside_says_so() {
    // A question with only its two answers, or one button that closes it, has nothing extra:
    // a program that asked one of them to do something would be asking a button that isn't there.
    assert!(asked(0).others().is_empty());
}
