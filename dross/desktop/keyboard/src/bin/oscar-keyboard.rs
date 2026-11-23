//! A capability-scoped system input surface. It receives only the active editor's bounded context.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::collections::VecDeque;
use dross_rt::{Handle, bootstrap::Bootstrap, sys};
use oscar_desktop::{
    canvas::Canvas,
    input::{EditCommand, TextEdit, TextState},
    protocol::{Input, Message, TouchPhase},
};
use oscar_desktop_native::window::{Event, Window};
use oscar_keyboard::{Keyboard, Output};
dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("keyboard bootstrap");
    let _ = sys::close(boot);
    let width = b.value_u64("width").expect("keyboard width") as u32;
    let screen_height = b.value_u64("screen-height").expect("screen height") as u32;
    let mut keyboard = Keyboard::new(width, screen_height);
    let channel = b.handle("window").expect("input connection");
    let notify = sys::notify_create().expect("keyboard notification");
    sys::channel_bind(channel, notify, 1).expect("bind keyboard");
    let surface_height = keyboard.class().height(oscar_desktop::input::Purpose::Terminal);
    let mut window = match Window::open(channel, width, surface_height, "") {
        Ok(window) => window,
        Err(error) => {
            dross_rt::println!("keyboard: no input surface ({error:?}); the window server has gone");
            return 1;
        }
    };
    let mut canvas = Canvas::new(width, surface_height).expect("keyboard canvas");
    let (mut session, mut state) = (0u64, None::<TextState>);
    let mut sequence = 0u32;
    let mut pending = None::<(u32, u64, u64, EditCommand)>;
    let mut queue = VecDeque::<EditCommand>::new();
    let (mut dirty, mut pointer_down, mut blocked) = (true, false, false);
    loop {
        let now = sys::clock();
        let mut output = alloc::vec::Vec::new();
        for _ in 0..32 {
            match window.poll(0) {
                Ok(Some(Event::InputContext {
                    session: next,
                    state: next_state,
                })) => {
                    let changed = next != session;
                    if changed {
                        session = next;
                        sequence = 0;
                        pending = None;
                        queue.clear();
                        blocked = false;
                        pointer_down = false;
                        keyboard.cancel();
                    }
                    if let Some(s) = &next_state {
                        if changed || keyboard.options != s.options {
                            keyboard.context(s.options);
                        }
                    } else {
                        keyboard.cancel();
                        queue.clear();
                        pending = None;
                    }
                    state = next_state;
                    dirty = true;
                }
                Ok(Some(Event::TextReply(reply))) if reply.session == session => {
                    if pending.as_ref().is_some_and(|p| p.0 == reply.sequence) {
                        let (_, revision, _, command) = pending.take().unwrap();
                        if !reply.accepted
                            && reply.state.as_ref().is_some_and(|s| s.revision != revision)
                            && matches!(command, EditCommand::Commit(_) | EditCommand::Key { .. })
                        {
                            queue.push_front(command)
                        }
                        state = reply.state;
                        blocked = false;
                    }
                }
                Ok(Some(Event::Input(Input::Touch {
                    device,
                    id,
                    x,
                    y,
                    phase,
                    time,
                }))) => {
                    let id = ((device as u64) << 32) | id as u64;
                    match phase {
                        TouchPhase::Down => output.extend(keyboard.down(id, x, y, time)),
                        TouchPhase::Move => keyboard.motion(id, x, y),
                        TouchPhase::Up => output.extend(keyboard.up(id, x, y, time)),
                        TouchPhase::Cancel => keyboard.cancel_contact(id),
                    }
                    dirty = true;
                }
                Ok(Some(Event::Input(Input::Pointer { x, y, down }))) => {
                    if down && !pointer_down {
                        output.extend(keyboard.down(0, x, y, now));
                    } else if !down && pointer_down {
                        output.extend(keyboard.up(0, x, y, now));
                    } else if down {
                        keyboard.motion(0, x, y);
                    }
                    pointer_down = down;
                    dirty = true;
                }
                Ok(Some(Event::Close)) | Err(dross_rt::Error::PeerClosed) => return 0,
                Ok(None) => continue,
                Err(dross_rt::Error::ShouldWait | dross_rt::Error::TimedOut) => break,
                Err(_) => return 1,
                _ => {}
            }
        }
        if state.is_some() {
            output.extend(keyboard.repeat(now));
        }
        for action in output {
            match action {
                Output::Hide => {
                    queue.clear();
                    keyboard.cancel();
                    let _ = window.send_message(Message::PanelVisible(false));
                    dirty = true;
                }
                Output::Edit(command) if queue.len() < 64 && !blocked => {
                    queue.push_back(command);
                    dirty = true;
                }
                _ => {}
            }
        }
        if pending
            .as_ref()
            .is_some_and(|p| now.saturating_sub(p.2) > 2_000_000_000)
        {
            blocked = true;
            queue.clear();
            keyboard.cancel();
            dirty = true;
        }
        if pending.is_none() && !blocked {
            if let Some(s) = &state {
                if let Some(command) = queue.pop_front() {
                    sequence = sequence.checked_add(1).expect("keyboard session sequence");
                    if window
                        .send_message(Message::TextEdit(TextEdit {
                            session,
                            sequence,
                            widget: s.widget,
                            revision: s.revision,
                            command: command.clone(),
                        }))
                        .is_err()
                    {
                        return 1;
                    }
                    pending = Some((sequence, s.revision, now, command));
                }
            }
        }
        if dirty && window.can_present() {
            keyboard.paint(&mut canvas);
            if blocked {
                let r = oscar_desktop::canvas::Rect::new(0, 0, width, 20);
                canvas.fill(r, 0xffdc68);
                canvas.text(4, 2, "App is not responding", 0x101010, r);
            }
            if window.present(canvas.pixels()).is_err() {
                return 1;
            }
            dirty = false;
        }
        let timeout = if blocked {
            u64::MAX
        } else {
            pending
                .as_ref()
                .map_or(u64::MAX, |p| p.2.saturating_add(2_000_000_000))
        };
        let deadline = keyboard.next_repeat().unwrap_or(u64::MAX).min(timeout);
        let _ = sys::notify_wait(notify, deadline);
    }
}
