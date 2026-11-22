//! Replay fixtures only. No live capture, assistant dispatch or wake capability.
use audiod::wake::{Event, Policy, Role};
use std::{
    fs::File,
    io::{self, Read},
    time::Instant,
};

unsafe extern "C" {
    fn detect_hey_oscar(samples: *const i16, len: usize) -> i32;
}

fn replay(label: &str, p: &mut Policy, clock: Instant) -> Result<bool, String> {
    let now = || clock.elapsed().as_nanos() as u64;
    let mut b = vec![];
    let mut f = File::open(format!("{label}.pcm")).map_err(|e| e.to_string())?;
    if !f.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a fixture".into());
    }
    (&mut f)
        .take(256001)
        .read_to_end(&mut b)
        .map_err(|e| e.to_string())?;
    if !(3200..=256000).contains(&b.len()) || b.len() % 2 != 0 {
        return Err("invalid 16kHz s16le fixture length".into());
    }
    let samples: Vec<_> = b
        .chunks_exact(2)
        .map(|s| i16::from_le_bytes([s[0], s[1]]))
        .collect();
    let start = now();
    let generation = p
        .arm(Role::Control, start, start + 1_000_000_000)
        .map_err(|e| format!("{e:?}"))?;
    assert!(p.listening_indicator() && p.started(generation, now()));
    // SAFETY: the decoder borrows this contiguous slice for this call only.
    let decision = unsafe { detect_hey_oscar(samples.as_ptr(), samples.len()) };
    let receipt = now();
    if decision == 1 {
        assert!(p.keyword(generation, receipt));
    }
    let event = p
        .take(Role::Events, generation)
        .map_err(|e| format!("{e:?}"))?;
    p.revoke();
    assert!(p.stopped(generation) && !p.listening_indicator());
    if !matches!(decision, 0 | 1) {
        return Err("decoder failure, no event".into());
    }
    if let Some(e) = event {
        assert_eq!(Event::decode(&e.encode(), 0), Some(e));
        assert_eq!(e.sequence, 1);
    }
    println!(
        "{label}: samples={} event={} generation={generation} elapsed_ms={}",
        samples.len(),
        u8::from(event.is_some()),
        (receipt - start) / 1_000_000
    );
    Ok(event.is_some())
}

fn main() -> io::Result<()> {
    let mut policy = Policy::default();
    let clock = Instant::now();
    let mut hits = 0;
    let mut false_hits = 0;
    for (label, positive) in [
        ("phrase", true),
        ("sentence", true),
        ("other-voice", true),
        ("near-oliver", false),
        ("near-austin", false),
        ("oscar-only", false),
        ("unrelated", false),
        ("silence", false),
    ] {
        if replay(label, &mut policy, clock).map_err(io::Error::other)? {
            if positive {
                hits += 1;
            } else {
                false_hits += 1;
            }
        }
    }
    println!("awake CPU replay: positives={hits}/3 negative_triggers={false_hits}/5");
    if hits == 0 || false_hits != 0 {
        return Err(io::Error::other(
            "no positive control or negative control triggered",
        ));
    }
    Ok(())
}
