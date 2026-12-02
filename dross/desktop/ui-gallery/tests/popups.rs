//! Popups past the window, what the pointer looks like, titles and mirroring, driven as a user would. Both ways of
//! showing a popup are tested, and a real window server takes the place of the screen where it can.
use oscar_desktop::{
    popup::{PopupClient, PopupNews},
    protocol::{self, MAX_TITLE, MAX_TITLE_MASK_HEIGHT, Message, Packet},
    server::{POPUP_MARGIN, Server},
    theme::Theme,
};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::{
    Backend, BackendError, BackendEvent, Cursor, Cx, Event, Handled, Headless, Info, Input, InputEvent, Key, KeyState, Mods, Proposal, Rect,
    Relation, Role, Scale, Size, Widget,
    Ui, UiOptions,
    widgets::{
        Block, Button, Column, Document, Frame, MenuBar, MenuEntry, MenuItem, RichEditor, Ruler, Scroll, Section, Select, Sheet,
        Split, TextArea, open_context_menu,
    },
};
use oscar_ui_gallery::m;
use std::{cell::RefCell, collections::{HashMap, VecDeque}, fs, path::Path, rc::Rc, sync::OnceLock};

/// A window too small for its menus.
const W: u32 = 200;
const H: u32 = 120;
const ON_SCREEN: Rect = Rect::new(100, 100, W, H);

fn text() -> TextSystem {
    static FONTS: OnceLock<Vec<&'static [u8]>> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        ["fonts/NotoSans-Regular.ttf", "fonts/NotoSansArabic-Regular.ttf", "fonts/NotoSansHebrew-Regular.ttf"]
            .into_iter()
            .map(|name| &*Box::leak(fs::read(dir.join(name)).unwrap().into_boxed_slice()))
            .collect()
    });
    let mut system = TextSystem::new(1 << 20);
    for bytes in fonts {
        system.register(bytes);
    }
    system
}
fn open<B: Backend>(backend: B, locale: &str) -> Ui<B> {
    let options = UiOptions { width: W, height: H, scale: Scale::ONE, text: text(), intl: Intl::new(&[locale]) };
    Ui::open(backend, options).unwrap()
}
/// A popup on its own surface, on a big screen.
fn surfaced() -> Headless {
    Headless::with_popups((1280, 800), ON_SCREEN)
}
fn drain<B: Backend>(ui: &mut Ui<B>) -> Vec<Event> {
    let mut out = Vec::new();
    loop {
        let now = ui.backend().now();
        match ui.wait(now).unwrap() {
            Event::Timeout => return out,
            event => out.push(event),
        }
    }
}
/// What an open popup reports, in one place.
fn open_menu<B: Backend>(ui: &mut Ui<B>) -> Option<Info> {
    ui.describe().into_iter().find(|i| i.role == Role::Menu)
}
/// The lines of an open popup, by name.
fn menu_lines<B: Backend>(ui: &mut Ui<B>) -> Vec<String> {
    open_menu(ui).map_or(Vec::new(), |menu| menu.items.into_iter().map(|item| item.name).collect())
}
fn lines(count: u32) -> Vec<MenuEntry> {
    (0..count).map(|i| MenuEntry::Plain(format!("Line {i}"), i)).collect()
}
fn menu_bar<B: Backend>(ui: &mut Ui<B>, entries: Vec<MenuEntry>) {
    let root = ui.root();
    ui.add(root, MenuBar::new().menu(m::file(), entries).menu(m::edit(), lines(2)));
    ui.frame().unwrap();
}
fn click<B: Backend>(ui: &mut Ui<B>, x: i32, y: i32) {
    ui.input(Input::Pointer { x, y, down: false });
    ui.input(Input::Pointer { x, y, down: true });
    ui.input(Input::Pointer { x, y, down: false });
}
fn key<B: Backend>(ui: &mut Ui<B>, key: Key) {
    ui.input(Input::Key { usage: 0, logical: key, state: KeyState::Press, mods: Mods::default() });
}
/// How many of these pixels aren't the menu's plain face, so hold text or an edge.
fn marked(pixels: &[u32]) -> usize {
    pixels.iter().filter(|p| **p != Theme::FACE).count()
}

mod both_ways {
    use super::*;

    /// Every promise a menu makes, whichever way it's shown.
    fn each(test: impl Fn(Ui<Headless>)) {
        test(open(Headless::default(), "en"));
        test(open(surfaced(), "en"));
    }

    #[test]
    fn a_menu_opens_chooses_and_closes() {
        each(|mut ui| {
            menu_bar(&mut ui, lines(3));
            click(&mut ui, 12, 8);
            assert!(drain(&mut ui).is_empty());
            let popup = open_menu(&mut ui).expect("open");
            assert_eq!(menu_lines(&mut ui), ["Line 0", "Line 1", "Line 2"]);
            click(&mut ui, popup.rect.x + 8, popup.rect.y + popup.rect.h as i32 - 8);
            assert_eq!(drain(&mut ui), [Event::Command(2)]);
            assert!(open_menu(&mut ui).is_none());
            assert_eq!(ui.backend().pixels, ui.canvas().pixels(), "nothing left behind");
        });
    }

    #[test]
    fn a_press_opening_a_menu_can_drag_to_an_item_and_release() {
        each(|mut ui| {
            menu_bar(&mut ui, lines(3));
            ui.input(Input::Pointer { x: 12, y: 8, down: true });
            drain(&mut ui);
            let rect = open_menu(&mut ui).expect("open").rect;
            let (x, y) = (rect.x + 8, rect.y + rect.h as i32 - 8);
            ui.input(Input::Pointer { x, y, down: true });
            ui.input(Input::Pointer { x, y, down: false });
            assert_eq!(drain(&mut ui), [Event::Command(2)]);
        });
    }

    #[test]
    fn the_keyboard_works_a_menu_as_soon_as_it_opens() {
        each(|mut ui| {
            menu_bar(&mut ui, lines(3));
            click(&mut ui, 12, 8);
            // No frame or answer from the window server yet.
            key(&mut ui, Key::Down);
            key(&mut ui, Key::Down);
            key(&mut ui, Key::Enter);
            assert_eq!(drain(&mut ui), [Event::Command(1)]);
            assert!(open_menu(&mut ui).is_none());
        });
    }

    #[test]
    fn the_arrow_keys_go_to_the_next_menu() {
        each(|mut ui| {
            menu_bar(&mut ui, lines(3));
            click(&mut ui, 12, 8);
            drain(&mut ui);
            key(&mut ui, Key::Right);
            drain(&mut ui);
            assert_eq!(menu_lines(&mut ui), ["Line 0", "Line 1"], "the next");
            key(&mut ui, Key::Enter);
            assert_eq!(drain(&mut ui), [Event::Command(0)]);
        });
    }

    #[test]
    fn escape_closes_a_menu() {
        each(|mut ui| {
            menu_bar(&mut ui, lines(3));
            click(&mut ui, 12, 8);
            drain(&mut ui);
            key(&mut ui, Key::Escape);
            assert_eq!(drain(&mut ui), []);
            assert!(open_menu(&mut ui).is_none());
        });
    }

    #[test]
    fn a_select_offers_its_choices_and_a_context_menu_opens_where_asked() {
        each(|mut ui| {
            let root = ui.root();
            let options: Vec<String> = (0..5).map(|i| format!("Option {i}")).collect();
            let select = ui.add(root, Select::new(m::name(), options));
            ui.frame().unwrap();
            ui.focus(select);
            key(&mut ui, Key::Enter);
            drain(&mut ui);
            let popup = open_menu(&mut ui).expect("open");
            let wide = ui.find(Role::Select, "File name").unwrap().rect.w;
            assert!(popup.rect.w >= wide);
            click(&mut ui, popup.rect.x + 8, popup.rect.y + 8);
            assert!(drain(&mut ui).iter().any(|e| matches!(e, Event::RowChosen(id, 0) if *id == select)));
            assert!(open_menu(&mut ui).is_none());
        });
    }

    #[test]
    fn nothing_hidden_or_stale_goes_on_with_a_resize() {
        each(|mut ui| {
            menu_bar(&mut ui, lines(3));
            click(&mut ui, 12, 8);
            drain(&mut ui);
            ui.backend_mut().pending.push_back(BackendEvent::Resize { width: 300, height: 200 });
            assert_eq!(drain(&mut ui), [Event::Resized { width: 300, height: 200 }]);
            assert!(open_menu(&mut ui).is_none());
        });
    }
}

#[test]
fn a_menu_goes_past_a_small_window_on_a_surface_of_its_own() {
    let mut ui = open(surfaced(), "en");
    menu_bar(&mut ui, lines(20));
    drain(&mut ui);
    let before = ui.canvas().pixels().to_vec();
    click(&mut ui, 12, 8);
    assert!(drain(&mut ui).is_empty());
    let rect = open_menu(&mut ui).expect("open").rect;
    assert!(rect.y + rect.h as i32 > H as i32, "past the window: {rect:?}");
    assert!(rect.h > 300, "with room for all of it, and no scrollbar: {rect:?}");
    let popup = ui.backend().popup.as_ref().expect("on its own surface");
    assert_eq!(
        (popup.rect.x, popup.rect.y, popup.rect.w, popup.rect.h),
        (rect.x, rect.y, rect.w, rect.h),
        "where the window server put it is where it is"
    );
    assert_eq!(popup.pixels.len(), (rect.w * rect.h) as usize);
    assert!(marked(&popup.pixels) > 100, "drawn there");
    assert_eq!(ui.canvas().pixels(), &before[..], "and not in the window");
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    // The bottom line is past the window's edge, and it's as good as any.
    click(&mut ui, rect.x + 8, rect.y + rect.h as i32 - 8);
    assert_eq!(drain(&mut ui), [Event::Command(19)]);
    assert!(ui.backend().popup.is_none());
}

#[test]
fn a_popup_on_its_surface_follows_what_it_shows() {
    let mut ui = open(surfaced(), "en");
    menu_bar(&mut ui, lines(5));
    click(&mut ui, 12, 8);
    drain(&mut ui);
    let frames = ui.backend().popup.as_ref().unwrap().frames;
    let pixels = ui.backend().popup.as_ref().unwrap().pixels.clone();
    key(&mut ui, Key::Down);
    drain(&mut ui);
    let popup = ui.backend().popup.as_ref().unwrap();
    assert!(popup.frames > frames);
    assert_ne!(popup.pixels, pixels, "the highlight moved");
    // A slow window server sees changes together, with none lost.
    ui.backend_mut().hold_popup_frames = true;
    key(&mut ui, Key::Down);
    key(&mut ui, Key::Down);
    drain(&mut ui);
    let held = ui.backend().popup.as_ref().unwrap().frames;
    key(&mut ui, Key::Up);
    drain(&mut ui);
    assert_eq!(ui.backend().popup.as_ref().unwrap().frames, held);
    assert!(!ui.is_clean());
    ui.backend_mut().hold_popup_frames = false;
    drain(&mut ui);
    assert!(ui.is_clean());
    assert_eq!(ui.backend().popup.as_ref().unwrap().frames, held + 1);
    assert_eq!(open_menu(&mut ui).unwrap().value, "Line 1");
}

#[test]
fn what_a_menu_and_its_submenu_leave_out_shows_the_window_under_them() {
    const PAINT: u32 = 0x123456;
    let mut ui = open(surfaced(), "en");
    let root = ui.root();
    let mut entries = lines(3);
    entries.push(MenuEntry::Item(MenuItem::new(m::open(), 50).submenu(lines(1))));
    ui.add(root, MenuBar::new().menu(m::file(), entries));
    let under = ui.add(root, Frame::sunken().color(PAINT));
    ui.set_flex(under, 1);
    ui.frame().unwrap();
    click(&mut ui, 12, 8);
    drain(&mut ui);
    // Up to the last line, and into what it opens: beside it, so that above that there's nothing.
    key(&mut ui, Key::Up);
    key(&mut ui, Key::Right);
    drain(&mut ui);
    let side = open_menu(&mut ui).unwrap().items.last().unwrap().rect;
    let popup = ui.backend().popup.as_ref().expect("on its own surface");
    let at = (side.x - popup.rect.x + 8, 12);
    assert!(at.0 > 0 && side.y - popup.rect.y > at.1, "{side:?} in {:?}", popup.rect);
    assert_eq!(popup.pixels[(at.1 * popup.rect.w as i32 + at.0) as usize], PAINT);
}

#[test]
fn gaps_in_a_popups_rectangle_show_the_face_and_not_old_pixels() {
    // A control that draws only part of itself.
    struct Patchy;
    impl oscar_ui::Widget for Patchy {
        fn measure(&mut self, _: &mut oscar_ui::Cx, _: oscar_ui::Proposal) -> oscar_ui::Size {
            oscar_ui::Size { width: 40, height: 40 }
        }
        fn paint(&self, cx: &mut oscar_ui::PaintCx) {
            cx.fill(Rect::new(0, 0, 10, 10), 0x123456);
        }
    }
    struct Opener;
    impl oscar_ui::Widget for Opener {
        fn measure(&mut self, _: &mut oscar_ui::Cx, _: oscar_ui::Proposal) -> oscar_ui::Size {
            oscar_ui::Size { width: 40, height: 40 }
        }
        fn event(&mut self, cx: &mut oscar_ui::Cx, event: &oscar_ui::InputEvent) -> oscar_ui::Handled {
            if matches!(event, oscar_ui::InputEvent::PointerDown { .. }) {
                cx.open_popup(Patchy, Rect::new(0, 0, 10, 10));
            }
            oscar_ui::Handled::Yes
        }
    }
    let mut ui = open(surfaced(), "en");
    let root = ui.root();
    ui.add(root, Opener);
    ui.frame().unwrap();
    click(&mut ui, 4, 4);
    drain(&mut ui);
    let popup = ui.backend().popup.as_ref().expect("on its own surface");
    assert_eq!(popup.pixels[0], 0x123456);
    assert!(popup.pixels[9 * 40 + 11..].iter().all(|p| *p == Theme::FACE));
}

#[test]
fn a_refused_popup_draws_in_the_window() {
    let mut ui = open(surfaced(), "en");
    ui.backend_mut().refuse_popups = true;
    menu_bar(&mut ui, lines(3));
    drain(&mut ui);
    let before = ui.canvas().pixels().to_vec();
    click(&mut ui, 12, 8);
    assert!(drain(&mut ui).is_empty());
    assert_eq!(ui.backend().popups_asked, 1);
    assert!(ui.backend().popup.is_none());
    let rect = open_menu(&mut ui).expect("still open").rect;
    assert!(rect.y >= 0 && rect.y + rect.h as i32 <= H as i32, "in the window: {rect:?}");
    assert_ne!(ui.canvas().pixels(), &before[..], "drawn in the window");
    assert_eq!(ui.backend().pixels, ui.canvas().pixels());
    click(&mut ui, rect.x + 8, rect.y + 8);
    assert_eq!(drain(&mut ui), [Event::Command(0)]);
    assert_eq!(ui.canvas().pixels(), &before[..], "nothing left behind");
}

#[test]
fn a_backend_with_no_popups_is_never_asked_again_and_draws_in_the_window() {
    let mut ui = open(Headless::default(), "en");
    menu_bar(&mut ui, lines(40));
    click(&mut ui, 12, 8);
    drain(&mut ui);
    assert_eq!(ui.backend().popups_asked, 0);
    let rect = open_menu(&mut ui).unwrap().rect;
    assert!(rect.y + rect.h as i32 <= H as i32, "it scrolls in the window: {rect:?}");
}

#[test]
fn the_window_server_can_close_a_popup_and_it_can_open_again() {
    let mut ui = open(surfaced(), "en");
    menu_bar(&mut ui, lines(3));
    click(&mut ui, 12, 8);
    drain(&mut ui);
    assert!(open_menu(&mut ui).is_some());
    // As for a press outside it, which the window never hears.
    ui.backend_mut().dismiss_popup();
    assert_eq!(drain(&mut ui), []);
    assert!(open_menu(&mut ui).is_none());
    click(&mut ui, 12, 8);
    drain(&mut ui);
    assert!(open_menu(&mut ui).is_some());
    assert!(ui.backend().popup.is_some());
}

#[test]
fn closing_while_the_window_server_decides_leaves_nothing_open() {
    let mut ui = open(surfaced(), "en");
    menu_bar(&mut ui, lines(3));
    click(&mut ui, 12, 8);
    key(&mut ui, Key::Escape);
    assert_eq!(drain(&mut ui), []);
    assert!(open_menu(&mut ui).is_none());
    assert!(ui.backend().popup.is_none());
}

#[test]
fn a_press_before_the_answer_closes_it_like_any_press_outside() {
    let mut ui = open(surfaced(), "en");
    menu_bar(&mut ui, lines(3));
    click(&mut ui, 12, 8);
    ui.input(Input::Pointer { x: 150, y: 90, down: true });
    ui.input(Input::Pointer { x: 150, y: 90, down: false });
    assert_eq!(drain(&mut ui), []);
    assert!(open_menu(&mut ui).is_none());
    assert!(ui.backend().popup.is_none());
}

#[test]
fn a_menu_taller_than_the_screen_scrolls_and_every_line_can_be_reached() {
    let (screen_w, screen_h) = (640, 240);
    let mut ui = open(Headless::with_popups((screen_w, screen_h), ON_SCREEN), "en");
    menu_bar(&mut ui, lines(100));
    click(&mut ui, 12, 8);
    assert!(drain(&mut ui).is_empty());
    let asked_for_width = ui.backend().popups_asked;
    assert_eq!(asked_for_width, 2, "once for its height, and once with room for the scrollbar");
    let rect = open_menu(&mut ui).unwrap().rect;
    assert_eq!(rect.h, screen_h - POPUP_MARGIN);
    let popup = ui.backend().popup.as_ref().unwrap();
    assert_eq!((popup.rect.w, popup.rect.h), (rect.w, rect.h));
    let on_screen = (100 + popup.rect.x, 100 + popup.rect.y);
    assert!(on_screen.0 >= 0 && on_screen.1 >= 0);
    assert!(on_screen.1 as u32 + rect.h <= screen_h);
    // The keyboard goes all the way down.
    for _ in 0..100 {
        key(&mut ui, Key::Down);
    }
    drain(&mut ui);
    assert_eq!(open_menu(&mut ui).unwrap().value, "Line 99");
    let at_bottom = ui.backend().popup.as_ref().unwrap().pixels.clone();
    // The wheel comes back, and what shows is what's chosen.
    ui.input(Input::Wheel { x: rect.x + 20, y: rect.y + 20, delta: 1000 });
    drain(&mut ui);
    assert_ne!(ui.backend().popup.as_ref().unwrap().pixels, at_bottom);
    click(&mut ui, rect.x + 8, rect.y + 8);
    assert_eq!(drain(&mut ui), [Event::Command(0)]);
}

#[test]
fn a_list_taller_than_any_window_can_be_still_gets_a_surface() {
    let mut ui = open(surfaced(), "en");
    let root = ui.root();
    let options: Vec<String> = (0..2000).map(|i| format!("Option {i}")).collect();
    let select = ui.add(root, Select::new(m::name(), options));
    ui.frame().unwrap();
    ui.focus(select);
    key(&mut ui, Key::Enter);
    drain(&mut ui);
    let rect = open_menu(&mut ui).unwrap().rect;
    assert_eq!(rect.h, 800 - POPUP_MARGIN);
    assert!(ui.backend().popup.is_some());
    for _ in 0..1999 {
        key(&mut ui, Key::Up);
    }
    drain(&mut ui);
    assert_eq!(open_menu(&mut ui).unwrap().value, "Option 1");
}

#[test]
fn a_menu_wider_than_the_screen_is_cut_to_it() {
    let long = "A very long line of a menu that goes on and on until it's wider than any small screen could show";
    let mut ui = open(Headless::with_popups((320, 240), Rect::new(0, 0, W, H)), "en");
    menu_bar(&mut ui, vec![MenuEntry::Plain(long.into(), 1)]);
    click(&mut ui, 12, 8);
    drain(&mut ui);
    let rect = open_menu(&mut ui).unwrap().rect;
    assert_eq!(rect.w, 320 - POPUP_MARGIN);
    assert_eq!(ui.backend().popups_asked, 2, "more width doesn't help, and it doesn't keep asking");
    click(&mut ui, rect.x + 8, rect.y + 8);
    assert_eq!(drain(&mut ui), [Event::Command(1)]);
}

#[test]
fn a_context_menu_opens_where_it_was_asked() {
    struct Spot;
    impl oscar_ui::Widget for Spot {
        fn measure(&mut self, _: &mut oscar_ui::Cx, p: oscar_ui::Proposal) -> oscar_ui::Size {
            oscar_ui::Size { width: p.width.unwrap_or(0), height: p.height.unwrap_or(0) }
        }
        fn event(&mut self, cx: &mut oscar_ui::Cx, event: &oscar_ui::InputEvent) -> oscar_ui::Handled {
            if let oscar_ui::InputEvent::SecondaryPress { x, y } = *event {
                open_context_menu(cx, lines(12), x, y, false);
                return oscar_ui::Handled::Yes;
            }
            oscar_ui::Handled::No
        }
    }
    let mut ui = open(surfaced(), "en");
    let root = ui.root();
    let spot = ui.add(root, Spot);
    ui.set_flex(spot, 1);
    ui.frame().unwrap();
    ui.input(Input::SecondaryPress { x: 50, y: 60 });
    assert!(drain(&mut ui).is_empty());
    let rect = open_menu(&mut ui).unwrap().rect;
    assert_eq!((rect.x, rect.y), (50, 60));
    assert!(rect.y + rect.h as i32 > H as i32);
    // The other button again closes it, and goes no further.
    ui.input(Input::SecondaryPress { x: 150, y: 10 });
    assert!(open_menu(&mut ui).is_none());
}

mod titles {
    use super::*;

    fn sent<B: Backend>(ui: &mut Ui<B>) {
        ui.frame().unwrap();
    }

    #[test]
    fn a_title_goes_with_a_mask_of_it() {
        let mut ui = open(Headless::default(), "en");
        ui.set_title("Notes").unwrap();
        sent(&mut ui);
        let backend = ui.backend();
        assert_eq!(backend.title, "Notes");
        let (width, height, mask) = backend.title_mask.as_ref().expect("a mask");
        assert_eq!(mask.len(), (*width * *height) as usize);
        assert!(*width >= 10 && *width <= W / 2);
        assert!(*height >= 10 && *height <= MAX_TITLE_MASK_HEIGHT);
        assert!(mask.iter().filter(|a| **a > 128).count() > 10, "with the text in it");
        assert!(mask[0] < 128, "beside it, nothing");
    }

    #[test]
    fn the_same_title_is_not_sent_again() {
        let mut ui = open(Headless::default(), "en");
        ui.set_title("Notes").unwrap();
        ui.set_title("Notes").unwrap();
        assert_eq!(ui.backend().title_sends, 1);
        ui.set_title("Notes!").unwrap();
        assert_eq!(ui.backend().title_sends, 2);
    }

    #[test]
    fn isolation_marks_shape_the_title_and_stay_out_of_the_text() {
        let mut ui = open(Headless::default(), "en");
        let plain = {
            ui.set_title("letter - Scrawl").unwrap();
            ui.backend().title_mask.clone().unwrap()
        };
        // As a message formats a value.
        ui.set_title("\u{2068}letter\u{2069} - Scrawl").unwrap();
        assert_eq!(ui.backend().title, "letter - Scrawl");
        assert_eq!(ui.backend().title_mask.clone().unwrap(), plain, "they don't show");
        // A right-to-left name stays inside its marks.
        ui.set_title("\u{2068}שלום\u{2069} - Scrawl").unwrap();
        assert_eq!(ui.backend().title, "שלום - Scrawl");
        assert_ne!(ui.backend().title_mask.clone().unwrap().2, plain.2);
    }

    #[test]
    fn any_text_will_do() {
        let mut ui = open(Headless::default(), "en");
        // What the protocol refuses becomes something it takes.
        ui.set_title("a\u{7}b\nc\td").unwrap();
        let title = ui.backend().title.clone();
        assert!(!title.chars().any(char::is_control), "{title:?}");
        assert!(title.starts_with('a') && title.ends_with('d'));
        assert!(Packet::new(1, 1, Message::SetTitle(title)).encode().is_ok());
        let (width, height, mask) = ui.backend().title_mask.clone().unwrap();
        assert!(Packet::new(1, 1, Message::SetTitleMask { title: "x".into(), width, height, mask }).encode().is_ok());
        // Empty is fine, and has no mask.
        ui.set_title("").unwrap();
        assert_eq!(ui.backend().title, "");
        assert!(ui.backend().title_mask.is_none());
    }

    #[test]
    fn a_long_title_is_cut_between_graphemes_and_fits_its_tab() {
        let mut ui = open(Headless::default(), "en");
        // Each of these is an e and its accent, three bytes, and each is one grapheme.
        let long = "e\u{301}".repeat(300);
        ui.set_title(&long).unwrap();
        let title = ui.backend().title.clone();
        assert!(title.len() <= MAX_TITLE);
        assert_eq!(title.len() % 3, 0, "not split: {} bytes", title.len());
        let (width, _, _) = ui.backend().title_mask.clone().unwrap();
        assert!(width <= W / 2);
        let many: String = "日本語のとても長い題名".repeat(40);
        ui.set_title(&many).unwrap();
        assert!(ui.backend().title.len() <= MAX_TITLE);
        assert!(Packet::new(1, 1, Message::SetTitle(ui.backend().title.clone())).encode().is_ok());
    }

    #[test]
    fn a_title_is_drawn_again_when_more_of_it_would_fit() {
        let mut ui = open(Headless::default(), "en");
        ui.set_title("A title rather too long for such a small window as this one").unwrap();
        let small = ui.backend().title_mask.clone().unwrap().0;
        ui.backend_mut().pending.push_back(BackendEvent::Resize { width: 800, height: 200 });
        drain(&mut ui);
        let large = ui.backend().title_mask.clone().unwrap().0;
        assert!(large > small, "{small} then {large}");
        // Back to small, or for one that always fit, only as it needs.
        ui.backend_mut().pending.push_back(BackendEvent::Resize { width: W, height: H });
        drain(&mut ui);
        assert_eq!(ui.backend().title_mask.clone().unwrap().0, small);
        ui.set_title("Short").unwrap();
        let sends = ui.backend().title_sends;
        ui.backend_mut().pending.push_back(BackendEvent::Resize { width: 800, height: 200 });
        drain(&mut ui);
        assert_eq!(ui.backend().title_sends, sends);
    }

    #[test]
    fn the_title_a_window_opened_with_is_sent_as_it_opens() {
        let mut backend = Headless::default();
        backend.initial_title = Some("\u{2068}مرحبا\u{2069}".into());
        let ui = open(backend, "ar");
        assert_eq!(ui.backend().title, "مرحبا");
        let (width, height, mask) = ui.backend().title_mask.clone().expect("a mask");
        assert!(mask.iter().any(|a| *a > 128), "{width}x{height}");
        assert!(ui.backend().initial_title.is_none());
    }

    #[test]
    fn right_to_left_locales_ask_for_a_mirrored_window() {
        assert!(open(Headless::default(), "ar").backend().rtl);
        assert!(open(Headless::default(), "he").backend().rtl);
        assert!(!open(Headless::default(), "en").backend().rtl);
    }
}

mod cursors {
    use super::*;

    fn moved_to<B: Backend>(ui: &mut Ui<B>, x: i32, y: i32) {
        ui.input(Input::Pointer { x, y, down: false });
        ui.frame().unwrap();
    }

    /// A popup with a link in it, as a program can make.
    struct Linked;
    impl Widget for Linked {
        fn measure(&mut self, _cx: &mut Cx, _proposal: Proposal) -> Size {
            Size { width: 80, height: 40 }
        }
        fn cursor(&self) -> Cursor {
            Cursor::Hand
        }
    }
    /// What opens it.
    struct Opener;
    impl Widget for Opener {
        fn measure(&mut self, _cx: &mut Cx, _proposal: Proposal) -> Size {
            Size { width: 100, height: 24 }
        }
        fn focusable(&self) -> bool {
            true
        }
        fn event(&mut self, cx: &mut Cx, event: &InputEvent) -> Handled {
            if matches!(event, InputEvent::PointerDown { .. }) {
                cx.open_popup(Linked, Rect::new(0, 0, 100, 24));
            }
            Handled::Yes
        }
    }

    #[test]
    fn a_popup_on_its_own_surface_shows_the_cursor_it_names() {
        let mut ui = open(surfaced(), "en");
        let root = ui.root();
        ui.add(root, Opener);
        ui.frame().unwrap();
        click(&mut ui, 5, 5);
        // Its answer comes with the next wait.
        drain(&mut ui);
        let rect = ui.backend().popup.as_ref().expect("a popup").rect;
        assert_eq!(ui.backend().popup.as_ref().unwrap().cursor, Cursor::Arrow);
        moved_to(&mut ui, rect.x + 5, rect.y + 5);
        assert_eq!(ui.backend().popup.as_ref().unwrap().cursor, Cursor::Hand);
        // Off it, there's nothing there but what a press would close.
        moved_to(&mut ui, rect.x + rect.w as i32 + 50, rect.y + 5);
        assert_eq!(ui.backend().popup.as_ref().unwrap().cursor, Cursor::Arrow);
        assert_eq!(ui.backend().cursor, Cursor::Arrow);
    }

    #[test]
    fn text_controls_show_an_i_beam_and_others_an_arrow() {
        let mut ui = open(Headless::default(), "en");
        let root = ui.root();
        ui.add(root, TextArea::field().label(m::name()));
        ui.add(root, Button::new(m::save()));
        ui.frame().unwrap();
        let field = ui.find(Role::TextField, "File name").unwrap().rect;
        let button = ui.find(Role::Button, "Save").unwrap().rect;
        assert_eq!(ui.backend().cursor, Cursor::Arrow);
        moved_to(&mut ui, field.x + 5, field.y + 5);
        assert_eq!(ui.backend().cursor, Cursor::IBeam);
        moved_to(&mut ui, button.x + 5, button.y + 5);
        assert_eq!(ui.backend().cursor, Cursor::Arrow);
    }

    #[test]
    fn the_backend_hears_only_of_changes() {
        let mut ui = open(Headless::default(), "en");
        let root = ui.root();
        let field = ui.add(root, TextArea::field().label(m::name()));
        ui.set_flex(field, 1);
        ui.frame().unwrap();
        assert_eq!(ui.backend().cursor_sends, 0, "an arrow is what it starts with");
        for x in 5..40 {
            moved_to(&mut ui, x, 5);
        }
        assert_eq!(ui.backend().cursor_sends, 1);
    }

    #[test]
    fn a_drag_keeps_its_shape_wherever_the_pointer_goes() {
        let mut ui = open(Headless::default(), "en");
        let root = ui.root();
        ui.add(root, TextArea::field().label(m::name()));
        ui.add(root, Button::new(m::save()));
        ui.frame().unwrap();
        let field = ui.find(Role::TextField, "File name").unwrap().rect;
        let button = ui.find(Role::Button, "Save").unwrap().rect;
        ui.input(Input::Pointer { x: field.x + 5, y: field.y + 5, down: false });
        ui.input(Input::Pointer { x: field.x + 5, y: field.y + 5, down: true });
        ui.input(Input::Pointer { x: button.x + 5, y: button.y + 5, down: true });
        ui.frame().unwrap();
        assert_eq!(ui.backend().cursor, Cursor::IBeam);
        ui.input(Input::Pointer { x: button.x + 5, y: button.y + 5, down: false });
        ui.frame().unwrap();
        assert_eq!(ui.backend().cursor, Cursor::Arrow);
    }

    #[test]
    fn a_split_shows_it_drags_up_and_down() {
        let mut ui = open(Headless::default(), "en");
        let root = ui.root();
        let split = ui.add(root, Split::new(50));
        ui.set_flex(split, 1);
        ui.add(split, Column::new());
        ui.add(split, Column::new());
        ui.frame().unwrap();
        moved_to(&mut ui, 50, 10);
        assert_eq!(ui.backend().cursor, Cursor::Arrow);
        let bar = H as i32 - 50 - 3;
        moved_to(&mut ui, 50, bar);
        assert_eq!(ui.backend().cursor, Cursor::ResizeVertical);
        moved_to(&mut ui, 50, H as i32 - 10);
        assert_eq!(ui.backend().cursor, Cursor::Arrow);
    }

    #[test]
    fn a_rulers_markers_show_they_drag_left_and_right() {
        let mut ui = open(Headless::default(), "en");
        let root = ui.root();
        let ruler = ui.add(root, Ruler::new(m::name(), 48));
        ui.update(ruler, |r, _| r.set_page(10, 150, 24, 24));
        ui.frame().unwrap();
        moved_to(&mut ui, 80, 5);
        assert_eq!(ui.backend().cursor, Cursor::Arrow);
        moved_to(&mut ui, 34, 5);
        assert_eq!(ui.backend().cursor, Cursor::ResizeHorizontal, "the left margin");
        moved_to(&mut ui, 136, 5);
        assert_eq!(ui.backend().cursor, Cursor::ResizeHorizontal, "the right margin");
        // Held, it stays, away from the marker.
        ui.input(Input::Pointer { x: 136, y: 5, down: true });
        moved_to(&mut ui, 80, 5);
        ui.input(Input::Pointer { x: 80, y: 5, down: true });
        ui.frame().unwrap();
        assert_eq!(ui.backend().cursor, Cursor::ResizeHorizontal);
        ui.input(Input::Pointer { x: 80, y: 5, down: false });
        moved_to(&mut ui, 80, 6);
        assert_eq!(ui.backend().cursor, Cursor::Arrow);
    }

    #[test]
    fn a_document_shows_an_i_beam_on_text_and_a_hand_on_a_link() {
        let mut ui = open(Headless::default(), "en");
        let root = ui.root();
        let doc = ui.add(root, Document::new());
        ui.set_flex(doc, 1);
        let text = "Some words then link end";
        let start = text.find("link").unwrap();
        ui.update(doc, |d, _| {
            d.set_sections(vec![Section {
                key: "a".into(),
                blocks: vec![Block {
                    links: vec![(start..start + 4, "url".into())],
                    ..Block::plain(text)
                }],
            }]);
        });
        ui.frame().unwrap();
        let link = ui.get(doc).unwrap().text_rect("link").unwrap();
        let word = ui.get(doc).unwrap().text_rect("words").unwrap();
        moved_to(&mut ui, link.x + 3, link.y + 3);
        assert_eq!(ui.backend().cursor, Cursor::Hand);
        moved_to(&mut ui, word.x + 3, word.y + 3);
        assert_eq!(ui.backend().cursor, Cursor::IBeam);
    }

    #[test]
    fn a_rich_editor_shows_an_i_beam_on_its_paper_only() {
        let mut ui = open(Headless::default(), "en");
        let root = ui.root();
        let sheet = Sheet { width: 100, height: 200, left: 5, right: 5, top: 5, bottom: 5 };
        let editor = ui.add(root, RichEditor::new(m::notes()).sheet(sheet));
        ui.set_flex(editor, 1);
        ui.frame().unwrap();
        let left = ui.get(editor).unwrap().sheet_left();
        assert!(left > 10);
        moved_to(&mut ui, left + 20, 20);
        assert_eq!(ui.backend().cursor, Cursor::IBeam);
        moved_to(&mut ui, left - 10, 20);
        assert_eq!(ui.backend().cursor, Cursor::Arrow);
        moved_to(&mut ui, left + 110, 20);
        assert_eq!(ui.backend().cursor, Cursor::Arrow);
    }

    #[test]
    fn an_open_popup_is_an_arrow_and_what_was_under_it_comes_back() {
        for backend in [Headless::default(), surfaced()] {
            let mut ui = open(backend, "en");
            let root = ui.root();
            ui.add(root, MenuBar::new().menu(m::file(), lines(2)));
            let area = ui.add(root, TextArea::field().label(m::name()));
            ui.set_flex(area, 1);
            ui.frame().unwrap();
            moved_to(&mut ui, 100, 80);
            assert_eq!(ui.backend().cursor, Cursor::IBeam);
            click(&mut ui, 12, 8);
            drain(&mut ui);
            moved_to(&mut ui, 150, 110);
            assert_eq!(ui.backend().cursor, Cursor::Arrow);
            key(&mut ui, Key::Escape);
            drain(&mut ui);
            assert_eq!(ui.backend().cursor, Cursor::IBeam);
        }
    }

    #[test]
    fn what_scrolls_under_the_pointer_is_what_counts() {
        let mut ui = open(Headless::default(), "en");
        let root = ui.root();
        let scroll = ui.add(root, Scroll::new());
        ui.set_flex(scroll, 1);
        let column = ui.add(scroll, Column::new());
        ui.add(column, Button::new(m::save()));
        let field = ui.add(column, TextArea::document().label(m::notes()));
        ui.set_min_size(field, 100, 300);
        ui.frame().unwrap();
        moved_to(&mut ui, 10, 5);
        assert_eq!(ui.backend().cursor, Cursor::Arrow);
        ui.input(Input::Wheel { x: 10, y: 5, delta: -2 });
        drain(&mut ui);
        assert_eq!(ui.backend().cursor, Cursor::IBeam);
    }
}

/// The screen and everything on it, with what each program has been sent.
struct Desktop {
    server: Server,
    mail: HashMap<u32, VecDeque<Packet>>,
}
impl Desktop {
    fn new(width: u32, height: u32) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self { server: Server::new(width, height).unwrap(), mail: HashMap::new() }))
    }
    fn post(&mut self, out: Vec<oscar_desktop::server::Delivery>) {
        for delivery in out {
            // Across the wire, as all of it really goes.
            let wire = delivery.packet.encode().expect("what the server says encodes");
            let packet = Packet::decode(&wire).expect("and decodes");
            self.mail.entry(delivery.client).or_default().push_back(packet);
        }
    }
    fn seat(&mut self, input: Input) {
        let out = self.server.input(input);
        self.post(out);
    }
    fn request(&mut self, client: u32, packet: Packet) {
        let wire = packet.encode().expect("a program's requests encode");
        let out = self.server.request(client, Packet::decode(&wire).unwrap());
        self.post(out);
    }
}

/// A window on that server, doing what `Window` and `WindowBackend` do with their channels.
struct Served {
    desktop: Rc<RefCell<Desktop>>,
    client: u32,
    id: u32,
    title: Option<String>,
    in_flight: bool,
    popups: PopupClient,
    surface: Vec<u32>,
    popup_pixels: Vec<u32>,
    /// Says every frame is all of the window, as a program that doesn't keep track does.
    whole: bool,
}
/// What `Window` does with a frame: only what's said to be damaged reaches the surface, so a wrong list shows on the screen.
fn copy_to_surface(surface: &mut [u32], pixels: &[u32], width: u32, damage: &[Rect]) {
    for rect in damage {
        for y in rect.y..rect.y + rect.h as i32 {
            let start = y as usize * width as usize + rect.x as usize;
            surface[start..start + rect.w as usize].copy_from_slice(&pixels[start..start + rect.w as usize]);
        }
    }
}
impl Served {
    fn open(desktop: &Rc<RefCell<Desktop>>, client: u32, size: (u32, u32), title: &str) -> Self {
        let message = Message::CreateShared { width: size.0, height: size.1, title: String::new() };
        desktop.borrow_mut().request(client, Packet::new(1, 0, message));
        let id = {
            let mut desktop = desktop.borrow_mut();
            let mail = desktop.mail.get_mut(&client).unwrap();
            let at = mail.iter().position(|p| matches!(p.message, Message::CreatedShared { .. })).unwrap();
            mail.remove(at).unwrap().window
        };
        Self {
            desktop: desktop.clone(),
            client,
            id,
            title: Some(title.into()),
            in_flight: false,
            popups: PopupClient::default(),
            surface: Vec::new(),
            popup_pixels: Vec::new(),
            whole: false,
        }
    }
    fn send(&self, id: u32, message: Message) {
        self.desktop.borrow_mut().request(self.client, Packet::new(1, id, message));
    }
    /// What `windowd` does with a present, across the wire.
    fn show(desktop: &Rc<RefCell<Desktop>>, client: u32, id: u32, surface: &[u32], damage: Vec<Rect>) {
        let wire = Packet::new(1, id, Message::PresentShared { damage }).encode().expect("a present encodes");
        let Message::PresentShared { damage } = Packet::decode(&wire).unwrap().message else {
            unreachable!()
        };
        let mut desktop = desktop.borrow_mut();
        let frame = desktop.server.present_damage(client, id, 1, &damage, |at, to| {
            to.copy_from_slice(&surface[at..at + to.len()]);
        });
        desktop.post(vec![frame.unwrap()]);
    }
}
impl Backend for Served {
    /// As `Message::ConnectChild` does, on a connection of its own.
    fn open_child(&self, width: u32, height: u32, title: &str, relation: Relation) -> Result<(Self, u32, u32), BackendError> {
        let (modal, over) = match relation {
            Relation::Modal => (true, true),
            Relation::Child => (false, true),
            Relation::Beside => (false, false),
        };
        let client = self.client + 100;
        let owned = self.desktop.borrow_mut().server.open_child(self.client, self.id, client, modal, over);
        assert!(owned);
        Ok((Served::open(&self.desktop, client, (width, height), title), width, height))
    }
    fn poll(&mut self) -> Result<Option<BackendEvent>, BackendError> {
        loop {
            let Some(p) = self.desktop.borrow_mut().mail.entry(self.client).or_default().pop_front() else {
                return Ok(None);
            };
            match self.popups.read(self.id, &p) {
                PopupNews::Stale | PopupNews::FrameDone => continue,
                PopupNews::Invalid => return Err(BackendError::Protocol),
                PopupNews::Input(input) => return Ok(Some(BackendEvent::Input(input))),
                PopupNews::Refused => return Ok(Some(BackendEvent::PopupRefused)),
                PopupNews::Dismissed => return Ok(Some(BackendEvent::PopupDismissed)),
                PopupNews::Unwanted(id) => {
                    self.send(id, Message::Close);
                    continue;
                }
                PopupNews::Placed { placed, room } => {
                    self.popup_pixels = vec![0; (placed.w * placed.h) as usize];
                    return Ok(Some(BackendEvent::PopupPlaced { placed, room }));
                }
                PopupNews::Other => {}
            }
            return Ok(match p.message {
                Message::FrameDone => {
                    self.in_flight = false;
                    continue;
                }
                Message::Input(input) => Some(BackendEvent::Input(input)),
                Message::Focus(focused) => Some(BackendEvent::Focus(focused)),
                Message::CloseRequested | Message::Closed => Some(BackendEvent::CloseRequested),
                other => panic!("nothing a window expects: {other:?}"),
            });
        }
    }
    fn can_present(&self) -> bool {
        !self.in_flight
    }
    fn present(&mut self, pixels: &[u32], width: u32, damage: &[Rect]) -> Result<(), BackendError> {
        self.surface.resize(pixels.len(), 0);
        copy_to_surface(&mut self.surface, pixels, width, damage);
        let damage = if self.whole { Vec::new() } else { damage.to_vec() };
        Self::show(&self.desktop, self.client, self.id, &self.surface, damage);
        self.in_flight = true;
        Ok(())
    }
    fn wait(&mut self, _: u64) -> Result<(), BackendError> {
        Ok(())
    }
    fn now(&self) -> u64 {
        0
    }
    fn set_title(&mut self, title: &str) -> Result<(), BackendError> {
        self.send(self.id, Message::SetTitle(title.into()));
        Ok(())
    }
    fn set_title_mask(&mut self, title: &str, width: u32, height: u32, mask: &[u8]) -> Result<(), BackendError> {
        self.send(self.id, Message::SetTitleMask { title: title.into(), width, height, mask: mask.into() });
        Ok(())
    }
    fn set_direction(&mut self, rtl: bool) -> Result<(), BackendError> {
        self.send(self.id, Message::SetDirection { rtl });
        Ok(())
    }
    fn set_cursor(&mut self, cursor: protocol::Cursor) -> Result<(), BackendError> {
        self.send(self.id, Message::SetCursor(cursor));
        Ok(())
    }
    fn take_initial_title(&mut self) -> Option<String> {
        self.title.take()
    }
    fn open_popup(&mut self, anchor: Rect, width: u32, height: u32) -> Result<bool, BackendError> {
        let serial = self.popups.ask();
        let message = Message::CreatePopup {
            anchor_x: anchor.x,
            anchor_y: anchor.y,
            anchor_width: anchor.w,
            anchor_height: anchor.h,
            width,
            height,
        };
        self.desktop.borrow_mut().request(self.client, Packet::new(serial, self.id, message));
        Ok(true)
    }
    fn close_popup(&mut self) -> Result<(), BackendError> {
        if let Some(id) = self.popups.close() {
            self.send(id, Message::Close);
        }
        Ok(())
    }
    fn popup_can_present(&self) -> bool {
        self.popups.can_present()
    }
    fn present_popup(&mut self, pixels: &[u32], width: u32, damage: &[Rect]) -> Result<(), BackendError> {
        let id = self.popups.open().unwrap();
        copy_to_surface(&mut self.popup_pixels, pixels, width, damage);
        let damage = if self.whole { Vec::new() } else { damage.to_vec() };
        Self::show(&self.desktop, self.client, id, &self.popup_pixels, damage);
        self.popups.presented();
        Ok(())
    }
}

mod on_a_real_window_server {
    use super::*;

    fn window(desktop: &Rc<RefCell<Desktop>>, client: u32, locale: &str, title: &str) -> Ui<Served> {
        open(Served::open(desktop, client, (W, H), title), locale)
    }
    /// The window's corner on the screen, where its content starts.
    fn content(ui: &Ui<Served>) -> (i32, i32) {
        let desktop = ui.backend().desktop.borrow();
        let (x, y, ..) = desktop.server.window_rect(ui.backend().id).unwrap();
        (x + 3, y + 24)
    }
    /// The user pressing and letting go here on the screen, after which the window catches up.
    fn user_clicks(ui: &mut Ui<Served>, x: i32, y: i32) -> Vec<Event> {
        let desktop = ui.backend().desktop.clone();
        desktop.borrow_mut().seat(Input::Pointer { x, y, down: false });
        desktop.borrow_mut().seat(Input::Pointer { x, y, down: true });
        desktop.borrow_mut().seat(Input::Pointer { x, y, down: false });
        drain(ui)
    }
    fn away(desktop: &Rc<RefCell<Desktop>>) {
        desktop.borrow_mut().seat(Input::Pointer { x: 1279, y: 799, down: false });
    }
    fn screen(desktop: &Rc<RefCell<Desktop>>) -> Vec<u32> {
        desktop.borrow_mut().server.render().pixels().to_vec()
    }
    fn at(pixels: &[u32], x: i32, y: i32) -> u32 {
        pixels[y as usize * 1280 + x as usize]
    }

    /// What a window with a menu and some buttons shows after each of these, saying what changed or that all of it did.
    fn screens_of_a_session(whole: bool) -> Vec<Vec<u32>> {
        let desktop = Desktop::new(1280, 800);
        let mut other = window(&desktop, 2, "en", "Other");
        let root = other.root();
        other.add(root, Button::new(m::save()));
        drain(&mut other);
        let mut served = Served::open(&desktop, 1, (W, H), "Small");
        served.whole = whole;
        let mut ui = open(served, "en");
        let root = ui.root();
        ui.add(root, MenuBar::new().menu(m::file(), lines(20)));
        ui.add(root, Button::new(m::save()));
        ui.add(root, Button::new(m::cancel()));
        drain(&mut ui);
        let (x, y) = content(&ui);
        let save = ui.find(Role::Button, "Save").unwrap().rect;
        let (bx, by) = (x + save.x + 3, y + save.y + 3);
        let mut screens = vec![screen(&desktop)];
        let mut step = |ui: &mut Ui<Served>, input: Input| {
            desktop.borrow_mut().seat(input);
            drain(ui);
            // A frame at a time: what's shown has to be right between them too.
            screens.push(screen(&desktop));
        };
        let at = |down| Input::Pointer { x: bx, y: by, down };
        step(&mut ui, at(false));
        step(&mut ui, at(true));
        step(&mut ui, at(false));
        // A menu on its own surface, hovered down its lines.
        let on_menu = |down| Input::Pointer { x: x + 12, y: y + 8, down };
        step(&mut ui, on_menu(false));
        step(&mut ui, on_menu(true));
        step(&mut ui, on_menu(false));
        let rect = open_menu(&mut ui).unwrap().rect;
        for line in 0..6 {
            let (lx, ly) = (x + rect.x + 8, y + rect.y + 8 + line * 16);
            step(&mut ui, Input::Pointer { x: lx, y: ly, down: false });
        }
        // Closed by a press on the button, then the window dragged across the other, and raised.
        step(&mut ui, at(true));
        step(&mut ui, at(false));
        let (fx, fy, ..) = desktop.borrow().server.window_rect(ui.backend().id).unwrap();
        step(&mut ui, Input::Pointer { x: fx + 40, y: fy + 8, down: true });
        step(&mut ui, Input::Pointer { x: fx + 240, y: fy + 48, down: true });
        step(&mut ui, Input::Pointer { x: fx + 240, y: fy + 48, down: false });
        let (fx, fy, ..) = desktop.borrow().server.window_rect(ui.backend().id).unwrap();
        // Now over the other, its buttons still change.
        let save = ui.find(Role::Button, "Save").unwrap().rect;
        step(&mut ui, Input::Pointer { x: fx + 3 + save.x + 3, y: fy + 24 + save.y + 3, down: false });
        step(&mut ui, Input::press(Key::Tab, Mods(Mods::ALT)));
        drain(&mut other);
        screens
    }

    #[test]
    fn what_a_window_says_changed_shows_exactly_what_whole_frames_show() {
        let told = screens_of_a_session(false);
        let whole = screens_of_a_session(true);
        assert!(told.windows(2).any(|pair| pair[0] != pair[1]), "something happened");
        assert_eq!(told.len(), whole.len());
        for (step, (told, whole)) in told.iter().zip(&whole).enumerate() {
            if let Some(at) = told.iter().zip(whole).position(|(a, b)| a != b) {
                panic!("after step {step}, at {},{}", at % 1280, at / 1280);
            }
        }
    }

    #[test]
    fn a_control_that_changes_repaints_only_itself_on_the_window_server() {
        let desktop = Desktop::new(1280, 800);
        let mut ui = window(&desktop, 1, "en", "Small");
        let root = ui.root();
        ui.add(root, MenuBar::new().menu(m::file(), lines(3)));
        ui.add(root, Button::new(m::save()));
        drain(&mut ui);
        let (x, y) = content(&ui);
        let save = ui.find(Role::Button, "Save").unwrap().rect;
        let spot = (x + save.x + 3, y + save.y + 3);
        // A press also raises the window, so what's measured is letting go.
        desktop.borrow_mut().seat(Input::Pointer { x: spot.0, y: spot.1, down: true });
        drain(&mut ui);
        desktop.borrow_mut().server.render();
        desktop.borrow_mut().seat(Input::Pointer { x: spot.0, y: spot.1, down: false });
        drain(&mut ui);
        let mut desktop = desktop.borrow_mut();
        let (_, damage) = desktop.server.render_damage();
        let area: u64 = damage.iter().map(|r| r.w as u64 * r.h as u64).sum();
        assert!(area > 0, "letting go shows");
        assert!(area <= save.w as u64 * save.h as u64, "{damage:?} for {save:?}");
    }

    #[test]
    fn a_menu_shows_past_the_edge_of_a_small_window() {
        let desktop = Desktop::new(1280, 800);
        let mut ui = window(&desktop, 1, "en", "Small");
        menu_bar(&mut ui, lines(20));
        drain(&mut ui);
        let (x, y) = content(&ui);
        away(&desktop);
        let before = screen(&desktop);
        assert!(user_clicks(&mut ui, x + 12, y + 8).is_empty());
        let popup = desktop.borrow().server.popup().expect("a window of its own");
        assert_eq!(desktop.borrow().server.focused(), Some(ui.backend().id), "without focus");
        let rect = open_menu(&mut ui).unwrap().rect;
        assert_eq!(
            desktop.borrow().server.window_rect(popup),
            Some((x + rect.x, y + rect.y, rect.w, rect.h)),
            "the program and the window server agree where it is"
        );
        assert!(rect.y + rect.h as i32 > H as i32 + 3);
        away(&desktop);
        let shown = screen(&desktop);
        // Below the window's frame, the desktop has given way to the menu.
        let below = y + H as i32 + 20;
        assert_ne!(at(&before, x + rect.x + 2, below), at(&shown, x + rect.x + 2, below));
        assert_eq!(at(&shown, x + rect.x, below), Theme::LIGHT, "its own edge");
        // Hovering highlights a line, on the screen.
        let line = y + rect.y + rect.h as i32 - 8;
        desktop.borrow_mut().seat(Input::Pointer { x: x + rect.x + 8, y: line, down: false });
        drain(&mut ui);
        assert_eq!(open_menu(&mut ui).unwrap().value, "Line 19");
        // And the bottom one, far out of the window, can be chosen.
        assert_eq!(user_clicks(&mut ui, x + rect.x + 8, line), [Event::Command(19)]);
        assert_eq!(desktop.borrow().server.popup(), None);
        away(&desktop);
        drain(&mut ui);
        assert_eq!(screen(&desktop), before, "all as it was");
    }

    #[test]
    fn a_press_outside_closes_it_and_the_window_never_hears() {
        let desktop = Desktop::new(1280, 800);
        let mut ui = window(&desktop, 1, "en", "Small");
        let root = ui.root();
        ui.add(root, MenuBar::new().menu(m::file(), lines(3)));
        let save = ui.add(root, Button::new(m::save()));
        ui.frame().unwrap();
        drain(&mut ui);
        let (x, y) = content(&ui);
        let button = ui.find(Role::Button, "Save").unwrap().rect;
        // Open the menu, and press where the button is, clear of the menu.
        assert!(user_clicks(&mut ui, x + 100, y + 8).is_empty());
        assert!(open_menu(&mut ui).is_none(), "not on the File title");
        assert!(user_clicks(&mut ui, x + 12, y + 8).is_empty());
        assert!(open_menu(&mut ui).is_some());
        let (bx, by) = (x + button.x + button.w as i32 - 3, y + button.y + 3);
        assert_eq!(user_clicks(&mut ui, bx, by), [], "the button isn't pressed");
        assert!(open_menu(&mut ui).is_none());
        assert_eq!(desktop.borrow().server.popup(), None);
        assert_eq!(user_clicks(&mut ui, bx, by), [Event::Activated(save.into())], "and now it is");
    }

    #[test]
    fn the_menu_is_shut_when_another_program_gets_the_press() {
        let desktop = Desktop::new(1280, 800);
        let mut other = window(&desktop, 2, "en", "Other");
        let (ox, oy) = content(&other);
        drain(&mut other);
        let mut ui = window(&desktop, 1, "en", "Small");
        menu_bar(&mut ui, lines(3));
        drain(&mut ui);
        let (x, y) = content(&ui);
        user_clicks(&mut ui, x + 12, y + 8);
        assert!(open_menu(&mut ui).is_some());
        desktop.borrow_mut().seat(Input::Pointer { x: ox + 50, y: oy + 50, down: false });
        desktop.borrow_mut().seat(Input::Pointer { x: ox + 50, y: oy + 50, down: true });
        desktop.borrow_mut().seat(Input::Pointer { x: ox + 50, y: oy + 50, down: false });
        drain(&mut ui);
        assert!(open_menu(&mut ui).is_none());
        assert_eq!(desktop.borrow().server.focused(), Some(other.backend().id));
        // The first program can't bring it back by itself: its menu falls back, in its window, and goes with a press.
        drain(&mut other);
    }

    #[test]
    fn over_budget_it_draws_in_the_window() {
        let desktop = Desktop::new(1280, 800);
        desktop.borrow_mut().server.set_total_pixels((W * H) as usize + 100);
        let mut ui = window(&desktop, 1, "en", "Small");
        menu_bar(&mut ui, lines(40));
        drain(&mut ui);
        let (x, y) = content(&ui);
        assert!(user_clicks(&mut ui, x + 12, y + 8).is_empty());
        assert_eq!(desktop.borrow().server.popup(), None);
        let rect = open_menu(&mut ui).unwrap().rect;
        assert!(rect.y + rect.h as i32 <= H as i32, "and scrolls there: {rect:?}");
        let (lx, ly) = (x + rect.x + 8, y + rect.y + 8);
        assert_eq!(user_clicks(&mut ui, lx, ly), [Event::Command(0)]);
    }

    #[test]
    fn a_program_that_asks_with_no_input_draws_in_its_window() {
        let desktop = Desktop::new(1280, 800);
        let mut ui = window(&desktop, 1, "en", "Small");
        let root = ui.root();
        ui.add(root, MenuBar::new().menu(m::file(), lines(3)));
        struct Now;
        impl oscar_ui::Widget for Now {
            fn measure(&mut self, _: &mut oscar_ui::Cx, _: oscar_ui::Proposal) -> oscar_ui::Size {
                oscar_ui::Size::default()
            }
        }
        let now = ui.add(root, Now);
        drain(&mut ui);
        ui.update(now, |_, cx| open_context_menu(cx, lines(3), 0, 0, false));
        drain(&mut ui);
        assert_eq!(desktop.borrow().server.popup(), None);
        assert!(open_menu(&mut ui).is_some());
    }

    #[test]
    fn a_program_going_away_takes_its_popup() {
        let desktop = Desktop::new(1280, 800);
        let mut ui = window(&desktop, 1, "en", "Small");
        menu_bar(&mut ui, lines(3));
        drain(&mut ui);
        let (x, y) = content(&ui);
        user_clicks(&mut ui, x + 12, y + 8);
        assert!(desktop.borrow().server.popup().is_some());
        let out = desktop.borrow_mut().server.disconnect(1);
        assert!(out.iter().all(|d| d.client == 1));
        assert_eq!(desktop.borrow().server.popup(), None);
        assert_eq!(desktop.borrow().server.window_count(), 0);
    }

    #[test]
    fn a_title_in_any_script_reaches_the_title_bar() {
        let desktop = Desktop::new(1280, 800);
        let ui = window(&desktop, 1, "en", "\u{2068}שלום\u{2069}");
        assert_eq!(desktop.borrow().server.window_title(ui.backend().id), Some("שלום"));
        let shown = screen(&desktop);
        let (x, y) = content(&ui);
        // Ink on the tab, in the first rows of the window, and from a mask, as the bitmap font has no Hebrew.
        let ink = (x + 7..x + 60)
            .flat_map(|px| (y - 21..y - 3).map(move |py| (px, py)))
            .filter(|(px, py)| at(&shown, *px, *py) == Theme::INK)
            .count();
        assert!(ink > 5, "{ink}");
    }

    #[test]
    fn a_mirrored_window_has_its_close_box_on_the_left() {
        let desktop = Desktop::new(1280, 800);
        let mut ui = window(&desktop, 1, "ar", "مرحبا");
        drain(&mut ui);
        let (x, y) = content(&ui);
        assert_eq!(user_clicks(&mut ui, x + W as i32 - 10, y - 14), []);
        assert_eq!(user_clicks(&mut ui, x + 10, y - 14), [Event::CloseRequested]);
    }

    #[test]
    fn a_mirrored_menu_hangs_from_the_far_edge_of_its_title() {
        let desktop = Desktop::new(1280, 800);
        let mut ui = window(&desktop, 1, "ar", "مرحبا");
        menu_bar(&mut ui, lines(3));
        drain(&mut ui);
        let (x, y) = content(&ui);
        user_clicks(&mut ui, x + W as i32 - 12, y + 8);
        let rect = open_menu(&mut ui).expect("open").rect;
        assert_eq!(rect.x + rect.w as i32, W as i32, "{rect:?}");
    }

    #[test]
    fn a_modal_dialog_has_its_own_popups_and_its_parent_can_not_get_in_the_way() {
        let desktop = Desktop::new(1280, 800);
        // Big enough to show past the dialog and its menu, which opens centered over it.
        let options = UiOptions { width: 900, height: 600, scale: Scale::ONE, text: text(), intl: Intl::new(&["en"]) };
        let mut parent = Ui::open(Served::open(&desktop, 1, (900, 600), "Parent"), options).unwrap();
        menu_bar(&mut parent, lines(3));
        drain(&mut parent);
        let (px, py) = content(&parent);
        let (outside_x, outside_y) = (px + 890, py + 590);
        let mut dialog = parent.open_child(W, H, &m::title(), Relation::Modal).unwrap();
        menu_bar(&mut dialog, lines(20));
        drain(&mut dialog);
        drain(&mut parent);
        let id = dialog.backend().id;
        assert_eq!(desktop.borrow().server.focused(), Some(id));
        assert_eq!(desktop.borrow().server.window_title(id), Some("Save File"), "the child's title goes as any does");
        // The dialog's menu goes past its edge, on its own connection, and is the top of the family.
        let (x, y) = content(&dialog);
        assert_eq!(user_clicks(&mut dialog, x + 12, y + 8), []);
        let popup = desktop.borrow().server.popup().expect("open");
        assert_eq!(desktop.borrow().server.focused(), Some(id));
        assert_eq!(desktop.borrow().server.stacking().last(), Some(&popup));
        let rect = open_menu(&mut dialog).unwrap().rect;
        assert!(rect.y + rect.h as i32 > H as i32);
        // A press on the parent, which the dialog keeps out, closes the menu and goes nowhere.
        desktop.borrow_mut().seat(Input::Pointer { x: outside_x, y: outside_y, down: false });
        desktop.borrow_mut().seat(Input::Pointer { x: outside_x, y: outside_y, down: true });
        desktop.borrow_mut().seat(Input::Pointer { x: outside_x, y: outside_y, down: false });
        assert_eq!(drain(&mut dialog), []);
        assert_eq!(drain(&mut parent), []);
        assert_eq!(desktop.borrow().server.popup(), None);
        assert!(open_menu(&mut dialog).is_none());
        assert_eq!(desktop.borrow().server.focused(), Some(id));
        // It opens again, and a line out past the dialog's edge works.
        assert_eq!(user_clicks(&mut dialog, x + 12, y + 8), []);
        let rect = open_menu(&mut dialog).unwrap().rect;
        let line = y + rect.y + rect.h as i32 - 8;
        assert_eq!(user_clicks(&mut dialog, x + rect.x + 8, line), [Event::Command(19)]);
        // Under its dialog, the parent's own menu opens only in its window, for nobody to use until the dialog goes.
        assert_eq!(desktop.borrow().server.popup(), None);
    }

    #[test]
    fn a_window_under_a_modal_dialog_gets_no_popup() {
        let desktop = Desktop::new(1280, 800);
        let mut parent = window(&desktop, 1, "en", "Parent");
        let root = parent.root();
        struct Asks;
        impl oscar_ui::Widget for Asks {
            fn measure(&mut self, _: &mut oscar_ui::Cx, _: oscar_ui::Proposal) -> oscar_ui::Size {
                oscar_ui::Size::default()
            }
        }
        let asks = parent.add(root, Asks);
        drain(&mut parent);
        let (x, y) = content(&parent);
        // Even having just heard from the user.
        user_clicks(&mut parent, x + 50, y + 50);
        drain(&mut parent);
        let mut dialog = parent.open_child(W, H, &m::title(), Relation::Modal).unwrap();
        drain(&mut dialog);
        parent.update(asks, |_, cx| open_context_menu(cx, lines(3), 0, 0, false));
        drain(&mut parent);
        assert_eq!(desktop.borrow().server.popup(), None, "refused");
        assert!(open_menu(&mut parent).is_some(), "so in its window");
        assert_eq!(desktop.borrow().server.focused(), Some(dialog.backend().id));
    }

    #[test]
    fn opening_a_dialog_closes_a_popup_on_the_window_it_opens_from() {
        let desktop = Desktop::new(1280, 800);
        let mut ui = window(&desktop, 1, "en", "Small");
        menu_bar(&mut ui, lines(3));
        drain(&mut ui);
        let (x, y) = content(&ui);
        user_clicks(&mut ui, x + 12, y + 8);
        assert!(desktop.borrow().server.popup().is_some());
        let mut dialog = ui.open_child(W, H, &m::title(), Relation::Modal).unwrap();
        assert_eq!(desktop.borrow().server.popup(), None);
        // It hears of the popup and that it's lost focus, and nothing's chosen.
        assert_eq!(drain(&mut ui), [Event::WindowFocus(false)]);
        assert!(open_menu(&mut ui).is_none(), "the window heard");
        drain(&mut dialog);
        assert_eq!(desktop.borrow().server.focused(), Some(dialog.backend().id));
    }

    #[test]
    fn a_submenu_opens_on_the_screen_past_its_window_and_keeps_its_place() {
        let desktop = Desktop::new(1280, 800);
        let mut ui = window(&desktop, 1, "en", "Small");
        let mut entries = lines(4);
        entries.push(MenuEntry::Item(MenuItem::new(m::open(), 50).submenu(lines(6))));
        menu_bar(&mut ui, entries);
        drain(&mut ui);
        let (x, y) = content(&ui);
        assert_eq!(user_clicks(&mut ui, x + 12, y + 8), []);
        let before = desktop.borrow().server.popup().unwrap();
        let (mx, my, mw, mh) = desktop.borrow().server.window_rect(before).unwrap();
        // The last line, past the window's edge, opens its menu beside this one.
        let line = (mx + 10, my + mh as i32 - 12);
        desktop.borrow_mut().seat(Input::Pointer { x: line.0, y: line.1, down: false });
        drain(&mut ui);
        let shown = user_clicks(&mut ui, line.0, line.1);
        assert_eq!(shown, []);
        let after = desktop.borrow().server.popup().unwrap();
        assert_ne!(after, before, "replaced");
        let (ax, ay, aw, ah) = desktop.borrow().server.window_rect(after).unwrap();
        assert_eq!((ax, ay), (mx, my), "the first menu didn't move");
        assert!(aw > mw && ah >= mh, "room for both: {aw}x{ah} from {mw}x{mh}");
        let menu = open_menu(&mut ui).unwrap();
        let names: Vec<&str> = menu.items.iter().map(|item| item.name.as_str()).collect();
        assert!(names.contains(&"Open") && names.iter().filter(|n| **n == "Line 5").count() == 1, "{names:?}");
        // Its lines work, in the window's coordinates, from out past the first menu.
        let item = menu.items.iter().find(|item| item.name == "Line 5").unwrap();
        let at = (x + item.rect.x + 6, y + item.rect.y + 6);
        assert_eq!(user_clicks(&mut ui, at.0, at.1), [Event::Command(5)]);
        assert_eq!(desktop.borrow().server.popup(), None);
    }

    #[test]
    fn a_submenu_near_the_edge_of_the_screen_opens_the_other_way() {
        let desktop = Desktop::new(420, 700);
        let mut ui = window(&desktop, 1, "en", "Small");
        let mut entries = lines(2);
        entries.push(MenuEntry::Item(MenuItem::new(m::long_action(), 50).submenu(lines(3))));
        menu_bar(&mut ui, entries);
        drain(&mut ui);
        let (x, y) = content(&ui);
        user_clicks(&mut ui, x + 12, y + 8);
        let first = desktop.borrow().server.popup().unwrap();
        let (mx, my, _, mh) = desktop.borrow().server.window_rect(first).unwrap();
        let line = (mx + 10, my + mh as i32 - 12);
        desktop.borrow_mut().seat(Input::Pointer { x: line.0, y: line.1, down: false });
        drain(&mut ui);
        assert_eq!(user_clicks(&mut ui, line.0, line.1), []);
        let both = desktop.borrow().server.popup().unwrap();
        let (ax, _, aw, _) = desktop.borrow().server.window_rect(both).unwrap();
        assert!(ax >= 0 && ax as u32 + aw <= 420, "on the screen: {ax} {aw}");
        let menu = open_menu(&mut ui).unwrap();
        let item = menu.items.iter().find(|item| item.name == "Line 2").unwrap();
        let at = (x + item.rect.x + 6, y + item.rect.y + 6);
        assert!(at.0 >= 0 && at.0 < 420);
        assert_eq!(user_clicks(&mut ui, at.0, at.1), [Event::Command(2)], "and it can be chosen");
    }

    #[test]
    fn the_pointer_takes_the_shape_the_control_under_it_says() {
        let desktop = Desktop::new(1280, 800);
        let mut ui = window(&desktop, 1, "en", "Small");
        let root = ui.root();
        let field = ui.add(root, TextArea::document().label(m::notes()));
        ui.set_flex(field, 1);
        drain(&mut ui);
        let (x, y) = content(&ui);
        let (px, py) = (x + 40, y + 40);
        desktop.borrow_mut().seat(Input::Pointer { x: px, y: py, down: false });
        let arrow = screen(&desktop);
        drain(&mut ui);
        let beam = screen(&desktop);
        assert_ne!(arrow, beam);
        // The I-beam's stem is white, with dark sides; the arrow's tip was dark.
        assert_eq!(at(&arrow, px, py), 0x101010);
        assert_eq!(at(&beam, px, py), 0xffffff);
        assert_eq!(at(&beam, px - 1, py), 0x101010);
        assert_eq!(at(&beam, px + 1, py), 0x101010);
    }

    #[test]
    fn a_second_window_of_one_program_keeps_its_own_popup_rules() {
        let desktop = Desktop::new(1280, 800);
        let mut first = window(&desktop, 1, "en", "First");
        menu_bar(&mut first, lines(3));
        drain(&mut first);
        let mut second = window(&desktop, 3, "en", "Second");
        menu_bar(&mut second, lines(3));
        drain(&mut second);
        // The newest has focus. A click on the older one's menu raises it, and it may open one.
        let (x, y) = content(&first);
        // Past the title bar's height, as the second window may overlap.
        user_clicks(&mut first, x + 12, y + 8);
        assert_eq!(desktop.borrow().server.focused(), Some(first.backend().id));
        assert!(desktop.borrow().server.popup().is_some());
        drain(&mut second);
    }
}

#[test]
fn letting_go_where_a_menu_opened_under_the_pointer_chooses_nothing() {
    // So tall that it's over its own title, which only a real window server's answer shows.
    let desktop = Desktop::new(640, 300);
    let mut ui = open(Served::open(&desktop, 1, (W, H), "Small"), "en");
    menu_bar(&mut ui, lines(100));
    drain(&mut ui);
    let (x, y, ..) = desktop.borrow().server.window_rect(ui.backend().id).unwrap();
    let (x, y) = (x + 3 + 12, y + 24 + 8);
    desktop.borrow_mut().seat(Input::Pointer { x, y, down: false });
    desktop.borrow_mut().seat(Input::Pointer { x, y, down: true });
    assert_eq!(drain(&mut ui), []);
    let popup = desktop.borrow().server.popup().expect("open");
    let (px, py, pw, ph) = desktop.borrow().server.window_rect(popup).unwrap();
    // Cut down to the room above the taskbar (32 high).
    assert_eq!(ph, 300 - 32 - POPUP_MARGIN, "cut down");
    assert!(Rect::new(px, py, pw, ph).contains(x, y), "over the pointer");
    // A hand isn't perfectly still, either.
    desktop.borrow_mut().seat(Input::Pointer { x: x + 2, y: y + 1, down: true });
    desktop.borrow_mut().seat(Input::Pointer { x: x + 2, y: y + 1, down: false });
    assert_eq!(drain(&mut ui), [], "nothing chosen");
    assert!(desktop.borrow().server.popup().is_some());
    // The next press and release are the user's choice.
    desktop.borrow_mut().seat(Input::Pointer { x, y, down: true });
    desktop.borrow_mut().seat(Input::Pointer { x, y, down: false });
    assert!(matches!(drain(&mut ui)[..], [Event::Command(_)]));
    assert_eq!(desktop.borrow().server.popup(), None);
}

/// A menu at the foot of a small window, so tall that it flips up and covers its own title.
fn over_its_title(backend: Headless) -> (Ui<Headless>, i32, i32) {
    let mut ui = open(backend, "en");
    let root = ui.root();
    let spacer = ui.add(root, Column::new());
    ui.set_flex(spacer, 1);
    ui.add(root, MenuBar::new().menu(m::file(), lines(30)));
    ui.frame().unwrap();
    let y = H as i32 - 8;
    ui.input(Input::Pointer { x: 12, y, down: false });
    ui.input(Input::Pointer { x: 12, y, down: true });
    drain(&mut ui);
    let rect = open_menu(&mut ui).expect("open").rect;
    assert!(rect.contains(12, y), "over the pointer: {rect:?}");
    (ui, 12, y)
}

#[test]
fn the_release_of_the_click_that_opened_a_menu_chooses_nothing() {
    let backends: [fn() -> Headless; 2] = [Headless::default, || Headless::with_popups((640, 240), ON_SCREEN)];
    for backend in backends {
        let (mut ui, x, y) = over_its_title(backend());
        ui.input(Input::Pointer { x, y, down: false });
        assert_eq!(drain(&mut ui), [], "still");
        assert!(open_menu(&mut ui).is_some());
        // The next click is the user's choice.
        click(&mut ui, x, y);
        assert!(matches!(drain(&mut ui)[..], [Event::Command(_)]));

        // A little movement is still the same click.
        let (mut ui, x, y) = over_its_title(backend());
        ui.input(Input::Pointer { x: x + 3, y: y - 2, down: true });
        ui.input(Input::Pointer { x: x + 3, y: y - 2, down: false });
        assert_eq!(drain(&mut ui), [], "nearly still");
        assert!(open_menu(&mut ui).is_some());

        // Dragging away and back is a choice.
        let (mut ui, x, y) = over_its_title(backend());
        ui.input(Input::Pointer { x, y: y - 40, down: true });
        ui.input(Input::Pointer { x, y, down: true });
        ui.input(Input::Pointer { x, y, down: false });
        assert!(matches!(drain(&mut ui)[..], [Event::Command(_)]), "dragged");
    }
}

#[test]
fn the_toolkit_and_the_window_server_agree_on_the_title_bar_mask_limits() {
    assert_eq!(MAX_TITLE_MASK_HEIGHT, oscar_desktop::server::TITLE_H - 5);
}

#[test]
fn access_letters_fold_as_the_users_language_does() {
    // In Turkish the capital of `ı` is `I`, and of `i` it's `İ`.
    for (locale, opens, doesnt) in [("en", 'i', 'ı'), ("tr", 'ı', 'i')] {
        let mut ui = open(Headless::default(), locale);
        let root = ui.root();
        let line = MenuEntry::Item(MenuItem::new(m::say("&Isı"), 7));
        ui.add(root, MenuBar::new().menu(m::say("&Isı"), vec![line]));
        ui.frame().unwrap();
        ui.input(Input::press(Key::Character(doesnt), Mods(Mods::ALT)));
        ui.frame().unwrap();
        assert!(open_menu(&mut ui).is_none(), "{locale}: {doesnt} opened it");
        drain(&mut ui);
        ui.input(Input::press(Key::Character(opens), Mods(Mods::ALT)));
        ui.frame().unwrap();
        assert!(open_menu(&mut ui).is_some(), "{locale}: {opens} didn't open it");
        key(&mut ui, Key::Character(opens));
        assert_eq!(drain(&mut ui), [Event::Command(7)]);
    }
}
