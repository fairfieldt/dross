//! The bounded sample handoff: a block is taken whole or not at all, and the one rate change the
//! route can need is arithmetic a reader can check by eye.

use hfp::pcm::{self, Full, Ring};

#[test]
fn a_ring_wraps_and_gives_samples_back_in_order() {
    let mut ring = Ring::with_capacity(5);
    assert_eq!((ring.capacity(), ring.room()), (5, 5));
    assert_eq!(ring.push(&[1, 2, 3]), Ok(()));
    let mut out = [0i16; 2];
    assert_eq!(ring.pop(&mut out), 2);
    assert_eq!(out, [1, 2]);
    // Three places left; three in, wrapping past the end of the buffer.
    assert_eq!(ring.push(&[4, 5, 6]), Ok(()));
    assert_eq!(ring.len(), 4);
    let mut all = [0i16; 8];
    assert_eq!(ring.pop(&mut all), 4);
    assert_eq!(&all[..4], &[3, 4, 5, 6]);
    assert!(ring.is_empty());
    assert_eq!(ring.pop(&mut all), 0);
}

#[test]
fn a_block_that_does_not_fit_is_refused_and_changes_nothing() {
    let mut ring = Ring::with_capacity(4);
    assert_eq!(ring.push(&[1, 2, 3, 4]), Ok(()));
    assert_eq!(ring.push(&[5]), Err(Full));
    assert_eq!(ring.len(), 4, "the refused block left the ring as it was");
    let mut out = [0i16; 4];
    assert_eq!(ring.pop(&mut out), 4);
    assert_eq!(out, [1, 2, 3, 4]);
    // A single block larger than the whole ring is the same refusal.
    assert_eq!(ring.push(&[0; 5]), Err(Full));
}

#[test]
fn clearing_zeroes_the_samples() {
    let mut ring = Ring::with_capacity(4);
    ring.push(&[9, 8, 7, 6]).unwrap();
    ring.clear();
    assert_eq!((ring.len(), ring.room()), (0, 4));
    // Refill from the start: the old samples are nowhere to be read.
    ring.push(&[1, 2]).unwrap();
    let mut out = [0i16; 4];
    assert_eq!(ring.pop(&mut out), 2);
    assert_eq!(&out[..2], &[1, 2]);
}

#[test]
fn doubling_puts_a_midpoint_between_each_pair() {
    let mut out = Vec::with_capacity(8);
    pcm::double_rate(&[0, 100, 200], &mut out).expect("room for six");
    assert_eq!(out, [0, 50, 100, 150, 200, 200], "the last sample repeats");
    // A single sample is doubled into itself twice.
    out.clear();
    pcm::double_rate(&[7], &mut out).expect("room for two");
    assert_eq!(out, [7, 7]);
    // Nothing in, nothing out.
    out.clear();
    pcm::double_rate(&[], &mut out).expect("nothing to do");
    assert!(out.is_empty());
    // Negative samples average toward zero, not toward the more negative one.
    out.clear();
    pcm::double_rate(&[-100, 0], &mut out).expect("room for four");
    assert_eq!(out, [-100, -50, 0, 0]);
}

#[test]
fn doubling_refuses_an_output_that_cannot_hold_it() {
    let mut out = Vec::with_capacity(3);
    assert_eq!(pcm::double_rate(&[1, 2], &mut out), Err(hfp::Error::InvalidParameter));
    assert!(out.is_empty());
}
