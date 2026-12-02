//! Guest-side assertions for QEMU's keyboard input checks. Not included in production app catalogs.
#![no_std]
#![no_main]
extern crate alloc;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use oscar_ui::{
    Event, Intl, Role, Scale, TextSystem, Ui, UiOptions,
    input::{EnterAction, InputOptions, Privacy},
    widgets::{Column, Label, TextArea},
};
use oscar_ui_native::WindowBackend;
dross_rt::main!(main);
fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("input check bootstrap");
    let _ = sys::close(boot);
    let mut text = TextSystem::new(4 << 20);
    let _ = oscar_text_native::register_fonts(&mut text, &b);
    assert!(!text.families().is_empty(), "fonts");
    let backend = WindowBackend::open(b.handle("window").expect("window"), 340, 400, "Input")
        .expect("input check window");
    let mut ui = Ui::open(
        backend,
        UiOptions {
            width: 340,
            height: 400,
            scale: Scale::ONE,
            text,
            intl: Intl::new(&["en"]),
        },
    )
    .expect("input check UI");
    let root = ui.root();
    let body = ui.add(root, Column::new().padding(8).gap(6));
    ui.set_flex(body, 1);
    ui.add(body, Label::plain("Text"));
    let field = ui.add(
        body,
        TextArea::field().input_options(InputOptions {
            action: EnterAction::Next,
            ..Default::default()
        }),
    );
    ui.add(body, Label::plain("Password"));
    let secret = ui.add(
        body,
        TextArea::field().input_options(InputOptions {
            privacy: Privacy::Secret,
            literal: true,
            ..Default::default()
        }),
    );
    ui.focus(field);
    ui.frame().expect("frame");
    println!("inputcheck: ready");
    let mut seen = [false; 4];
    let mut geometry = None;
    loop {
        let event = ui.wait(sys::after_ms(100)).expect("input check event");
        let first = ui.get(field).unwrap().text();
        let password = ui.get(secret).unwrap().text();
        for (i, ok) in [
            first == "hello",
            first == "é",
            first == "Q",
            password == "safe",
        ]
        .into_iter()
        .enumerate()
        {
            if ok && !seen[i] {
                seen[i] = true;
                println!("inputcheck: case {} passed", i);
            }
        }
        if seen[3] {
            assert!(
                password == "safe",
                "inputcheck: late input changed the secret field"
            );
        }
        let infos = ui.describe();
        assert!(
            infos
                .iter()
                .find(|i| i.id == secret)
                .is_none_or(|i| i.value.chars().all(|c| c == '•')),
            "secret semantics leaked"
        );
        let rects: alloc::vec::Vec<_> = infos
            .into_iter()
            .filter(|i| i.role == Role::TextField)
            .map(|i| i.rect)
            .collect();
        if geometry.as_ref() != Some(&rects) {
            for (i, r) in rects.iter().enumerate() {
                println!("inputcheck: field {} {} {} {} {}", i, r.x, r.y, r.w, r.h);
            }
            geometry = Some(rects);
        }
        if matches!(event, Event::CloseRequested) {
            return 0;
        }
    }
}
