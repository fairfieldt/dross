//! Native lifecycle boundaries for input, synchronous loading and presentation.
use anyhow::{Result, anyhow};
use dross_rt::{Handle, sys};
use oscar_desktop_native::window::Event;
use std::collections::VecDeque;
use crate::session_control::{self, Message};

/// A session command wins over input from a window whose owner is stopping.
pub enum LoopInput {
    Session(Message),
    Window(Option<Event>),
    Idle,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Presentation {
    Presented,
    WindowClosed,
}

/// Classify only an actual OSCR window send, after GPU completion/readback.
/// A peer that disappears between the last input poll and presentation is the
/// same terminal window as input's PeerClosed. Backpressure, protocol errors,
/// GPU completion and readback failure are not a successful close.
pub fn window_present(result: core::result::Result<(), dross_rt::Error>) -> Result<Presentation> {
    match result {
        Ok(()) => Ok(Presentation::Presented),
        Err(dross_rt::Error::PeerClosed) => Ok(Presentation::WindowClosed),
        Err(error) => Err(anyhow!("present: {error:?}")),
    }
}

pub fn next_input(
    control: impl FnOnce() -> Result<Option<Message>>,
    window: impl FnOnce() -> core::result::Result<Option<Event>, dross_rt::Error>,
) -> Result<LoopInput> {
    if let Some(message) = control()? {
        return Ok(LoopInput::Session(message));
    }
    match window() {
        Ok(event) => Ok(LoopInput::Window(event)),
        Err(dross_rt::Error::PeerClosed) => Ok(LoopInput::Window(Some(Event::Close))),
        Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => Ok(LoopInput::Idle),
        Err(error) => Err(anyhow!("input: {error:?}")),
    }
}

pub fn session(channel: Option<Handle>, restart_pending: bool) -> Result<Option<Message>> {
    let Some(channel) = channel else { return Ok(None) };
    let mut packet = [0; 16];
    match sys::channel_read(channel, &mut packet, &mut [], 0) {
        Ok((n, handles)) => session_control::parse(&packet[..n], handles, restart_pending).map(Some),
        Err(dross_rt::Error::PeerClosed) => Ok(Some(Message::Quit)),
        Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => Ok(None),
        other => Err(anyhow!("session control: {other:?}")),
    }
}

pub fn poll(
    mut window: impl FnMut() -> Result<Option<Event>>,
    mut session: impl FnMut() -> Result<Option<Message>>,
    pending_window: &mut VecDeque<Event>,
    pending_session: &mut VecDeque<Message>,
) -> Result<bool> {
    if let Some(message) = session()? {
        match message {
            Message::Quit => return Ok(false),
            Message::Restarted => pending_session.push_back(message),
        }
    }
    for _ in 0..32 {
        match window()? {
            Some(Event::Close) => return Ok(false),
            Some(event) => pending_window.push_back(event),
            None => break,
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{
        Receiver, SyncSender, TryRecvError, TrySendError, channel, sync_channel,
    };

    // Real host endpoint lifetimes exercise the input -> close -> send race.
    // This fixture is not an emulation of GPU completion or native syscalls.
    fn poll_window(
        events: &Receiver<Event>,
    ) -> core::result::Result<Option<Event>, dross_rt::Error> {
        match events.try_recv() {
            Ok(event) => Ok(Some(event)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(dross_rt::Error::PeerClosed),
        }
    }
    fn send_frame(
        frames: &SyncSender<u32>,
        serial: u32,
    ) -> core::result::Result<(), dross_rt::Error> {
        frames.try_send(serial).map_err(|error| match error {
            TrySendError::Disconnected(_) => dross_rt::Error::PeerClosed,
            TrySendError::Full(_) => dross_rt::Error::ShouldWait,
        })
    }
    #[test]
    fn peer_closes_between_last_input_poll_and_present_without_accepting_a_frame() {
        let (event_owner, events) = channel();
        let (frames, frame_owner) = sync_channel(1);
        assert!(matches!(
            next_input(|| Ok(None), || poll_window(&events)).unwrap(),
            LoopInput::Window(None)
        ));
        // The window was live at the last poll. Its peer can still disappear
        // while the already-submitted frame completes, before its send.
        drop(frame_owner);
        drop(event_owner);
        let outcome = window_present(send_frame(&frames, 1)).unwrap();
        assert_eq!(outcome, Presentation::WindowClosed);
        assert_ne!(outcome, Presentation::Presented);
        // Input and presentation agree on this terminal endpoint, without a
        // successful frame send or any invented FrameDone acknowledgment.
        assert!(matches!(
            next_input(|| Ok(None), || poll_window(&events)).unwrap(),
            LoopInput::Window(Some(Event::Close))
        ));
    }
    #[test]
    fn accepted_present_then_queued_close_preserves_normal_lifecycle_order() {
        let (event_owner, events) = channel();
        let (frames, frame_owner) = sync_channel(1);
        assert!(matches!(
            next_input(|| Ok(None), || poll_window(&events)).unwrap(),
            LoopInput::Window(None)
        ));
        assert_eq!(
            window_present(send_frame(&frames, 1)).unwrap(),
            Presentation::Presented
        );
        assert_eq!(frame_owner.recv().unwrap(), 1);
        event_owner.send(Event::Close).unwrap();
        drop(event_owner);
        drop(frame_owner);
        assert!(matches!(
            next_input(|| Ok(None), || poll_window(&events)).unwrap(),
            LoopInput::Window(Some(Event::Close))
        ));
    }
    #[test]
    fn a_full_present_queue_and_other_errors_are_not_terminal_close() {
        let (frames, frame_owner) = sync_channel(1);
        assert_eq!(
            window_present(send_frame(&frames, 1)).unwrap(),
            Presentation::Presented
        );
        assert_eq!(
            window_present(send_frame(&frames, 2))
                .unwrap_err()
                .to_string(),
            "present: ShouldWait"
        );
        assert_eq!(frame_owner.recv().unwrap(), 1);
        assert!(matches!(frame_owner.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(
            window_present(Err(dross_rt::Error::TimedOut))
                .unwrap_err()
                .to_string(),
            "present: TimedOut"
        );
        assert!(window_present(Err(dross_rt::Error::InvalidArgs)).is_err());
        assert!(window_present(Err(dross_rt::Error::AccessDenied)).is_err());
    }
    #[test]
    fn queued_owned_quit_wins_over_closed_window() {
        let mut pending = VecDeque::from([Message::Quit]);
        let window_called = std::cell::Cell::new(false);
        let step = next_input(
            || Ok(pending.pop_front()),
            || {
                window_called.set(true);
                Err(dross_rt::Error::PeerClosed)
            },
        )
        .unwrap();
        assert!(matches!(step, LoopInput::Session(Message::Quit)));
        assert!(!window_called.get());
        assert!(pending.is_empty());
    }
    #[test]
    fn closed_window_is_normal_without_owned_quit_or_a_rendered_frame() {
        assert!(matches!(
            next_input(|| Ok(None), || Err(dross_rt::Error::PeerClosed)).unwrap(),
            LoopInput::Window(Some(Event::Close))
        ));
    }
    #[test]
    fn malformed_control_and_other_input_errors_remain_errors() {
        assert!(next_input(
            || session_control::parse(b"invalid", 0, false).map(Some),
            || panic!("invalid control must not poll the window")
        )
        .is_err());
        assert!(next_input(|| Ok(None), || Err(dross_rt::Error::InvalidArgs)).is_err());
    }
    #[test]
    fn restart_and_resize_are_delivered_without_reordering() {
        let mut control = VecDeque::from([Message::Restarted]);
        let mut window = VecDeque::from([Event::Resized {
            width: 801,
            height: 603,
        }]);
        assert!(matches!(
            next_input(|| Ok(control.pop_front()), || Ok(window.pop_front())).unwrap(),
            LoopInput::Session(Message::Restarted)
        ));
        assert_eq!(window.len(), 1);
        assert!(matches!(
            next_input(|| Ok(control.pop_front()), || Ok(window.pop_front())).unwrap(),
            LoopInput::Window(Some(Event::Resized {
                width: 801,
                height: 603
            }))
        ));
    }
    #[test]
    fn empty_event_and_wait_are_distinct() {
        assert!(matches!(
            next_input(|| Ok(None), || Ok(None)).unwrap(),
            LoopInput::Window(None)
        ));
        for error in [dross_rt::Error::ShouldWait, dross_rt::Error::TimedOut] {
            assert!(matches!(
                next_input(|| Ok(None), || Err(error)).unwrap(),
                LoopInput::Idle
            ));
        }
    }
    #[test]
    fn close_cancels_loading_and_preserves_prior_resize() {
        let mut events = VecDeque::from([Event::Resized { width: 801, height: 603 }, Event::Close]);
        let (mut window, mut session) = (VecDeque::new(), VecDeque::new());
        assert!(!poll(|| Ok(events.pop_front()), || Ok(None), &mut window, &mut session).unwrap());
        assert!(matches!(window.pop_front(), Some(Event::Resized { width: 801, height: 603 })));
    }
    #[test]
    fn session_quit_does_not_wait_for_window_queue() {
        let (mut window, mut session) = (VecDeque::new(), VecDeque::new());
        assert!(!poll(|| panic!("window must not be read after owned quit"), || Ok(Some(Message::Quit)), &mut window, &mut session).unwrap());
    }
    #[test]
    fn non_close_events_and_restart_are_preserved_in_order() {
        let mut events = VecDeque::from([Event::Focus(false), Event::Focus(true)]);
        let (mut window, mut session) = (VecDeque::new(), VecDeque::new());
        assert!(poll(|| Ok(events.pop_front()), || Ok(Some(Message::Restarted)), &mut window, &mut session).unwrap());
        assert!(matches!(window.pop_front(), Some(Event::Focus(false))));
        assert!(matches!(window.pop_front(), Some(Event::Focus(true))));
        assert!(matches!(session.pop_front(), Some(Message::Restarted)));
    }
    #[test]
    fn one_poll_bounds_input_work() {
        let (mut window, mut session) = (VecDeque::new(), VecDeque::new());
        assert!(poll(|| Ok(Some(Event::Focus(true))), || Ok(None), &mut window, &mut session).unwrap());
        assert_eq!(window.len(), 32);
    }
    #[test]
    fn protocol_error_is_not_reported_as_close() {
        let (mut window, mut session) = (VecDeque::new(), VecDeque::new());
        assert!(poll(|| Ok(None), || Err(anyhow!("malformed control")), &mut window, &mut session).is_err());
    }
}
