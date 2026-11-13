//! Pictures of the Browser's phone layout in the touch shell, made on the host: `phone OUT_DIRECTORY`.
//! The window server, the system keyboard's painter and these controls are the real ones. The page is a
//! drawing that stands in for the engine's, and nothing here goes through a guest or a channel.
use std::{fs::File, io::BufWriter, path::Path, sync::Arc};

use oscar_browser_shell::chrome::{Chrome, Command, Effects, Event, PageFrame, Tab, TabId};
use oscar_desktop::{
    canvas::Canvas,
    protocol::{Input, Key, KeyState, Message, Mods, Packet},
    server::{Delivery, Server},
    status::{Battery, Cutout, Wifi},
};
use oscar_intl::Intl;
use oscar_keyboard::Keyboard;
use oscar_text::TextSystem;

const APP: u32 = 1;
const KEYBOARD: u32 = 99;
const SCALE: u32 = 3;

struct Scene {
    server: Server,
    chrome: Chrome,
    keyboard: Keyboard,
    window: u32,
    size: (u32, u32),
}
impl Scene {
    fn new(width: u32, height: u32, cutout: Cutout) -> Self {
        let mut server = Server::new(width, height).unwrap();
        server.set_input_service(KEYBOARD, true);
        server.set_cutout(cutout);
        server.set_status(Some(Wifi::Connected(3)), Some(Battery { percent: 80, charging: false }));
        server.set_wall_time(Some(14 * 3600 + 5 * 60));
        let panel = Message::CreateShared { width, height: server.keyboard_height(), title: String::new() };
        server.request(KEYBOARD, Packet::new(1, 0, panel));
        server.name_app(APP, "oscar-browser-window");
        let made = server.request(APP, Packet::new(1, 0, Message::CreateShared { width: 800, height: 600, title: "Browser".into() }));
        let (window, size) = made
            .iter()
            .find_map(|d| match d.packet.message {
                Message::CreatedShared { width, height } => Some((d.packet.window, (width, height))),
                _ => None,
            })
            .unwrap();
        let mut text = TextSystem::new(1 << 20);
        let font = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts/NotoSans-Regular.ttf");
        assert!(!text.register_owned(Arc::from(std::fs::read(font).unwrap())).is_empty());
        let mut chrome = Chrome::new(text, Intl::new(&["en"])).unwrap();
        chrome.resize(size.0, size.1).unwrap();
        let tab = |id, title: &str, url: &str| Tab {
            id: TabId(id),
            title: title.into(),
            url: url.into(),
            can_go_back: true,
            can_go_forward: false,
            loading: false,
        };
        let tabs = [
            tab(1, "Dross", "https://dross.example/"),
            tab(2, "Oscar toolkit", "https://dross.example/oscar/toolkit"),
            tab(3, "Unmatched board notes", "https://dross.example/rv64/unmatched"),
        ];
        chrome.set_tabs(&tabs, TabId(1)).unwrap();
        Self { server, chrome, keyboard: Keyboard::new(width, height), window, size }
    }
    /// Does for the controls what the Browser's runtime does: passes on what they ask of the window server,
    /// and takes the size the server then gives the window.
    fn apply(&mut self, effects: Effects) {
        let mut replies: Vec<Delivery> = Vec::new();
        for command in effects.commands {
            match command {
                Command::TextInput(state) => {
                    if let Some(state) = &state {
                        self.keyboard.context(state.options);
                    }
                    replies.extend(self.server.request(APP, Packet::new(0, self.window, Message::EditorState(state))));
                }
                Command::ShowInputPanel(visible) => {
                    replies.extend(self.server.request(APP, Packet::new(0, self.window, Message::PanelVisible(visible))));
                }
                _ => {}
            }
        }
        for delivery in replies {
            if let Message::Configure { generation, width, height } = delivery.packet.message
                && delivery.client == APP
            {
                self.size = (width, height);
                let effects = self.chrome.resize(width, height).unwrap();
                let pixels = self.frame();
                self.server.present_configured(APP, self.window, 1, generation, |out| out.copy_from_slice(&pixels)).unwrap();
                self.apply(effects);
            }
        }
    }
    fn event(&mut self, event: Event) {
        let effects = self.chrome.event(event, 0).unwrap();
        self.apply(effects);
    }
    fn tap(&mut self, x: i32, y: i32) {
        self.event(Event::Input(Input::Pointer { x, y, down: true }));
        self.event(Event::Input(Input::Pointer { x, y, down: false }));
    }
    fn key(&mut self, key: Key, mods: Mods, text: Option<&str>) {
        self.event(Event::Input(Input::press(key, mods)));
        if let Some(text) = text {
            self.event(Event::Text(text.into()));
        }
        self.event(Event::Input(Input::Key { usage: 0, logical: key, state: KeyState::Release, mods }));
    }
    /// The window's pixels: the controls over a stand-in page.
    fn frame(&mut self) -> Vec<u32> {
        let viewport = self.chrome.viewport();
        let (w, h) = (viewport.w as usize, viewport.h as usize);
        let mut rgba = [0xee, 0xee, 0xea, 0xff].repeat(w * h);
        let mut bar = |x: usize, y: usize, width: usize, height: usize, color: [u8; 3]| {
            for row in y..(y + height).min(h) {
                for column in x..(x + width).min(w) {
                    rgba[(row * w + column) * 4..][..3].copy_from_slice(&color);
                }
            }
        };
        // A heading, a rule and lines of text, as blocks.
        bar(16, 20, w * 3 / 5, 18, [0x25, 0x25, 0x25]);
        bar(16, 48, w - 32, 1, [0x55, 0x55, 0x55]);
        for (line, part) in [9, 10, 8, 10, 6, 0, 10, 9, 10, 4, 0, 10, 7].into_iter().enumerate() {
            bar(16, 64 + line * 18, (w - 32) * part / 10, 8, [0xaa, 0xaa, 0xaa]);
        }
        let mut out = Vec::new();
        self.chrome.compose(Some(PageFrame { width: viewport.w, height: viewport.h, rgba: &rgba }), &mut out).unwrap();
        out
    }
    fn save(&mut self, path: &Path) {
        let effects = self.chrome.tick(0).unwrap();
        self.apply(effects);
        let pixels = self.frame();
        self.server.present_shared(APP, self.window, 2, |out| out.copy_from_slice(&pixels)).unwrap();
        let mut panel = Canvas::new(self.keyboard.width, self.keyboard.height).unwrap();
        self.keyboard.paint(&mut panel);
        self.server.present_shared(KEYBOARD, u32::MAX, 3, |out| out.copy_from_slice(panel.pixels())).unwrap();
        let (width, height) = self.server.dimensions();
        let screen = self.server.render().pixels().to_vec();
        // Panel pixels, as a guest's scanout has them.
        let mut rgb = Vec::with_capacity((width * height * SCALE * SCALE * 3) as usize);
        for y in 0..height * SCALE {
            for x in 0..width * SCALE {
                let pixel = screen[((y / SCALE) * width + x / SCALE) as usize];
                rgb.extend([(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8]);
            }
        }
        let mut encoder = png::Encoder::new(BufWriter::new(File::create(path).unwrap()), width * SCALE, height * SCALE);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().unwrap().write_image_data(&rgb).unwrap();
        println!("{} {}x{} window {}x{}", path.display(), width * SCALE, height * SCALE, self.size.0, self.size.1);
    }
}

fn main() {
    let out = std::env::args().nth(1).expect("an output directory");
    let out = Path::new(&out);
    std::fs::create_dir_all(out).unwrap();
    // Panel pixels over the scale, with the cutouts `aarch64/phone.py` gives the two phones.
    for (name, height, cutout) in [("6t", 2340, "150x96"), ("6", 2280, "330x126")] {
        let mut scene = Scene::new(1080 / SCALE, height / SCALE, Cutout::parse(cutout, SCALE).unwrap());
        scene.save(&out.join(format!("browser-{name}.png")));
        // The fourth button of the row under the address.
        let (width, _) = scene.size;
        scene.tap(width as i32 * 7 / 8, 74);
        assert!(scene.chrome.sheet_open());
        scene.save(&out.join(format!("browser-tabs-{name}.png")));
        // Done is the right half of the sheet's last row.
        let (_, height) = scene.size;
        scene.tap(width as i32 * 3 / 4, height as i32 - 26);
        assert!(!scene.chrome.sheet_open());
        scene.tap(width as i32 / 2, 26);
        scene.key(Key::Character('a'), Mods(Mods::CTRL), None);
        for letter in "dross.example/phone".chars() {
            scene.key(Key::Character(letter), Mods::default(), Some(&letter.to_string()));
        }
        assert_eq!(scene.chrome.address_text(), "dross.example/phone");
        scene.save(&out.join(format!("browser-address-{name}.png")));
    }
}
