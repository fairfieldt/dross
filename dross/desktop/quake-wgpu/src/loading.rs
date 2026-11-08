//! Pump lifecycle messages during synchronous world construction without entering graphics.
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
