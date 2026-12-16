//! oscar-ui in a window of a desktop OS: Windows first, and macOS and Linux (X11 or Wayland) from the same code.
//!
//! The toolkit draws everything inside the window, so a program looks the same here as on dross. The OS draws the
//! frame around it. winit gives the windows and their input, softbuffer puts the toolkit's pixels on the screen, and
//! arboard reaches the OS's clipboard.
//!
//! The toolkit's loop asks for events (`poll`, `wait`) where winit hands them out, so a window pumps winit's loop
//! when it has nothing queued. Every window of a program shares one winit loop, so one window's `wait` covers all.
//! Everything here is in physical pixels, as the toolkit's backends are.
//!
//! With `OSCAR_UI_HOST_FRAMES=DIR` set, each window writes every frame it presents to `DIR/window-N.png`, N counting
//! the windows from 1 in the order they opened, for checks with nobody watching the screen.
mod keys;

use oscar_ui::{
    Backend, BackendError, BackendEvent, Cursor, Input, Key, KeyState, Mods, Preedit, PreeditSegment, Rect, Relation, Scale,
    ShortcutKey, TextState,
};
use softbuffer::{Context, Surface};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    num::NonZeroU32,
    rc::Rc,
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalPosition, PhysicalSize},
    event::{ElementState, Ime, MouseButton, MouseScrollDelta, StartCause, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    keyboard::ModifiersState,
    platform::pump_events::EventLoopExtPumpEvents,
    window::{CursorIcon, Window, WindowAttributes, WindowButtons, WindowId},
};

/// The toolkit's scale for an OS scale factor (1.25 for 125%).
pub fn toolkit_scale(factor: f64) -> Scale {
    Scale::from_factor(factor)
}

/// How far a touchpad moves, in physical pixels at scale 1, for one notch of a wheel: what a notch scrolls.
const PIXELS_PER_NOTCH: f64 = 54.0;
/// The longest a wait sleeps in one go.
const LONGEST_WAIT: Duration = Duration::from_secs(3600);

fn clock() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// Monotonic nanoseconds, as `Backend::now` reports them.
pub fn now() -> u64 {
    clock().elapsed().as_nanos() as u64
}

struct Win {
    window: Rc<Window>,
    surface: Surface<Rc<Window>, Rc<Window>>,
    events: VecDeque<BackendEvent>,
    /// The last frame presented, to show again when the OS asks for the window's pixels.
    frame: Vec<u32>,
    frame_size: (u32, u32),
    shown: bool,
    pointer: (i32, i32),
    pressed: bool,
    mods: ModifiersState,
    /// Wheel movement short of a notch.
    wheel: f64,
    scale: Scale,
    parent: Option<WindowId>,
    modal: bool,
    /// Where to write each frame, for checks with nobody watching (`OSCAR_UI_HOST_FRAMES`).
    dump: Option<PathBuf>,
    /// How many modal windows over this one are open: while any is, it takes no input.
    blocked: u32,
}

struct Create {
    attributes: WindowAttributes,
    done: Option<Result<Window, BackendError>>,
}

/// Every window's state, which winit's callbacks fill in while the loop is pumped.
#[derive(Default)]
struct State {
    windows: HashMap<WindowId, Win>,
    creating: Vec<Create>,
}

struct Host {
    /// Out while it's being pumped.
    event_loop: Option<EventLoop<WindowId>>,
    proxy: EventLoopProxy<WindowId>,
    state: State,
    /// How many windows the program has opened, to name their frame dumps.
    opened: u32,
}

impl Host {
    fn pump(&mut self, timeout: Option<Duration>) {
        let Some(mut event_loop) = self.event_loop.take() else {
            return;
        };
        let _ = event_loop.pump_app_events(timeout, &mut Pump { state: &mut self.state });
        self.event_loop = Some(event_loop);
    }

    /// A new window, made the next time winit lets one be made.
    fn create(&mut self, attributes: WindowAttributes) -> Result<Window, BackendError> {
        self.state.creating.push(Create { attributes, done: None });
        let at = self.state.creating.len() - 1;
        // macOS makes windows only once the application has launched, which takes a few rounds of the loop.
        for _ in 0..500 {
            if self.state.creating[at].done.is_some() {
                break;
            }
            self.pump(Some(Duration::from_millis(10)));
        }
        let request = self.state.creating.remove(at);
        request.done.unwrap_or(Err(BackendError::Disconnected))
    }
}

struct Pump<'a> {
    state: &'a mut State,
}

impl Pump<'_> {
    fn make_windows(&mut self, event_loop: &ActiveEventLoop) {
        for request in &mut self.state.creating {
            if request.done.is_none() {
                let made = event_loop.create_window(request.attributes.clone());
                request.done = Some(made.map_err(|_| BackendError::Disconnected));
            }
        }
    }
}

impl ApplicationHandler<WindowId> for Pump<'_> {
    fn new_events(&mut self, event_loop: &ActiveEventLoop, _cause: StartCause) {
        self.make_windows(event_loop);
    }
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.make_windows(event_loop);
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.make_windows(event_loop);
    }
    fn user_event(&mut self, _event_loop: &ActiveEventLoop, id: WindowId) {
        if let Some(win) = self.state.windows.get_mut(&id) {
            win.events.push_back(BackendEvent::Woken);
        }
    }
    fn window_event(&mut self, _event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let modal_child = self
            .state
            .windows
            .iter()
            .find(|(_, w)| w.modal && w.parent == Some(id))
            .map(|(_, w)| w.window.clone());
        let Some(win) = self.state.windows.get_mut(&id) else {
            return;
        };
        if win.blocked > 0 && is_input(&event) {
            // A press on a window under a modal one brings the modal one forward, as the OS does for its own dialogs.
            if let (WindowEvent::MouseInput { state: ElementState::Pressed, .. }, Some(child)) = (&event, modal_child) {
                child.focus_window();
            }
            return;
        }
        win.translate(event);
    }
}

fn is_input(event: &WindowEvent) -> bool {
    matches!(
        event,
        WindowEvent::KeyboardInput { .. }
            | WindowEvent::Ime(_)
            | WindowEvent::CursorMoved { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. }
    )
}

fn mods(state: ModifiersState) -> Mods {
    let mut mods = 0;
    if state.shift_key() {
        mods |= Mods::SHIFT;
    }
    if state.control_key() {
        mods |= Mods::CTRL;
    }
    if state.alt_key() {
        mods |= Mods::ALT;
    }
    if state.super_key() {
        mods |= Mods::SUPER;
    }
    Mods(mods)
}

impl Win {
    fn push(&mut self, event: BackendEvent) {
        self.events.push_back(event);
    }

    fn translate(&mut self, event: WindowEvent) {
        match event {
            WindowEvent::Resized(size) => {
                if size.width > 0 && size.height > 0 {
                    self.push(BackendEvent::Resize { width: size.width, height: size.height });
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, mut inner_size_writer } => {
                // The window keeps its logical size at the new scale, as the OS's own windows do.
                let scale = toolkit_scale(scale_factor);
                let now = self.window.inner_size();
                let width = scale.physical(self.scale.logical(now.width)).max(1);
                let height = scale.physical(self.scale.logical(now.height)).max(1);
                let _ = inner_size_writer.request_inner_size(PhysicalSize::new(width, height));
                self.scale = scale;
                self.push(BackendEvent::Rescale { scale, width, height });
            }
            WindowEvent::CloseRequested => self.push(BackendEvent::CloseRequested),
            WindowEvent::Focused(focused) => self.push(BackendEvent::Focus(focused)),
            WindowEvent::ModifiersChanged(modifiers) => self.mods = modifiers.state(),
            WindowEvent::KeyboardInput { event, is_synthetic, .. } => {
                // winit makes up presses for keys already held when the window gets focus; the toolkit expects
                // nothing for those, but takes releases for keys it never saw pressed.
                if is_synthetic && event.state == ElementState::Pressed {
                    return;
                }
                let state = match (event.state, event.repeat) {
                    (ElementState::Released, _) => KeyState::Release,
                    (ElementState::Pressed, true) => KeyState::Repeat,
                    (ElementState::Pressed, false) => KeyState::Press,
                };
                let usage = keys::usage(event.physical_key);
                let logical = keys::logical(&event.logical_key, event.text.as_deref());
                let (text, mods) = keys::typed(event.text.as_deref(), self.mods, state);
                self.push(BackendEvent::Input(Input::Key { usage, logical, state, mods }));
                if let Some(text) = text {
                    self.push(BackendEvent::Text(text));
                }
            }
            WindowEvent::Ime(Ime::Preedit(text, cursor)) => self.push(BackendEvent::Preedit(preedit(text, cursor))),
            WindowEvent::Ime(Ime::Commit(text)) => {
                if !text.is_empty() {
                    self.push(BackendEvent::Text(text));
                }
            }
            WindowEvent::Ime(_) => {}
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = (position.x.floor() as i32, position.y.floor() as i32);
                let (x, y) = self.pointer;
                self.push(BackendEvent::Input(Input::Pointer { x, y, down: self.pressed }));
            }
            WindowEvent::CursorLeft { .. } if !self.pressed => {
                // Nothing is under the pointer any more.
                self.push(BackendEvent::Input(Input::Pointer { x: -1, y: -1, down: false }));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let (x, y) = self.pointer;
                let pressed = state == ElementState::Pressed;
                match button {
                    MouseButton::Left => {
                        self.pressed = pressed;
                        self.push(BackendEvent::Input(Input::Pointer { x, y, down: pressed }));
                    }
                    MouseButton::Right if pressed => self.push(BackendEvent::Input(Input::SecondaryPress { x, y })),
                    MouseButton::Back | MouseButton::Forward => {
                        let logical = if button == MouseButton::Back { Key::Back } else { Key::Forward };
                        let state = if pressed { KeyState::Press } else { KeyState::Release };
                        let mods = mods(self.mods);
                        self.push(BackendEvent::Input(Input::Key { usage: 0, logical, state, mods }));
                    }
                    _ => {}
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.wheel += match delta {
                    MouseScrollDelta::LineDelta(_, lines) => f64::from(lines),
                    MouseScrollDelta::PixelDelta(moved) => moved.y / (PIXELS_PER_NOTCH * self.scale.factor()),
                };
                let notches = self.wheel.trunc();
                if notches != 0.0 {
                    self.wheel -= notches;
                    let (x, y) = self.pointer;
                    self.push(BackendEvent::Input(Input::Wheel { x, y, delta: notches as i32 }));
                }
            }
            WindowEvent::RedrawRequested => self.show(None),
            _ => {}
        }
    }

    /// Puts the frame on the screen: only `damage` if the buffer holds the frame before, else all of it.
    fn show(&mut self, damage: Option<&[Rect]>) {
        let (width, height) = self.frame_size;
        let (Some(w), Some(h)) = (NonZeroU32::new(width), NonZeroU32::new(height)) else {
            return;
        };
        if self.surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buffer) = self.surface.buffer_mut() else {
            return;
        };
        let whole = Rect::new(0, 0, width, height);
        match damage {
            Some(damage) if buffer.age() == 1 => {
                let mut rects = Vec::with_capacity(damage.len());
                for rect in damage {
                    let rect = rect.intersect(whole);
                    if rect.w == 0 || rect.h == 0 {
                        continue;
                    }
                    copy_rect(&mut buffer, &self.frame, width, rect);
                    rects.push(softbuffer::Rect {
                        x: rect.x as u32,
                        y: rect.y as u32,
                        width: NonZeroU32::new(rect.w).unwrap(),
                        height: NonZeroU32::new(rect.h).unwrap(),
                    });
                }
                let _ = if rects.is_empty() { buffer.present() } else { buffer.present_with_damage(&rects) };
            }
            _ => {
                buffer.copy_from_slice(&self.frame);
                let _ = buffer.present();
            }
        }
    }
}

/// Writes a frame as a PNG, replacing the last, by way of a temporary file so a reader never sees half of one.
fn write_png(path: &PathBuf, frame: &[u32], width: u32, height: u32) {
    let writing = path.with_extension("png.part");
    let written = (|| -> Option<()> {
        let file = std::io::BufWriter::new(std::fs::File::create(&writing).ok()?);
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let rgb: Vec<u8> = frame.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
        encoder.write_header().ok()?.write_image_data(&rgb).ok()?;
        Some(())
    })();
    if written.is_some() {
        let _ = std::fs::rename(&writing, path);
    }
}

fn copy_rect(to: &mut [u32], from: &[u32], stride: u32, rect: Rect) {
    for row in rect.y as u32..rect.y as u32 + rect.h {
        let start = (row * stride + rect.x as u32) as usize;
        let end = start + rect.w as usize;
        to[start..end].copy_from_slice(&from[start..end]);
    }
}

/// winit's composition: its text and, if it shows, the selected piece of it as byte offsets.
fn preedit(text: String, cursor: Option<(usize, usize)>) -> Preedit {
    if text.is_empty() {
        return Preedit::default();
    }
    let len = text.len() as u32;
    let segments = match cursor {
        Some((start, end)) if start < end && end <= text.len() => {
            let pieces = [(0, start as u32, false), (start as u32, end as u32, true), (end as u32, len, false)];
            pieces
                .iter()
                .filter(|(from, to, _)| to > from)
                .map(|(from, to, emphasis)| PreeditSegment { len: to - from, emphasis: *emphasis })
                .collect()
        }
        _ => vec![PreeditSegment { len, emphasis: false }],
    };
    Preedit { utf8: text, cursor: cursor.map(|(_, end)| end.min(len as usize) as u32), segments }
}

/// The program's link to the OS's windows: made once, before the first window.
#[derive(Clone)]
pub struct Desktop(Rc<RefCell<Host>>);

impl Desktop {
    pub fn new() -> Result<Self, BackendError> {
        let _ = clock();
        let event_loop = EventLoop::with_user_event().build().map_err(|_| BackendError::Disconnected)?;
        let proxy = event_loop.create_proxy();
        Ok(Self(Rc::new(RefCell::new(Host { event_loop: Some(event_loop), proxy, state: State::default(), opened: 0 }))))
    }

    /// A window `width` by `height` in the toolkit's logical pixels, at the scale of the screen it opens on: give
    /// [`HostWindow::scale`] to the toolkit. It shows with its first frame.
    pub fn open(&self, width: u32, height: u32, title: &str) -> Result<HostWindow, BackendError> {
        let attributes = Window::default_attributes()
            .with_title(title)
            .with_inner_size(LogicalSize::new(width, height))
            .with_resizable(false)
            .with_visible(false);
        let window = self.make(attributes, None, false)?;
        let scale = window.scale;
        let _ = window.window().request_inner_size(PhysicalSize::new(scale.physical(width), scale.physical(height)));
        Ok(window)
    }

    fn make(&self, attributes: WindowAttributes, parent: Option<WindowId>, modal: bool) -> Result<HostWindow, BackendError> {
        let mut host = self.0.borrow_mut();
        let window = Rc::new(host.create(attributes)?);
        let context = Context::new(window.clone()).map_err(|_| BackendError::Disconnected)?;
        let surface = Surface::new(&context, window.clone()).map_err(|_| BackendError::Disconnected)?;
        let id = window.id();
        let scale = toolkit_scale(window.scale_factor());
        host.opened += 1;
        let dump = std::env::var_os("OSCAR_UI_HOST_FRAMES").map(|dir| PathBuf::from(dir).join(format!("window-{}.png", host.opened)));
        host.state.windows.insert(
            id,
            Win {
                window,
                surface,
                events: VecDeque::new(),
                frame: Vec::new(),
                frame_size: (0, 0),
                shown: false,
                pointer: (-1, -1),
                pressed: false,
                mods: ModifiersState::empty(),
                wheel: 0.0,
                scale,
                parent,
                modal,
                dump,
                blocked: 0,
            },
        );
        Ok(HostWindow { desktop: self.clone(), id, scale, clipboard: None, pasted: String::new(), ime: None })
    }
}

/// Wakes a program's event loop from another thread, as `BackendEvent::Woken` on the window it came from.
#[derive(Clone)]
pub struct Waker {
    proxy: EventLoopProxy<WindowId>,
    id: WindowId,
}

impl Waker {
    pub fn wake(&self) {
        let _ = self.proxy.send_event(self.id);
    }
}

/// One window of the program, for `oscar_ui::Ui`.
pub struct HostWindow {
    desktop: Desktop,
    id: WindowId,
    scale: Scale,
    clipboard: Option<arboard::Clipboard>,
    pasted: String,
    /// What the input method was last told: whether it's on, and where the caret is.
    ime: Option<(bool, Rect)>,
}

impl HostWindow {
    /// The toolkit's scale for this window, for `UiOptions::scale`. It changes when the window moves to a screen of
    /// another density or the user changes the display's scale, which the toolkit hears as `BackendEvent::Rescale`.
    pub fn scale(&self) -> Scale {
        self.with(|win| win.scale).unwrap_or(self.scale)
    }

    pub fn waker(&self) -> Waker {
        Waker { proxy: self.desktop.0.borrow().proxy.clone(), id: self.id }
    }

    fn window(&self) -> Rc<Window> {
        self.desktop.0.borrow().state.windows[&self.id].window.clone()
    }

    fn with<T>(&self, f: impl FnOnce(&mut Win) -> T) -> Result<T, BackendError> {
        let mut host = self.desktop.0.borrow_mut();
        host.state.windows.get_mut(&self.id).map(f).ok_or(BackendError::Disconnected)
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }
}

impl Drop for HostWindow {
    fn drop(&mut self) {
        let mut host = self.desktop.0.borrow_mut();
        let Some(win) = host.state.windows.remove(&self.id) else {
            return;
        };
        if let (true, Some(parent)) = (win.modal, win.parent)
            && let Some(above) = host.state.windows.get_mut(&parent)
        {
            above.blocked = above.blocked.saturating_sub(1);
            // Windows gives the focus to another program's window if the owner is still disabled when this goes.
            #[cfg(windows)]
            if above.blocked == 0 {
                use winit::platform::windows::WindowExtWindows;
                above.window.set_enable(true);
            }
            above.window.focus_window();
        }
    }
}

/// Where a window `size` goes against `parent`, as `relation` says, kept on `parent`'s screen.
fn place(parent: &Window, size: PhysicalSize<u32>, relation: Relation) -> Option<PhysicalPosition<i32>> {
    let at = parent.outer_position().ok()?;
    let outer = parent.outer_size();
    let (w, h) = (size.width as i32, size.height as i32);
    let centred = PhysicalPosition::new(at.x + (outer.width as i32 - w) / 2, at.y + (outer.height as i32 - h) / 2);
    let (left, right) = match parent.current_monitor() {
        Some(monitor) => (monitor.position().x, monitor.position().x + monitor.size().width as i32),
        None => (i32::MIN, i32::MAX),
    };
    Some(match relation {
        Relation::Modal | Relation::Child => centred,
        Relation::Beside if at.x + outer.width as i32 + w <= right => PhysicalPosition::new(at.x + outer.width as i32, at.y),
        Relation::Beside if at.x - w >= left => PhysicalPosition::new(at.x - w, at.y),
        Relation::Beside => centred,
    })
}

impl Backend for HostWindow {
    /// Command on a Mac, where it's the key shortcuts are pressed with (winit reports it as Super, which the toolkit
    /// takes for shortcuts), and Control elsewhere.
    fn shortcut_key(&self) -> ShortcutKey {
        if cfg!(target_os = "macos") { ShortcutKey::Command } else { ShortcutKey::Control }
    }
    fn dimensions(&self) -> Option<(u32, u32)> {
        let size = self.window().inner_size();
        Some((size.width, size.height))
    }
    fn poll(&mut self) -> Result<Option<BackendEvent>, BackendError> {
        if let Some(event) = self.with(|win| win.events.pop_front())? {
            return Ok(Some(event));
        }
        self.desktop.0.borrow_mut().pump(Some(Duration::ZERO));
        self.with(|win| win.events.pop_front())
    }
    fn can_present(&self) -> bool {
        true
    }
    fn present(&mut self, pixels: &[u32], width: u32, damage: &[Rect]) -> Result<(), BackendError> {
        let height = (pixels.len() as u32).checked_div(width).unwrap_or(0);
        self.with(|win| {
            let resized = win.frame_size != (width, height);
            if resized {
                win.frame.clear();
                win.frame.extend_from_slice(&pixels[..(width * height) as usize]);
                win.frame_size = (width, height);
            } else {
                let whole = Rect::new(0, 0, width, height);
                for rect in damage {
                    let rect = rect.intersect(whole);
                    if rect.w != 0 && rect.h != 0 {
                        copy_rect(&mut win.frame, pixels, width, rect);
                    }
                }
            }
            win.show(if resized { None } else { Some(damage) });
            if let Some(path) = &win.dump {
                write_png(path, &win.frame, width, height);
            }
            if !win.shown {
                win.shown = true;
                win.window.set_visible(true);
                win.window.focus_window();
            }
        })
    }
    fn wait(&mut self, deadline: u64) -> Result<(), BackendError> {
        let mut host = self.desktop.0.borrow_mut();
        if host.state.windows.values().any(|w| !w.events.is_empty()) {
            return Ok(());
        }
        let left = Duration::from_nanos(deadline.saturating_sub(now())).min(LONGEST_WAIT);
        host.pump(Some(left));
        Ok(())
    }
    fn now(&self) -> u64 {
        now()
    }
    fn set_title(&mut self, title: &str) -> Result<(), BackendError> {
        self.with(|win| win.window.set_title(title))
    }
    fn set_resizable(&mut self, min_width: u32, min_height: u32) -> Result<(), BackendError> {
        self.with(|win| {
            win.window.set_min_inner_size(Some(PhysicalSize::new(min_width, min_height)));
            win.window.set_resizable(true);
        })
    }
    fn open_child(&self, width: u32, height: u32, title: &str, relation: Relation) -> Result<(Self, u32, u32), BackendError> {
        let parent = self.window();
        let size = PhysicalSize::new(width, height);
        // A tool window is a fixed size and comes and goes with its parent: no minimizing or maximizing it.
        let mut attributes = Window::default_attributes()
            .with_title(title)
            .with_inner_size(size)
            .with_resizable(false)
            .with_enabled_buttons(WindowButtons::CLOSE)
            .with_visible(false);
        if let Some(at) = place(&parent, size, relation) {
            attributes = attributes.with_position(at);
        }
        attributes = owned_by(attributes, &parent);
        let modal = relation == Relation::Modal;
        let child = self.desktop.make(attributes, Some(self.id), modal)?;
        if modal {
            let mut host = self.desktop.0.borrow_mut();
            if let Some(win) = host.state.windows.get_mut(&self.id) {
                win.blocked += 1;
                #[cfg(windows)]
                {
                    use winit::platform::windows::WindowExtWindows;
                    win.window.set_enable(false);
                }
            }
        }
        let got = child.window().inner_size();
        Ok((child, got.width, got.height))
    }
    fn has_clipboard(&self) -> bool {
        true
    }
    fn set_clipboard(&mut self, text: &str) -> Result<(), BackendError> {
        if let Some(clipboard) = self.clipboard() {
            let _ = clipboard.set_text(text);
        }
        Ok(())
    }
    fn request_clipboard(&mut self) -> Result<(), BackendError> {
        self.pasted = self.clipboard().and_then(|c| c.get_text().ok()).unwrap_or_default();
        self.with(|win| win.push(BackendEvent::Clipboard))
    }
    fn take_clipboard(&mut self) -> String {
        std::mem::take(&mut self.pasted)
    }
    fn set_text_state(&mut self, state: TextState) -> Result<(), BackendError> {
        let wanted = (state.enabled, state.caret_rect);
        if self.ime == Some(wanted) {
            return Ok(());
        }
        let before = self.ime.replace(wanted);
        self.with(|win| {
            if before.map(|(on, _)| on) != Some(state.enabled) {
                win.window.set_ime_allowed(state.enabled);
            }
            if state.enabled {
                let caret = state.caret_rect;
                win.window.set_ime_cursor_area(
                    PhysicalPosition::new(caret.x, caret.y),
                    PhysicalSize::new(caret.w.max(1), caret.h.max(1)),
                );
            }
        })
    }
    fn set_cursor(&mut self, cursor: Cursor) -> Result<(), BackendError> {
        let icon = match cursor {
            Cursor::Arrow => CursorIcon::Default,
            Cursor::IBeam => CursorIcon::Text,
            Cursor::Hand => CursorIcon::Pointer,
            Cursor::ResizeHorizontal => CursorIcon::EwResize,
            Cursor::ResizeVertical => CursorIcon::NsResize,
            Cursor::Hidden => return self.with(|win| win.window.set_cursor_visible(false)),
        };
        self.with(|win| {
            win.window.set_cursor(icon);
            win.window.set_cursor_visible(true);
        })
    }
}

/// Keeps a window above `parent` and with it, as the toolkit's related windows are.
#[allow(unused_mut)]
fn owned_by(mut attributes: WindowAttributes, parent: &Window) -> WindowAttributes {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = parent.window_handle() else {
        return attributes;
    };
    match handle.as_raw() {
        #[cfg(windows)]
        RawWindowHandle::Win32(win32) => {
            use winit::platform::windows::WindowAttributesExtWindows;
            attributes.with_owner_window(win32.hwnd.get())
        }
        #[cfg(target_os = "macos")]
        raw @ RawWindowHandle::AppKit(_) => {
            // SAFETY: the parent outlives the child: a program's child window closes before the window it came from.
            unsafe { attributes.with_parent_window(Some(raw)) }
        }
        _ => attributes,
    }
}
