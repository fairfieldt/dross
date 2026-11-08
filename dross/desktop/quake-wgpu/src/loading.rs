//! Pump lifecycle messages during synchronous world construction without entering graphics.
use anyhow::{Result, anyhow};
use dross_rt::{Handle, sys};
use oscar_desktop_native::window::Event;
use std::collections::VecDeque;
use crate::session_control::{self, Message};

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
