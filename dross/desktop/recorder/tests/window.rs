use oscar_intl::Intl;
use oscar_recorder::{METER_STEPS, Recorder, Request, Why, clock, file_name, meter_steps, mix, wav_header};
use oscar_text::TextSystem;
use oscar_ui::{Action, BackendEvent, Event, Headless, Role, Ui, UiOptions};
use std::{fs, path::Path};

fn opened(microphone: bool, files: bool) -> (Ui<Headless>, Recorder) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut text = TextSystem::new(1 << 20);
    text.register(Box::leak(fs::read(dir.join("fonts/NotoSans-Regular.ttf")).unwrap().into_boxed_slice()));
    let options = UiOptions { width: 320, height: 132, scale: 1, text, intl: Intl::new(&["en"]) };
    let mut ui = Ui::open(Headless::default(), options).unwrap();
    let app = Recorder::build(&mut ui, microphone, files);
    ui.frame().unwrap();
    (ui, app)
}
fn settle(ui: &mut Ui<Headless>, app: &mut Recorder) {
    let now = ui.backend().clock;
    loop {
        match ui.wait(now).unwrap() {
            Event::Timeout => return,
            event => app.handle(ui, event),
        }
    }
}
fn press(ui: &mut Ui<Headless>, app: &mut Recorder, name: &str) {
    let id = ui.find(Role::Button, name).unwrap().id;
    ui.invoke(id, Action::Activate);
    settle(ui, app);
}
fn says(ui: &mut Ui<Headless>, text: &str) -> bool {
    ui.find(Role::Label, text).is_some()
}

#[test]
fn record_then_stop_asks_the_driver_and_reports_the_file() {
    let (mut ui, mut app) = opened(true, true);
    assert!(says(&mut ui, "Press Record to start."));
    press(&mut ui, &mut app, "Record");
    assert_eq!(app.take_requests(), [Request::Start]);
    // Nothing changes until the microphone really started.
    assert!(!app.is_recording() && ui.find(Role::Button, "Stop").is_none());
    app.started(&mut ui);
    assert!(app.is_recording() && says(&mut ui, "Recording 0:00"));
    app.progress(&mut ui, 48_000 * 65, 16384);
    assert!(says(&mut ui, "Recording 1:05"));
    assert_eq!(ui.find(Role::ProgressBar, "Level").unwrap().value, format!("{}/{METER_STEPS}", meter_steps(16384)));
    press(&mut ui, &mut app, "Stop");
    assert_eq!(app.take_requests(), [Request::Stop]);
    app.playback_available(&mut ui, true);
    app.saved(&mut ui, "Recording 3.wav");
    assert!(!app.is_recording() && says(&mut ui, "Saved Recording 3.wav"));
    assert!(ui.find(Role::Button, "Record").is_some());
    press(&mut ui, &mut app, "Play");
    assert_eq!(app.take_requests(), [Request::Play]);
    assert_eq!(app.last_recording(), Some("Recording 3.wav"));
}

#[test]
fn failures_return_to_idle_with_the_reason() {
    let (mut ui, mut app) = opened(true, true);
    press(&mut ui, &mut app, "Record");
    app.take_requests();
    app.start_failed(&mut ui, &Why::Busy);
    assert!(!app.is_recording() && says(&mut ui, "Can't start: the microphone is busy"));
    press(&mut ui, &mut app, "Record");
    app.started(&mut ui);
    app.save_failed(&mut ui, &Why::DiskFull);
    assert!(!app.is_recording() && says(&mut ui, "Can't save: the disk is full"));
    app.start_failed(&mut ui, &Why::Gone);
    assert!(says(&mut ui, "Can't start: the microphone stopped working"));
    app.save_failed(&mut ui, &Why::Other("TimedOut".into()));
    assert!(says(&mut ui, "Can't save: it failed (TimedOut)"));
}

#[test]
fn without_a_microphone_or_a_folder_it_cannot_record() {
    for (microphone, files, message) in [(false, true, "No microphone."), (true, false, "Recordings can't be saved here."), (false, false, "No microphone.")] {
        let (mut ui, mut app) = opened(microphone, files);
        assert!(says(&mut ui, message));
        let button = ui.find(Role::Button, "Record").unwrap();
        assert!(!button.enabled);
        ui.invoke(button.id, Action::Activate);
        settle(&mut ui, &mut app);
        assert!(app.take_requests().is_empty());
    }
}

#[test]
fn closing_while_recording_stops_first() {
    let (mut ui, mut app) = opened(true, true);
    press(&mut ui, &mut app, "Record");
    app.take_requests();
    app.started(&mut ui);
    ui.backend_mut().pending.push_back(BackendEvent::CloseRequested);
    settle(&mut ui, &mut app);
    assert_eq!(app.take_requests(), [Request::Stop]);
    assert!(app.closed);
}

#[test]
fn samples_mix_to_mono_and_the_file_is_a_valid_wav() {
    let mut frames = Vec::new();
    for sample in [300i16, 0, -300, 1000, 2000, 3000, -32768, -32768, -32768] {
        frames.extend_from_slice(&sample.to_le_bytes());
    }
    let mut out = Vec::new();
    assert_eq!(mix(&frames, 3, &mut out), 32768);
    assert_eq!(out, [0, 0, 0xd0, 0x07, 0x00, 0x80]);
    let header = wav_header(48_000);
    assert_eq!(&header[..4], b"RIFF");
    assert_eq!(u32::from_le_bytes(header[4..8].try_into().unwrap()), 36 + 96_000);
    assert_eq!(&header[20..36], &[1, 0, 1, 0, 0x80, 0xbb, 0, 0, 0x00, 0x77, 0x01, 0, 2, 0, 16, 0]);
    assert_eq!(u32::from_le_bytes(header[40..44].try_into().unwrap()), 96_000);
    assert_eq!((clock(0), clock(599), file_name(2)), ("0:00".into(), "9:59".into(), "Recording 2.wav".into()));
    assert_eq!((meter_steps(0), meter_steps(1), meter_steps(32768), meter_steps(16384)), (0, 0, 240, 224));
    assert!(meter_steps(100) < meter_steps(101 * 2) && meter_steps(23170) == 230);
}
