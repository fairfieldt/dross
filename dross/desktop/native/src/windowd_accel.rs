//! windowd's frames through the display driver's 2D engine, where the session hands it one (`@engine`, oscar-scanout's
//! ENGINE; radeond on the VAIO): oscar-desktop's accel decides what the engine draws and what the CPU does, and this is
//! the engine as it sees it. Ops go to the driver in one RUN a frame; the heap the driver lends is mapped here, and
//! windows' pixels and the desktop's tile are written into it with the CPU, as the CPU's rectangles are written to the
//! scanout. Should the engine fail, the caller draws everything again with the CPU and goes on without it.
use super::Display;
use alloc::{format, string::String, vec::Vec};
use dross_rt::{Handle, sys};
use oscar_desktop::{
    accel::{self, Accel, Counts, Surface},
    canvas::{Canvas, Rect},
    pixels::{self, Engine, Format},
    server::Server,
};
use oscar_scanout::engine::{self as wire, Area, Op, Target};

/// How long a reply may take: HELLO's while the driver starts, RUN's while the engine works (radeond gives up on it
/// after 250 ms).
const HELLO_MS: u64 = 5000;
const RUN_MS: u64 = 2000;

/// The driver's side: its channel, its heap mapped here, and the ops of the frame.
struct Driver {
    channel: Handle,
    heap: wire::Heap,
    at: *mut u8,
    ops: Vec<Op>,
    /// An early RUN of this frame (a full batch) failed.
    failed: bool,
    /// Nanoseconds the engine took in this frame, as the driver says.
    engine_ns: u64,
}

pub struct Accelerated {
    driver: Driver,
    accel: Accel,
    times: Times,
}

impl Accelerated {
    /// Asks the driver on `channel` for its heap and maps it, for a display it suits: the scanout it serves, its own
    /// size, and the heap's pixels the display's and the server's (32 bits, or RGB565 at 16).
    pub fn start(channel: Handle, display: &Display, server: &Server) -> Result<Self, String> {
        sys::channel_write(channel, &wire::HELLO.to_le_bytes(), &[]).map_err(|e| format!("HELLO: {e:?}"))?;
        let mut reply = [0u8; wire::Heap::REPLY];
        let mut handles = [Handle(0); 2];
        // A RUN that timed out may still be answered, before the HELLO is: its DONE is shorter than a heap.
        let deadline = sys::after_ms(HELLO_MS);
        let (n, nh) = loop {
            match sys::channel_read(channel, &mut reply, &mut handles, deadline) {
                Ok((n, 0)) if n == wire::Done::REPLY => continue,
                Ok(read) => break read,
                Err(e) => return Err(format!("no answer to HELLO: {e:?}")),
            }
        };
        let heap = wire::Heap::decode(&reply[..n]);
        let heap = match (heap, nh) {
            // Staging memory isn't used yet: windows' changes go into the heap with the CPU.
            (Ok(heap), 2) if heap.staging != 0 => {
                let _ = sys::close(handles[1]);
                heap
            }
            (Ok(heap), 1) if heap.staging == 0 => heap,
            (result, _) => {
                for &handle in &handles[..nh] {
                    let _ = sys::close(handle);
                }
                return Err(format!("the driver refused: {:?}", result.err()));
            }
        };
        let memory = handles[0];
        let suits = display.scanout.is_some()
            && display.scale == 1
            && display.format == bootinfo::PixelFormat::Bgr
            && heap.pixel_bytes as usize == display.pixel.bytes()
            && server.format() == display.pixel
            && (heap.width, heap.height) == (display.width, display.height)
            && server.dimensions() == (display.width, display.height);
        if !suits {
            let _ = sys::close(memory);
            return Err(format!(
                "a heap for {}x{} at {} bits, and a display of {}x{} at scale {}, {:?}, {:?}, the server's {:?}",
                heap.width,
                heap.height,
                heap.pixel_bytes * 8,
                display.width,
                display.height,
                display.scale,
                display.format,
                display.pixel,
                server.format()
            ));
        }
        let size = sys::mem_size(memory).map_err(|e| format!("heap memory: {e:?}"))?;
        if size < heap.bytes as u64 {
            let _ = sys::close(memory);
            return Err(format!("heap memory of {size} bytes for {}", heap.bytes));
        }
        let at = sys::vm_map(memory, 0, heap.bytes as u64, 0, dross_abi::vm::READ | dross_abi::vm::WRITE)
            .map_err(|e| format!("mapping the heap: {e:?}"))?;
        let _ = sys::close(memory);
        let accel = Accel::new(accel::Heap {
            bytes: heap.bytes,
            pixel_bytes: heap.pixel_bytes,
            offset_align: heap.offset_align,
            pitch_align: heap.pitch_align,
        });
        dross_rt::println!(
            "windowd: engine: a heap of {} KiB at {} bits, surfaces at multiples of {} bytes, pitches of {}",
            heap.bytes >> 10,
            heap.pixel_bytes * 8,
            heap.offset_align,
            heap.pitch_align
        );
        Ok(Self {
            driver: Driver { channel, heap, at: at as *mut u8, ops: Vec::new(), failed: false, engine_ns: 0 },
            accel,
            times: Times::new("engine"),
        })
    }
    /// Says HELLO again on the same channel, for a driver that restarted (it refuses RUN until then, and its heap may
    /// be new, what was kept in the old gone) or an engine that failed: an empty heap, mapped afresh.
    pub fn again(self, display: &Display, server: &Server) -> Result<Self, String> {
        let channel = self.driver.channel;
        drop(self);
        Self::start(channel, display, server)
    }
    /// Draws what changed and shows it: the rectangles redrawn, or None if the engine failed, when what's on the screen
    /// is unknown.
    pub fn render(&mut self, server: &mut Server, display: &mut Display) -> Option<Vec<Rect>> {
        let start = sys::clock();
        self.driver.engine_ns = 0;
        self.driver.failed = false;
        let mut device = Hardware { driver: &mut self.driver, display };
        let (result, damage) = server.render_damage_accelerated(&mut self.accel, &mut device);
        display.show();
        let ok = result.is_ok() && !self.driver.failed;
        let counts = result.unwrap_or_else(|counts| counts);
        self.times.frame(sys::clock().saturating_sub(start), self.driver.engine_ns, counts, self.accel.used_bytes());
        ok.then_some(damage)
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.at as u64, self.heap.bytes as u64);
    }
}

/// The engine and the display together, for a frame.
struct Hardware<'a> {
    driver: &'a mut Driver,
    display: &'a mut Display,
}
fn area(rect: Rect) -> Area {
    Area { x: rect.x as u16, y: rect.y as u16, w: rect.w as u16, h: rect.h as u16 }
}
impl Driver {
    fn record(&mut self, op: Op) {
        self.ops.push(op);
        if self.ops.len() == wire::MAX_OPS && !self.send() {
            self.failed = true;
        }
    }
    /// Runs the ops so far and waits for the engine.
    fn send(&mut self) -> bool {
        if self.ops.is_empty() {
            return true;
        }
        let request = wire::run_request(&self.ops);
        let count = self.ops.len();
        self.ops.clear();
        if let Err(error) = sys::channel_write(self.channel, &request, &[]) {
            dross_rt::println!("windowd: engine: RUN of {count} ops not sent: {error:?}");
            return false;
        }
        let mut reply = [0u8; wire::Done::REPLY];
        let done = sys::channel_read(self.channel, &mut reply, &mut [], sys::after_ms(RUN_MS))
            .ok()
            .and_then(|(n, _)| wire::Done::decode(&reply[..n]));
        match done {
            Some(done) if done.status == 0 && done.done as usize == count => {
                self.engine_ns += done.ns as u64;
                true
            }
            other => {
                dross_rt::println!("windowd: engine: RUN of {count} ops: {other:?}");
                false
            }
        }
    }
}
impl accel::Engine for Hardware<'_> {
    fn heap(&self) -> accel::Heap {
        let heap = &self.driver.heap;
        accel::Heap { bytes: heap.bytes, pixel_bytes: heap.pixel_bytes, offset_align: heap.offset_align, pitch_align: heap.pitch_align }
    }
    fn upload(&mut self, to: Surface, source: &Canvas, rect: Rect) {
        let rect = rect.intersect(source.bounds()).intersect(Rect::new(0, 0, to.width, to.height));
        let (width, (x, w), engine) = (source.width() as usize, (rect.x as usize, rect.w as usize), Engine::best());
        for y in rect.y as usize..rect.y as usize + rect.h as usize {
            let (start, line) = (y * width + x, (to.offset + y as u32 * to.pitch) as usize);
            // SAFETY: Accel placed the surface inside the heap (Accel::alloc), whose mapping holds `heap.bytes`, and the
            // source's pixels are the heap's (Accel copies no other): the row fits the surface's line.
            unsafe {
                match source.pixels16() {
                    Some(pixels) => {
                        let to = self.driver.at.add(line) as *mut u16;
                        pixels::copy16::<pixels::Device>(engine, pixels[start..start + w].as_ptr(), to.add(x), w)
                    }
                    None => {
                        let to = self.driver.at.add(line) as *mut u32;
                        pixels::copy32::<pixels::Device>(engine, source.pixels()[start..start + w].as_ptr(), to.add(x), w)
                    }
                }
            }
        }
    }
    fn fill(&mut self, rect: Rect, color: u32) {
        // A colour the display shows as it is (accel::flat): at 16 bits, its pixel is the same at every place.
        let color = match self.display.pixel {
            Format::Rgb565 => pixels::rgb565(color, 0, 0) as u32,
            Format::Xrgb8888 => color,
        };
        self.driver.record(Op::Fill { to: Target::SCANOUT, area: area(rect), color });
    }
    fn copy(&mut self, from: Surface, at: (u32, u32), to: Rect) {
        let from = Target { offset: from.offset, pitch: from.pitch };
        self.driver.record(Op::Copy { from, at: (at.0 as u16, at.1 as u16), to: Target::SCANOUT, area: area(to) });
    }
    fn run(&mut self) -> bool {
        dross_rt::io::device_fence();
        let ok = self.driver.send();
        dross_rt::io::device_fence();
        ok && !self.driver.failed
    }
    fn read(&mut self, rect: Rect, into: &mut Canvas) {
        let rect = rect.intersect(into.bounds());
        let width = into.width() as usize;
        let (at, stride) = (self.display.at, self.display.stride);
        let rows = rect.y as usize..rect.y as usize + rect.h as usize;
        let columns = rect.x as usize..rect.x as usize + rect.w as usize;
        // SAFETY (both): the canvas is the display's size and format (Accelerated::start), inside its validated mapping.
        if let Some(pixels) = into.pixels16_mut_in(&[rect]) {
            let at = at as *const u16;
            for y in rows {
                for x in columns.clone() {
                    pixels[y * width + x] = unsafe { at.add(y * stride + x).read_volatile() };
                }
            }
        } else {
            let pixels = into.pixels_mut_in(&[rect]);
            for y in rows {
                for x in columns.clone() {
                    pixels[y * width + x] = unsafe { at.add(y * stride + x).read_volatile() } & 0xff_ffff;
                }
            }
        }
    }
    fn show(&mut self, screen: &Canvas, rects: &[Rect]) {
        self.display.write_rects(screen, rects);
    }
}

/// A path's frame times on the kernel's clock, said at the 100th frame and every 1000th.
pub struct Times {
    path: &'static str,
    total: u64,
    /// Since it last said.
    frames: u64,
    ns: u64,
    most_ns: u64,
    engine_ns: u64,
    counts: Counts,
    pixels: u64,
}
impl Times {
    pub fn new(path: &'static str) -> Self {
        Times { path, total: 0, frames: 0, ns: 0, most_ns: 0, engine_ns: 0, counts: Counts::default(), pixels: 0 }
    }
    /// The CPU's frame, which copied `damage` to the display.
    pub fn cpu_frame(&mut self, ns: u64, damage: &[Rect]) {
        self.pixels += damage.iter().map(|r| r.w as u64 * r.h as u64).sum::<u64>();
        self.frame(ns, 0, Counts::default(), 0);
    }
    fn frame(&mut self, ns: u64, engine_ns: u64, counts: Counts, heap_bytes: u32) {
        self.total += 1;
        self.frames += 1;
        self.ns += ns;
        self.most_ns = self.most_ns.max(ns);
        self.engine_ns += engine_ns;
        self.counts.ops += counts.ops;
        self.counts.runs += counts.runs;
        self.counts.uploaded += counts.uploaded;
        self.counts.shown += counts.shown;
        self.counts.read += counts.read;
        if self.total != 100 && !self.total.is_multiple_of(1000) {
            return;
        }
        let (n, total) = (self.frames, self.total);
        if self.path == "cpu" {
            dross_rt::println!(
                "windowd: cpu: {n} frames to frame {total}, each {} us on average, {} us at most; {} pixels a frame \
                 copied to the display",
                self.ns / n / 1000,
                self.most_ns / 1000,
                self.pixels / n
            );
        } else {
            dross_rt::println!(
                "windowd: engine: {n} frames to frame {total}, each {} us on average, {} us at most, the engine {} us \
                 of it; a frame {} ops in {} runs, {} pixels into the heap, {} drawn by the CPU, {} read back; {} KiB \
                 of the heap in use",
                self.ns / n / 1000,
                self.most_ns / 1000,
                self.engine_ns / n / 1000,
                self.counts.ops as u64 / n,
                self.counts.runs as u64 / n,
                self.counts.uploaded / n,
                self.counts.shown / n,
                self.counts.read / n,
                heap_bytes >> 10
            );
        }
        *self = Times { path: self.path, total, ..Times::new(self.path) };
    }
}
