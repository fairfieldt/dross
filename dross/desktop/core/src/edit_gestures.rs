//! Three-finger shortcuts apply to one focused editor. Briefly hold the first fingertip
//! so joining fingers cannot move its selection before a copy/cut gesture is recognized.
use super::*;
use crate::input::{Privacy, Purpose};
use crate::protocol::TouchPoint;

const JOIN_NS: u64 = 120_000_000;
const DOUBLE_PINCH_NS: u64 = 1_200_000_000;
#[derive(Clone, Copy, PartialEq, Eq)]
struct Editor {
    window: u32,
    session: u64,
    widget: u64,
    revision: u64,
    secret: bool,
}
#[derive(Clone, Copy)]
struct Shape {
    ids: [u32; 3],
    x: i64,
    y: i64,
    spread: i64,
}
impl Shape {
    fn of(points: &[TouchPoint]) -> Option<Self> {
        let [a, b, c] = points else { return None };
        let mut ids = [a.id, b.id, c.id];
        ids.sort_unstable();
        let (ax, ay) = (i64::from(a.x), i64::from(a.y));
        let (bx, by) = (i64::from(b.x), i64::from(b.y));
        let (cx, cy) = (i64::from(c.x), i64::from(c.y));
        let spread =
            ax.max(bx).max(cx) - ax.min(bx).min(cx) + ay.max(by).max(cy) - ay.min(by).min(cy);
        Some(Self {
            ids,
            x: (ax + bx + cx) / 3,
            y: (ay + by + cy) / 3,
            spread,
        })
    }
    fn shortcut(&self, next: Self) -> Option<(char, u8)> {
        if self.ids != next.ids {
            return None;
        }
        let (dx, dy, dspread) = (next.x - self.x, next.y - self.y, next.spread - self.spread);
        if dx.abs() >= 48 && dx.abs() > 2 * dy.abs() && dx.abs() > 2 * dspread.abs() {
            Some(('z', Mods::CTRL | if dx > 0 { Mods::SHIFT } else { 0 }))
        } else if dspread.abs() >= 36.max(self.spread / 5)
            && dspread.abs() > 2 * dx.abs().max(dy.abs())
        {
            Some((if dspread < 0 { 'c' } else { 'v' }, Mods::CTRL))
        } else {
            None
        }
    }
}
#[derive(Clone, Copy)]
enum Phase {
    /// Deliver this one-finger press when held, moved far enough for a drag, or released.
    First {
        frame: Input,
        point: TouchPoint,
        start: u64,
    },
    Joining,
    Three(Shape),
    /// Ordinary pointer input already went to the app.
    Pointer,
    Drain,
}
#[derive(Default)]
pub(super) struct Editing {
    tracking: Option<(u32, Editor, Phase)>,
    copied: Option<(Editor, u64)>,
}
impl Server {
    fn edit_target(&self, points: &[TouchPoint]) -> Option<Editor> {
        if !self.text_seat.mobile
            || self.phone_locked()
            || self.desktop.activities.draws()
            || self.text_seat.home
            || self.popup_index().is_some()
            || !self.desktop.switcher.is_empty()
            || self.text_seat.pinch_active()
            || self.text_seat.nav_down.is_some()
            || self.text_seat.edge_down.is_some()
            || self.drag.is_some()
            || self.resize.is_some()
        {
            return None;
        }
        let focused = self.focus?;
        let win = self.windows.iter().find(|w| w.id == focused)?;
        if win.tray
            || self.input_window(focused) != focused
            || self.pinch_clients.contains(&win.owner)
        {
            return None;
        }
        let (_, editor) = self
            .text_seat
            .states
            .iter()
            .find(|(id, _)| *id == focused)?;
        if editor.options.purpose == Purpose::Terminal {
            return None;
        }
        let body = win.content();
        let edge = self.screen.height() as i32 - self.bottom_strip() as i32;
        if points.iter().any(|p| {
            !body.contains(p.x, p.y)
                || p.x < 14
                || p.y < self.status_height() as i32
                || p.y >= edge
                || (self.text_seat.visible && self.panel_rect().contains(p.x, p.y))
        }) {
            return None;
        }
        Some(Editor {
            window: focused,
            session: self.text_seat.session,
            widget: editor.widget,
            revision: editor.revision,
            secret: editor.options.privacy == Privacy::Secret,
        })
    }
    pub fn poll_edit_gesture(&mut self, now: u64) -> Vec<Delivery> {
        let mut out = Vec::new();
        if let Some((
            device,
            editor,
            Phase::First {
                frame,
                start,
                point,
            },
        )) = self.text_seat.editing.tracking
            && now.saturating_sub(start) >= JOIN_NS
        {
            if self.edit_target(&[point]) == Some(editor) {
                self.text_seat.editing.tracking = Some((device, editor, Phase::Pointer));
                self.touch_frame(frame, &mut out);
            } else {
                self.text_seat.editing.tracking = Some((device, editor, Phase::Drain));
            }
        }
        out
    }
    pub(super) fn edit_gesture(&mut self, input: Input, out: &mut Vec<Delivery>) -> bool {
        let Input::TouchFrame {
            device,
            time,
            count,
            contacts,
            cancel,
        } = input
        else {
            return false;
        };
        let points = &contacts[..count.min(16) as usize];
        let state = self.text_seat.editing.tracking;
        if state.is_some_and(|(d, _, _)| d != device) {
            return false;
        }
        let target = self.edit_target(points);
        let (editor, phase) = match state {
            Some((_, editor, phase)) => (editor, phase),
            None => {
                // A press delivered before this control became editable belongs to its original recipient.
                if self.text_seat.frames.iter().any(|(d, _)| *d == device) {
                    return false;
                }
                let Some(editor) = target else { return false };
                let phase = match points {
                    [p] if !cancel => Phase::First {
                        frame: input,
                        point: *p,
                        start: time,
                    },
                    [_, _] if !cancel => Phase::Joining,
                    [_, _, _] if !cancel => Phase::Three(Shape::of(points).unwrap()),
                    _ => return false,
                };
                self.text_seat.editing.tracking = Some((device, editor, phase));
                return true;
            }
        };
        if matches!(phase, Phase::Pointer) {
            if points.len() >= 3 && !cancel {
                self.touch_frame(
                    Input::TouchFrame {
                        device,
                        time,
                        count: 0,
                        contacts: Default::default(),
                        cancel: true,
                    },
                    out,
                );
                self.text_seat.editing.tracking = Some((device, editor, Phase::Drain));
                return true;
            }
            if points.is_empty() || cancel {
                self.text_seat.editing.tracking = None;
            }
            return false;
        }
        if points.is_empty() || cancel {
            self.text_seat.editing.tracking = None;
            if !cancel
                && target == Some(editor)
                && let Phase::First { frame, .. } = phase
            {
                self.touch_frame(frame, out);
                self.touch_frame(input, out);
            }
            return true;
        }
        let next = if target != Some(editor) {
            Phase::Drain
        } else {
            match (phase, points) {
                (Phase::First { point, frame, .. }, [p])
                    if p.id == point.id
                        && i64::from(p.x)
                            .abs_diff(point.x.into())
                            .max(i64::from(p.y).abs_diff(point.y.into()))
                            >= 10 =>
                {
                    self.touch_frame(frame, out);
                    self.touch_frame(input, out);
                    Phase::Pointer
                }
                (first @ Phase::First { .. }, [_]) => first,
                (Phase::First { .. } | Phase::Joining, [_, _]) => Phase::Joining,
                (Phase::First { .. } | Phase::Joining, [_, _, _]) => {
                    Phase::Three(Shape::of(points).unwrap())
                }
                (Phase::Three(_), [_, _, _]) if editor.secret => Phase::Drain,
                (Phase::Three(start), [_, _, _]) => {
                    let shape = Shape::of(points).unwrap();
                    if start.ids != shape.ids {
                        Phase::Drain
                    } else if let Some((mut key, mods)) = start.shortcut(shape) {
                        if key == 'c' {
                            if self.text_seat.editing.copied.is_some_and(|(last, at)| {
                                last == editor && time.saturating_sub(at) <= DOUBLE_PINCH_NS
                            }) {
                                key = 'x';
                            }
                        }
                        self.text_seat.editing.copied = (key == 'c').then_some((editor, time));
                        for state in [KeyState::Press, KeyState::Release] {
                            self.key(0, Key::Character(key), state, Mods(mods), None, out);
                        }
                        Phase::Drain
                    } else {
                        Phase::Three(start)
                    }
                }
                _ => Phase::Drain,
            }
        };
        self.text_seat.editing.tracking = Some((device, editor, next));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{InputOptions, TextState};
    fn editor(s: &mut Server, owner: u32, secret: bool) -> u32 {
        let out = s.request(
            owner,
            Packet::new(
                1,
                0,
                Message::CreateShared {
                    width: 300,
                    height: 500,
                    title: "Editor".into(),
                },
            ),
        );
        let w = out
            .iter()
            .find(|d| matches!(d.packet.message, Message::CreatedShared { .. }))
            .unwrap()
            .packet
            .window;
        let state = TextState {
            widget: 7,
            revision: 1,
            options: InputOptions {
                privacy: if secret {
                    Privacy::Secret
                } else {
                    Privacy::Normal
                },
                ..Default::default()
            },
            context: String::new(),
            anchor: 0,
            focus: 0,
            caret: Rect::new(2, 2, 1, 16),
            complete: !secret,
        };
        s.request(owner, Packet::new(2, w, Message::EditorState(Some(state))));
        w
    }
    fn phone() -> Server {
        let mut s = Server::new(360, 780).unwrap();
        s.set_input_service(99, true);
        s
    }
    fn frame(time: u64, points: &[(i32, i32)]) -> Input {
        let mut contacts = [TouchPoint::default(); 16];
        for (id, &(x, y)) in points.iter().enumerate() {
            contacts[id] = TouchPoint {
                id: id as u32,
                x,
                y,
            };
        }
        Input::TouchFrame {
            device: 8,
            time,
            count: points.len() as u8,
            contacts,
            cancel: false,
        }
    }
    fn only_keys(out: &[Delivery]) -> Vec<(char, u8)> {
        out.iter()
            .filter_map(|d| match &d.packet.message {
                Message::Input(Input::Key {
                    logical: Key::Character(c),
                    mods,
                    state: KeyState::Press,
                    ..
                }) => Some((*c, mods.0)),
                Message::Input(Input::Key {
                    state: KeyState::Release,
                    ..
                }) => None,
                other => panic!("unexpected input: {other:?}"),
            })
            .collect()
    }
    const WIDE: [(i32, i32); 3] = [(45, 180), (150, 180), (255, 180)];
    const NARROW: [(i32, i32); 3] = [(110, 180), (150, 180), (190, 180)];
    fn gesture(
        s: &mut Server,
        t: u64,
        start: &[(i32, i32); 3],
        end: &[(i32, i32); 3],
    ) -> Vec<(char, u8)> {
        assert!(s.input(frame(t, &start[..1])).is_empty());
        assert!(s.input(frame(t + 1, &start[..2])).is_empty());
        assert!(s.input(frame(t + 2, start)).is_empty());
        let out = s.input(frame(t + 3, end));
        assert!(s.input(frame(t + 4, &end[..2])).is_empty());
        assert!(s.input(frame(t + 5, &end[..1])).is_empty());
        assert!(s.input(frame(t + 6, &[])).is_empty());
        only_keys(&out)
    }
    #[test]
    fn editing_swipes_and_pinches_use_shortcuts_once_without_pointer_events() {
        let mut s = phone();
        editor(&mut s, 1, false);
        assert_eq!(gesture(&mut s, 1, &WIDE, &NARROW), [('c', Mods::CTRL)]);
        assert_eq!(gesture(&mut s, 100, &WIDE, &NARROW), [('x', Mods::CTRL)]);
        assert_eq!(gesture(&mut s, 200, &NARROW, &WIDE), [('v', Mods::CTRL)]);
        let left = NARROW.map(|(x, y)| (x - 52, y + 1));
        assert_eq!(gesture(&mut s, 300, &NARROW, &left), [('z', Mods::CTRL)]);
        assert_eq!(
            gesture(&mut s, 400, &left, &NARROW),
            [('z', Mods::CTRL | Mods::SHIFT)]
        );
    }
    #[test]
    fn secret_fields_focus_changes_and_partial_chords_never_type_or_click() {
        let mut s = phone();
        editor(&mut s, 1, true);
        assert!(gesture(&mut s, 1, &WIDE, &NARROW).is_empty());
        assert!(!s.may_paste);
        let w = editor(&mut s, 2, false);
        s.input(frame(100, &WIDE));
        editor(&mut s, 3, false);
        assert!(s.input(frame(105, &NARROW)).is_empty());
        assert!(s.input(frame(106, &[])).is_empty());
        assert_ne!(s.focused(), Some(w));
        assert!(s.input(frame(110, &WIDE[..2])).is_empty());
        assert!(s.input(frame(115, &WIDE[..1])).is_empty());
        assert!(s.input(frame(120, &[])).is_empty());
        assert!(s.input(frame(130, &WIDE[..1])).is_empty());
        let tap = s.input(frame(140, &[]));
        assert!(tap.iter().any(|d| matches!(
            d.packet.message,
            Message::Input(Input::Pointer { down: true, .. })
        )));
        assert!(tap.iter().any(|d| matches!(
            d.packet.message,
            Message::Input(Input::Pointer { down: false, .. })
        )));
    }
    #[test]
    fn cancel_before_the_first_press_releases_the_slot_without_delivering_a_tap() {
        let mut s = phone();
        editor(&mut s, 1, false);
        assert!(s.input(frame(1, &WIDE[..1])).is_empty());
        let cancel = Input::TouchFrame {
            device: 8,
            time: 2,
            count: 0,
            contacts: Default::default(),
            cancel: true,
        };
        assert!(s.input(cancel).is_empty());
        assert!(s.poll_edit_gesture(2 * JOIN_NS).is_empty());
        assert!(s.input(frame(3 * JOIN_NS, &WIDE[..1])).is_empty());
        let tap = s.input(frame(3 * JOIN_NS + 1, &[]));
        assert!(tap.iter().any(|d| matches!(
            d.packet.message,
            Message::Input(Input::Pointer { down: true, .. })
        )));
        assert!(tap.iter().any(|d| matches!(
            d.packet.message,
            Message::Input(Input::Pointer { down: false, .. })
        )));
    }
    #[test]
    fn the_keyboard_and_lock_keep_their_own_fingers() {
        let mut s = phone();
        s.request(
            99,
            Packet::new(
                1,
                0,
                Message::CreateShared {
                    width: 360,
                    height: s.keyboard_height(),
                    title: String::new(),
                },
            ),
        );
        editor(&mut s, 1, false);
        let y = s.panel_rect().y + 20;
        let keys = s.input(frame(1, &[(45, y), (140, y), (230, y)]));
        assert!(keys.iter().all(|d| d.client == 99));
        assert!(
            keys.iter()
                .any(|d| matches!(d.packet.message, Message::Input(Input::Touch { .. })))
        );
        s.input(frame(2, &[]));
        s.enable_phone_lock();
        s.set_lock_credential(Some(true));
        let down = s.input(frame(3, &WIDE));
        let moved = s.input(frame(5, &NARROW));
        assert!(s.phone_locked() && down.is_empty() && moved.is_empty());
    }
}
