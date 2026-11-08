//! Classic Doom's software rasterizer presents through Oscar's native window API.
//! No SDL, X11 or Wayland dependencies. Audio is intentionally disabled upstream.
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
use oscar_desktop::protocol::Input;
use oscar_desktop_native::window::{Event, Window};
use std::{
    ffi::{CString, c_char, c_int},
    sync::Mutex,
    time::Duration,
};

mod frame;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 400;
struct Game {
    window: Window,
    keys: [bool; 256],
    gamepad_keys: [bool; 256],
    delivered: [bool; 256],
    quit: bool,
    frames: u64,
    scaled: Vec<u32>,
    failed: bool,
    #[cfg(feature = "acceptance")]
    observer: Option<Handle>,
}
static GAME: Mutex<Option<Game>> = Mutex::new(None);
unsafe extern "C" {
    fn doomgeneric_Create(argc: c_int, argv: *mut *mut c_char);
    fn doomgeneric_Tick();
    static DG_ScreenBuffer: *mut u32;
    #[cfg(feature = "acceptance")]
    fn oscar_doom_state(out: *mut i32) -> c_int;
}
fn key(usage: u8) -> Option<u8> {
    Some(match usage {
        4..=29 => b'a' + usage - 4,
        30..=38 => b'1' + usage - 30,
        39 => b'0',
        40 => 13,
        41 => 27,
        42 => 127,
        43 => 9,
        44 => 0xa2,
        45 => b'-',
        46 => b'=',
        79 => 0xae,
        80 => 0xac,
        81 => 0xaf,
        82 => 0xad,
        0xe0 | 0xe4 => 0xa3,
        0xe1 | 0xe5 => 0xb6,
        0xe2 | 0xe6 => 0xb8,
        58..=67 => 0xbb + usage - 58,
        _ => return None,
    })
}
impl Game {
    fn events(&mut self) {
        for _ in 0..64 {
            match self.window.poll(0) {
                Ok(Some(Event::Close)) => {
                    self.quit = true;
                    break;
                }
                Ok(Some(Event::Focus(false))) => { self.keys.fill(false); self.gamepad_keys.fill(false); }
                Ok(Some(Event::Input(Input::Gamepad { buttons, axes }))) => {
                    self.gamepad_keys.fill(false);
                    let button=|bit:u32|buttons & (1u32 << bit)!=0;
                    for (pressed,key) in [
                        (button(12)||axes[1]< -8000,0xad), (button(14)||axes[1]>8000,0xaf),
                        (button(15)||axes[0]< -8000,0xac), (button(13)||axes[0]>8000,0xae),
                        (axes[2]< -8000,b','), (axes[2]>8000,b'.'),
                        (button(2)||axes[5]>4000,0xa3), (button(0),0xa2),
                        (button(1)||button(8),27), (button(3)||button(7),13),
                        (axes[4]>4000,0xb6),
                    ] { if pressed { self.gamepad_keys[key as usize]=true; } }
                }
                Ok(Some(Event::Input(Input::KeyboardState { modifiers, keys }))) => {
                    self.keys.fill(false);
                    for usage in keys {
                        if let Some(k) = key(usage) {
                            self.keys[k as usize] = true;
                        }
                    }
                    for bit in 0..8 {
                        if modifiers & (1 << bit) != 0
                            && let Some(k) = key(0xe0 + bit)
                        {
                            self.keys[k as usize] = true;
                        }
                    }
                }
                Ok(_) => {}
                Err(Error::ShouldWait | Error::TimedOut) => break,
                Err(_) => {
                    self.quit = true;
                    break;
                }
            }
        }
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn DG_Init() {
    let b = Bootstrap::read(Handle(1)).expect("Doom bootstrap");
    let _ = sys::close(Handle(1));
    let window = Window::open(
        b.handle("window").expect("window capability"),
        WIDTH,
        HEIGHT,
        "Doom",
    )
    .expect("Doom window");
    let (width, height) = window.dimensions();
    println!("Doom: framebuffer {WIDTH}x{HEIGHT}, window {width}x{height}");
    *GAME.lock().unwrap() = Some(Game {
        window,
        keys: [false; 256],
        gamepad_keys: [false; 256],
        delivered: [false; 256],
        quit: false,
        frames: 0,
        scaled: Vec::new(),
        failed: false,
        #[cfg(feature = "acceptance")]
        observer: b.handle("check"),
    });
}
#[unsafe(no_mangle)]
pub extern "C" fn DG_DrawFrame() {
    let mut game = GAME.lock().unwrap();
    let game = game.as_mut().unwrap();
    game.events();
    #[cfg(feature = "acceptance")]
    if let Some(observer) = game.observer {
        let mut state = [0i32; 5];
        if unsafe { oscar_doom_state(state.as_mut_ptr()) } != 0 {
            let mut bytes = [0u8; 20];
            for (i, value) in state.iter().enumerate() {
                bytes[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
            }
            let _ = sys::channel_write(observer, &bytes, &[]);
        }
    }
    if game.quit || !game.window.can_present() {
        return;
    }
    // SAFETY: DoomGeneric allocates exactly WIDTH*HEIGHT u32s before DG_Init;
    // engine execution and this callback are on one thread.
    let pixels = unsafe { std::slice::from_raw_parts(DG_ScreenBuffer, (WIDTH * HEIGHT) as usize) };
    let dimensions = game.window.dimensions();
    let output = if dimensions == (WIDTH, HEIGHT) {
        pixels
    } else {
        frame::fit(pixels, (WIDTH, HEIGHT), dimensions, &mut game.scaled);
        &game.scaled
    };
    match game.window.present(output) {
        Ok(()) => game.frames += 1,
        Err(Error::ShouldWait) => {}
        Err(error) => {
            eprintln!("Doom: present failed: {error:?}");
            game.failed = true;
            game.quit = true;
        }
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn DG_SleepMs(ms: u32) {
    std::thread::sleep(Duration::from_millis(ms.min(1000) as u64));
}
#[unsafe(no_mangle)]
pub extern "C" fn DG_GetTicksMs() -> u32 {
    (sys::clock() / 1_000_000) as u32
}
/// # Safety
/// The engine must supply writable pointers to one int and one byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DG_GetKey(pressed: *mut c_int, out: *mut u8) -> c_int {
    let mut game = GAME.lock().unwrap();
    let game = game.as_mut().unwrap();
    game.events();
    for i in 0..256 {
        let pressed_now=game.keys[i] || game.gamepad_keys[i];
        if pressed_now != game.delivered[i] {
            game.delivered[i] = pressed_now;
            // SAFETY: DoomGeneric passes live output pointers.
            unsafe {
                *pressed = c_int::from(pressed_now);
                *out = i as u8;
            }
            return 1;
        }
    }
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn DG_SetWindowTitle(_title: *const c_char) {}
fn main() {
    let mut args: Vec<CString> = std::env::args()
        .map(|a| CString::new(a).expect("argument contains NUL"))
        .collect();
    if !args.iter().any(|a| a.as_bytes() == b"-nosound") {
        args.push(CString::new("-nosound").unwrap());
    }
    let mut pointers: Vec<_> = args.iter().map(|a| a.as_ptr() as *mut c_char).collect();
    // SAFETY: arguments remain owned for the complete engine lifetime.
    unsafe {
        doomgeneric_Create(pointers.len() as c_int, pointers.as_mut_ptr());
    }
    loop {
        unsafe {
            doomgeneric_Tick();
        }
        if GAME.lock().unwrap().as_ref().is_some_and(|g| g.quit) {
            break;
        }
    }
    // Window Drop releases the mapping/channel and asks windowd to remove it.
    let game = GAME.lock().unwrap().take();
    let failed = game.as_ref().is_some_and(|g| g.failed);
    drop(game);
    if failed {
        std::process::exit(1);
    }
}
