use oscar_ui::{
    BackendEvent, Event, Headless, Input, Intl, Key, Mods, TextSystem, Ui, UiOptions, input::*,
    widgets::TextArea,
};
fn open() -> Ui<Headless> {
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
            width: 360,
            height: 500,
            scale: 1,
            text,
            intl: Intl::new(&["en"]),
        },
    )
    .unwrap()
}
fn drain(ui: &mut Ui<Headless>) {
    while ui.wait(0).unwrap() != Event::Timeout {}
}
fn edit(ui: &mut Ui<Headless>, command: EditCommand) -> bool {
    ui.frame().unwrap();
    let s = ui.backend().text_input.clone().unwrap();
    let sequence = ui.backend().text_replies.len() as u32 + 1;
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::TextEdit(TextEdit {
            session: 1,
            sequence,
            widget: s.widget,
            revision: s.revision,
            command,
        }));
    drain(ui);
    ui.backend().text_replies.last().unwrap().accepted
}
#[test]
fn preedit_keeps_document_private_until_commit_and_undo_is_atomic() {
    let mut ui = open();
    let field = ui.add(ui.root(), TextArea::field());
    ui.focus(field);
    ui.frame().unwrap();
    assert!(edit(&mut ui, EditCommand::Commit("old".into())));
    ui.update(field, |f, cx| f.select(cx, 0..3));
    ui.frame().unwrap();
    assert!(edit(
        &mut ui,
        EditCommand::Preedit {
            text: "に".into(),
            cursor: 3
        }
    ));
    assert_eq!(ui.get(field).unwrap().text(), "old");
    assert!(edit(
        &mut ui,
        EditCommand::Preedit {
            text: "日本".into(),
            cursor: 6
        }
    ));
    assert_eq!(ui.get(field).unwrap().text(), "old");
    assert!(edit(&mut ui, EditCommand::Cancel));
    assert_eq!(ui.get(field).unwrap().text(), "old");
    assert!(edit(
        &mut ui,
        EditCommand::Preedit {
            text: "日本".into(),
            cursor: 6
        }
    ));
    assert!(edit(&mut ui, EditCommand::Finish));
    assert_eq!(ui.get(field).unwrap().text(), "日本");
    ui.update(field, |f, cx| f.undo(cx));
    assert_eq!(ui.get(field).unwrap().text(), "old");
}
#[test]
fn stale_edits_cannot_land_in_a_different_field() {
    let mut ui = open();
    let first = ui.add(ui.root(), TextArea::field());
    let second = ui.add(ui.root(), TextArea::field());
    ui.focus(first);
    ui.frame().unwrap();
    let old = ui.backend().text_input.clone().unwrap();
    ui.focus(second);
    ui.frame().unwrap();
    ui.backend_mut()
        .pending
        .push_back(BackendEvent::TextEdit(TextEdit {
            session: 1,
            sequence: 1,
            widget: old.widget,
            revision: old.revision,
            command: EditCommand::Commit("wrong".into()),
        }));
    drain(&mut ui);
    assert!(!ui.backend().text_replies.last().unwrap().accepted);
    assert_eq!(ui.get(first).unwrap().text(), "");
    assert_eq!(ui.get(second).unwrap().text(), "");
}
#[test]
fn replacement_limits_and_grapheme_deletion() {
    let mut ui = open();
    let field = ui.add(ui.root(), TextArea::field().max_bytes(64));
    ui.focus(field);
    ui.frame().unwrap();
    assert!(edit(&mut ui, EditCommand::Commit("a👩‍💻e\u{301}".into())));
    assert!(edit(
        &mut ui,
        EditCommand::Key {
            key: Key::Backspace,
            mods: Mods::default()
        }
    ));
    assert_eq!(ui.get(field).unwrap().text(), "a👩‍💻");
    assert!(edit(
        &mut ui,
        EditCommand::Key {
            key: Key::Backspace,
            mods: Mods::default()
        }
    ));
    assert_eq!(ui.get(field).unwrap().text(), "a");
    assert!(!edit(&mut ui, EditCommand::Commit("x".repeat(65))));
    assert_eq!(ui.get(field).unwrap().text(), "a");
    assert!(edit(
        &mut ui,
        EditCommand::Replace {
            start: 0,
            end: 1,
            text: String::new()
        }
    ));
    assert_eq!(ui.get(field).unwrap().text(), "");
}
#[test]
fn secret_fields_redact_state_semantics_clipboard_and_pixels() {
    let mut ui = open();
    let field = ui.add(
        ui.root(),
        TextArea::field().input_options(InputOptions {
            privacy: Privacy::Secret,
            ..Default::default()
        }),
    );
    ui.focus(field);
    ui.frame().unwrap();
    assert!(edit(&mut ui, EditCommand::Commit("safe".into())));
    ui.frame().unwrap();
    let pixels = ui.canvas().pixels().to_vec();
    let s = ui.backend().text_input.as_ref().unwrap();
    assert!(s.context.is_empty() && !s.complete);
    assert_eq!((s.anchor, s.focus), (0, 0));
    assert!(
        ui.describe()
            .iter()
            .find(|i| i.id == field)
            .unwrap()
            .value
            .is_empty()
    );
    ui.input(Input::Key {
        key: Key::Character('a'),
        mods: Mods(Mods::CTRL),
    });
    ui.input(Input::Key {
        key: Key::Character('c'),
        mods: Mods(Mods::CTRL),
    });
    assert!(ui.clipboard().is_empty());
    ui.update(field, |f, cx| f.set_text(cx, "hide"));
    ui.frame().unwrap();
    assert_eq!(pixels, ui.canvas().pixels());
}
#[test]
fn next_commits_composition_and_advances_to_the_next_editor() {
    let mut ui = open();
    let column = ui.add(ui.root(), oscar_ui::widgets::Column::new());
    let first = ui.add(
        column,
        TextArea::field().input_options(InputOptions {
            action: EnterAction::Next,
            ..Default::default()
        }),
    );
    ui.add(column, oscar_ui::widgets::Button::plain("Button"));
    let second = ui.add(column, TextArea::field());
    ui.focus(first);
    ui.frame().unwrap();
    assert!(edit(
        &mut ui,
        EditCommand::Preedit {
            text: "é".into(),
            cursor: 2
        }
    ));
    assert!(edit(&mut ui, EditCommand::Action));
    assert_eq!(ui.get(first).unwrap().text(), "é");
    assert!(edit(&mut ui, EditCommand::Commit("next".into())));
    assert_eq!(ui.get(second).unwrap().text(), "next");
}
#[test]
fn cancelled_contact_does_not_activate_and_next_press_works() {
    use oscar_desktop::protocol::TouchPhase;
    let mut ui = open();
    let button = ui.add(ui.root(), oscar_ui::widgets::Button::plain("Press"));
    ui.frame().unwrap();
    let r = ui
        .describe()
        .into_iter()
        .find(|i| i.id == button)
        .unwrap()
        .rect;
    let (x, y) = (r.x + 4, r.y + 4);
    drain(&mut ui);
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Touch {
        device: 1,
        id: 1,
        x,
        y,
        phase: TouchPhase::Cancel,
        time: 1,
    });
    ui.input(Input::Pointer { x, y, down: false });
    loop {
        let e = ui.wait(0).unwrap();
        if e == Event::Timeout {
            break;
        }
        assert!(!matches!(e, Event::Activated(_)));
    }
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
    let mut activated = false;
    loop {
        match ui.wait(0).unwrap() {
            Event::Activated(id) => {
                assert_eq!(id, button);
                activated = true
            }
            Event::Timeout => break,
            _ => {}
        }
    }
    assert!(activated);
}
#[test]
fn positional_replace_uses_the_committed_snapshot_during_preedit() {
    let mut ui = open();
    let field = ui.add(ui.root(), TextArea::field());
    ui.focus(field);
    ui.frame().unwrap();
    edit(&mut ui, EditCommand::Commit("old".into()));
    ui.update(field, |f, cx| f.select(cx, 0..3));
    edit(
        &mut ui,
        EditCommand::Preedit {
            text: "long transient text".into(),
            cursor: 19,
        },
    );
    assert!(edit(
        &mut ui,
        EditCommand::Replace {
            start: 0,
            end: 3,
            text: "new".into()
        }
    ));
    assert_eq!(ui.get(field).unwrap().text(), "new");
    ui.update(field, |f, cx| f.undo(cx));
    assert_eq!(ui.get(field).unwrap().text(), "old");
}
#[test]
fn rich_composition_is_transient_and_finish_emits_one_model_edit() {
    use oscar_ui::widgets::{RichBlock, RichEdit, RichEditor};
    static BUNDLE: oscar_intl::Bundle = oscar_intl::Bundle {
        name: "test",
        source: &[],
        translations: &[],
    };
    let mut ui = open();
    let field = ui.add(
        ui.root(),
        RichEditor::new(oscar_intl::Msg::new(&BUNDLE, 0, vec![])),
    );
    ui.update(field, |f, _| f.set_blocks(vec![RichBlock::text("old", 13)]));
    ui.focus(field);
    ui.frame().unwrap();
    assert!(edit(
        &mut ui,
        EditCommand::Select {
            anchor: 0,
            focus: 3
        }
    ));
    assert!(edit(
        &mut ui,
        EditCommand::Preedit {
            text: "日本".into(),
            cursor: 6
        }
    ));
    assert_eq!(ui.backend().text_input.as_ref().unwrap().context, "old");
    ui.update(field, |f, _| assert!(f.take_edits().is_empty()));
    assert!(edit(&mut ui, EditCommand::Cancel));
    ui.update(field, |f, _| assert!(f.take_edits().is_empty()));
    assert!(edit(
        &mut ui,
        EditCommand::Preedit {
            text: "日本".into(),
            cursor: 6
        }
    ));
    assert!(edit(&mut ui, EditCommand::Finish));
    ui.update(field,|f,_|{let edits=f.take_edits();assert_eq!(edits.len(),1);assert!(matches!(&edits[0],RichEdit::Replace{from,to,text} if from.byte==0&&to.byte==3&&text=="日本"));});
}
