//! Owned messages between the Oscar UI and the single Servo/GL owner.
//! No engine handle, GL object, callback or shared mutable pixel slice crosses here.
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};

use oscar_browser_shell::chrome::{Action, PageEvent, Tab, TabId};
use oscar_browser_shell::wake::WakeSignal;
use oscar_desktop::protocol::{Cursor, TextState};

use crate::input::Seat;

const COMMANDS: usize = 4096;
const COMMAND_BYTES: usize = 8 << 20;
pub const EVENTS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    pub tab: TabId,
    pub document: u64,
    pub focus: u64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct UiState {
    pub active: Option<TabId>,
    pub activation: u64,
    pub document: u64,
    pub focus: u64,
    pub window_focused: bool,
    pub page_focused: bool,
    pub pointer_in_page: bool,
    pub viewport: (u32, u32),
    pub viewport_generation: u64,
    pub seat: Seat,
}

impl UiState {
    pub fn owner(&self) -> Option<Owner> {
        self.active.map(|tab| Owner {
            tab,
            document: self.document,
            focus: self.focus,
        })
    }
}

pub enum Command {
    Shutdown,
    Open {
        id: TabId,
        url: String,
    },
    Action(Action),
    State,
    Page {
        owner: Owner,
        event: PageEvent,
    },
    ClipboardReply {
        id: u64,
        owner: Owner,
        result: Result<String, &'static str>,
    },
    /// The user's answer to a page's control (controls.rs), by the id its Event::Control gave.
    ControlAnswer {
        id: u64,
        answer: crate::controls::Answer,
    },
}

impl Command {
    fn bytes(&self) -> usize {
        std::mem::size_of::<Envelope>()
            + match self {
                Self::Open { url, .. } | Self::Action(Action::Navigate { url, .. }) => {
                    url.capacity()
                }
                Self::Page {
                    event: PageEvent::Text(text),
                    ..
                } => text.capacity(),
                Self::Page {
                    event: PageEvent::Preedit(preedit),
                    ..
                } => {
                    preedit.utf8.capacity()
                        + preedit.segments.capacity()
                            * std::mem::size_of::<oscar_desktop::protocol::PreeditSegment>()
                }
                Self::ClipboardReply {
                    result: Ok(text), ..
                } => text.capacity(),
                Self::ControlAnswer {
                    answer: crate::controls::Answer::Confirm(Some(text)),
                    ..
                } => text.capacity(),
                Self::ControlAnswer {
                    answer: crate::controls::Answer::Select(chosen),
                    ..
                } => chosen.capacity() * std::mem::size_of::<usize>(),
                _ => 0,
            }
    }
}

pub struct Envelope {
    pub sequence: u64,
    pub state: UiState,
    pub command: Command,
    bytes: usize,
}

pub struct Commands {
    sender: SyncSender<Envelope>,
    bytes: Arc<AtomicUsize>,
    sequence: u64,
    pub wake: WakeSignal,
    pub stop: Arc<AtomicBool>,
}

pub struct CommandReader {
    receiver: Receiver<Envelope>,
    bytes: Arc<AtomicUsize>,
}

pub fn commands(wake: WakeSignal, stop: Arc<AtomicBool>) -> (Commands, CommandReader) {
    let (sender, receiver) = sync_channel(COMMANDS);
    let bytes = Arc::new(AtomicUsize::new(0));
    (
        Commands {
            sender,
            bytes: bytes.clone(),
            sequence: 0,
            wake,
            stop,
        },
        CommandReader { receiver, bytes },
    )
}

impl Commands {
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn send(&mut self, state: UiState, command: Command) -> Result<(), &'static str> {
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or("browser command sequence exhausted")?;
        let bytes = command.bytes();
        if self
            .bytes
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(bytes)
                    .filter(|total| *total <= COMMAND_BYTES)
            })
            .is_err()
        {
            return Err("browser engine command byte limit");
        }
        match self.sender.try_send(Envelope {
            sequence,
            state,
            command,
            bytes,
        }) {
            Ok(()) => {
                self.sequence = sequence;
                self.wake.wake();
                Ok(())
            }
            Err(error) => {
                self.bytes.fetch_sub(bytes, Ordering::AcqRel);
                Err(match error {
                    TrySendError::Full(_) => "browser engine command queue full",
                    TrySendError::Disconnected(_) => "browser engine owner disconnected",
                })
            }
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.wake.wake();
    }
}

impl CommandReader {
    pub fn next(&self) -> Option<Envelope> {
        let envelope = self.receiver.try_recv().ok()?;
        self.bytes.fetch_sub(envelope.bytes, Ordering::AcqRel);
        Some(envelope)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineTab {
    pub tab: Tab,
    pub document: u64,
}

/// Engine status updates existing UI reservations; membership/selection remain
/// UI-owned even when creation, closure and old metadata cross in flight.
pub fn merge_metadata(local: &mut [EngineTab], remote: Vec<EngineTab>) {
    for incoming in remote {
        if let Some(tab) = local.iter_mut().find(|tab| tab.tab.id == incoming.tab.id) {
            *tab = incoming;
        }
    }
}

pub enum Event {
    /// A control a page asks the user to answer (controls.rs): the UI shows it, saying which page asks, and answers
    /// with Command::ControlAnswer and this id.
    Control {
        id: u64,
        tab: TabId,
        origin: String,
        prompt: crate::controls::Prompt,
    },
    /// The page withdrew the control, or its tab went: the UI closes it.
    ControlGone(u64),
    Metadata(Vec<EngineTab>),
    NavigationStatus {
        sequence: u64,
        tab: TabId,
        status: crate::navigation::Status,
    },
    // The accepted document really committed. The payload describes the current
    // metadata, which may already include a later genuine script navigation.
    NavigationCommitted {
        sequence: u64,
        tab: TabId,
        url: String,
        document: u64,
    },
    Closed(TabId),
    Applied {
        sequence: u64,
        handled: bool,
    },
    PageState {
        owner: Owner,
        text: Option<TextState>,
        cursor: Option<Cursor>,
    },
    ClipboardRead {
        id: u64,
        owner: Owner,
    },
    ClipboardWrite {
        owner: Owner,
        text: String,
    },
    ClipboardCancel {
        id: u64,
        owner: Owner,
    },
}

pub struct EngineMessage {
    pub sequence: u64,
    pub event: Event,
}

/// Created and used only by the engine owner, including its delegate callbacks.
pub struct Events {
    sender: SyncSender<EngineMessage>,
    sequence: Cell<u64>,
}

impl Events {
    pub fn new(sender: SyncSender<EngineMessage>) -> Self {
        Self {
            sender,
            sequence: Cell::new(0),
        }
    }

    pub fn emit(&self, event: Event) -> Result<(), &'static str> {
        let sequence = self
            .sequence
            .get()
            .checked_add(1)
            .ok_or("browser engine event sequence exhausted")?;
        self.sender
            .send(EngineMessage { sequence, event })
            .map_err(|_| "browser UI disconnected")?;
        self.sequence.set(sequence);
        Ok(())
    }

    pub fn sequence(&self) -> u64 {
        self.sequence.get()
    }
}

pub struct Frame {
    pub tab: TabId,
    pub document: u64,
    pub activation: u64,
    pub viewport_generation: u64,
    pub metadata_sequence: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Frame {
    pub fn matches(&self, state: &UiState) -> bool {
        Some(self.tab) == state.active
            && self.document != 0
            && self.document == state.document
            && self.activation == state.activation
            && self.viewport_generation == state.viewport_generation
            && (self.width, self.height) == state.viewport
    }
}

#[derive(Clone, Default)]
pub struct Frames(Arc<Mutex<Option<Frame>>>);

impl Frames {
    pub fn publish(&self, frame: Frame) {
        let previous = self.0.lock().unwrap().replace(frame);
        // Releasing a large old allocation must not hold the handoff lock.
        drop(previous);
    }

    /// A frame cannot overtake the metadata that identifies its real document.
    pub fn take(&self, metadata_sequence: u64) -> Option<Frame> {
        let mut frame = self.0.lock().unwrap();
        if frame
            .as_ref()
            .is_some_and(|frame| frame.metadata_sequence <= metadata_sequence)
        {
            frame.take()
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oscar_desktop::protocol::{Input, Key, KeyState, Mods};

    fn state() -> UiState {
        UiState {
            active: Some(TabId(1)),
            activation: 1,
            document: 2,
            focus: 3,
            viewport: (2, 2),
            viewport_generation: 4,
            ..UiState::default()
        }
    }
    fn frame() -> Frame {
        Frame {
            tab: TabId(1),
            document: 2,
            activation: 1,
            viewport_generation: 4,
            metadata_sequence: 7,
            width: 2,
            height: 2,
            rgba: vec![0; 16],
        }
    }

    #[test]
    fn transport_is_send_without_transferring_any_engine_handle() {
        fn send<T: Send>() {}
        send::<Envelope>();
        send::<EngineMessage>();
        send::<Frame>();
        send::<CommandReader>();
    }

    #[test]
    fn delayed_metadata_cannot_resurrect_closed_tab_or_remove_ui_reservation() {
        fn tab(id: u64, url: &str) -> EngineTab {
            EngineTab {
                tab: Tab {
                    id: TabId(id),
                    title: "New tab".into(),
                    url: url.into(),
                    can_go_back: false,
                    can_go_forward: false,
                    loading: true,
                },
                document: 0,
            }
        }
        let mut local = vec![tab(2, "https://kept.example/"), tab(3, "about:blank")];
        merge_metadata(
            &mut local,
            vec![
                tab(1, "https://closed.example/"),
                tab(2, "https://updated.example/"),
            ],
        );
        assert_eq!(
            local.iter().map(|tab| tab.tab.id).collect::<Vec<_>>(),
            vec![TabId(2), TabId(3)]
        );
        assert_eq!(local[0].tab.url, "https://updated.example/");
        assert_eq!(local[1].tab.url, "about:blank");
    }

    #[test]
    fn frame_waits_for_metadata_and_cannot_replace_another_owner_or_viewport() {
        let frames = Frames::default();
        frames.publish(frame());
        assert!(frames.take(6).is_none());
        let frame = frames.take(7).unwrap();
        assert!(frame.matches(&state()));
        for changed in [
            UiState {
                active: Some(TabId(2)),
                ..state()
            },
            UiState {
                document: 3,
                ..state()
            },
            UiState {
                activation: 2,
                ..state()
            },
            UiState {
                viewport_generation: 5,
                ..state()
            },
            UiState {
                viewport: (3, 2),
                ..state()
            },
            UiState {
                document: 0,
                ..state()
            },
        ] {
            assert!(!frame.matches(&changed));
        }
        // Window focus changes do not invalidate correct cached page pixels.
        assert!(frame.matches(&UiState {
            focus: 9,
            window_focused: true,
            ..state()
        }));
    }

    #[test]
    fn queue_limit_is_explicit_and_keeps_all_accepted_edges_and_sequence() {
        let (mut sender, reader) =
            commands(WakeSignal::default(), Arc::new(AtomicBool::new(false)));
        let mut seat = state();
        let press = Input::Key {
            usage: 4,
            logical: Key::Character('a'),
            state: KeyState::Press,
            mods: Mods::default(),
        };
        for index in 0..COMMANDS {
            seat.seat.observe(press);
            sender
                .send(
                    seat,
                    Command::Page {
                        owner: seat.owner().unwrap(),
                        event: PageEvent::Input(press),
                    },
                )
                .unwrap();
            assert_eq!(sender.sequence, (index + 1) as u64);
        }
        assert_eq!(
            sender.send(seat, Command::State),
            Err("browser engine command queue full")
        );
        assert_eq!(sender.sequence, COMMANDS as u64);
        let first = reader.next().unwrap();
        assert_eq!(first.sequence, 1);
        assert!(
            matches!(first.command,Command::Page {event:PageEvent::Input(event),..} if event==press)
        );
        let release = Input::Key {
            usage: 4,
            logical: Key::Character('a'),
            state: KeyState::Release,
            mods: Mods::default(),
        };
        sender
            .send(
                seat,
                Command::Page {
                    owner: seat.owner().unwrap(),
                    event: PageEvent::Input(release),
                },
            )
            .unwrap();
        for sequence in 2..=COMMANDS as u64 {
            assert_eq!(reader.next().unwrap().sequence, sequence);
        }
        let last = reader.next().unwrap();
        assert_eq!(last.sequence, COMMANDS as u64 + 1);
        assert!(
            matches!(last.command,Command::Page {event:PageEvent::Input(event),..} if event==release)
        );
        assert_eq!(sender.bytes.load(Ordering::Acquire), 0);
    }

    #[test]
    fn oversized_text_is_rejected_before_acceptance_or_sequence_advance() {
        let (mut sender, reader) =
            commands(WakeSignal::default(), Arc::new(AtomicBool::new(false)));
        let state = state();
        assert_eq!(
            sender.send(
                state,
                Command::Page {
                    owner: state.owner().unwrap(),
                    event: PageEvent::Text("x".repeat(COMMAND_BYTES))
                }
            ),
            Err("browser engine command byte limit")
        );
        assert!(reader.next().is_none());
        assert_eq!(sender.sequence, 0);
        assert_eq!(sender.bytes.load(Ordering::Acquire), 0);
        sender.send(state, Command::Shutdown).unwrap();
        assert_eq!(reader.next().unwrap().sequence, 1);
    }

    #[test]
    fn blocked_owner_does_not_block_ui_command_acceptance_or_retarget_old_frame() {
        let (mut sender, reader) =
            commands(WakeSignal::default(), Arc::new(AtomicBool::new(false)));
        let (ready, waiting) = std::sync::mpsc::channel();
        let (release, gate) = std::sync::mpsc::channel();
        let frames = Frames::default();
        let output = frames.clone();
        let owner = std::thread::spawn(move || {
            ready.send(()).unwrap();
            gate.recv().unwrap();
            output.publish(frame());
            let created = reader.next().unwrap();
            assert!(matches!(
                created.command,
                Command::Open { id: TabId(2), .. }
            ));
            assert_eq!(reader.next().unwrap().sequence, 2);
        });
        waiting.recv().unwrap();
        let selected = UiState {
            active: Some(TabId(2)),
            activation: 2,
            document: 0,
            ..state()
        };
        // The real bounded send is nonblocking while the owner remains gated.
        sender
            .send(
                selected,
                Command::Open {
                    id: TabId(2),
                    url: "about:blank".into(),
                },
            )
            .unwrap();
        sender
            .send(
                selected,
                Command::Action(Action::Navigate {
                    tab: TabId(2),
                    url: "https://example.com/".into(),
                }),
            )
            .unwrap();
        release.send(()).unwrap();
        owner.join().unwrap();
        assert!(!frames.take(7).unwrap().matches(&selected));
    }
}
