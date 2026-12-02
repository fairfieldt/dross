//! The window with every control, driven through semantics as a program or a user would.
mod harness;
use harness::{center, key, key_with, later, text, type_text};
use oscar_ui::{Action, AnyId, Headless, Info, Input, Key, Mods, Role, Scale, Ui, UiOptions};
use oscar_intl::Intl;
use oscar_ui_gallery::controls::{CONTROLS_HEIGHT, CONTROLS_WIDTH, Controls};

struct World {
    ui: Ui<Headless>,
    controls: Controls<Headless>,
}
impl World {
    fn open(locale: &str) -> Self {
        let options = UiOptions { width: CONTROLS_WIDTH, height: CONTROLS_HEIGHT, scale: Scale::ONE, text: text(), intl: Intl::new(&[locale]) };
        let mut ui = Ui::open(Headless::default(), options).unwrap();
        let controls = Controls::build(&mut ui);
        let mut world = Self { ui, controls };
        world.run();
        world
    }
    /// Lets the program deal with all there is, and says what its status line says now.
    fn run(&mut self) -> &str {
        let now = self.ui.backend().clock;
        assert!(self.controls.serve(&mut self.ui, now).unwrap());
        self.controls.said()
    }
    fn page(&mut self, index: usize) {
        self.controls.go_to(&mut self.ui, index);
        self.run();
    }
    fn find(&mut self, role: Role, name: &str) -> Info {
        self.ui.find(role, name).unwrap_or_else(|| panic!("no {role:?} {name}: {}", self.ui.summary()))
    }
    fn invoke(&mut self, role: Role, name: &str, action: Action) -> &str {
        let id = self.find(role, name).id;
        self.ui.invoke(id, action);
        self.run()
    }
    fn press_key(&mut self, pressed: Key, mods: u8) {
        key_with(&mut self.ui, pressed, Mods(mods));
    }
    fn menu(&mut self) -> Option<Info> {
        self.ui.describe().into_iter().find(|i| i.role == Role::Menu)
    }
    fn dialog_says(&mut self, name: &str) {
        let dialog = self.ui.dialog_window().expect("a dialog");
        assert!(dialog.find(Role::Label, name).is_some(), "{}", dialog.summary());
    }
}

#[test]
fn each_page_has_its_controls() {
    let mut world = World::open("en");
    let every_page = [
        (Role::MenuBar, ""),
        (Role::Button, "Undo"),
        (Role::Select, "Size"),
    ];
    let pages: [&[(Role, &str)]; 5] = [
        &[
            (Role::TextField, "File name"),
            (Role::TextField, "Password"),
            (Role::NumberField, "Copies"),
            (Role::Slider, "Volume"),
            (Role::ProgressBar, "Copying"),
            (Role::ProgressBar, "Working"),
            (Role::Checkbox, "Show hidden files"),
            (Role::Checkbox, "Read only"),
            (Role::RadioGroup, "Size"),
            (Role::Button, "Alert…"),
            (Role::Button, "Open it"),
            (Role::Button, "More"),
            (Role::ScrollArea, ""),
        ],
        &[
            (Role::Splitter, "Sidebar"),
            (Role::TextField, "Details"),
            (Role::TextField, "Notes"),
            (Role::Label, "A label wraps onto more lines when its text is too long for the width it has."),
        ],
        &[(Role::Splitter, "Sidebar"), (Role::List, "Notes"), (Role::Document, "")],
        &[(Role::Group, "Ruler"), (Role::TextField, "Page")],
        &[(Role::Image, "The desk, from above"), (Role::Image, "Undo"), (Role::Image, "Save")],
    ];
    for (index, wanted) in pages.iter().enumerate() {
        world.page(index);
        let shown = world.ui.describe();
        let missing = wanted.iter().chain(&every_page).find(|(role, name)| !shown.iter().any(|i| i.shown && i.role == *role && (name.is_empty() || i.name == *name)));
        assert!(missing.is_none(), "page {index} has no {missing:?}: {}", world.ui.summary());
    }
}

#[test]
fn what_takes_a_value_says_so() {
    let mut world = World::open("en");
    assert_eq!(world.invoke(Role::TextField, "File name", Action::SetValue("report".into())), "File name: report");
    assert_eq!(world.invoke(Role::NumberField, "Copies", Action::SetValue("7".into())), "Copies: 7");
    assert_eq!(world.invoke(Role::Checkbox, "Show hidden files", Action::Activate), "Show hidden files: on");
    assert_eq!(world.invoke(Role::Checkbox, "Read only", Action::Activate), "Read only: on");
    assert_eq!(world.invoke(Role::RadioGroup, "Size", Action::Choose(1)), "Size: Large");
    // The bar follows the slider.
    assert_eq!(world.invoke(Role::Slider, "Volume", Action::SetValue("60".into())), "Volume: 60");
    assert_eq!(world.find(Role::ProgressBar, "Copying").value, "60/100");
    // There's one size, whichever select it's chosen with.
    let selects = world.ui.describe().into_iter().filter(|i| i.role == Role::Select).map(|i| i.id).collect::<Vec<AnyId>>();
    assert_eq!(selects.len(), 2);
    world.ui.invoke(selects[1], Action::Choose(2));
    assert_eq!(world.run(), "Size: Large");
    let values = world.ui.describe().into_iter().filter(|i| i.role == Role::Select).map(|i| i.value).collect::<Vec<String>>();
    assert_eq!(values, ["Large", "Large"]);
    world.ui.invoke(selects[0], Action::Choose(0));
    assert_eq!(world.run(), "Size: Small");
}

#[test]
fn a_tool_button_works_and_says_what_it_is_when_the_pointer_rests_on_it() {
    let mut world = World::open("en");
    assert_eq!(world.invoke(Role::Button, "Undo", Action::Activate), "Used Undo");
    let (x, y) = center(world.find(Role::Button, "Undo").rect);
    world.ui.input(Input::Pointer { x, y, down: false });
    later(&mut world.ui, 700_000_000);
    world.run();
    assert_eq!(world.ui.tooltip(), Some("Undo  Ctrl+Z"));
}

#[test]
fn the_menus_work_from_the_keyboard_and_through_semantics() {
    let mut world = World::open("en");
    // A check mark goes on and off with its line.
    world.press_key(Key::Character('v'), Mods::ALT);
    world.ui.frame().unwrap();
    let menu = world.menu().expect("the View menu");
    assert_eq!(menu.items[0].name, "Wrap Lines");
    assert!(menu.items[0].state.checked);
    world.ui.invoke(menu.id, Action::Choose(0));
    assert_eq!(world.run(), "Command 10");
    assert!(world.menu().is_none());
    world.press_key(Key::Character('v'), Mods::ALT);
    world.ui.frame().unwrap();
    assert!(!world.menu().unwrap().items[0].state.checked);
    // One of several: Medium goes when Small comes.
    let menu = world.menu().unwrap();
    assert!(menu.items[3].state.checked && !menu.items[2].state.checked);
    world.ui.invoke(menu.id, Action::Choose(2));
    assert_eq!(world.run(), "Command 12");
    world.press_key(Key::Character('v'), Mods::ALT);
    world.ui.frame().unwrap();
    let menu = world.menu().unwrap();
    assert!(!menu.items[3].state.checked && menu.items[2].state.checked);
    // Into another menu, by its letter. A line that's disabled can't be chosen.
    key(&mut world.ui, Key::Character('z'));
    world.ui.frame().unwrap();
    let menu = world.menu().unwrap();
    assert!(menu.items.iter().any(|item| item.name == "Larger" && item.enabled));
    assert!(menu.items.iter().any(|item| item.name == "Smaller" && !item.enabled));
    key(&mut world.ui, Key::Character('l'));
    assert_eq!(world.run(), "Command 14");
    // The button with three dots has a menu of its own.
    assert!(world.menu().is_none());
    world.invoke(Role::Button, "More", Action::Activate);
    world.ui.frame().unwrap();
    let menu = world.menu().expect("its menu");
    assert_eq!(menu.items[0].name, "Rename");
    world.ui.invoke(menu.id, Action::Choose(1));
    assert_eq!(world.run(), "Command 31");
}

#[test]
fn a_tab_or_a_shortcut_goes_between_pages() {
    let mut world = World::open("en");
    let tabs = world.ui.describe().into_iter().find(|i| i.role == Role::Tab).unwrap();
    assert_eq!(tabs.items.iter().map(|tab| tab.name.as_str()).collect::<Vec<_>>(), ["Choices", "Text", "Lists", "Paper", "Pictures"]);
    assert!(tabs.items[0].state.selected);
    world.ui.invoke(tabs.id, Action::Choose(1));
    world.run();
    assert!(world.ui.find(Role::TextField, "Notes").is_some());
    assert!(world.ui.find(Role::TextField, "File name").is_none());
    world.press_key(Key::PageDown, Mods::CTRL);
    assert_eq!(world.run(), "Used Lists");
    assert!(world.ui.find(Role::List, "Notes").is_some());
    world.press_key(Key::PageUp, Mods::CTRL);
    assert_eq!(world.run(), "Used Text");
    world.press_key(Key::PageUp, Mods::CTRL);
    world.press_key(Key::PageUp, Mods::CTRL);
    assert_eq!(world.run(), "Used Pictures");
    // On the paper too, which has Page Down for itself.
    world.press_key(Key::PageUp, Mods::CTRL);
    assert_eq!(world.run(), "Used Paper");
    let page = world.find(Role::TextField, "Page");
    world.ui.focus(page.id);
    world.press_key(Key::PageUp, Mods::CTRL);
    assert_eq!(world.run(), "Used Lists");
}

#[test]
fn a_list_opens_its_groups_and_has_a_context_menu() {
    let mut world = World::open("en");
    world.page(2);
    let list = world.find(Role::List, "Notes");
    let names = |info: &Info| info.items.iter().map(|item| item.name.clone()).collect::<Vec<_>>();
    assert!(names(&list).contains(&"An item in a list".to_string()));
    let folder = list.items.iter().position(|item| item.name == "Folder").unwrap();
    world.ui.invoke(list.id, Action::ToggleRow(folder));
    world.run();
    let closed = world.find(Role::List, "Notes");
    assert!(!names(&closed).contains(&"An item in a list".to_string()));
    world.ui.invoke(list.id, Action::Choose(1));
    assert_eq!(world.run(), "Notes: report.txt");
    // The other button on a row.
    let (x, y) = center(closed.items[1].rect);
    world.ui.input(Input::SecondaryPress { x, y });
    world.run();
    world.ui.frame().unwrap();
    let menu = world.menu().expect("a context menu");
    assert_eq!(menu.items[1].name, "Remove");
    world.ui.invoke(menu.id, Action::Choose(0));
    assert_eq!(world.run(), "Command 30");
}

#[test]
fn the_paper_takes_typing_and_its_ruler_takes_keys() {
    let mut world = World::open("en");
    world.page(3);
    let page = world.find(Role::TextField, "Page");
    world.ui.focus(page.id);
    // A program answers each edit before the next key reaches the editor.
    for letter in ["a", "b"] {
        type_text(&mut world.ui, letter);
        world.run();
    }
    world.ui.frame().unwrap();
    assert!(world.find(Role::TextField, "Page").value.starts_with("abA heading"), "{}", world.find(Role::TextField, "Page").value);
    key(&mut world.ui, Key::Enter);
    world.run();
    world.ui.frame().unwrap();
    assert!(world.find(Role::TextField, "Page").value.starts_with("ab\nA heading"), "{}", world.find(Role::TextField, "Page").value);
    let ruler = world.find(Role::Group, "Ruler");
    world.ui.focus(ruler.id);
    key(&mut world.ui, Key::Right);
    let said = world.run();
    assert!(said.starts_with("Ruler: "), "{said}");
}

#[test]
fn an_alert_a_question_and_a_form_go_and_answer() {
    let mut world = World::open("en");
    world.invoke(Role::Button, "Alert…", Action::Activate);
    world.dialog_says("The disk is full.");
    key(world.ui.dialog_window().unwrap(), Key::Enter);
    assert_eq!(world.run(), "Answered Can't Save");
    assert!(world.ui.dialog_window().is_none());

    // Enter doesn't do what can't be undone.
    world.invoke(Role::Button, "Question…", Action::Activate);
    world.dialog_says("Replace report.txt?");
    key(world.ui.dialog_window().unwrap(), Key::Enter);
    assert_eq!(world.run(), "Kept report.txt");
    world.invoke(Role::Button, "Question…", Action::Activate);
    let window = world.ui.dialog_window().unwrap();
    let replace = window.find(Role::Button, "Replace").unwrap().id;
    window.invoke(replace, Action::Activate);
    assert_eq!(world.run(), "Replaced report.txt");

    // A form stays until the program has read it.
    world.invoke(Role::Button, "Form…", Action::Activate);
    let window = world.ui.dialog_window().unwrap();
    type_text(window, "Pictures");
    let create = window.find(Role::Button, "Create").unwrap().id;
    window.invoke(create, Action::Activate);
    assert_eq!(world.run(), "Created Pictures");
    assert!(world.ui.dialog_window().is_none());
}

#[test]
fn the_file_window_lists_goes_into_folders_and_chooses() {
    let mut world = World::open("en");
    world.invoke(Role::Button, "Open it", Action::Activate);
    let window = world.controls.file_window().expect("a file window");
    assert_eq!(window.backend().title, "Open");
    let list = window.describe().into_iter().find(|i| i.role == Role::List).unwrap();
    assert_eq!(list.items[0].name, "Pictures/");
    // Into a folder, and its file by name.
    window.invoke(list.id, Action::ActivateRow(0));
    world.run();
    let window = world.controls.file_window().unwrap();
    let list = window.describe().into_iter().find(|i| i.role == Role::List).unwrap();
    assert_eq!(list.items[1].name, "desk.png");
    type_text(window, "desk.png");
    key(window, Key::Enter);
    assert_eq!(world.run(), "Opened Pictures/desk.png");
    assert!(world.controls.file_window().is_none());
    // Cancelled, it says nothing.
    world.controls.go_to(&mut world.ui, 0);
    world.invoke(Role::Button, "Open it", Action::Activate);
    key(world.controls.file_window().unwrap(), Key::Escape);
    assert_eq!(world.run(), "Opened Pictures/desk.png");
    assert!(world.controls.file_window().is_none());
}

#[test]
fn what_moves_by_itself_moves() {
    let mut world = World::open("en");
    world.ui.frame().unwrap();
    let before = world.ui.canvas().pixels().to_vec();
    later(&mut world.ui, 400_000_000);
    world.run();
    world.ui.frame().unwrap();
    assert_ne!(world.ui.canvas().pixels(), &before[..]);
}

#[test]
fn it_works_the_same_reading_the_other_way() {
    let mut world = World::open("ar-XB");
    let tabs = world.ui.describe().into_iter().find(|i| i.role == Role::Tab).unwrap();
    assert!(tabs.items[0].rect.x > tabs.items[4].rect.x);
    world.page(1);
    world.page(3);
    // The scrollbar is on this side, and the ruler goes by where the sheet is.
    let page = world.ui.describe().into_iter().find(|i| i.shown && i.role == Role::TextField).unwrap();
    assert!(page.rect.x > 0);
    world.page(0);
    let id = world.ui.describe().into_iter().find(|i| i.role == Role::Checkbox).unwrap().id;
    world.ui.invoke(id, Action::Activate);
    assert!(world.run().contains("on"), "{}", world.controls.said());
    world.press_key(Key::Character('v'), Mods::ALT);
    world.ui.frame().unwrap();
    assert!(world.menu().is_some());
    // Closing the window ends it.
    world.ui.backend_mut().pending.push_back(oscar_ui::BackendEvent::CloseRequested);
    let now = world.ui.backend().clock;
    assert!(!world.controls.serve(&mut world.ui, now).unwrap());
}
