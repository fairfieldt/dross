//! Phone input and haptics qualification window. The image gives it a copy of
//! the button owner's seat records and a broker view scoped to vibration.
#![no_std]
#![no_main]

extern crate alloc;

use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::OwnedHandle,
    println,
    protocol::{directory, schema},
    sys,
};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{
    BackendError, Event, Id, Scale, Ui, UiOptions,
    widgets::{Button, Column, Label, Row},
};
use oscar_ui_native::WindowBackend;
use qcom_buttons::{
    Key, Position,
    ipc::{BYTES, Output, Receiver, SliderState},
};

dross_rt::main!(main);

const WIDTH: u32 = 326;
const HEIGHT: u32 = 550;
const TITLE: &str = "Phone hardware check";
const KEYS: [(Key, &str); 3] = [
    (Key::VolumeDown, "Volume down"),
    (Key::VolumeUp, "Volume up"),
    (Key::Power, "Power"),
];
const SLIDER: [(Position, &str); 3] = [
    (Position::Silent, "Top · Silent"),
    (Position::Vibrate, "Middle · Vibrate"),
    (Position::Ring, "Bottom · Ring"),
];

fn main(handle: Handle) -> i32 {
    let result = Bootstrap::read(handle)
        .map_err(|_| BackendError::Disconnected)
        .and_then(|boot| {
            let _ = sys::close(handle);
            run(&boot)
        });
    if let Err(error) = result {
        println!("phone-check: ended {error:?}");
        return 1;
    }
    0
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Check {
    keys: [bool; 3],
    pressed: [bool; 3],
    slider: [bool; 3],
    keys_active: bool,
    slider_active: bool,
}

impl Check {
    fn new() -> Self {
        Self {
            keys: [false; 3],
            pressed: [false; 3],
            slider: [false; 3],
            keys_active: false,
            slider_active: false,
        }
    }

    fn observe(&mut self, event: Output) {
        match event {
            Output::Key { usage, pressed } if self.keys_active => {
                let Some(index) = KEYS.iter().position(|(key, _)| key.usage() == usage) else {
                    return;
                };
                if pressed {
                    self.pressed[index] = true;
                } else if self.pressed[index] && !self.keys[index] {
                    self.keys[index] = true;
                    println!("phone-check: {} press and release", KEYS[index].1);
                }
            }
            Output::Slider(SliderState::Position(position)) if self.slider_active => {
                let Some(index) = SLIDER
                    .iter()
                    .position(|(expected, _)| *expected == position)
                else {
                    return;
                };
                if !self.slider[index] {
                    self.slider[index] = true;
                    println!("phone-check: slider {}", SLIDER[index].1);
                }
            }
            Output::Terminal { .. } => self.end_run(),
            _ => {}
        }
    }

    fn end_run(&mut self) {
        self.pressed = [false; 3];
        self.keys_active = false;
        self.slider_active = false;
    }
}

fn read_buttons(channel: Handle, receiver: &mut Receiver, check: &mut Check, ready: &mut bool) {
    let mut bytes = [0; BYTES];
    for _ in 0..64 {
        let (len, handles) = match sys::channel_read(channel, &mut bytes, &mut [], 0) {
            Ok(message) => message,
            Err(Error::ShouldWait | Error::TimedOut) => return,
            Err(_) => {
                *ready = false;
                check.end_run();
                return;
            }
        };
        if receiver.restarts(&bytes[..len]) {
            receiver.restart();
            check.end_run();
        }
        match receiver.accept(&bytes[..len], handles) {
            Ok(event) => {
                *ready = !matches!(event, Output::Terminal { .. });
                check.observe(event);
            }
            Err(error) => {
                if *ready {
                    println!("phone-check: input record refused {error:?}");
                }
                *ready = false;
                check.end_run();
            }
        }
    }
}

fn vibrate(view: &mut directory::Client) -> Result<(), ()> {
    let until = Deadline::from_now(Duration::from_secs(2));
    let connection = view
        .connect(
            phone_vibrad::SERVICE,
            schema::PROTOCOL_VIBRATION_CONTROL,
            directory::ENDPOINT_RIGHTS,
            until,
        )
        .map_err(|_| ())?;
    let channel = connection.endpoint.as_handle().as_raw();
    let pulse = phone_vibrad::Request {
        ms: 145,
        strength: 20,
    }
    .encode();
    sys::channel_write(channel, &pulse, &[]).map_err(|_| ())?;
    let mut response = [0; phone_vibrad::BYTES];
    let (len, _) =
        sys::channel_read(channel, &mut response, &mut [], sys::after_ms(1500)).map_err(|_| ())?;
    if let Some((phone_vibrad::Status::Done, after @ [_, 0, 0])) =
        phone_vibrad::decode_reply(&response[..len])
    {
        println!("phone-check: motor stop readback {after:02x?}");
        Ok(())
    } else {
        Err(())
    }
}

fn action(ui: &mut Ui<WindowBackend>, label: &str, parent: Id<Column>) -> Id<Button> {
    let button = ui.add(parent, Button::plain(label));
    ui.set_min_size(button, 0, 50);
    button
}

fn row(ui: &mut Ui<WindowBackend>, body: Id<Column>, label: &str) -> Id<Label> {
    let item = ui.add(body, Row::new().gap(6));
    ui.set_min_size(item, 0, 34);
    let name = ui.add(item, Label::plain(label).size(18));
    ui.set_flex(name, 1);
    ui.add(item, Label::plain("Waiting").size(16).end())
}

fn refresh(ui: &mut Ui<WindowBackend>, label: Id<Label>, value: &str) {
    ui.update(label, |label, _| label.set_plain(value));
}

fn run(boot: &Bootstrap) -> Result<(), BackendError> {
    let needed = |name| boot.handle(name).ok_or(BackendError::Disconnected);
    let events = needed("buttons")?;
    // Init gave this window its own view of the vibration service.
    let mut motor = directory::Client::new(unsafe { OwnedHandle::from_raw(needed("vibration")?) });
    let window = WindowBackend::open(needed("window")?, WIDTH, HEIGHT, TITLE)
        .map_err(|_| BackendError::Disconnected)?;
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, boot);
    if text.families().is_empty() {
        println!("phone-check: no font grant");
        return Err(BackendError::Disconnected);
    }
    let mut ui = Ui::open(
        window,
        UiOptions {
            width: WIDTH,
            height: HEIGHT,
            scale: Scale::ONE,
            text,
            intl: Intl::new(&["en"]),
        },
    )?;
    let body = ui.add(ui.root(), Column::new().padding(12).gap(5));
    ui.set_flex(body, 1);

    let keys = action(&mut ui, "Start button check", body);
    let key_note = ui.add(body, Label::plain("Press and release each key.").size(17));
    let key_rows = KEYS.map(|(_, label)| row(&mut ui, body, label));
    let slider = action(&mut ui, "Start slider check", body);
    let slider_note = ui.add(
        body,
        Label::plain("Move the slider to all three positions.").size(17),
    );
    let slider_rows = SLIDER.map(|(_, label)| row(&mut ui, body, label));
    let haptics = action(&mut ui, "Vibrate", body);
    let motor_note = ui.add(
        body,
        Label::plain("Hold the phone and tap Vibrate.").size(17),
    );
    let confirm = ui.add(body, Row::new().gap(10));
    let felt = ui.add(confirm, Button::plain("Felt it"));
    let missing = ui.add(confirm, Button::plain("Didn’t feel it"));
    for button in [felt, missing] {
        ui.set_min_size(button, 0, 50);
        ui.set_flex(button, 1);
        ui.set_enabled(button, false);
    }

    let mut check = Check::new();
    let mut receiver = Receiver::default();
    let mut ready = false;
    let mut confirm_motor = false;
    let mut displayed = None;
    ui.set_enabled(keys, false);
    ui.set_enabled(slider, false);
    ui.frame()?;
    println!("phone-check: window open");
    loop {
        read_buttons(events, &mut receiver, &mut check, &mut ready);
        let slider_position = receiver.slider();
        let view = (check, slider_position, ready, confirm_motor);
        if displayed != Some(view) {
            displayed = Some(view);
            ui.set_enabled(keys, ready);
            ui.set_enabled(slider, ready);
            ui.set_enabled(felt, confirm_motor);
            ui.set_enabled(missing, confirm_motor);
            for (index, label) in key_rows.into_iter().enumerate() {
                let value = if check.keys[index] {
                    "Passed"
                } else if check.keys_active && check.pressed[index] {
                    "Release"
                } else {
                    "Waiting"
                };
                refresh(&mut ui, label, value);
            }
            for (index, label) in slider_rows.into_iter().enumerate() {
                let current = slider_position == Some(SliderState::Position(SLIDER[index].0));
                let value = if current {
                    "Here"
                } else if check.slider[index] {
                    "Seen"
                } else {
                    "Waiting"
                };
                refresh(&mut ui, label, value);
            }
            refresh(
                &mut ui,
                key_note,
                if !ready {
                    "Waiting for input service."
                } else {
                    "Press and release each key."
                },
            );
            refresh(
                &mut ui,
                slider_note,
                match (ready, slider_position) {
                    (false, _) => "Waiting for input service.",
                    (true, Some(SliderState::Unknown)) => "No slider position detected.",
                    (true, _) => "Move the slider to all three positions.",
                },
            );
        }
        match ui.wait(sys::after_ms(100))? {
            Event::CloseRequested => {
                println!("phone-check: window closed");
                return Ok(());
            }
            Event::Activated(id) if id == keys && ready => {
                check.keys = [false; 3];
                check.pressed = [false; 3];
                check.keys_active = true;
                println!("phone-check: button check started");
            }
            Event::Activated(id) if id == slider && ready => {
                check.slider = [false; 3];
                check.slider_active = true;
                println!("phone-check: slider check started");
                if let Some(state) = receiver.slider() {
                    check.observe(Output::Slider(state));
                }
            }
            Event::Activated(id) if id == haptics => {
                confirm_motor = vibrate(&mut motor).is_ok();
                refresh(
                    &mut ui,
                    motor_note,
                    if confirm_motor {
                        "Did you feel the pulse?"
                    } else {
                        "Pulse unavailable. Try again."
                    },
                );
            }
            Event::Activated(id) if confirm_motor && (id == felt || id == missing) => {
                confirm_motor = false;
                let message = if id == felt {
                    "Pulse felt and motor stopped."
                } else {
                    "Pulse wasn’t felt."
                };
                println!("phone-check: {message}");
                refresh(&mut ui, motor_note, message);
            }
            _ => {}
        }
    }
}
