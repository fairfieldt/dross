//! Bounded PCM replay; optional fixed browser launch. No microphone or wake capability.
use audiod::{
    wake::{Event, Role},
    wake_guard::{Owner, Platform},
    wake_pcm::{Converter, Route},
};
use std::{
    fs::File,
    io::{self, Read},
    time::Instant,
};

unsafe extern "C" {
    fn detect_oscar(samples: *const i16, len: usize, browser: i32) -> i32;
}

// File-only stand-in for the phone platform. The decoder runs synchronously and
// has no mic to power or independent producer to stop. These booleans are NOT
// a display driver, hardware readback, or a watchdog for a real recognizer.
struct FilePort {
    clock: Instant,
    indicated: bool,
    until: Option<u64>,
    active: bool,
}
impl Platform for FilePort {
    fn now(&self) -> u64 {
        self.clock.elapsed().as_nanos() as u64
    }
    fn show(&mut self) -> bool {
        self.indicated = true;
        true
    }
    fn guard_until(&mut self, deadline: u64) -> bool {
        self.until = Some(deadline);
        true
    }
    fn start(&mut self) -> bool {
        self.active = self.indicated && self.until.is_some_and(|d| self.now() < d);
        self.active
    }
    fn stop(&mut self) {
        self.active = false;
    }
    fn verify_off(&mut self) -> bool {
        !self.active
    }
    fn force_cutoff(&mut self) {
        self.active = false;
    }
    fn release(&mut self) {
        assert!(!self.active);
        self.until = None;
        self.indicated = false;
    }
}
fn recognize(
    label: &str,
    input: impl Read,
    browser: bool,
    route: Route,
    p: &mut Owner<FilePort>,
    clock: Instant,
) -> Result<bool, String> {
    let now = || clock.elapsed().as_nanos() as u64;
    let mut b = vec![];
    let ratio = if route == Route::BuiltIn48k { 3 } else { 1 };
    input
        .take((256000 * ratio + 1) as u64)
        .read_to_end(&mut b)
        .map_err(|e| e.to_string())?;
    if !(3200 * ratio..=256000 * ratio).contains(&b.len()) || b.len() % 2 != 0 {
        return Err(format!("invalid {}kHz s16le fixture length", ratio * 16));
    }
    let mut converter = Converter::new(route);
    let mut samples = Vec::with_capacity(b.len() / (2 * ratio));
    for block in b.chunks(640 * ratio) {
        converter
            .feed(route, block, |s| samples.push(s))
            .map_err(|e| format!("{e:?}"))?;
    }
    let start = now();
    let generation = p
        .arm(Role::Control, start + 2_000_000_000)
        .map_err(|e| format!("{e:?}"))?;
    // SAFETY: the decoder borrows this contiguous slice for this call only.
    let decision = unsafe { detect_oscar(samples.as_ptr(), samples.len(), i32::from(browser)) };
    let receipt = now();
    if decision == 1 {
        assert!(p.keyword(generation).map_err(|e| format!("{e:?}"))?);
    }
    let event = p
        .take(Role::Events, generation)
        .map_err(|e| format!("{e:?}"))?;
    p.shutdown().map_err(|e| format!("{e:?}"))?;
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
    let clock = Instant::now();
    let mut policy = Owner::new(FilePort {
        clock,
        indicated: false,
        until: None,
        active: false,
    });
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if !args.is_empty() {
        // Files have no device identity. Select their declared wire format explicitly;
        // do not guess the rate or retry recognition on the other source.
        let route = match args.get(1) {
            None => Route::Headset16k,
            Some(rate) if rate == "--pcm-48k" => Route::BuiltIn48k,
            _ => return Err(io::Error::other("unsupported PCM format")),
        };
        if args.len() > 2 || !(args[0] == "--check-browser" || args[0] == "--open-browser") {
            return Err(io::Error::other(
                "expected --check-browser or --open-browser [--pcm-48k] and bounded PCM on stdin",
            ));
        }
        let matched = recognize(
            "browser-command",
            io::stdin().lock(),
            true,
            route,
            &mut policy,
            clock,
        )
        .map_err(io::Error::other)?;
        if !matched {
            std::process::exit(3);
        }
        // This is the launcher's synchronous request endpoint, NOT a regular
        // output file. Never create it or pass text from recognition to a shell.
        if args[0] == "--open-browser" {
            let _reply = File::open("/dev/open/browser").map_err(|e| {
                io::Error::other(format!("recognized, but browser launch failed: {e}"))
            })?;
            println!("browser launch acknowledged");
        }
        return Ok(());
    }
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
        let f = File::open(format!("{label}.pcm"))?;
        if !f.metadata()?.is_file() {
            return Err(io::Error::other("not a fixture"));
        }
        if recognize(label, f, false, Route::Headset16k, &mut policy, clock)
            .map_err(io::Error::other)?
        {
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
