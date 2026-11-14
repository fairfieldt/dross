//! What's in an open form, said from outside it — and that a form on a phone's screen is
//! a window the phone has room for. A program that has to keep a dialog inside a small
//! screen (rag 1.13) can't check its own work: the form's controls aren't in its window's
//! tree, so until now there was no way to say where they ended up.

use oscar_ui::{Dialog, Headless, Intl, Rect, Role, TextSystem, Ui, UiOptions, widgets::Label};

fn window(width: u32, height: u32) -> Ui<Headless> {
    let mut text = TextSystem::new(1 << 20);
    let font = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../fonts/NotoSans-Regular.ttf"
    ))
    .unwrap();
    text.register(Box::leak(font.into_boxed_slice()));
    Ui::open(
        Headless::default(),
        UiOptions {
            width,
            height,
            scale: 1,
            text,
            intl: Intl::new(&["en"]),
        },
    )
    .unwrap()
}

static BUNDLE: oscar_intl::Bundle = oscar_intl::Bundle {
    name: "test",
    source: &[],
    translations: &[],
};

fn msg() -> oscar_intl::Msg {
    oscar_intl::Msg::new(&BUNDLE, 0, vec![])
}

/// A form that wants to be wide: a field with 900 units of it, and the button it answers
/// with.
fn wide(width: u32, height: u32) -> (Ui<Headless>, u32) {
    let mut ui = window(width, height);
    let mut form = Dialog::new(&ui, msg());
    let body = form.body();
    let line = form.window().add(body, Label::new(msg()));
    form.window().set_min_size(line, 900, 20);
    let opened = form.confirm(msg()).open(&mut ui).unwrap();
    (ui, opened.id())
}

fn shown(ui: &mut Ui<Headless>, id: u32) -> Vec<(Role, Rect)> {
    ui.describe_dialog(id)
        .into_iter()
        .filter(|info| info.shown)
        .map(|info| (info.role, info.rect))
        .collect()
}

#[test]
fn what_is_in_an_open_form_is_said_with_where_it_is() {
    let (mut ui, id) = wide(900, 700);
    let inside = shown(&mut ui, id);
    assert!(
        inside.iter().any(|(role, _)| *role == Role::Label),
        "the field is in it"
    );
    assert!(
        inside.iter().any(|(role, _)| *role == Role::Button),
        "so is the button"
    );
    assert!(
        inside.iter().all(|(_, rect)| rect.w > 0 && rect.h > 0),
        "each of them has a size: {inside:?}"
    );
}

#[test]
fn a_form_on_a_phones_screen_is_no_wider_than_that_screen() {
    // 6T portrait: the app's window is 348x680 and the screen 360x780. A form that wants
    // 900 units is given what the screen has, which is what keeps it a window the server
    // will make.
    let (mut ui, id) = {
        let mut ui = window(348, 680);
        ui.backend_mut().screen = Some((360, 780));
        let mut form = Dialog::new(&ui, msg());
        let body = form.body();
        let line = form.window().add(body, Label::new(msg()));
        form.window().set_min_size(line, 900, 20);
        let opened = form.confirm(msg()).open(&mut ui).unwrap();
        (ui, opened.id())
    };
    let inside = shown(&mut ui, id);
    assert!(!inside.is_empty(), "the form is open, and said to be");
    let past = inside
        .iter()
        .filter(|(_, rect)| rect.x.max(0) as u32 + rect.w > 360)
        .copied()
        .collect::<Vec<_>>();
    assert!(
        past.is_empty(),
        "nothing of it reaches past the phone's screen: {past:?}"
    );
}

#[test]
fn a_form_that_isnt_open_is_said_to_be_closed() {
    let (mut ui, id) = wide(360, 500);
    assert!(
        shown(&mut ui, id)
            .iter()
            .any(|(role, _)| *role == Role::Button),
        "the button it answers with is in it while it is open"
    );
    assert!(
        ui.describe_dialog(u32::MAX).is_empty(),
        "an id that isn't open says nothing"
    );
}

fn buttons(ui: &mut Ui<Headless>, id: u32) -> Vec<u32> {
    ui.describe_dialog(id)
        .into_iter()
        .filter(|info| info.shown && info.role == Role::Button)
        .map(|info| info.rect.h)
        .collect()
}

#[test]
fn a_form_asked_for_thumb_targets_has_targets_a_thumb_lands_in() {
    let mut ui = window(360, 500);
    let mut form = Dialog::new(&ui, msg());
    let body = form.body();
    let line = form.window().add(body, Label::new(msg()));
    form.window().set_min_size(line, 300, 20);
    let opened = form.button_least(44).confirm(msg()).open(&mut ui).unwrap();
    let asked = buttons(&mut ui, opened.id());
    assert!(
        asked.len() >= 2,
        "it has the two it answers with: {asked:?}"
    );
    assert!(
        asked.iter().all(|tall| *tall >= 44),
        "every one of them is a target a thumb lands in: {asked:?}"
    );

    // And not asked for, not given: the same form as another program would open it is as
    // short as it has always been.
    let (mut plain, plain_id) = wide(900, 700);
    let plain = buttons(&mut plain, plain_id);
    assert!(plain.iter().all(|tall| *tall < 44), "untouched: {plain:?}");
    assert!(
        ui.describe_dialog(opened.id())
            .iter()
            .any(|info| info.shown),
        "the taller form still shows, and {line:?} is in it"
    );
}
