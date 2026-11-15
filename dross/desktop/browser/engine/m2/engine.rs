//! The sole owner of Servo, its callbacks and all native GL contexts.
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use oscar_browser_shell::chrome::{Action, PageEvent, TabId};
use servo::{
    DeviceIntPoint, DeviceIntRect, DeviceIntSize, Preferences, RenderingContext, Servo,
    ServoBuilder, ShutdownState,
};
use url::Url;

use crate::{
    Waker,
    clipboard::EngineClipboard,
    context::{Graphics, ReadbackTimings, Timing},
    messages::{
        self, Command, CommandReader, Commands, EngineMessage, EngineTab, Envelope, Event, Events,
        Frame, Frames, Owner, UiState,
    },
    tabs::Tabs,
};

pub struct Config {
    pub options: servo::Opts,
    pub preferences: Option<Preferences>,
    pub graphics: Graphics,
}

pub struct Worker {
    pub commands: Commands,
    pub events: Receiver<EngineMessage>,
    pub frames: Frames,
    thread: Option<JoinHandle<Result<(), String>>>,
}

impl Worker {
    pub fn spawn(config: Config) -> std::io::Result<Self> {
        let waker = Waker::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (commands, reader) = messages::commands(waker.0.clone(), stop.clone());
        let (sender, events) = sync_channel(messages::EVENTS);
        let frames = Frames::default();
        let output = frames.clone();
        let thread = thread::Builder::new()
            .name("ServoOwner".into())
            .spawn(move || {
                let events = Rc::new(Events::new(sender));
                let mut builder = ServoBuilder::default()
                    .opts(config.options)
                    .event_loop_waker(Box::new(waker.clone()));
                if let Some(preferences) = config.preferences {
                    builder = builder.preferences(preferences);
                }
                // All !Send engine/GL values are first constructed on this thread.
                let servo = builder.build();
                servo.setup_logging();
                let clipboard = EngineClipboard::new(events.clone());
                let mut engine = Engine {
                    tabs: Tabs::new(PhysicalSize::new(800, 512), config.graphics),
                    servo: &servo,
                    clipboard: clipboard.clone(),
                    events,
                    frames: output,
                    state: UiState::default(),
                    snapshots: Vec::new(),
                    command_sequence: 0,
                    timings: Timings::default(),
                    kept: crate::session::Keeper::default(),
                    controls: Vec::new(),
                    next_control: 0,
                };
                let result = engine.run(&reader, &waker, &stop);
                // A GPU lost under the browser (its owner restarted) can't be drained or released, so there is no
                // tearing down to do: the GPU's owner already let go of all of it. Keep the tabs and exit for the
                // launcher to start the browser again on a fresh connection (session.rs).
                if result.is_err() && engine.tabs.gpu_lost() {
                    let urls = engine.tabs.urls();
                    crate::session::save(&urls);
                    println!("browser: GPU lost; keeping {} tabs and exiting to start again", urls.len());
                    std::process::exit(crate::session::GPU_LOST);
                }
                // Closed: nothing to open again.
                crate::session::clear();
                if engine.tabs.gpu_lost() {
                    println!("browser: closed with its GPU lost; nothing to tear down");
                    std::process::exit(0);
                }
                // Each shutdown step is logged, so a close that hangs shows where.
                let stopping = Instant::now();
                let step = |what: &str| println!("browser: shutdown {what} ms={}", stopping.elapsed().as_millis());
                step("engine loop ended");
                clipboard.shutdown();
                engine.tabs.shutdown(&engine.state.seat);
                let contexts = engine.tabs.take_contexts();
                step("tabs closed");
                engine.timings.report();
                drop(engine);
                servo.start_shutting_down();
                let deadline = Instant::now() + Duration::from_secs(5);
                while servo.shutdown_state() != ShutdownState::FinishedShuttingDown {
                    assert!(Instant::now() < deadline, "browser engine shutdown timeout");
                    servo.spin_event_loop();
                    waker.0.wait(Duration::from_millis(1));
                }
                step("servo shut down");
                drop(servo);
                drop(clipboard);
                step("servo dropped");
                for context in contexts {
                    assert_eq!(
                        Rc::strong_count(&context),
                        1,
                        "tab rendering context retained"
                    );
                    context.make_current().expect("final tab context current");
                    drop(context);
                }
                step("contexts dropped");
                // Returning is the real JS engine/context destruction boundary.
                result
            })?;
        Ok(Self {
            commands,
            events,
            frames,
            thread: Some(thread),
        })
    }

    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub fn join(&mut self) -> Result<(), String> {
        self.thread
            .take()
            .unwrap()
            .join()
            .map_err(|_| "browser engine owner panicked".to_owned())?
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        self.commands.stop();
        // Never abandon a live engine, including on a UI error. Draining keeps
        // bounded delegate output from blocking the owner's actual shutdown.
        while !thread.is_finished() {
            while self.events.try_recv().is_ok() {}
            self.frames.take(u64::MAX);
            thread::sleep(Duration::from_millis(1));
        }
        let _ = thread.join();
    }
}

#[derive(Default)]
struct Timings {
    pump: Timing,
    updates: Timing,
    paint: Timing,
    readback: Timing,
    details: ReadbackTimings,
    flush: Timing,
    loops: u64,
}
impl Timings {
    fn report(&self) {
        for (stage, timing) in [
            ("servo_pump", &self.pump),
            ("tab_updates", &self.updates),
            ("page_paint", &self.paint),
            ("readback", &self.readback),
            ("context_flush", &self.flush),
        ] {
            timing.report(stage);
        }
        self.details.report();
        #[cfg(target_os = "dross")]
        for (op, count, total, max) in dross_native_vulkan::driver_call_timings() {
            println!("browser: timing agx={op} count={count} total_ns={total} max_ns={max}");
        }
        println!("browser: timing engine_loops={}", self.loops);
    }
}

struct Engine<'a> {
    tabs: Tabs,
    servo: &'a Servo,
    clipboard: Rc<EngineClipboard>,
    events: Rc<Events>,
    frames: Frames,
    state: UiState,
    snapshots: Vec<EngineTab>,
    command_sequence: u64,
    timings: Timings,
    /// The tabs, kept in the profile as they change, to open again if the browser ends without being closed.
    kept: crate::session::Keeper,
    /// The pages' controls the UI shows, by the id it answers with, until it answers or they go.
    controls: Vec<(u64, TabId, servo::EmbedderControl)>,
    next_control: u64,
}

impl Engine<'_> {
    fn focus(&mut self) {
        self.tabs.set_page_focus(
            self.state.window_focused && self.state.page_focused,
            &self.state.seat,
        );
        let owner = self.tabs.active().and_then(|tab| {
            (self.state.window_focused
                && self.state.page_focused
                && tab.document_id() != 0
                && tab.document_id() == self.state.document
                && self.state.active == Some(tab.id))
            .then_some(Owner {
                tab: tab.id,
                document: tab.document_id(),
                focus: self.state.focus,
            })
        });
        self.clipboard.set_owner(owner);
    }

    fn apply_state(&mut self, state: UiState) {
        let changed = self.state.focus != state.focus || self.state.document != state.document;
        if self.state.viewport != state.viewport && state.viewport.0 != 0 && state.viewport.1 != 0 {
            self.tabs
                .resize(PhysicalSize::new(state.viewport.0, state.viewport.1));
        }
        self.state = state;
        if let Some(id) = state.active {
            self.tabs.activate(id, &state.seat);
        }
        if changed {
            if let Some(tab) = self.tabs.active() {
                tab.delegate.text_dirty.set(true);
            }
        }
        self.focus();
    }

    fn command(&mut self, envelope: Envelope) -> Result<bool, String> {
        if envelope.sequence != self.command_sequence + 1 {
            return Err("browser command order differs".into());
        }
        self.command_sequence = envelope.sequence;
        self.apply_state(envelope.state);
        let history = match &envelope.command {
            Command::Action(Action::Back(id))
                if self.tabs.get(*id).is_some_and(|tab| tab.view.can_go_back()) =>
            {
                Some(*id)
            }
            Command::Action(Action::Forward(id))
                if self
                    .tabs
                    .get(*id)
                    .is_some_and(|tab| tab.view.can_go_forward()) =>
            {
                Some(*id)
            }
            Command::Action(Action::Reload(id)) => Some(*id),
            _ => None,
        };
        if let Some(id) = history {
            if let Some(sequence) = self
                .tabs
                .get_mut(id)
                .and_then(|tab| tab.supersede_navigation())
            {
                self.events
                    .emit(Event::NavigationStatus {
                        sequence,
                        tab: id,
                        status: crate::navigation::Status::Superseded,
                    })
                    .map_err(str::to_owned)?;
            }
        }
        let mut handled = true;
        let shutdown = matches!(&envelope.command, Command::Shutdown);
        match envelope.command {
            Command::Shutdown | Command::State => {}
            Command::Open { id, url } => {
                self.tabs.open(
                    self.servo,
                    &self.clipboard,
                    id,
                    Url::parse(&url).map_err(|e| e.to_string())?,
                    &self.state.seat,
                );
            }
            Command::Action(action) => match action {
                Action::Navigate { tab, url } => {
                    if let Some(tab) = self.tabs.get_mut(tab) {
                        if let Some(sequence) = tab
                            .navigate(envelope.sequence, url)
                            .map_err(str::to_owned)?
                        {
                            self.events
                                .emit(Event::NavigationStatus {
                                    sequence,
                                    tab: tab.id,
                                    status: crate::navigation::Status::Superseded,
                                })
                                .map_err(str::to_owned)?;
                        }
                    } else {
                        handled = false;
                        self.events
                            .emit(Event::NavigationStatus {
                                sequence: envelope.sequence,
                                tab,
                                status: crate::navigation::Status::Closed,
                            })
                            .map_err(str::to_owned)?;
                    }
                }
                Action::Activate(id) => self.tabs.activate(id, &self.state.seat),
                Action::Close(id) => {
                    self.clipboard.close(id);
                    self.tabs.close(id, &self.state.seat);
                }
                Action::Back(id) => {
                    if let Some(tab) = self.tabs.get(id).filter(|tab| tab.view.can_go_back()) {
                        tab.view.go_back(1);
                    }
                }
                Action::Forward(id) => {
                    if let Some(tab) = self.tabs.get(id).filter(|tab| tab.view.can_go_forward()) {
                        tab.view.go_forward(1);
                    }
                }
                Action::Reload(id) => {
                    if let Some(tab) = self.tabs.get(id) {
                        tab.view.reload();
                    }
                }
                Action::NewTab => return Err("browser creation requires reserved TabId".into()),
            },
            Command::Page { owner, event } => {
                if let Some(tab) = self.tabs.active_mut().filter(|tab| {
                    tab.id == owner.tab
                        && tab.document_id() == owner.document
                        && owner.document != 0
                        && owner.focus == self.state.focus
                }) {
                    self.state.seat.reconcile(&tab.view);
                    match event {
                        PageEvent::Input(event) => {
                            if matches!(
                                event,
                                oscar_desktop::protocol::Input::Pointer { .. }
                                    | oscar_desktop::protocol::Input::Wheel { .. }
                                    | oscar_desktop::protocol::Input::SecondaryPress { .. }
                            ) {
                                tab.delegate
                                    .cursor
                                    .set(Some(tab.delegate.last_cursor.get()));
                            }
                            tab.input.input(&tab.view, event, &self.state.seat)
                        }
                        PageEvent::Text(text) => tab.input.text(&tab.view, text),
                        PageEvent::Preedit(preedit) => tab.input.preedit(&tab.view, preedit),
                        PageEvent::Focus(focused) => {
                            if !focused {
                                tab.input.cancel(&tab.view, &self.state.seat);
                            }
                            tab.view.set_focused(focused && self.state.window_focused);
                            tab.delegate.text_dirty.set(true);
                        }
                    }
                    self.state.seat.reconcile(&tab.view);
                } else {
                    handled = false;
                }
            }
            Command::ClipboardReply { id, owner, result } => {
                self.clipboard.reply(id, owner, result)
            }
            Command::ControlAnswer { id, answer } => {
                match self.controls.iter().position(|(open, ..)| *open == id) {
                    Some(at) => {
                        let (_, tab, control) = self.controls.remove(at);
                        println!("browser: control={id} tab={} answered {}", tab.0, crate::controls::kind(&answer));
                        crate::controls::resolve(control, answer);
                    }
                    // It went before the answer came: nothing to give it.
                    None => handled = false,
                }
            }
        }
        self.focus();
        if let Some(tab) = self.tabs.active() {
            self.state.seat.reconcile(&tab.view);
        }
        // This acknowledges owner processing, including retained navigation intent.
        // Only NavigationStatus reports engine admission; neither is load completion.
        self.events
            .emit(Event::Applied {
                sequence: envelope.sequence,
                handled,
            })
            .map_err(str::to_owned)?;
        Ok(shutdown)
    }

    fn updates(&mut self) -> Result<(), String> {
        self.tabs.check_failures();
        for id in self.tabs.document_changes() {
            let tab = self.tabs.get(id).unwrap();
            self.clipboard
                .document(id, tab.document_id(), tab.view.committed_document());
            if self.tabs.active_id() == Some(id) {
                self.clipboard.set_owner(None);
            }
        }
        for id in self.tabs.closed() {
            // Its controls go with it: each tells the page it was dismissed as it drops.
            while let Some(at) = self.controls.iter().position(|(_, tab, _)| *tab == id) {
                let (control, ..) = self.controls.remove(at);
                self.events.emit(Event::ControlGone(control)).map_err(str::to_owned)?;
            }
            self.clipboard.close(id);
            self.tabs.close(id, &self.state.seat);
            self.events.emit(Event::Closed(id)).map_err(str::to_owned)?;
        }
        let (new, hidden) = self.tabs.take_controls();
        for (tab, origin, control) in new {
            let Some(prompt) = crate::controls::describe(&control) else {
                continue;
            };
            if let crate::controls::Prompt::Files { .. } = prompt {
                // The browser can reach only its own profile, not the user's files: the page gets no file.
                println!("browser: tab={} file picker dismissed: no files to choose from", tab.0);
                crate::controls::resolve(control, crate::controls::Answer::Dismiss);
                continue;
            }
            self.next_control += 1;
            let id = self.next_control;
            println!("browser: control={id} tab={} {}", tab.0, crate::controls::name(&prompt));
            self.controls.push((id, tab, control));
            self.events
                .emit(Event::Control { id, tab, origin, prompt })
                .map_err(str::to_owned)?;
        }
        for gone in hidden {
            if let Some(at) = self.controls.iter().position(|(_, _, control)| control.id() == gone) {
                let (id, ..) = self.controls.remove(at);
                self.events.emit(Event::ControlGone(id)).map_err(str::to_owned)?;
            }
        }
        let navigation_updates = self.tabs.navigation_updates()?;
        let snapshots = self.tabs.metadata();
        if snapshots != self.snapshots {
            self.events
                .emit(Event::Metadata(snapshots.clone()))
                .map_err(str::to_owned)?;
            self.snapshots = snapshots;
        }
        // Publish real document metadata before acknowledging the exact admitted
        // navigation that committed it. Old commits still update page safety.
        for update in navigation_updates {
            self.events.emit(update).map_err(str::to_owned)?;
        }
        self.focus();
        if let Some(tab) = self.tabs.active() {
            let owner = Owner {
                tab: tab.id,
                document: tab.document_id(),
                focus: self.state.focus,
            };
            let cursor = self
                .state
                .pointer_in_page
                .then(|| tab.delegate.cursor.take())
                .flatten();
            let text = (self.state.page_focused && tab.delegate.text_dirty.replace(false))
                .then(|| tab.delegate.text_state.get());
            if cursor.is_some() || text.is_some() {
                self.events
                    .emit(Event::PageState {
                        owner,
                        text,
                        cursor,
                    })
                    .map_err(str::to_owned)?;
            }
        }
        self.tabs.reap_contexts();
        Ok(())
    }

    fn paint(&mut self) -> Result<(), String> {
        let Some(tab) = self.tabs.active() else {
            return Ok(());
        };
        if !tab.delegate.has_frame.get() || !tab.delegate.redraw.replace(false) {
            return Ok(());
        }
        let started = Instant::now();
        tab.context
            .make_current()
            .map_err(|e| format!("page context current: {e:?}"))?;
        tab.view.paint();
        self.timings.paint.record(started.elapsed());
        if let Some(error) = tab.context.take_failure() {
            return Err(error);
        }
        let mut frame = None;
        if tab
            .view
            .committed_document()
            .filter(|document| tab.view.painted_document() == Some(*document))
            .is_some()
        {
            // Commit metadata may have changed during paint callbacks. Never
            // label a frame with the previous document token.
            let same_document = self.snapshots.iter().any(|snapshot| {
                snapshot.tab.id == tab.id && snapshot.document == tab.document_id()
            });
            if same_document && tab.document_id() != 0 && self.state.active == Some(tab.id) {
                let started = Instant::now();
                let size = tab.context.size();
                let image = tab
                    .context
                    .read_to_image(DeviceIntRect::from_origin_and_size(
                        DeviceIntPoint::zero(),
                        DeviceIntSize::new(size.width as i32, size.height as i32),
                    ))
                    .ok_or("page readback")?;
                self.timings.readback.record(started.elapsed());
                frame = Some(Frame {
                    tab: tab.id,
                    document: tab.document_id(),
                    activation: self.state.activation,
                    viewport_generation: self.state.viewport_generation,
                    metadata_sequence: self.events.sequence(),
                    width: image.width(),
                    height: image.height(),
                    rgba: image.into_raw(),
                });
            }
        }
        self.timings
            .details
            .merge(tab.context.take_readback_timings());
        let started = Instant::now();
        tab.context.present();
        self.timings.flush.record(started.elapsed());
        if let Some(error) = tab.context.take_failure() {
            return Err(error);
        }
        if let Some(frame) = frame {
            self.frames.publish(frame);
        } else {
            // Rendering clears Servo's repaint flag. An identity/metadata gate
            // is not proof that another callback will ask us to paint again.
            tab.delegate.redraw.set(true);
        }
        Ok(())
    }

    fn run(
        &mut self,
        commands: &CommandReader,
        waker: &Waker,
        stop: &AtomicBool,
    ) -> Result<(), String> {
        // The cumulative report also goes to the log while running, for sessions ended by a restart.
        let mut reported = Instant::now();
        loop {
            self.timings.loops += 1;
            if reported.elapsed() >= Duration::from_secs(20) {
                self.timings.report();
                reported = Instant::now();
            }
            if stop.load(Ordering::Acquire) {
                return Err("browser UI requested failure shutdown".into());
            }
            for _ in 0..64 {
                let Some(command) = commands.next() else {
                    break;
                };
                if self.command(command)? {
                    return Ok(());
                }
            }
            let started = Instant::now();
            self.servo.spin_event_loop();
            self.timings.pump.record(started.elapsed());
            let started = Instant::now();
            self.updates()?;
            self.timings.updates.record(started.elapsed());
            self.paint()?;
            if self.kept.due() {
                self.kept.keep(self.tabs.urls());
            }
            waker.0.wait(Duration::from_millis(8));
        }
    }
}
