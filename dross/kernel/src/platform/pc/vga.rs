//! The log on the VGA text screen (80 by 25 at 0xb8000), which is what a BIOS machine with no serial port has.
//!
//! At the bottom the newest half of the text moves to the top, redrawn from a copy here: the screen is never read
//! (reads of video memory are slow, and under a hypervisor every access to it leaves the guest), and only cells
//! whose character changes are written.
//!
//! The screen stops being the kernel's when a program takes the display (`fbcon::Claim`), and comes back for a
//! panic. If the loader left a graphics mode there is no text screen, and this stays off.
use core::sync::atomic::{AtomicBool, Ordering};

const COLUMNS: usize = 80;
const ROWS: usize = 25;
const BUFFER: u64 = 0xb8000;
/// Light grey on black.
const ATTRIBUTE: u16 = 0x0700;

struct Screen {
    cells: [[u8; COLUMNS]; ROWS],
    column: usize,
    row: usize,
}

static SCREEN: spin::Mutex<Screen> = spin::Mutex::new(Screen { cells: [[b' '; COLUMNS]; ROWS], column: 0, row: 0 });
static PRESENT: AtomicBool = AtomicBool::new(false);

fn cell(row: usize, column: usize) -> *mut u16 {
    (crate::mem::virt(BUFFER) as *mut u16).wrapping_add(row * COLUMNS + column)
}

impl Screen {
    fn set(&mut self, row: usize, column: usize, byte: u8) {
        if self.cells[row][column] != byte {
            self.cells[row][column] = byte;
            // SAFETY: a cell of the text buffer, in the direct map.
            unsafe { cell(row, column).write_volatile(ATTRIBUTE | byte as u16) };
        }
    }
    fn newline(&mut self) {
        self.column = 0;
        if self.row + 1 < ROWS {
            self.row += 1;
            return;
        }
        // The newest half goes to the top, and writing goes on below it.
        let keep = ROWS / 2;
        for row in 0..ROWS {
            for column in 0..COLUMNS {
                let byte = if row < keep { self.cells[row + ROWS - keep][column] } else { b' ' };
                self.set(row, column, byte);
            }
        }
        self.row = keep;
    }
    fn put(&mut self, byte: u8) {
        match byte {
            b'\n' => return self.newline(),
            b'\r' => return,
            _ => {}
        }
        if self.column == COLUMNS {
            self.newline();
        }
        let byte = if (b' '..=b'~').contains(&byte) { byte } else { b'?' };
        let (row, column) = (self.row, self.column);
        self.set(row, column, byte);
        self.column += 1;
    }
}

/// Takes the text screen if there is one: video memory that keeps what is written to it.
pub fn init() {
    // SAFETY: the first cell of the text buffer, restored if nothing is there to keep the probe.
    let present = unsafe {
        let first = cell(0, 0);
        let before = first.read_volatile();
        first.write_volatile(0x0741);
        let kept = first.read_volatile() == 0x0741;
        first.write_volatile(0x0742);
        let kept = kept && first.read_volatile() == 0x0742;
        if !kept {
            first.write_volatile(before);
        }
        kept
    };
    if !present {
        return;
    }
    // SAFETY: the CRT controller's index and data ports on a colour adapter: cursor start, with the bit that hides it.
    unsafe {
        crate::cpu::outb(0x3d4, 0x0a);
        crate::cpu::outb(0x3d5, 0x20);
    }
    let mut screen = SCREEN.lock();
    for row in 0..ROWS {
        for column in 0..COLUMNS {
            // SAFETY: as in `set`; the copy starts as spaces, so every cell is written once here.
            unsafe { cell(row, column).write_volatile(ATTRIBUTE | b' ' as u16) };
        }
    }
    screen.row = 0;
    screen.column = 0;
    PRESENT.store(true, Ordering::Release);
}

/// The loader left a graphics mode: nothing shows text written here.
pub fn disable() {
    PRESENT.store(false, Ordering::Release);
}

pub fn present() -> bool {
    PRESENT.load(Ordering::Acquire)
}

/// One byte of the log. `emergency` writes whoever has the display, and doesn't wait for a writer that may never
/// finish.
pub fn put(byte: u8, emergency: bool) {
    if !present() || (crate::fbcon::claimed() && !emergency) {
        return;
    }
    if emergency {
        if let Some(mut screen) = SCREEN.try_lock() {
            screen.put(byte);
        }
    } else {
        SCREEN.lock().put(byte);
    }
}
