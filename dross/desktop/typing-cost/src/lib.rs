//! Scripted edit-to-presentation measurements. No physical keyboard or scanout timing.
#![no_std]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use oscar_intl::Intl;
use oscar_notepad::Notepad;
use oscar_scrawl::{Scrawl, spell::Dictionary};
use oscar_six::Six;
use oscar_text::TextSystem;
use oscar_ui::{
    Backend, BackendError, BackendEvent, Cursor, Event, Headless, Id, Input, Key, Mods, Rect,
    Relation, TextState, Ui, UiOptions, backend::FrameMark, widgets::TextArea,
};

#[derive(Clone, Copy, Default)]
pub struct Sample {
    pub started: u64,
    pub dispatch: u64,
    pub handlers: u64,
    pub layout: u64,
    pub prepare: u64,
    pub paint: u64,
    pub copy: u64,
    pub first: u64,
    pub last: u64,
    pub total: u64,
    pub frames: u64,
    pub pixels: u64,
    pub rects: u64,
    pub acknowledgements: u64,
    pub last_ack: u64,
}
/// Observer and presentation accounting live in the diagnostic, not production backends.
pub struct Meter<B> {
    pub inner: B,
    clock: fn() -> u64,
    start: u64,
    mark: u64,
    paint_start: u64,
    pub sample: Sample,
}
impl<B> Meter<B> {
    pub fn new(inner: B, clock: fn() -> u64) -> Self {
        Self {
            inner,
            clock,
            start: 0,
            mark: 0,
            paint_start: 0,
            sample: Sample::default(),
        }
    }
    fn reset(&mut self) {
        self.sample = Sample::default();
        self.start = (self.clock)();
        self.sample.started = self.start;
    }
}
impl<B: Backend> Backend for Meter<B> {
    fn frame_mark(&mut self, mark: FrameMark) {
        let now = (self.clock)();
        match mark {
            FrameMark::Start => self.mark = now,
            FrameMark::LayoutDone => {
                self.sample.layout += now - self.mark;
                self.mark = now;
            }
            FrameMark::Prepared => {
                self.sample.prepare += now - self.mark;
            }
            FrameMark::PaintStart => self.paint_start = now,
            FrameMark::PaintDone => self.sample.paint += now - self.paint_start,
            FrameMark::End => {}
        }
    }
    fn poll(&mut self) -> Result<Option<BackendEvent>, BackendError> {
        let blocked = !self.inner.can_present();
        let event = self.inner.poll()?;
        if blocked && self.inner.can_present() {
            self.sample.acknowledgements += 1;
            self.sample.last_ack = (self.clock)() - self.start;
        }
        Ok(event)
    }
    fn can_present(&self) -> bool {
        self.inner.can_present()
    }
    fn present(&mut self, pixels: &[u32], width: u32, damage: &[Rect]) -> Result<(), BackendError> {
        let start = (self.clock)();
        self.inner.present(pixels, width, damage)?;
        let done = (self.clock)();
        self.sample.copy += done - start;
        self.sample.frames += 1;
        self.sample.rects += damage.len() as u64;
        self.sample.pixels += damage.iter().map(|r| r.w as u64 * r.h as u64).sum::<u64>();
        if self.sample.frames == 1 {
            self.sample.first = done - self.start;
        }
        self.sample.last = done - self.start;
        Ok(())
    }
    fn wait(&mut self, deadline: u64) -> Result<(), BackendError> {
        self.inner.wait(deadline)
    }
    fn now(&self) -> u64 {
        self.inner.now()
    }
    fn dimensions(&self) -> Option<(u32, u32)> {
        self.inner.dimensions()
    }
    fn open_child(
        &self,
        _: u32,
        _: u32,
        _: &str,
        _: Relation,
    ) -> Result<(Self, u32, u32), BackendError> {
        Err(BackendError::Disconnected)
    }
    fn set_text_input(
        &mut self,
        s: Option<oscar_ui::input::TextState>,
    ) -> Result<(), BackendError> {
        self.inner.set_text_input(s)
    }
    fn set_text_state(&mut self, s: TextState) -> Result<(), BackendError> {
        self.inner.set_text_state(s)
    }
    fn set_title(&mut self, s: &str) -> Result<(), BackendError> {
        self.inner.set_title(s)
    }
    fn set_title_mask(&mut self, s: &str, w: u32, h: u32, m: &[u8]) -> Result<(), BackendError> {
        self.inner.set_title_mask(s, w, h, m)
    }
    fn set_cursor(&mut self, c: Cursor) -> Result<(), BackendError> {
        self.inner.set_cursor(c)
    }
    fn set_direction(&mut self, r: bool) -> Result<(), BackendError> {
        self.inner.set_direction(r)
    }
}

enum App {
    Field(Id<TextArea>),
    Notepad(Notepad),
    Scrawl(Scrawl),
    Six(Six),
}
impl App {
    fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        match self {
            Self::Field(_) => {}
            Self::Notepad(a) => {
                a.handle(ui, event);
            }
            Self::Scrawl(a) => {
                a.handle(ui, event);
            }
            Self::Six(a) => a.handle(ui, event),
        }
    }
}
fn settle<B: Backend>(ui: &mut Ui<Meter<B>>, app: &mut App, clock: fn() -> u64) {
    let deadline = clock() + 5_000_000_000;
    loop {
        let event = ui.wait(ui.backend().now()).expect("UI wait");
        if event != Event::Timeout {
            let start = clock();
            app.handle(ui, event);
            ui.backend_mut().sample.handlers += clock() - start;
            continue;
        }
        if ui.backend().can_present() {
            // The timeout path has already attempted a frame. With no in-flight frame,
            // all damage from handlers has been submitted and acknowledged.
            break;
        }
        assert!(clock() < deadline, "presentation acknowledgement timeout");
        let until = ui.backend().now() + 1_000_000;
        ui.backend_mut().wait(until).expect("presentation wait");
    }
}
/// Runs actual application handlers with matching documents and window dimensions.
/// `factory` creates a fresh backend and font system for each case. `paced` waits
/// a deterministic varying 80..180ms between edits, outside the measured interval.
pub fn run<B: Backend>(
    mut factory: impl FnMut() -> (B, TextSystem),
    clock: fn() -> u64,
    paced: bool,
    mut say: impl FnMut(&str),
) {
    say(
        "typing-cost v2: ns; dispatch/handler inclusive, frame phases overlap those; first/last=publish return; total=client quiescent after ack, NOT scanout",
    );
    say(
        "case,paragraphs,sample,op,dispatch_ns,handler_ns,layout_ns,prepare_ns,paint_ns,publish_ns,first_publish_ns,last_publish_ns,settled_ns,frames,damage_pixels,rects,acks,last_ack_ns,started_ns",
    );
    for paragraphs in [1, 100, 1000] {
        let content = "The quick brown fox jumps over the lazy dog.\n\n".repeat(paragraphs);
        for kind in ["field", "notepad", "scrawl", "six"] {
            let (backend, text) = factory();
            let mut ui = Ui::open(
                Meter::new(backend, clock),
                UiOptions {
                    width: 800,
                    height: 600,
                    scale: 1,
                    text,
                    intl: Intl::new(&["en"]),
                },
            )
            .unwrap();
            let mut app = match kind {
                "field" => {
                    let id = ui.add(ui.root(), TextArea::lines(2, 10));
                    ui.update(id, |a, cx| a.set_text(cx, &content));
                    ui.focus(id);
                    App::Field(id)
                }
                "notepad" => {
                    let mut a = Notepad::build(&mut ui);
                    a.opened(&mut ui, "typing.txt", &content);
                    App::Notepad(a)
                }
                "scrawl" => {
                    let mut a = Scrawl::build(
                        &mut ui,
                        Dictionary::new(include_bytes!("../../scrawl/data/en-words.txt")),
                    );
                    a.opened(&mut ui, "typing.md", &content, None);
                    App::Scrawl(a)
                }
                _ => {
                    let mut a = Six::build(&mut ui, 800, 600);
                    let id = a.vim.buffer_id();
                    let b = oscar_six::buffer::Buffer::from_bytes(content.as_bytes()).unwrap();
                    a.read_done_buffer(&mut ui, id, b);
                    a.vim.feed_all("i");
                    App::Six(a)
                }
            };
            settle(&mut ui, &mut app, clock);
            let before = match &app {
                App::Six(a) => a.text(),
                App::Scrawl(a) => String::from(a.text()),
                _ => content.clone(),
            };
            let mut rows = Vec::new();
            for i in 0..110 {
                if paced {
                    let until = ui.backend().now() + 80_000_000 + ((i * 7919) % 100) * 1_000_000;
                    ui.backend_mut().wait(until).unwrap();
                }
                ui.backend_mut().reset();
                let start = clock();
                if i % 2 == 0 {
                    ui.type_text("x");
                } else {
                    ui.input(Input::press(Key::Backspace, Mods::default()));
                }
                ui.backend_mut().sample.dispatch = clock() - start;
                settle(&mut ui, &mut app, clock);
                ui.backend_mut().sample.total = clock() - start;
                let sample = ui.backend().sample;
                // Verify outside the measured interval, without changing editor state.
                match &app {
                    App::Field(id) => assert_eq!(
                        ui.get(*id).unwrap().text().len(),
                        before.len() + usize::from(i % 2 == 0)
                    ),
                    App::Scrawl(a) => {
                        assert_eq!(a.text().len(), before.len() + usize::from(i % 2 == 0))
                    }
                    App::Six(a) => {
                        assert_eq!(a.text().len(), before.len() + usize::from(i % 2 == 0))
                    }
                    App::Notepad(a) => assert_eq!(a.is_changed(), i % 2 == 0),
                }
                assert!(sample.frames > 0, "edit produced no frame");
                if i >= 10 {
                    rows.push(sample);
                }
            }
            match &app {
                App::Field(id) => assert_eq!(ui.get(*id).unwrap().text(), before),
                App::Scrawl(a) => assert_eq!(a.text(), before),
                App::Six(a) => assert_eq!(a.text(), before),
                App::Notepad(a) => assert!(!a.is_changed(), "Notepad failed text round trip"),
            }
            for (i, s) in rows.iter().enumerate() {
                say(&format!(
                    "{kind},{paragraphs},{i},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                    if i % 2 == 0 { "insert" } else { "backspace" },
                    s.dispatch,
                    s.handlers,
                    s.layout,
                    s.prepare,
                    s.paint,
                    s.copy,
                    s.first,
                    s.last,
                    s.total,
                    s.frames,
                    s.pixels,
                    s.rects,
                    s.acknowledgements,
                    s.last_ack,
                    s.started
                ));
            }
            say(&format!("typing-cost case passed: {kind} {paragraphs}"));
        }
    }
    say("typing-cost all checks passed");
}

pub fn headless() -> Headless {
    Headless::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicU64, Ordering};
    fn clock() -> u64 {
        static NOW: AtomicU64 = AtomicU64::new(0);
        NOW.fetch_add(100, Ordering::Relaxed)
    }
    #[test]
    fn observer_counts_all_frames_and_text_round_trip_restores_pixels() {
        let mut text = TextSystem::new(4 << 20);
        text.register(include_bytes!("../../fonts/NotoSans-Regular.ttf"));
        let mut ui = Ui::open(
            Meter::new(Headless::default(), clock),
            UiOptions {
                width: 800,
                height: 600,
                scale: 1,
                text,
                intl: Intl::new(&["en"]),
            },
        )
        .unwrap();
        let id = ui.add(ui.root(), TextArea::document());
        ui.set_flex(id, 1);
        ui.update(id, |a, cx| a.set_text(cx, "abc"));
        ui.focus(id);
        let mut app = App::Field(id);
        settle(&mut ui, &mut app, clock);
        let original = ui.backend().inner.pixels.clone();
        ui.backend_mut().reset();
        ui.type_text("x");
        settle(&mut ui, &mut app, clock);
        assert_eq!(ui.get(id).unwrap().text(), "abcx");
        assert_ne!(ui.backend().inner.pixels, original);
        let first = ui.backend().sample;
        assert_eq!(first.frames, 1);
        assert!(first.pixels < 800 * 600 / 4);
        assert!(first.layout > 0 && first.paint > 0 && first.copy > 0);
        ui.input(Input::press(Key::Backspace, Mods::default()));
        settle(&mut ui, &mut app, clock);
        assert_eq!(ui.get(id).unwrap().text(), "abc");
        assert_eq!(ui.backend().inner.pixels, original);
        assert_eq!(ui.backend().sample.frames, 2);
        assert!(ui.backend().sample.pixels > first.pixels);
        assert!(ui.backend().sample.pixels < 800 * 600 / 2);
    }
}
