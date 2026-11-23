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
    fn oscar_begin(browser: i32) -> *mut std::ffi::c_void;
    fn oscar_period(d: *mut std::ffi::c_void, s: *const i16, n: usize) -> i32;
    fn oscar_end(d: *mut std::ffi::c_void) -> i32;
    fn oscar_destroy(d: *mut std::ffi::c_void);

}

struct Decoder(std::ptr::NonNull<std::ffi::c_void>);
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { oscar_destroy(self.0.as_ptr()) }
    }
}
struct Period {
    bytes: [u8; 1920],
    pcm: [i16; 320],
}
impl Drop for Period {
    fn drop(&mut self) {
        for s in &mut self.bytes {
            unsafe { std::ptr::write_volatile(s, 0) }
        }
        for s in &mut self.pcm {
            unsafe { std::ptr::write_volatile(s, 0) }
        }
    }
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
    mut input: impl Read,
    browser: bool,
    route: Route,
    p: &mut Owner<FilePort>,
    clock: Instant,
) -> Result<bool, String> {
    let now = || clock.elapsed().as_nanos() as u64;
    let ratio = if route == Route::BuiltIn48k { 3 } else { 1 };
    let mut converter = Converter::new(route);
    let mut level = audiod::wake_pcm::CommandLevel::default();
    let decoder = Decoder(
        std::ptr::NonNull::new(unsafe { oscar_begin(i32::from(browser)) }).ok_or("decoder init")?,
    );
    let start = now();
    let generation = p
        .arm(Role::Control, start + 2_000_000_000)
        .map_err(|e| format!("{e:?}"))?;
    let mut total = 0usize;
    let decoded = (|| -> Result<i32, String> {
        loop {
            let mut period = Period {
                bytes: [0; 1920],
                pcm: [0; 320],
            };
            let limit = 640 * ratio;
            let mut n = 0;
            while n < limit {
                match input.read(&mut period.bytes[n..limit]) {
                    Ok(0) => break,
                    Ok(m) => n += m,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e.to_string()),
                }
            }
            if n == 0 {
                break;
            }
            if n % 2 != 0 || total * 2 + n > 256000 * ratio {
                return Err("invalid PCM length".into());
            }
            total += n / 2;
            let mut used = 0;
            converter
                .feed(route, &period.bytes[..n], |s| {
                    period.pcm[used] = s;
                    used += 1
                })
                .map_err(|e| format!("{e:?}"))?;
            if browser && route == Route::BuiltIn48k {
                level.apply(&mut period.pcm[..used]);
            }
            if used > 0
                && unsafe { oscar_period(decoder.0.as_ptr(), period.pcm.as_ptr(), used) } != 0
            {
                return Err("decoder period".into());
            }
            if n < limit {
                break;
            }
        }
        if total < 1600 * ratio {
            return Err("short utterance".into());
        }
        Ok(unsafe { oscar_end(decoder.0.as_ptr()) })
    })();
    let decision = match decoded {
        Ok(n) => n,
        Err(e) => {
            p.shutdown().map_err(|e| format!("{e:?}"))?;
            return Err(e);
        }
    };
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
        total / ratio,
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
