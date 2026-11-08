use oscar_desktop::{
    input::{EditCommand, InputOptions, Purpose},
    protocol::{Key, Mods},
};
use oscar_keyboard::{Action, Keyboard, Output};
fn point(k: &Keyboard, action: Action) -> (i32, i32) {
    let r = k.keys.iter().find(|key| key.action == action).unwrap().rect;
    (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2)
}
fn tap(k: &mut Keyboard, action: Action, time: u64) -> Vec<Output> {
    let (x, y) = point(k, action);
    k.down(1, x, y, time);
    k.up(1, x, y, time + 10_000_000)
}
#[test]
fn every_screen_has_all_letters_without_overlapping_keys() {
    for (w, h) in [(360, 780), (780, 360), (1280, 800), (800, 1280)] {
        let k = Keyboard::new(w, h);
        for c in 'a'..='z' {
            assert_eq!(
                k.keys
                    .iter()
                    .filter(|key| key.action == Action::Character(c))
                    .count(),
                1
            );
        }
        for (i, key) in k.keys.iter().enumerate() {
            assert!(key.rect.w > 0 && key.rect.h > 0);
            assert!(key.rect.x >= 0 && key.rect.y >= 0);
            assert!(
                key.rect.x as u32 + key.rect.w <= w && key.rect.y as u32 + key.rect.h <= k.height
            );
            for other in &k.keys[..i] {
                let r = key.rect.intersect(other.rect);
                assert!(r.w == 0 || r.h == 0);
            }
        }
        if w > h {
            assert!(
                !k.keys
                    .iter()
                    .any(|key| key.rect.contains(w as i32 / 2, k.height as i32 / 2))
            );
        }
    }
}
#[test]
fn two_thumbs_hold_shift_then_release_without_sticking() {
    let mut k = Keyboard::new(780, 360);
    let (sx, sy) = point(&k, Action::Modifier(Mods::SHIFT));
    k.down(1, sx, sy, 1_000_000_000);
    let (qx, qy) = point(&k, Action::Character('Q'));
    k.down(2, qx, qy, 1_010_000_000);
    assert_eq!(
        k.up(2, qx, qy, 1_020_000_000),
        vec![Output::Edit(EditCommand::Commit("Q".into()))]
    );
    assert!(k.up(1, sx, sy, 1_030_000_000).is_empty());
    assert!(!k.mods.has(Mods::SHIFT));
    assert_eq!(
        tap(&mut k, Action::Character('q'), 2_000_000_000),
        vec![Output::Edit(EditCommand::Commit("q".into()))]
    );
}
#[test]
fn cancel_and_slide_do_not_commit_the_original_key() {
    let mut k = Keyboard::new(360, 780);
    let (ax, ay) = point(&k, Action::Character('a'));
    let (bx, by) = point(&k, Action::Character('b'));
    k.down(1, ax, ay, 1);
    k.motion(1, bx, by);
    assert_eq!(
        k.up(1, bx, by, 2),
        vec![Output::Edit(EditCommand::Commit("b".into()))]
    );
    k.down(2, ax, ay, 3);
    k.cancel_contact(2);
    assert!(k.up(2, ax, ay, 4).is_empty());
    let (x, y) = point(&k, Action::Modifier(Mods::SHIFT));
    k.down(3, x, y, 10);
    k.cancel_contact(3);
    assert!(!k.mods.has(Mods::SHIFT));
}
#[test]
fn erase_repeat_is_timed_and_cancellation_stops_it() {
    let mut k = Keyboard::new(360, 780);
    let (x, y) = point(&k, Action::Erase);
    k.down(1, x, y, 0);
    assert!(k.repeat(499_000_000).is_empty());
    assert_eq!(k.repeat(500_000_000).len(), 1);
    assert!(k.repeat(520_000_000).is_empty());
    assert_eq!(k.repeat(550_000_000).len(), 1);
    k.cancel_contact(1);
    assert!(k.repeat(9_000_000_000).is_empty());
    assert!(k.next_repeat().is_none());
}
#[test]
fn accents_shortcuts_and_literal_symbols_are_reachable() {
    let mut k = Keyboard::new(360, 780);
    let (x, y) = point(&k, Action::Character('e'));
    k.down(1, x, y, 0);
    assert_eq!(
        k.up(1, x, y, 500_000_000),
        vec![Output::Edit(EditCommand::Commit("é".into()))]
    );
    let mut chars = std::collections::BTreeSet::new();
    for shift in [false, true] {
        k.symbols = true;
        k.mods = Mods(if shift { Mods::SHIFT } else { 0 });
        k.layout();
        for key in &k.keys {
            if let Action::Character(c) = key.action {
                chars.insert(c);
            }
        }
    }
    for c in (b'!'..=b'~')
        .map(char::from)
        .filter(|c| !c.is_ascii_alphanumeric())
    {
        assert!(chars.contains(&c), "missing {c}");
    }
    k.context(InputOptions {
        purpose: Purpose::Terminal,
        ..Default::default()
    });
    k.symbols = false;
    k.layout();
    tap(&mut k, Action::Modifier(Mods::CTRL), 1_000_000_000);
    assert_eq!(
        tap(&mut k, Action::Character('c'), 2_000_000_000),
        vec![Output::Edit(EditCommand::Key {
            key: Key::Character('c'),
            mods: Mods(Mods::CTRL)
        })]
    );
}

#[test]
fn release_position_finishes_a_slide_even_when_motion_was_coalesced() {
    let mut k = Keyboard::new(360, 780);
    let (ax, ay) = point(&k, Action::Character('a'));
    let (bx, by) = point(&k, Action::Character('b'));
    k.down(1, ax, ay, 1);
    assert_eq!(
        k.up(1, bx, by, 2),
        vec![Output::Edit(EditCommand::Commit("b".into()))]
    );
}

#[test]
fn a_chorded_modifier_releases_even_if_that_thumb_drifts_onto_a_letter() {
    let mut k = Keyboard::new(780, 360);
    let (sx, sy) = point(&k, Action::Modifier(Mods::SHIFT));
    let (qx, qy) = point(&k, Action::Character('q'));
    k.down(1, sx, sy, 1);
    k.down(2, qx, qy, 2);
    assert_eq!(
        k.up(2, qx, qy, 3),
        vec![Output::Edit(EditCommand::Commit("Q".into()))]
    );
    k.motion(1, qx, qy);
    assert!(k.up(1, qx, qy, 4).is_empty());
    assert!(!k.mods.has(Mods::SHIFT));
}
