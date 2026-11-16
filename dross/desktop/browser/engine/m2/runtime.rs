//! Oscar UI owner. No Servo handle or GL context is accessible from this thread.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use dross_rt::{Error, sys};
use oscar_browser_shell::chrome::{
    Action, Chrome, Command as ChromeCommand, Effects, Event as ChromeEvent, PageFrame,
    Tab as Snapshot, TabId,
};
use oscar_browser_shell::page_control::PageControl;
use oscar_browser_shell::window::BrowserWindow;
use oscar_desktop::protocol::{Input, Message};
use oscar_desktop_native::window::Event;
use url::Url;

use crate::{
    clipboard::{NativeClipboard, Target},
    context::Timing,
    engine::{Config, Worker},
    messages::{Command, EngineMessage, EngineTab, Event as EngineEvent, Frame, Owner, UiState},
};

type Result<T> = std::result::Result<T, String>;
fn error(e: impl std::fmt::Debug) -> String {
    format!("{e:?}")
}

#[derive(Default)]
struct Timings {
    clipboard: Timing,
    chrome_tick: Timing,
    shell_event: Timing,
    composition: Timing,
    window_present: Timing,
    message_flush: Timing,
    window_poll: Timing,
    window_snapshot_ack: Timing,
    loops: u64,
    input_packets: u64,
    text_packets: u64,
    preedit_packets: u64,
    text_edit_packets: u64,
    window_packets: u64,
    empty_polls: u64,
    submissions: u64,
    stale_frames: u64,
    rejected_commands: u64,
}
impl Timings {
    fn report(&self, elapsed: Duration, snapshot_pending: bool) {
        for (stage, timing) in [
            ("clipboard", &self.clipboard),
            ("chrome_tick", &self.chrome_tick),
            ("shell_event", &self.shell_event),
            ("composition", &self.composition),
            ("window_present", &self.window_present),
            ("message_flush", &self.message_flush),
            ("window_poll", &self.window_poll),
            ("window_snapshot_ack", &self.window_snapshot_ack),
        ] {
            timing.report(stage);
        }
        println!(
            "browser: timing counts elapsed_ns={} loops={} input_packets={} text_packets={} preedit_packets={} text_edit_packets={} window_packets={} empty_polls={} submissions={} snapshot_pending={} stale_frames={} rejected_commands={}",
            elapsed.as_nanos(),
            self.loops,
            self.input_packets,
            self.text_packets,
            self.preedit_packets,
            self.text_edit_packets,
            self.window_packets,
            self.empty_polls,
            self.submissions,
            u8::from(snapshot_pending),
            self.stale_frames,
            self.rejected_commands
        );
    }
}

struct Ui<'a> {
    worker: Worker,
    window: &'a mut BrowserWindow,
    chrome: Chrome,
    clipboard: NativeClipboard,
    state: UiState,
    focus_identity: Option<(bool, TabId, u64)>,
    tabs: Vec<EngineTab>,
    next_tab: u64,
    message_sequence: u64,
    command_ack: u64,
    last_sent_state: Option<UiState>,
    page: Option<Frame>,
    redraw: bool,
    outgoing: VecDeque<(Message, Instant)>,
    closing: bool,
    disconnected: bool,
    frames: u64,
    pending: Option<Instant>,
    timings: Timings,
    /// The pages' controls open in their windows (page_control.rs), by the engine's id, and the fonts they draw with.
    page_controls: Vec<(u64, PageControl)>,
    fonts: Vec<std::sync::Arc<[u8]>>,
    /// The system picker, and the control waiting for its answer (with whether its page withdrew it meanwhile).
    picker: Option<oscar_file_chooser::client::Picker>,
    picking: Option<(u64, bool)>,
}

/// How long a presented frame may go unacknowledged by a window server that is still there.
const FRAME_DONE_LIMIT: Duration = Duration::from_secs(30);

impl Ui<'_> {
    /// Opens the window for a page's control. One that can't open is dismissed: the page carries on without it.
    fn open_control(&mut self, id: u64, origin: &str, prompt: &crate::controls::Prompt) -> Result<()> {
        if let crate::controls::Prompt::Files { extensions, .. } = prompt {
            return self.open_files(id, extensions);
        }
        let opened = self
            .window
            .modal_connection()
            .map_err(|e| format!("{e:?}"))
            .and_then(|channel| PageControl::open(channel, origin, prompt, &self.fonts).map_err(|e| format!("{e:?}")));
        match opened {
            Ok(control) => {
                println!("browser: control={id} window open");
                self.page_controls.push((id, control));
            }
            Err(why) => {
                println!("browser: control={id} didn't open: {why}");
                self.command(Command::ControlAnswer { id, answer: crate::controls::Answer::Dismiss })?;
            }
        }
        Ok(())
    }

    /// A file input: the system picker shows the user's files over this window. Without a picker, or with one
    /// already asking, the page gets no file.
    fn open_files(&mut self, id: u64, extensions: &[String]) -> Result<()> {
        let asked = match (&mut self.picker, self.picking) {
            (Some(picker), None) => {
                let extensions: Vec<&str> = extensions.iter().map(String::as_str).collect();
                self.window
                    .modal_connection()
                    .map_err(|e| format!("{e:?}"))
                    .and_then(|channel| picker.send(None, &extensions, channel).map_err(|e| format!("{e:?}")))
            }
            (None, _) => Err(String::from("no picker")),
            (Some(_), Some(_)) => Err(String::from("the picker is already open")),
        };
        match asked {
            Ok(()) => {
                println!("browser: control={id} picker asked");
                self.picking = Some((id, false));
                Ok(())
            }
            Err(why) => {
                println!("browser: control={id} picker didn't open: {why}");
                self.command(Command::ControlAnswer { id, answer: crate::controls::Answer::Dismiss })
            }
        }
    }

    /// The picker's answer, when it comes: the file it gave, made readable at its own path, or none.
    fn pump_picker(&mut self) -> Result<()> {
        use oscar_file_chooser::client::Picked;
        let (Some((id, gone)), Some(picker)) = (self.picking, self.picker.as_mut()) else { return Ok(()) };
        let Some(answer) = picker.answer(0) else { return Ok(()) };
        self.picking = None;
        let answer = match answer {
            Ok(Picked::File { name, file }) => match dross_host::add_picked(file, &name, false) {
                Ok(path) => {
                    println!("browser: control={id} picker gave a file");
                    crate::controls::Answer::Files(vec![path])
                }
                Err(why) => {
                    println!("browser: control={id} picked file unusable: {why:?}");
                    crate::controls::Answer::Dismiss
                }
            },
            Ok(Picked::Canceled) => {
                println!("browser: control={id} picker canceled");
                crate::controls::Answer::Dismiss
            }
            Err(why) => {
                println!("browser: control={id} picker failed: {why:?}");
                crate::controls::Answer::Dismiss
            }
        };
        if gone {
            return Ok(());
        }
        self.command(Command::ControlAnswer { id, answer })
    }

    /// Runs the open controls' windows and sends what the user chose.
    fn pump_controls(&mut self) -> Result<()> {
        self.pump_picker()?;
        let mut at = 0;
        while at < self.page_controls.len() {
            let answer = match self.page_controls[at].1.pump() {
                Ok(answer) => answer,
                Err(why) => {
                    println!("browser: control={} window failed: {why:?}", self.page_controls[at].0);
                    Some(crate::controls::Answer::Dismiss)
                }
            };
            match answer {
                Some(answer) => {
                    let (id, _) = self.page_controls.remove(at);
                    self.command(Command::ControlAnswer { id, answer })?;
                }
                None => at += 1,
            }
        }
        Ok(())
    }

    fn command(&mut self, command: Command) -> Result<()> {
        if self.closing {
            return Err("browser command after shutdown barrier".into());
        }
        if matches!(&command, Command::State) && self.last_sent_state == Some(self.state) {
            return Ok(());
        }
        self.worker
            .commands
            .send(self.state, command)
            .map_err(str::to_owned)?;
        self.last_sent_state = Some(self.state);
        Ok(())
    }
    fn send(&mut self, message: Message) -> Result<()> {
        if self.outgoing.len() >= 128 {
            return Err("browser window message backlog".into());
        }
        self.outgoing.push_back((message, Instant::now()));
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        while let Some((message, created)) = self.outgoing.front() {
            if created.elapsed() >= Duration::from_secs(3) {
                return Err("browser window message timeout".into());
            }
            match self.window.send_message(message.clone()) {
                Ok(()) => {
                    self.outgoing.pop_front();
                }
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(Error::PeerClosed) => {
                    self.disconnected = true;
                    return Err("browser window peer closed".into());
                }
                Err(e) => return Err(error(e)),
            }
        }
        Ok(())
    }
    fn active_document(&self) -> u64 {
        self.tabs
            .iter()
            .find(|tab| Some(tab.tab.id) == self.state.active)
            .map_or(0, |tab| tab.document)
    }
    fn focus(&mut self, force: bool) -> Result<()> {
        self.state.page_focused = self.chrome.page_focused();
        self.state.document = self.active_document();
        let identity = self
            .state
            .active
            .filter(|_| self.state.window_focused)
            .map(|tab| (self.state.page_focused, tab, self.state.document));
        if force || identity != self.focus_identity {
            self.state.focus = self
                .state
                .focus
                .checked_add(1)
                .ok_or("browser focus generation exhausted")?;
            self.focus_identity = identity;
        }
        let target = identity.map(|(page, tab, document)| {
            let owner = Owner {
                tab,
                document,
                focus: self.state.focus,
            };
            if page {
                Target::Page(owner)
            } else {
                Target::Chrome(owner)
            }
        });
        self.clipboard.set_target(target);
        Ok(())
    }
    fn sync_tabs(&mut self) -> Result<Effects> {
        let Some(active) = self.state.active else {
            return Ok(Effects::default());
        };
        let snapshots: Vec<_> = self.tabs.iter().map(|tab| tab.tab.clone()).collect();
        let title = &snapshots
            .iter()
            .find(|tab| tab.id == active)
            .ok_or("active UI tab absent")?
            .title;
        let title = oscar_text::clean::identifier(title);
        let end = oscar_text::clean::snap_to_grapheme(&title, oscar_desktop::protocol::MAX_TITLE);
        self.send(Message::SetTitle(title[..end].into()))?;
        self.chrome.set_tabs(&snapshots, active).map_err(error)
    }
    fn activate(&mut self, id: TabId) -> Result<()> {
        if self.state.active == Some(id) {
            return Ok(());
        }
        if !self.tabs.iter().any(|tab| tab.tab.id == id) {
            return Err("unknown UI tab".into());
        }
        self.state.active = Some(id);
        self.state.activation = self
            .state
            .activation
            .checked_add(1)
            .ok_or("browser activation generation exhausted")?;
        self.page = None;
        self.redraw = true;
        self.focus(false)
    }
    fn reserve(&mut self, url: Url) -> Result<TabId> {
        self.next_tab = self
            .next_tab
            .checked_add(1)
            .ok_or("browser tab identity exhausted")?;
        let id = TabId(self.next_tab);
        self.tabs.push(EngineTab {
            tab: Snapshot {
                id,
                title: "New tab".into(),
                url: url.to_string(),
                can_go_back: false,
                can_go_forward: false,
                loading: true,
            },
            document: 0,
        });
        self.activate(id)?;
        // Local reservation makes editing possible now. Only the worker's real
        // WebView construction emits the existing `tab=... created` log.
        self.command(Command::Open {
            id,
            url: url.to_string(),
        })?;
        Ok(id)
    }
    fn remove(&mut self, id: TabId) -> Result<()> {
        let Some(at) = self.tabs.iter().position(|tab| tab.tab.id == id) else {
            return Ok(());
        };
        self.tabs.remove(at);
        if self.state.active == Some(id) {
            self.state.active = None;
            self.page = None;
            self.redraw = true;
            if let Some(tab) = self.tabs.get(at.min(self.tabs.len().saturating_sub(1))) {
                self.activate(tab.tab.id)?;
            } else {
                self.focus(false)?;
            }
        }
        Ok(())
    }
    fn apply(&mut self, effects: Effects) -> Result<()> {
        let mut work = VecDeque::from([effects]);
        while let Some(effects) = work.pop_front() {
            self.redraw |= effects.redraw;
            let mut changed = false;
            for action in effects.actions {
                match action {
                    Action::NewTab => {
                        self.reserve(Url::parse("about:blank").unwrap())?;
                        changed = true;
                    }
                    Action::Activate(id) => {
                        self.activate(id)?;
                        self.command(Command::Action(Action::Activate(id)))?;
                        changed = true;
                    }
                    Action::Close(id) => {
                        self.remove(id)?;
                        self.command(Command::Action(Action::Close(id)))?;
                        changed = true;
                    }
                    Action::Navigate { tab, url } => match address(&url) {
                        Ok(url) => {
                            self.command(Command::Action(Action::Navigate {
                                tab,
                                url: url.to_string(),
                            }))?;
                            // This UI owner cannot consume engine events between
                            // enqueueing the command and installing its guard.
                            self.chrome
                                .navigation_queued(tab, self.worker.commands.sequence())
                                .map_err(error)?;
                        }
                        Err(e) => {
                            eprintln!("browser: invalid address: {e}");
                            work.push_back(
                                self.chrome
                                    .navigate_error(tab, "Enter a valid address.")
                                    .map_err(error)?,
                            );
                        }
                    },
                    action => self.command(Command::Action(action))?,
                }
            }
            if changed {
                work.push_back(self.sync_tabs()?);
            }
            self.focus(false)?;
            for command in effects.commands {
                match command {
                    ChromeCommand::ClipboardRead => self.clipboard.read_chrome(),
                    ChromeCommand::ClipboardWrite(text) => self.clipboard.write_chrome(text),
                    ChromeCommand::TextState(state) => self.send(Message::TextState(state))?,
                    ChromeCommand::TextInput(state) => self.send(Message::EditorState(state))?,
                    ChromeCommand::TextReply(reply) => self.send(Message::TextReply(reply))?,
                    ChromeCommand::Cursor(cursor) => self.send(Message::SetCursor(cursor))?,
                    ChromeCommand::ShowInputPanel(visible) => {
                        self.send(Message::PanelVisible(visible))?
                    }
                    ChromeCommand::PageFocus(_) => {} // Actual Chrome/window focus below is authoritative.
                }
            }
            self.command(Command::State)?;
            for event in effects.page_events {
                if let Some(owner) = self.state.owner() {
                    self.command(Command::Page { owner, event })?;
                }
            }
        }
        Ok(())
    }
    fn event(&mut self, event: ChromeEvent) -> Result<()> {
        let started = Instant::now();
        match &event {
            ChromeEvent::Input(input) => {
                self.state.seat.observe(*input);
                if let Input::Pointer { x, y, .. }
                | Input::Wheel { x, y, .. }
                | Input::SecondaryPress { x, y } = input
                {
                    self.state.pointer_in_page = self.chrome.viewport().contains(*x, *y);
                }
            }
            ChromeEvent::Focus(focused) => {
                self.state.window_focused = *focused;
                self.state.seat.focus(*focused);
            }
            _ => {}
        }
        let effects = self.chrome.event(event, sys::clock()).map_err(error)?;
        self.apply(effects)?;
        self.timings.shell_event.record(started.elapsed());
        Ok(())
    }
    fn engine_message(&mut self, message: EngineMessage) -> Result<()> {
        if message.sequence != self.message_sequence + 1 {
            return Err("browser engine event order differs".into());
        }
        self.message_sequence = message.sequence;
        if self.closing {
            return Ok(());
        }
        match message.event {
            EngineEvent::Control { id, origin, prompt, .. } => self.open_control(id, &origin, &prompt)?,
            EngineEvent::ControlGone(id) => {
                println!("browser: control={id} withdrawn by its page");
                self.page_controls.retain(|(open, _)| *open != id);
                // The picker can't be taken back; what it gives then goes nowhere.
                if let Some((picking, gone)) = &mut self.picking
                    && *picking == id
                {
                    *gone = true;
                }
            }
            EngineEvent::Metadata(tabs) => {
                let previous = self.active_document();
                crate::messages::merge_metadata(&mut self.tabs, tabs);
                if previous != self.active_document() {
                    self.page = None;
                    self.redraw = true;
                    self.focus(true)?;
                    let effects = self
                        .chrome
                        .event(
                            ChromeEvent::Clipboard(Err("Document changed")),
                            sys::clock(),
                        )
                        .map_err(error)?;
                    self.apply(effects)?;
                    if self.chrome.page_focused() {
                        self.send(Message::EditorState(None))?;
                        self.send(Message::TextState(Default::default()))?;
                    }
                }
                let effects = self.sync_tabs()?;
                self.apply(effects)?;
            }
            EngineEvent::Closed(id) => {
                self.remove(id)?;
                let effects = self.sync_tabs()?;
                self.apply(effects)?;
            }
            EngineEvent::NavigationStatus {
                sequence,
                tab,
                status,
            } => {
                if sequence == 0 || sequence > self.worker.commands.sequence() {
                    return Err("browser navigation result has no UI request".into());
                }
                if self.tabs.iter().any(|model| model.tab.id == tab) {
                    println!(
                        "browser: navigation tab={} request={sequence} {status:?}",
                        tab.0
                    );
                    match status {
                        crate::navigation::Status::Accepted => {
                            self.chrome.navigation_admitted(tab, sequence)
                        }
                        crate::navigation::Status::Closed | crate::navigation::Status::Rejected => {
                            self.chrome.navigation_rejected(tab, sequence);
                        }
                        crate::navigation::Status::Superseded => {
                            self.chrome.navigation_superseded(tab, sequence);
                        }
                        crate::navigation::Status::Busy => {}
                    }
                }
            }
            EngineEvent::NavigationCommitted {
                sequence,
                tab,
                url,
                document,
            } => {
                if sequence == 0 || sequence > self.worker.commands.sequence() {
                    return Err("browser navigation commit has no UI request".into());
                }
                if self
                    .tabs
                    .iter()
                    .any(|model| model.tab.id == tab && model.document == document)
                {
                    println!(
                        "browser: navigation committed tab={} request={sequence} document={document}",
                        tab.0
                    );
                    self.chrome
                        .navigation_committed(tab, sequence, &url, document);
                }
            }
            EngineEvent::Applied { sequence, handled } => {
                if sequence != self.command_ack + 1 {
                    return Err("browser command acknowledgement order differs".into());
                }
                self.command_ack = sequence;
                self.timings.rejected_commands += u64::from(!handled);
            }
            EngineEvent::PageState {
                owner,
                text,
                cursor,
            } => {
                if self.state.owner() == Some(owner) {
                    if self.state.page_focused && self.state.window_focused {
                        if let Some(text) = text {
                            let state = self.chrome.page_text_state(text);
                            self.send(Message::EditorState(None))?;
                            self.send(Message::TextState(state))?;
                        }
                    }
                    if self.state.pointer_in_page {
                        if let Some(cursor) = cursor {
                            self.send(Message::SetCursor(cursor))?;
                        }
                    }
                }
            }
            EngineEvent::ClipboardRead { id, owner } => self.clipboard.read_page(id, owner),
            EngineEvent::ClipboardWrite { owner, text } => self.clipboard.write_page(owner, text),
            EngineEvent::ClipboardCancel { id, owner } => self.clipboard.cancel_page(id, owner),
        }
        Ok(())
    }
    fn messages(&mut self) -> Result<()> {
        for _ in 0..128 {
            let Ok(message) = self.worker.events.try_recv() else {
                break;
            };
            self.engine_message(message)?;
        }
        if let Some(frame) = self.worker.frames.take(self.message_sequence) {
            if frame.matches(&self.state) {
                self.page = Some(frame);
                self.redraw = true;
            } else {
                self.timings.stale_frames += 1;
            }
        }
        if self
            .page
            .as_ref()
            .is_some_and(|page| !page.matches(&self.state))
        {
            self.page = None;
            self.redraw = true;
        }
        Ok(())
    }
    fn clipboard(&mut self) -> Result<()> {
        let started = Instant::now();
        self.clipboard.pump(self.window).map_err(error)?;
        while let Some(reply) = self.clipboard.take_chrome_reply() {
            self.event(ChromeEvent::Clipboard(reply))?;
        }
        while let Some((id, owner, result)) = self.clipboard.take_page_reply() {
            self.command(Command::ClipboardReply { id, owner, result })?;
        }
        self.timings.clipboard.record(started.elapsed());
        Ok(())
    }
    fn present(&mut self, pixels: &mut Vec<u32>) -> Result<()> {
        if !self.window.can_present() {
            return Ok(());
        }
        if self.pending.take().is_some() {
            self.frames += 1;
            println!("browser: presented frames={}", self.frames);
        }
        if !self.redraw {
            return Ok(());
        }
        let started = Instant::now();
        self.chrome
            .compose(
                self.page.as_ref().map(|page| PageFrame {
                    width: page.width,
                    height: page.height,
                    rgba: &page.rgba,
                }),
                pixels,
            )
            .map_err(error)?;
        self.timings.composition.record(started.elapsed());
        let (width, height) = self.window.dimensions();
        let started = Instant::now();
        let submitted = self
            .window
            .present_xrgb(width, height, pixels)
            .map_err(error)?;
        self.timings.window_present.record(started.elapsed());
        if submitted {
            self.redraw = false;
            self.pending = Some(Instant::now());
            self.timings.submissions += 1;
        }
        Ok(())
    }
    fn poll(&mut self, deadline: u64) -> Result<Option<Event>> {
        let in_flight = !self.window.can_present();
        let started = Instant::now();
        let event = self.window.poll(deadline);
        self.timings.window_poll.record(started.elapsed());
        if in_flight && self.window.can_present() {
            // Server snapshot acknowledgement, not GPU/scanout completion.
            if let Some(sent) = self.pending {
                self.timings.window_snapshot_ack.record(sent.elapsed());
            }
        }
        match event {
            Ok(event) => {
                self.timings.window_packets += 1;
                Ok(event)
            }
            Err(Error::ShouldWait | Error::TimedOut) => {
                self.timings.empty_polls += 1;
                Ok(None)
            }
            Err(Error::PeerClosed) => {
                self.disconnected = true;
                Err("browser window peer closed".into())
            }
            Err(e) => Err(error(e)),
        }
    }
    fn start_closing(&mut self) -> Result<()> {
        if self.closing {
            return Ok(());
        }
        self.clipboard.shutdown();
        // Normal shutdown is ordered after every previously accepted command.
        self.command(Command::Shutdown)?;
        self.closing = true;
        Ok(())
    }
    fn run(
        &mut self,
        hold: Option<Duration>,
        control: &mut Option<oscar_native_supervisor::AppControl>,
    ) -> Result<()> {
        let started = Instant::now();
        let mut pixels = Vec::new();
        // As the engine does: the cumulative report also goes to the log while running.
        let mut reported = Instant::now();
        loop {
            self.timings.loops += 1;
            if reported.elapsed() >= Duration::from_secs(20) {
                self.timings.report(started.elapsed(), !self.window.can_present());
                reported = Instant::now();
            }
            if hold.is_some_and(|bound| started.elapsed() >= bound) || self.state.active.is_none() {
                self.start_closing()?;
                return Ok(());
            }
            if control
                .as_mut()
                .map(|control| control.poll())
                .transpose()
                .map_err(error)?
                .unwrap_or(false)
            {
                println!("browser: stop requested");
                self.start_closing()?;
                return Ok(());
            }
            self.messages()?;
            self.pump_controls()?;
            self.clipboard()?;
            let now = Instant::now();
            let effects = self.chrome.tick(sys::clock()).map_err(error)?;
            self.apply(effects)?;
            self.timings.chrome_tick.record(now.elapsed());
            self.present(&mut pixels)?;
            // A window server that is slow is waited for: under QEMU's software compositor on five-vm a frame
            // takes 3.4 s (results/browser-every-platform/five-vm-4-d661eed3/qemu.log). One that has gone closes
            // the channel, which ends the browser at once; this bounds only one that is there and never answers.
            if self
                .pending
                .is_some_and(|sent| sent.elapsed() >= FRAME_DONE_LIMIT)
            {
                return Err("browser FrameDone timeout".into());
            }
            let now = Instant::now();
            self.flush()?;
            self.timings.message_flush.record(now.elapsed());
            if self.worker.finished() {
                return Err("browser engine owner exited before UI shutdown".into());
            }
            let mut deadline = sys::after_ms(8);
            if let Some(timer) = self.chrome.next_timer() {
                deadline = deadline.min(timer);
            }
            match self.poll(deadline)? {
                Some(Event::Close) => {
                    println!("browser: close requested");
                    self.start_closing()?;
                    return Ok(());
                }
                // A page's control in its window over this one takes the focus from it, but the page must not hear
                // that: a select or colour picker closes when its page loses focus.
                Some(Event::Focus(false)) if !self.page_controls.is_empty() || self.picking.is_some() => {}
                Some(Event::Focus(focused)) => self.event(ChromeEvent::Focus(focused))?,
                Some(Event::Resized { width, height }) => {
                    let effects = self.chrome.resize(width, height).map_err(error)?;
                    let viewport = self.chrome.viewport();
                    self.state.viewport = (viewport.w, viewport.h);
                    self.state.viewport_generation = self
                        .state
                        .viewport_generation
                        .checked_add(1)
                        .ok_or("browser viewport generation exhausted")?;
                    self.page = None;
                    self.redraw = true;
                    self.apply(effects)?;
                    println!("browser: resize={width}x{height}");
                }
                Some(Event::Input(input)) => {
                    self.timings.input_packets += 1;
                    self.event(ChromeEvent::Input(input))?;
                }
                Some(Event::Text(text)) => {
                    self.timings.text_packets += 1;
                    self.event(ChromeEvent::Text(text))?;
                }
                Some(Event::Preedit(preedit)) => {
                    self.timings.preedit_packets += 1;
                    self.event(ChromeEvent::Preedit(preedit))?;
                }
                Some(Event::TextEdit(edit)) => {
                    self.timings.text_edit_packets += 1;
                    self.event(ChromeEvent::TextEdit(edit))?;
                }
                Some(Event::Clipboard(text)) => self.clipboard.receive(text),
                _ => {}
            }
        }
    }
    fn finish(&mut self) -> Result<()> {
        // Continue native packet draining while the engine tears down JS and GL. An engine that hasn't
        // finished within ENGINE_STOP of the close (a GL call that can't complete once the GPU is lost)
        // ends the process: the GPU service, not this process, keeps its GPU memory until the GPU is idle,
        // so exiting frees nothing in use, and the window goes with it.
        const ENGINE_STOP: Duration = Duration::from_secs(1);
        let closing = Instant::now();
        while !self.worker.finished() {
            if closing.elapsed() > ENGINE_STOP {
                println!(
                    "browser: shutdown engine still running after {} ms; exiting",
                    closing.elapsed().as_millis()
                );
                std::process::exit(70);
            }
            while self.worker.events.try_recv().is_ok() {}
            self.worker.frames.take(u64::MAX);
            if !self.disconnected {
                let _ = self.poll(sys::after_ms(8));
            } else {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let joined = self.worker.join();
        println!("browser: shutdown engine joined");
        let deadline = Instant::now() + Duration::from_secs(3);
        while !self.disconnected && !self.window.can_present() && Instant::now() < deadline {
            let _ = self.poll(sys::after_ms(8));
        }
        if !self.disconnected && !self.window.can_present() {
            return Err("browser final FrameDone timeout".into());
        }
        joined
    }
}

/// Resolve addresses without changing engine origin or certificate policy.
fn address(text: &str) -> std::result::Result<Url, url::ParseError> {
    let text = text.trim();
    if text.contains("://")
        || text.split_once(':').is_some_and(|(scheme, _)| {
            ["about", "data", "file"]
                .iter()
                .any(|known| scheme.eq_ignore_ascii_case(known))
        })
    {
        Url::parse(text)
    } else {
        Url::parse(&format!("https://{text}"))
    }
}

pub fn run(
    config: Config,
    window: &mut BrowserWindow,
    mut chrome: Chrome,
    url: Url,
    hold: Option<Duration>,
    control: &mut Option<oscar_native_supervisor::AppControl>,
    fonts: Vec<std::sync::Arc<[u8]>>,
    picker: Option<oscar_file_chooser::client::Picker>,
) -> Result<(u64, bool)> {
    let (width, height) = window.dimensions();
    let initial = chrome.resize(width, height).map_err(error)?;
    let viewport = chrome.viewport();
    let graphics = match config.graphics {
        crate::context::Graphics::Software => "software",
        crate::context::Graphics::Hardware => "hardware",
    };
    let worker = Worker::spawn(config).map_err(error)?;
    let mut ui = Ui {
        worker,
        window,
        chrome,
        clipboard: NativeClipboard::new(),
        state: UiState {
            viewport: (viewport.w, viewport.h),
            viewport_generation: 1,
            ..UiState::default()
        },
        focus_identity: None,
        tabs: Vec::new(),
        next_tab: 0,
        message_sequence: 0,
        command_ack: 0,
        last_sent_state: None,
        page: None,
        redraw: true,
        outgoing: VecDeque::new(),
        closing: false,
        disconnected: false,
        frames: 0,
        pending: None,
        timings: Timings::default(),
        page_controls: Vec::new(),
        fonts,
        picker,
        picking: None,
    };
    let started = Instant::now();
    let result = (|| {
        // The tabs a GPU loss kept (session.rs), in place of the start page; the first was the active one.
        let kept = crate::session::take();
        if kept.is_empty() {
            ui.reserve(url)?;
        } else {
            println!("browser: opening {} tabs kept when the GPU was lost", kept.len());
            let mut first = None;
            for url in kept {
                first = first.or(Some(ui.reserve(url)?));
            }
            if let Some(first) = first {
                ui.activate(first)?;
            }
        }
        let effects = ui.sync_tabs()?;
        ui.apply(initial)?;
        ui.apply(effects)?;
        println!("browser: started {graphics}");
        ui.run(hold, control)
    })();
    if result.is_err() {
        ui.clipboard.shutdown();
        ui.closing = true;
        ui.worker.commands.stop();
    }
    let finished = ui.finish();
    ui.timings
        .report(started.elapsed(), !ui.window.can_present());
    result?;
    finished?;
    Ok((ui.frames, ui.disconnected))
}
