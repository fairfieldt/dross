//! A window built from the standard controls, in any language, for tests and the native check.
#![no_std]

extern crate alloc;

use alloc::{string::String, vec::Vec};
use oscar_intl::Intl;
use oscar_text::Truncate;
use oscar_ui::{
    Backend, BackendError, Id, Input, Key, Mods, Scale, Ui, UiOptions,
    widgets::{Align, Button, Column, Frame, Label, Row, Scroll, TextArea},
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub mod controls;

pub const WIDTH: u32 = 480;
pub const HEIGHT: u32 = 360;

/// Handles to what tests and scripts act on.
pub struct Form {
    pub name: Id<TextArea>,
    pub notes: Id<TextArea>,
    pub save: Id<Button>,
    pub cancel: Id<Button>,
    pub long: Id<Button>,
    pub scroll: Id<Scroll>,
    pub status: Id<Label>,
}

/// A form: wrapped text, a field, a scrolling list, a text area and buttons.
pub fn form<B: Backend>(ui: &mut Ui<B>) -> Form {
    let root = ui.root();
    let body = ui.add(root, Column::new().padding(10));
    ui.set_flex(body, 1);

    ui.add(body, Label::new(m::intro()));

    let row = ui.add(body, Row::new());
    let name_label = ui.add(row, Label::new(m::name()));
    let name = ui.add(row, TextArea::field().label(m::name()));
    ui.set_flex(name, 1);
    let _ = name_label;

    let frame = ui.add(body, Frame::sunken());
    ui.set_flex(frame, 1);
    let scroll = ui.add(frame, Scroll::new());
    let list = ui.add(scroll, Column::new().padding(4).gap(2).align(Align::Start));
    for line in SAMPLES {
        ui.add(list, Label::plain(*line));
    }

    let notes = ui.add(body, TextArea::lines(2, 3).label(m::notes()));

    let status = ui.add(body, Label::new(m::count(3)).truncate(Truncate::End));
    let buttons = ui.add(body, Row::new().at_end());
    let long = ui.add(buttons, Button::new(m::long_action()));
    let cancel = ui.add(buttons, Button::new(m::cancel()).cancel());
    let save = ui.add(buttons, Button::new(m::save()).default());
    Form {
        name,
        notes,
        save,
        cancel,
        long,
        scroll,
        status,
    }
}

/// User content in every script, whatever the interface language.
pub const SAMPLES: &[&str] = &[
    "report-final.txt",
    "مرحبا بالعالم.txt",
    "שלום Oscar 123 עולם",
    "नमस्ते दुनिया",
    "สวัสดีชาวโลก",
    "ファイル一覧の見本",
    "e\u{301}te\u{301} (combining marks)",
    "photo\u{7}bell",
    "A longer line of ordinary text that wraps when the list is too narrow for it to fit on one line",
    "line 10",
    "line 11",
    "line 12",
    "line 13",
    "line 14",
    "line 15",
];

/// Typing, as the window server delivers it.
pub fn type_text<B: Backend>(ui: &mut Ui<B>, text: &str) {
    ui.type_text(text);
}

/// One named state of the form window. Every platform must reach the same pixels.
pub struct Scene {
    pub name: &'static str,
    pub locale: &'static str,
    pub scale: Scale,
    pub run: fn(&mut Script),
}

/// What a scene can do.
pub struct Script<'a> {
    pub keys: &'a mut dyn FnMut(Key, Mods),
    pub text: &'a mut dyn FnMut(&str),
}

fn nothing(_: &mut Script) {}
fn filled(script: &mut Script) {
    (script.keys)(Key::Tab, Mods::default());
    (script.text)("report مرحبا 日本");
    (script.keys)(Key::Tab, Mods::default());
    (script.keys)(Key::Tab, Mods::default());
    (script.text)("first line\nשלום second");
    (script.keys)(Key::Left, Mods(Mods::SHIFT));
    (script.keys)(Key::Left, Mods(Mods::SHIFT));
}
fn scrolled(script: &mut Script) {
    (script.keys)(Key::Tab, Mods::default());
    (script.keys)(Key::Tab, Mods::default());
    (script.keys)(Key::PageDown, Mods::default());
}
fn focus_button(script: &mut Script) {
    for _ in 0..4 {
        (script.keys)(Key::Tab, Mods::default());
    }
}

pub const SCENES: &[Scene] = &[
    Scene {
        name: "en",
        locale: "en",
        scale: Scale::ONE,
        run: nothing,
    },
    Scene {
        name: "en-filled",
        locale: "en",
        scale: Scale::ONE,
        run: filled,
    },
    Scene {
        name: "en-scrolled",
        locale: "en",
        scale: Scale::ONE,
        run: scrolled,
    },
    Scene {
        name: "en-button",
        locale: "en",
        scale: Scale::ONE,
        run: focus_button,
    },
    Scene {
        name: "en-2x",
        locale: "en",
        scale: Scale::whole(2),
        run: filled,
    },
    Scene {
        name: "en-1.25x",
        locale: "en",
        scale: Scale::from_120ths(150),
        run: filled,
    },
    Scene {
        name: "en-1.5x",
        locale: "en",
        scale: Scale::from_120ths(180),
        run: filled,
    },
    Scene {
        name: "en-1.75x",
        locale: "en",
        scale: Scale::from_120ths(210),
        run: filled,
    },
    Scene {
        name: "ar-1.5x",
        locale: "ar",
        scale: Scale::from_120ths(180),
        run: filled,
    },
    Scene {
        name: "ar",
        locale: "ar",
        scale: Scale::ONE,
        run: nothing,
    },
    Scene {
        name: "ar-filled",
        locale: "ar",
        scale: Scale::ONE,
        run: filled,
    },
    Scene {
        name: "ar-scrolled",
        locale: "ar",
        scale: Scale::ONE,
        run: scrolled,
    },
    Scene {
        name: "en-XA",
        locale: "en-XA",
        scale: Scale::ONE,
        run: filled,
    },
    Scene {
        name: "ar-XB",
        locale: "ar-XB",
        scale: Scale::ONE,
        run: filled,
    },
    Scene {
        name: "ja",
        locale: "ja",
        scale: Scale::ONE,
        run: nothing,
    },
    Scene {
        name: "ja-filled",
        locale: "ja",
        scale: Scale::ONE,
        run: filled,
    },
];

/// Builds a scene's window and plays it. The caller supplies the fonts and the backend.
pub fn play<B: Backend>(
    backend: B,
    text: oscar_ui::TextSystem,
    scene: &Scene,
) -> Result<(Ui<B>, Form), BackendError> {
    let options = UiOptions {
        width: scene.scale.size(WIDTH),
        height: scene.scale.size(HEIGHT),
        scale: scene.scale,
        text,
        intl: Intl::new(&[scene.locale]),
    };
    let mut ui = Ui::open(backend, options)?;
    let form = form(&mut ui);
    ui.frame()?;
    let shared = core::cell::RefCell::new(&mut ui);
    (scene.run)(&mut Script {
        keys: &mut |key, mods| shared.borrow_mut().input(Input::press(key, mods)),
        text: &mut |text| type_text(*shared.borrow_mut(), text),
    });
    ui.frame()?;
    Ok((ui, form))
}

/// FNV-1a of the window's pixels, without the unused top byte.
pub fn hash(width: u32, height: u32, pixels: &[u32]) -> u64 {
    let mut value = 0xcbf29ce484222325u64;
    let mut feed = |byte: u8| {
        value ^= byte as u64;
        value = value.wrapping_mul(0x100000001b3);
    };
    for byte in width.to_le_bytes().into_iter().chain(height.to_le_bytes()) {
        feed(byte);
    }
    for pixel in pixels {
        for byte in (pixel & 0xffffff).to_le_bytes() {
            feed(byte);
        }
    }
    value
}

/// `name width height hash`, the format of `golden/manifest.txt`.
pub fn manifest_line(name: &str, width: u32, height: u32, pixels: &[u32]) -> String {
    alloc::format!(
        "{name} {width} {height} {:016x}\n",
        hash(width, height, pixels)
    )
}

#[doc(hidden)]
pub fn scene_names() -> Vec<&'static str> {
    SCENES.iter().map(|s| s.name).collect()
}
