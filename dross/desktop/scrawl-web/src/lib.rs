#![cfg(target_arch = "wasm32")]
use oscar_scrawl::{Failure, Request, Scrawl, ToolKind, spell::Dictionary};
use oscar_ui::{
    Backend, BackendError, BackendEvent, Cursor, Event, Input, Intl, Key, KeyState, Mods, Preedit,
    PreeditSegment, Rect, Relation, Scale, TextSystem, Ui, UiOptions,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
};

#[link(wasm_import_module = "browser")]
unsafe extern "C" {
    fn clock() -> f64;
    fn create(w: u32, h: u32, title: *const u8, len: usize, modal: u32) -> u32;
    fn destroy(id: u32);
    fn paint(id: u32, p: *const u32, w: u32, h: u32);
    fn title(id: u32, p: *const u8, n: usize);
    fn cursor(id: u32, kind: u32);
    fn choose_file();
    fn choose_name(p: *const u8, n: usize);
    fn download(p: *const u8, n: usize, t: *const u8, len: usize) -> u32;
    fn copy(p: *const u8, n: usize);
    fn paste(id: u32);
    fn warning(p: *const u8, n: usize);
    fn dirty(changed: u32);
    fn is_mac() -> u32;
    fn text_target(id: u32, x: i32, y: i32, enabled: u32);
}
thread_local! {
    static EVENTS:RefCell<BTreeMap<u32,VecDeque<BackendEvent>>> = RefCell::new(BTreeMap::new());
    static CLIP:RefCell<BTreeMap<u32,String>> = RefCell::new(BTreeMap::new());
    static APP:RefCell<Option<App>> = const {RefCell::new(None)};
    static BUFFER:RefCell<Vec<u8>> = const {RefCell::new(Vec::new())};
}
struct Web {
    id: u32,
}
impl Drop for Web {
    fn drop(&mut self) {
        unsafe { destroy(self.id) };
        EVENTS.with_borrow_mut(|e| {
            e.remove(&self.id);
        });
    }
}
fn queue(id: u32, e: BackendEvent) {
    EVENTS.with_borrow_mut(|q| q.entry(id).or_default().push_back(e));
}
impl Backend for Web {
    fn shortcut_key(&self) -> oscar_ui::ShortcutKey {
        if unsafe { is_mac() } != 0 {
            oscar_ui::ShortcutKey::Command
        } else {
            oscar_ui::ShortcutKey::Control
        }
    }
    fn set_text_input(
        &mut self,
        state: Option<oscar_ui::input::TextState>,
    ) -> Result<(), BackendError> {
        if let Some(state) = state {
            unsafe { text_target(self.id, state.caret.x, state.caret.y, 1) }
        } else {
            unsafe { text_target(self.id, 0, 0, 0) }
        };
        Ok(())
    }
    fn poll(&mut self) -> Result<Option<BackendEvent>, BackendError> {
        Ok(EVENTS.with_borrow_mut(|e| e.entry(self.id).or_default().pop_front()))
    }
    fn can_present(&self) -> bool {
        true
    }
    fn present(&mut self, p: &[u32], w: u32, _: &[Rect]) -> Result<(), BackendError> {
        unsafe { paint(self.id, p.as_ptr(), w, p.len() as u32 / w) };
        Ok(())
    }
    fn wait(&mut self, _: u64) -> Result<(), BackendError> {
        Ok(())
    }
    fn now(&self) -> u64 {
        (unsafe { clock() } * 1_000_000.) as u64
    }
    fn set_title(&mut self, t: &str) -> Result<(), BackendError> {
        unsafe { title(self.id, t.as_ptr(), t.len()) };
        Ok(())
    }
    fn set_cursor(&mut self, c: Cursor) -> Result<(), BackendError> {
        unsafe { cursor(self.id, c as u32) };
        Ok(())
    }
    fn open_child(
        &self,
        w: u32,
        h: u32,
        t: &str,
        r: Relation,
    ) -> Result<(Self, u32, u32), BackendError> {
        let id = unsafe { create(w, h, t.as_ptr(), t.len(), (r == Relation::Modal) as u32) };
        Ok((Self { id }, w, h))
    }
    fn has_clipboard(&self) -> bool {
        true
    }
    fn set_clipboard(&mut self, t: &str) -> Result<(), BackendError> {
        unsafe { copy(t.as_ptr(), t.len()) };
        Ok(())
    }
    fn request_clipboard(&mut self) -> Result<(), BackendError> {
        unsafe { paste(self.id) };
        Ok(())
    }
    fn take_clipboard(&mut self) -> String {
        CLIP.with_borrow_mut(|c| c.remove(&self.id).unwrap_or_default())
    }
}
struct App {
    ui: Ui<Web>,
    editor: Scrawl,
    tool: Option<Ui<Web>>,
    crlf: bool,
}
impl App {
    fn step(&mut self) {
        for _ in 0..128 {
            let now = self.ui.backend().now();
            let e = self.ui.wait(now).unwrap();
            let mut retitle = self.editor.handle(&mut self.ui, e);
            if self.editor.path().is_none() {
                self.crlf = false;
            }
            unsafe { dirty(self.editor.is_changed() as u32) };
            if self.editor.closed {
                self.editor.closed = false;
                warn("Close this browser tab to quit Scrawl.");
            }
            let tool_idle = if let Some(t) = &mut self.tool {
                self.editor.sync_tool(&self.ui, t);
                let event = t.wait(now).unwrap();
                self.editor.handle_tool(&mut self.ui, t, event);
                event == Event::Timeout
            } else {
                true
            };
            if !self.editor.tool_open() {
                self.tool = None;
            }
            let requests = self.editor.take_requests();
            let empty = requests.is_empty();
            for r in requests {
                match r {
                    Request::OpenTool(ToolKind::Open) => unsafe { choose_file() },
                    Request::OpenTool(ToolKind::SaveAs) => {
                        let n = self.editor.path().unwrap_or("untitled.md");
                        unsafe { choose_name(n.as_ptr(), n.len()) }
                    }
                    Request::OpenTool(ToolKind::Picture) => warn(
                        "Browser documents cannot copy local picture files; use Markdown links.",
                    ),
                    Request::OpenTool(k) => {
                        self.tool = None;
                        self.tool = self.editor.open_tool(&mut self.ui, k);
                    }
                    Request::Save { path, text, .. } => self.save(&path, &text),
                    Request::ReadPicture(p) => self.editor.picture_read(&mut self.ui, &p, None),
                    Request::Open(p) => self.editor.open_failed(
                        &mut self.ui,
                        &p,
                        &Failure::Other("Use the browser file picker".into()),
                    ),
                    _ => {}
                }
            }
            if self.editor.take_research().is_some() {
                self.editor.research_failed(&mut self.ui, "Webb3 research is available in desktop Scrawl; this browser editor does not send documents to a server.");
            }
            retitle |= !empty;
            if retitle {
                let title = self.ui.intl().format(&self.editor.title());
                let _ = self.ui.set_title(&title);
            }
            unsafe { dirty(self.editor.is_changed() as u32) };
            if e == Event::Timeout && tool_idle && empty {
                break;
            }
        }
    }
    fn save(&mut self, path: &str, text: &str) {
        let data = if self.crlf {
            text.replace('\n', "\r\n")
        } else {
            text.to_owned()
        };
        if unsafe { download(path.as_ptr(), path.len(), data.as_ptr(), data.len()) } != 0 {
            self.editor.saved(&mut self.ui, path, text);
            let title = self.ui.intl().format(&self.editor.title());
            let _ = self.ui.set_title(&title);
        } else {
            self.editor.save_failed(
                &mut self.ui,
                path,
                &Failure::Other("Could not start browser download".into()),
            );
        }
    }
}
fn warn(t: &str) {
    unsafe { warning(t.as_ptr(), t.len()) }
}
fn app(f: impl FnOnce(&mut App)) {
    APP.with_borrow_mut(|a| {
        if let Some(a) = a {
            f(a)
        }
    });
}
#[unsafe(no_mangle)]
pub extern "C" fn init(w: u32, h: u32) {
    let mut text = TextSystem::new(4 << 20);
    macro_rules! fonts {($($n:literal),*)=>{$(text.register(include_bytes!(concat!("../../fonts/",$n)));)*}}
    fonts!(
        "IBMPlexMono-Bold.ttf",
        "IBMPlexMono-BoldItalic.ttf",
        "IBMPlexMono-Italic.ttf",
        "IBMPlexMono-Regular.ttf",
        "NotoEmoji-Regular.ttf",
        "NotoSans-Bold.ttf",
        "NotoSans-BoldItalic.ttf",
        "NotoSans-Italic.ttf",
        "NotoSans-Regular.ttf",
        "NotoSansArabic-Regular.ttf",
        "NotoSansDevanagari-Regular.ttf",
        "NotoSansHebrew-Regular.ttf",
        "NotoSansMono-Bold.ttf",
        "NotoSansMono-Regular.ttf",
        "NotoSansSymbols2-Regular.ttf",
        "NotoSansThai-Regular.ttf",
        "texgyreheros-bold.otf",
        "texgyreheros-bolditalic.otf",
        "texgyreheros-italic.otf",
        "texgyreheros-regular.otf",
        "texgyretermes-bold.otf",
        "texgyretermes-bolditalic.otf",
        "texgyretermes-italic.otf",
        "texgyretermes-regular.otf"
    );
    let mut ui = Ui::open(
        Web { id: 0 },
        UiOptions {
            width: w,
            height: h,
            scale: Scale::ONE,
            text,
            intl: Intl::new(&["en"]),
        },
    )
    .unwrap();
    let mut editor = Scrawl::build(
        &mut ui,
        Dictionary::new(include_bytes!("../../scrawl/data/en-words.txt")),
    );
    editor.set_research_hint(&mut ui, "Webb3 research is available in desktop Scrawl. This browser editor does not send your document to a server.");
    editor.started(&mut ui, None);
    let title = ui.intl().format(&editor.title());
    let _ = ui.set_title(&title);
    APP.with_borrow_mut(|a| {
        *a = Some(App {
            ui,
            editor,
            tool: None,
            crlf: false,
        })
    });
    tick();
}
#[unsafe(no_mangle)]
pub extern "C" fn tick() {
    app(|a| a.step())
}
#[unsafe(no_mangle)]
pub extern "C" fn buffer(n: usize) -> *mut u8 {
    BUFFER.with_borrow_mut(|b| {
        b.resize(n, 0);
        b.as_mut_ptr()
    })
}
fn string() -> String {
    BUFFER.with_borrow(|b| String::from_utf8_lossy(b).into_owned())
}
#[unsafe(no_mangle)]
pub extern "C" fn text(id: u32, kind: u32) {
    let s = string();
    match kind {
        0 => queue(id, BackendEvent::Text(s)),
        1 => {
            let len = s.len() as u32;
            queue(
                id,
                BackendEvent::Preedit(if len == 0 {
                    Preedit::default()
                } else {
                    Preedit {
                        utf8: s,
                        cursor: Some(len),
                        segments: vec![PreeditSegment {
                            len,
                            emphasis: true,
                        }],
                    }
                }),
            );
        }
        2 => {
            CLIP.with_borrow_mut(|c| {
                c.insert(id, s);
            });
            queue(id, BackendEvent::Clipboard);
        }
        _ => {}
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn open_document(name_len: usize) {
    BUFFER.with_borrow(|b| {
        let Some((name, data)) = b.split_at_checked(name_len) else {
            return;
        };
        let Ok(name) = std::str::from_utf8(name) else {
            return;
        };
        if data.len() > oscar_scrawl::MAX_FILE {
            warn("File is too large");
            return;
        }
        let Ok(data) = std::str::from_utf8(data) else {
            warn("File must be UTF-8");
            return;
        };
        app(|a| {
            a.crlf = data.contains("\r\n");
            a.editor
                .opened(&mut a.ui, name, &data.replace("\r\n", "\n"), None);
            let title = a.ui.intl().format(&a.editor.title());
            let _ = a.ui.set_title(&title);
        });
    });
    tick();
}
#[unsafe(no_mangle)]
pub extern "C" fn save_as() {
    let mut name = string().trim().to_owned();
    if name.is_empty() || name.contains(['/', '\\']) {
        warn("Choose a filename, not a path");
        return;
    }
    if !name.to_ascii_lowercase().ends_with(".md") {
        name.push_str(".md");
    }
    app(|a| {
        let t = a.editor.text().to_owned();
        a.save(&name, &t)
    });
    tick();
}
#[unsafe(no_mangle)]
pub extern "C" fn resize(w: u32, h: u32) {
    queue(
        0,
        BackendEvent::Resize {
            width: w,
            height: h,
        },
    );
}
#[unsafe(no_mangle)]
pub extern "C" fn focus(id: u32, on: u32) {
    queue(id, BackendEvent::Focus(on != 0));
}
#[unsafe(no_mangle)]
pub extern "C" fn close(id: u32) {
    queue(id, BackendEvent::CloseRequested);
}
#[unsafe(no_mangle)]
pub extern "C" fn pointer(id: u32, x: i32, y: i32, kind: u32, delta: i32) {
    queue(
        id,
        BackendEvent::Input(match kind {
            2 => Input::Wheel { x, y, delta },
            3 => Input::SecondaryPress { x, y },
            _ => Input::Pointer {
                x,
                y,
                down: kind == 1,
            },
        }),
    );
}
#[unsafe(no_mangle)]
pub extern "C" fn key(id: u32, mods: u8, state: u32) {
    let s = string();
    let logical = match s.as_str() {
        "Enter" => Key::Enter,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        "ArrowLeft" => Key::Left,
        "ArrowRight" => Key::Right,
        "ArrowUp" => Key::Up,
        "ArrowDown" => Key::Down,
        "Home" => Key::Home,
        "End" => Key::End,
        "Tab" => Key::Tab,
        "Escape" => Key::Escape,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        _ => {
            if s.chars().count() == 1 {
                Key::Character(s.chars().next().unwrap())
            } else {
                Key::Unidentified
            }
        }
    };
    queue(
        id,
        BackendEvent::Input(Input::Key {
            usage: 0,
            logical,
            state: match state {
                1 => KeyState::Repeat,
                2 => KeyState::Release,
                _ => KeyState::Press,
            },
            mods: Mods(mods),
        }),
    );
}
