//! The window: the tree, the frame cycle and input routing.
use crate::{
    Action, AnyId, Backend, BackendError, BackendEvent, Container, Cursor, Handled, Headless, Id,
    Input, InputEvent, Item, Key, KeyState, Mods, PaintCx, Preedit, Proposal, Rect, Relation, Role,
    Scale, Size, State, TextState, Theme, Widget,
    dialog::Held,
    tree::{self, Tree},
    widget::{Cx, DefaultRole, Shared, merge_damage},
    widgets::{Column, Scroll, access_letter},
};
use alloc::{boxed::Box, collections::VecDeque, string::String, vec, vec::Vec};
use core::any::Any;
use oscar_desktop::{
    canvas::Canvas,
    keyboard::latin_fallback,
    protocol::{MAX_TITLE, MAX_TITLE_MASK_HEIGHT, MAX_TITLE_MASK_WIDTH},
};
use oscar_intl::{Dir, Intl, Msg};
use oscar_text::{Direction, Style, TextLayout, TextSystem, Truncate, clean};

/// What the application hears.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A button or menu item was used.
    Activated(AnyId),
    /// A control's value changed.
    Changed(AnyId),
    /// Enter in a text control that asks for it.
    Submitted(AnyId),
    /// A paste in a text control that gives them to the program: `TextArea::take_pasted`.
    Pasted(AnyId),
    /// A control asked about with `Ui::report_focus` took keyboard focus, or lost it to another in
    /// this window. A window losing focus is `WindowFocus`.
    FocusChanged(AnyId, bool),
    /// A tab bar's tab was chosen.
    TabSelected(AnyId, usize),
    /// A tab bar's close box was used.
    TabClosed(AnyId, usize),
    /// A tab bar's new-tab button was used.
    TabAdded(AnyId),
    /// A list's or a select's row was chosen, by click or by a key. The index is right when this is
    /// read: a list's waiting events follow their rows when the rows are replaced.
    RowChosen(AnyId, usize),
    /// A list's row was used: double-clicked after the `RowChosen` of its first click, or Enter was
    /// pressed on it, or an `Action` row was clicked.
    RowActivated(AnyId, usize),
    /// A list's disclosure row asks to open or close. The program replaces its rows to do that.
    RowToggled(AnyId, usize),
    /// The caret or selection moved in a rich editor.
    Selected(AnyId),
    /// A scroll view that asks with `Scroll::report_scrolling` moved.
    Scrolled(AnyId),
    /// The other mouse button was pressed on a control, at this point in it: on this row, in a list.
    ContextMenu {
        id: AnyId,
        row: Option<usize>,
        x: i32,
        y: i32,
    },
    /// The user resized the window, to this logical size. Laid out by the next frame.
    Resized {
        width: u32,
        height: u32,
    },
    /// A menu item's command number.
    Command(u32),
    /// A key no control wanted, such as Page Up in a window whose list lacks focus. With Ctrl, Super or Alt on a layout
    /// that isn't Latin, the Latin key on the same physical key. A plain character comes once no control wanted what it
    /// typed. See [`Ui::key_repeat`] and [`Ui::retype_in`].
    UnhandledKey {
        key: Key,
        mods: Mods,
    },
    CloseRequested,
    WindowFocus(bool),
    /// Another thread called the program's waker.
    Woken,
    /// A watched channel is readable.
    Ready(u32),
    /// The deadline passed to [`Ui::wait`].
    Timeout,
}

pub struct UiOptions {
    /// In physical pixels.
    pub width: u32,
    pub height: u32,
    /// Physical pixels to a logical one: `Scale::ONE`, `Scale::whole(2)`, or a fraction, as `Scale::from_factor(1.25)`.
    pub scale: Scale,
    pub text: TextSystem,
    pub intl: Intl,
}

/// What a query finds out about a control.
#[derive(Clone, Debug)]
pub struct Info {
    pub id: AnyId,
    pub role: Role,
    pub name: String,
    pub value: String,
    pub state: State,
    /// Its parts, in order: a radio group's buttons, a menu's lines. Their rectangles are in
    /// window coordinates.
    pub items: Vec<Item>,
    /// Whether it and everything around it are enabled.
    pub enabled: bool,
    pub focused: bool,
    /// Whether it and everything around it have room. A stack's other pages don't, nor does what
    /// `Ui::set_visible` hid.
    pub shown: bool,
    /// In window coordinates.
    pub rect: Rect,
}

pub struct Ui<B: Backend> {
    backend: B,
    tree: Tree,
    shared: Shared,
    canvas: Canvas,
    root: u32,
    pointer: (i32, i32),
    pointer_down: bool,
    /// The release of a press that only closed a popup goes nowhere either.
    overlay_press: bool,
    /// Where a press opened a popup, which may have put a line there. Letting go about there chooses nothing.
    opened_under: Option<(i32, i32)>,
    last_click: Option<(i32, i32, u64, u8)>,
    /// Inputs applied since the last frame.
    since_frame: usize,
    width: u32,
    height: u32,
    /// The control with a tooltip that the pointer is resting on, and when to show it.
    hover: Option<Hover>,
    tip_at: Option<u64>,
    tip: Option<Tip>,
    /// When the user last did anything to this window.
    last_input: u64,
    /// The press whose text is on its way.
    typed: Option<(Key, Mods)>,
    /// The Latin key on the same physical key, if it isn't that already.
    typed_latin: Option<Key>,
    /// A popup took that press, so its text is for nobody.
    eat_text: bool,
    /// The last `Event::UnhandledKey`, and what it typed.
    unhandled: Option<(Key, Mods, String)>,
    /// What the backend last heard.
    text_state: TextState,
    edit_state: Option<oscar_desktop::input::TextState>,
    text_revision: u64,
    panel_requested: bool,
    /// Dialogs open over this window, which its `wait` serves.
    pub(crate) dialogs: Vec<Held<B>>,
    pub(crate) next_dialog: u32,
    /// An open popup's own surface, if the backend gives it one. It stays a control in this tree, with its rectangle
    /// where the window server put it relative to the window, so that nothing else changes for it: its damage and its
    /// input are in window coordinates, past the window's edges or not. With none, it draws in the window.
    popup: Option<PopupSurface>,
    /// What an open popup is against.
    overlay_anchor: Rect,
    /// What the window itself must redraw, sorted from `Shared::damage`.
    window_damage: Vec<Rect>,
    /// What the pointer should look like, and what the backend last heard for the window and for a popup's surface.
    cursor: Cursor,
    sent_cursor: Cursor,
    popup_cursor: Cursor,
    title: Title,
}

/// The window's title, kept to draw it again when there's more or less room.
#[derive(Default)]
struct Title {
    text: String,
    /// The mask's width, and whether text had to go to fit.
    width: u32,
    cut: bool,
}

enum PopupSurface {
    /// No answer yet. The keyboard can already work the popup. `widened` says it's been asked for again.
    Asked {
        widened: bool,
    },
    Placed {
        canvas: Canvas,
        damage: Vec<Rect>,
    },
}

/// What the pointer is resting on that has something to say.
#[derive(PartialEq, Eq)]
struct Hover {
    id: AnyId,
    text: String,
    /// The part it's about, relative to the control.
    part: Rect,
}

/// A tooltip showing. It's only drawn: it takes no input, and anything the user does removes it.
struct Tip {
    text: String,
    layout: TextLayout,
    rect: Rect,
    until: u64,
}

// Bounded work per wake, so a flood of input can't starve painting.
const BATCH: usize = 32;
const DOUBLE_CLICK: u64 = 400_000_000;
/// How far the pointer can go and still be the same click.
const CLICK_SLOP: i32 = 4;
/// How long the pointer rests before a tooltip shows, and how long it stays. Nothing says when the
/// pointer has left the window, so it can't stay for good.
const TIP_DELAY: u64 = 600_000_000;
const TIP_HOLD: u64 = 6_000_000_000;
const TIP_PAD_X: u32 = 5;
const TIP_PAD_Y: u32 = 2;
/// How much of a title tab isn't text.
const TITLE_TAB_PAD: u32 = 24;
const FSI: char = '\u{2068}';
const PDI: char = '\u{2069}';
/// The glyph cache of a window a program opens from another.
const CHILD_GLYPHS: usize = 1 << 20;

impl Ui<Headless> {
    /// What's been built here, in a window of the program's own, whose size the window server has said.
    pub(crate) fn fitted<B: Backend>(
        self,
        backend: B,
        width: u32,
        height: u32,
    ) -> Result<Ui<B>, BackendError> {
        let (text, intl) = (TextSystem::new(0), Intl::new(&[]));
        let scale = self.shared.scale;
        let mut window = Ui::opened(
            backend,
            UiOptions {
                width,
                height,
                scale,
                text,
                intl,
            },
        )?;
        let now = window.shared.now;
        let clipboard = window.shared.system_clipboard;
        (window.tree, window.shared, window.root) = (self.tree, self.shared, self.root);
        window.shared.now = now;
        window.shared.system_clipboard = clipboard;
        window.shared.needs_layout = true;
        window.shared.damage.clear();
        let (width, height) = (window.width, window.height);
        window.shared.add_damage(Rect::new(0, 0, width, height));
        // Only now does it have the language and fonts to say what it is.
        window.announce()?;
        Ok(window)
    }
}
/// A list shapes rows only as they show, which can change its height and so what shows. Each round
/// has only the rows it brought into view to shape, so this is more than it needs.
const LAYOUT_ROUNDS: usize = 8;

impl<B: Backend> Ui<B> {
    pub fn open(backend: B, options: UiOptions) -> Result<Self, BackendError> {
        let mut ui = Self::opened(backend, options)?;
        ui.announce()?;
        Ok(ui)
    }

    /// Tells the window server what it can only hear from the toolkit: the direction, and the title, drawn.
    fn announce(&mut self) -> Result<(), BackendError> {
        if self.shared.intl.direction() == Dir::Rtl {
            self.backend.set_direction(true)?;
        }
        match self.backend.take_initial_title() {
            Some(title) => self.set_title(&title),
            None => Ok(()),
        }
    }

    fn opened(backend: B, mut options: UiOptions) -> Result<Self, BackendError> {
        if let Some((w, h)) = backend.dimensions() {
            options.width = w;
            options.height = h;
        }
        let scale = options.scale;
        let canvas =
            Canvas::new(options.width, options.height).map_err(|_| BackendError::Protocol)?;
        let language = String::from(options.intl.language());
        let mut tree = Tree::for_a_window();
        let theme = Theme::default();
        // The root's background is what damaged areas are repainted over.
        let (root, _) = tree.insert(Box::new(Column::new().background(theme.face)), None);
        let (width, height) = (scale.window(options.width), scale.window(options.height));
        let opened_at = backend.now();
        let shortcut_key = backend.shortcut_key();
        let mut ui = Self {
            backend,
            tree,
            shared: Shared {
                shortcut_key,
                text: options.text,
                intl: options.intl,
                theme,
                scale,
                events: VecDeque::new(),
                needs_layout: true,
                damage: Vec::new(),
                focus: None,
                capture: None,
                window_focused: true,
                shift_held: false,
                now: 0,
                language,
                clipboard: String::new(),
                system_clipboard: false,
                copied: None,
                paste_for: None,
                paste_asked: false,
                key_repeat: false,
                composition_ended: false,
                overlay: None,
                popup_room: None,
                open_overlay: None,
                close_overlay: false,
            },
            canvas,
            root,
            pointer: (-1, -1),
            pointer_down: false,
            overlay_press: false,
            opened_under: None,
            last_click: None,
            since_frame: 0,
            width,
            height,
            hover: None,
            tip_at: None,
            tip: None,
            popup: None,
            overlay_anchor: Rect::default(),
            window_damage: Vec::new(),
            cursor: Cursor::Arrow,
            sent_cursor: Cursor::Arrow,
            popup_cursor: Cursor::Arrow,
            title: Title::default(),
            last_input: opened_at,
            typed: None,
            typed_latin: None,
            eat_text: false,
            unhandled: None,
            text_state: TextState::default(),
            edit_state: None,
            text_revision: 0,
            panel_requested: false,
            dialogs: Vec::new(),
            next_dialog: 0,
        };
        ui.shared.system_clipboard = ui.backend.has_clipboard();
        ui.shared.now = ui.backend.now();
        ui.shared.add_damage(Rect::new(0, 0, width, height));
        Ok(ui)
    }

    /// Opens a window related to this one, with the same fonts and languages, to fill and to wait on with
    /// [`AnyWindow`]. A logical size; it's smaller if the screen is. For a window that's only a question or a form,
    /// [`Dialog`](crate::Dialog) and [`Alert`](crate::Alert) are less to do.
    pub fn open_child(
        &mut self,
        width: u32,
        height: u32,
        title: &Msg,
        relation: Relation,
    ) -> Result<Ui<B>, BackendError> {
        let scale = self.shared.scale;
        let title = self.title_of(title);
        let (backend, width, height) =
            self.backend
                .open_child(scale.size(width), scale.size(height), &title, relation)?;
        let text = self.shared.text.another(CHILD_GLYPHS);
        let intl = self.shared.intl.another();
        Ui::open(
            backend,
            UiOptions {
                width,
                height,
                scale,
                text,
                intl,
            },
        )
    }

    /// A window's title in the user's language. `Ui::set_title` makes it fit.
    pub(crate) fn title_of(&self, title: &Msg) -> String {
        self.shared.intl.format(title)
    }

    /// A window's content with nowhere to show yet, on the fonts and languages of this window. It takes a window
    /// server's window with [`Ui::fitted`].
    pub(crate) fn draft(&self, width: u32, height: u32) -> Result<Ui<Headless>, BackendError> {
        let text = self.shared.text.another(CHILD_GLYPHS);
        let intl = self.shared.intl.another();
        let scale = self.shared.scale;
        Ui::open(
            Headless::default(),
            UiOptions {
                width: scale.size(width),
                height: scale.size(height),
                scale,
                text,
                intl,
            },
        )
    }

    /// The width this window's content wants, with its text all on one line.
    pub(crate) fn natural_width(&mut self) -> u32 {
        let unwrapped = Proposal {
            width: None,
            height: None,
        };
        measure_node(&mut self.tree, &mut self.shared, self.root, unwrapped).width
    }

    /// How tall this window's content is at this width.
    pub(crate) fn height_at(&mut self, width: u32) -> u32 {
        let wrapped = Proposal {
            width: Some(width),
            height: None,
        };
        measure_node(&mut self.tree, &mut self.shared, self.root, wrapped).height
    }

    pub fn scale(&self) -> Scale {
        self.shared.scale
    }
    /// The window's size in logical pixels.
    pub fn logical_size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Whether a control has the focus, even if the window doesn't.
    pub(crate) fn has_focus(&self) -> bool {
        self.shared.focus.is_some()
    }

    /// When the user last did anything to this window, on the backend's clock, or when it opened if they haven't.
    pub fn last_input(&self) -> u64 {
        self.last_input
    }

    /// Whether the focus is on this control or something in it, even if the window doesn't have it.
    pub fn focus_within(&self, id: impl Into<AnyId>) -> bool {
        let id = id.into();
        if !self.tree.valid(id) {
            return false;
        }
        let mut at = self.shared.focus;
        while let Some(index) = at {
            if index == id.index {
                return true;
            }
            at = self.tree.nodes[index as usize].parent;
        }
        false
    }

    /// Puts a control in a new scroll, in its place, sharing room as it did.
    pub(crate) fn scroll_around(&mut self, id: AnyId) {
        let Some(parent) = self.tree.nodes[id.index as usize].parent else {
            return;
        };
        let params = core::mem::take(&mut self.tree.nodes[id.index as usize].params);
        let (scroll, _) = self.tree.insert(Box::new(Scroll::new()), Some(parent));
        let around = &mut self.tree.nodes[parent as usize].children;
        around.pop();
        if let Some(place) = around.iter_mut().find(|child| **child == id.index) {
            *place = scroll;
        }
        self.tree.nodes[scroll as usize].params = params;
        self.tree.nodes[scroll as usize].children.push(id.index);
        self.tree.nodes[id.index as usize].parent = Some(scroll);
        self.tree.invalidate(id.index);
        self.shared.needs_layout = true;
    }

    /// The top-level column.
    pub fn root(&self) -> Id<Column> {
        tree::typed(self.root, self.tree.nodes[self.root as usize].generation)
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }
    pub fn intl(&self) -> &Intl {
        &self.shared.intl
    }
    pub fn text_system(&mut self) -> &mut TextSystem {
        &mut self.shared.text
    }
    pub fn theme(&self) -> &Theme {
        &self.shared.theme
    }
    pub fn canvas(&self) -> &Canvas {
        &self.canvas
    }

    /// Adds a control at the end of a container. If the parent is gone, the control is added
    /// nowhere and its handle finds nothing.
    pub fn add<C: Container, W: Widget>(&mut self, parent: Id<C>, widget: W) -> Id<W> {
        let parent_id = AnyId::from(parent);
        if !self.tree.valid(parent_id) {
            return tree::typed(u32::MAX, 0);
        }
        let (index, generation) = self.tree.insert(Box::new(widget), Some(parent.index));
        self.tree.invalidate(index);
        self.shared.needs_layout = true;
        tree::typed(index, generation)
    }

    /// Removes a control and everything inside it. Stale handles are ignored.
    pub fn remove(&mut self, id: impl Into<AnyId>) {
        let id = id.into();
        if !self.tree.valid(id) || id.index == self.root {
            return;
        }
        let parent = self.tree.nodes[id.index as usize].parent;
        let mut gone = vec![id.index];
        let mut at = 0;
        while at < gone.len() {
            gone.extend_from_slice(&self.tree.nodes[gone[at] as usize].children);
            at += 1;
        }
        if self.shared.focus.is_some_and(|f| gone.contains(&f)) {
            set_focus(&mut self.tree, &mut self.shared, None);
        }
        if self.shared.capture.is_some_and(|c| gone.contains(&c)) {
            self.shared.capture = None;
        }
        let (x, y) = self.tree.origin(id.index);
        let rect = self.tree.nodes[id.index as usize].rect;
        self.shared.add_damage(Rect::new(x, y, rect.w, rect.h));
        self.tree.remove(id.index);
        if let Some(parent) = parent {
            self.tree.invalidate(parent);
            self.shared.needs_layout = true;
        }
    }

    /// Whether this control is in a dialog open over this window, and so which.
    fn dialog_with(&mut self, id: AnyId) -> Option<&mut Ui<B>> {
        self.dialogs
            .iter_mut()
            .map(|held| &mut held.window)
            .find(|window| window.has(id))
    }
    fn has(&self, id: AnyId) -> bool {
        self.tree.valid(id) || self.dialogs.iter().any(|held| held.window.has(id))
    }

    /// What's in the dialog with this id, in that dialog's own window coordinates. Nothing
    /// for an id that isn't open — a closed dialog is gone, not hidden.
    pub fn describe_dialog(&mut self, id: u32) -> Vec<Info> {
        let Some(held) = self.dialogs.iter_mut().find(|held| held.id == id) else {
            return Vec::new();
        };
        held.window.describe()
    }

    /// Reads a control, here or in a dialog open over this window. `None` for a stale handle.
    pub fn get<W: Widget>(&self, id: Id<W>) -> Option<&W> {
        if !self.tree.valid(id.into()) {
            return self.dialogs.iter().find_map(|held| held.window.get(id));
        }
        let node = self.tree.nodes.get(id.index as usize)?;
        (node.widget.as_deref()? as &dyn Any).downcast_ref()
    }

    /// Changes a control, here or in a dialog open over this window, with access to the toolkit, and redraws and
    /// re-measures it.
    pub fn update<W: Widget, R>(
        &mut self,
        id: Id<W>,
        change: impl FnOnce(&mut W, &mut Cx) -> R,
    ) -> Option<R> {
        self.update_in_place(id, |widget, cx| {
            let result = change(widget, cx);
            cx.relayout();
            cx.repaint();
            result
        })
    }

    /// Like `update`, for a change that keeps the control's size and says what to redraw through `Cx`. Nothing is
    /// measured or painted that it doesn't ask for, so a control that changes on every key can redraw only a part.
    pub fn update_in_place<W: Widget, R>(
        &mut self,
        id: Id<W>,
        change: impl FnOnce(&mut W, &mut Cx) -> R,
    ) -> Option<R> {
        if !self.tree.valid(id.into()) {
            return self.dialog_with(id.into())?.update_in_place(id, change);
        }
        let mut widget = self.tree.nodes[id.index as usize].widget.take()?;
        let result = {
            let mut cx = Cx {
                tree: &mut self.tree,
                shared: &mut self.shared,
                node: id.index,
            };
            (&mut *widget as &mut dyn Any)
                .downcast_mut()
                .map(|w| change(w, &mut cx))
        };
        self.tree.nodes[id.index as usize].widget = Some(widget);
        result
    }

    /// Sets how a control shares spare room along its parent's axis.
    pub fn set_flex(&mut self, id: impl Into<AnyId>, flex: u16) {
        let id = id.into();
        if self.tree.valid(id) {
            self.tree.nodes[id.index as usize].params.flex = flex;
            self.tree.invalidate(id.index);
            self.shared.needs_layout = true;
        }
    }

    /// Sets the smallest size a control may have. Prefer sizes from the text it holds.
    pub fn set_min_size(&mut self, id: impl Into<AnyId>, width: u32, height: u32) {
        let id = id.into();
        if self.tree.valid(id) {
            let params = &mut self.tree.nodes[id.index as usize].params;
            params.min_width = width;
            params.min_height = height;
            self.tree.invalidate(id.index);
            self.shared.needs_layout = true;
        }
    }

    /// Allows or stops a control, here or in a dialog open over this window.
    pub fn set_enabled(&mut self, id: impl Into<AnyId>, enabled: bool) {
        let id = id.into();
        if !self.tree.valid(id) {
            if let Some(window) = self.dialog_with(id) {
                window.set_enabled(id, enabled);
            }
            return;
        }
        if self.tree.nodes[id.index as usize].enabled == enabled {
            return;
        }
        self.tree.nodes[id.index as usize].enabled = enabled;
        if !enabled && self.shared.capture.is_some_and(|c| !usable(&self.tree, c)) {
            self.shared.capture = None;
        }
        self.settle_focus();
        let (x, y) = self.tree.origin(id.index);
        let rect = self.tree.nodes[id.index as usize].rect;
        self.shared.add_damage(Rect::new(x, y, rect.w, rect.h));
    }

    /// Hides a control or shows it again. Hidden, it and what's inside it take no room and no input,
    /// and what's beside it closes up. It keeps its state, such as its text and where it's scrolled to.
    pub fn set_visible(&mut self, id: impl Into<AnyId>, visible: bool) {
        let id = id.into();
        if !self.tree.valid(id) {
            if let Some(window) = self.dialog_with(id) {
                window.set_visible(id, visible);
            }
            return;
        }
        if id.index == self.root || self.tree.nodes[id.index as usize].visible == visible {
            return;
        }
        damage_node(&self.tree, &mut self.shared, id.index);
        let node = &mut self.tree.nodes[id.index as usize];
        node.visible = visible;
        (node.rect.w, node.rect.h) = (0, 0);
        self.tree.invalidate(id.index);
        self.shared.needs_layout = true;
        if !visible {
            if self.shared.capture.is_some_and(|c| !usable(&self.tree, c)) {
                self.shared.capture = None;
            }
            if self
                .hover
                .as_ref()
                .is_some_and(|h| self.tree.valid(h.id) && !shown_all_around(&self.tree, h.id.index))
            {
                self.hover = None;
                self.quiet_tip();
            }
            self.settle_focus();
        }
    }

    /// Raises `Event::FocusChanged` when this control takes keyboard focus or loses it.
    pub fn report_focus(&mut self, id: impl Into<AnyId>) {
        let id = id.into();
        if self.tree.valid(id) {
            self.tree.nodes[id.index as usize].reports_focus = true;
        } else if let Some(window) = self.dialog_with(id) {
            window.report_focus(id);
        }
    }

    /// Moves focus here, if the control can take it now, here or in a dialog open over this window. Changes
    /// already made count, such as a stack showing the page it's on.
    pub fn focus(&mut self, id: impl Into<AnyId>) {
        let id = id.into();
        if !self.tree.valid(id) {
            if let Some(window) = self.dialog_with(id) {
                window.focus(id);
            }
            return;
        }
        if self.shared.needs_layout {
            self.layout();
        }
        if self.tree.valid(id) && focusable(&self.tree, id.index) {
            set_focus(&mut self.tree, &mut self.shared, Some(id.index));
        }
    }

    /// The next event, doing layout, painting and input routing meanwhile, here and in the dialogs open over
    /// this window, whose controls' events come from here too. Sleeps only when nothing is pending, until
    /// `deadline` in the backend's clock.
    pub fn wait(&mut self, deadline: u64) -> Result<Event, BackendError> {
        loop {
            if let Some(event) = self.shared.events.pop_front() {
                return Ok(event);
            }
            self.shared.now = self.backend.now();
            self.send_clipboard()?;
            self.sync_text_input()?;
            self.pump()?;
            self.serve_dialogs();
            // Each input can produce an event, so a flood mustn't keep painting away.
            if self.since_frame >= BATCH {
                self.frame()?;
            }
            if !self.shared.events.is_empty() {
                continue;
            }
            self.fire_timers();
            if !self.shared.events.is_empty() {
                continue;
            }
            self.frame()?;
            if !self.shared.events.is_empty() {
                continue;
            }
            let now = self.backend.now();
            if now >= deadline {
                return Ok(Event::Timeout);
            }
            let next = self.next_timer().map_or(deadline, |t| t.min(deadline));
            self.backend.wait(next)?;
        }
    }

    /// Runs the dialogs open over this window, without waiting, and passes on what the program must hear from each,
    /// one thing at a time. Only what names a control means anything out of its window. The close box means cancel.
    fn serve_dialogs(&mut self) {
        let mut at = 0;
        while at < self.dialogs.len() && self.shared.events.is_empty() {
            let held = &mut self.dialogs[at];
            let now = held.window.backend.now();
            let heard = held.window.wait(now);
            let event = match heard {
                Ok(Event::CloseRequested) | Err(_) => Some(Event::Activated(held.cancel)),
                Ok(
                    event @ (Event::Activated(_)
                    | Event::Changed(_)
                    | Event::Submitted(_)
                    | Event::TabSelected(..)
                    | Event::TabClosed(..)
                    | Event::TabAdded(_)
                    | Event::RowChosen(..)
                    | Event::RowActivated(..)
                    | Event::Selected(_)
                    | Event::ContextMenu { .. }),
                ) => Some(event),
                Ok(Event::Timeout) => {
                    at += 1;
                    None
                }
                Ok(_) => None,
            };
            // A window that's gone can't be asked again, and an alert goes when it's answered.
            let answered =
                matches!(event, Some(Event::Activated(id)) if held.buttons.contains(&id));
            if heard.is_err() || (answered && held.closes_itself) {
                self.dialogs.remove(at);
            }
            self.shared.events.extend(event);
        }
    }

    fn current_text_input(&self) -> Option<oscar_desktop::input::TextState> {
        if !self.shared.window_focused || self.shared.overlay.is_some() {
            return None;
        }
        let index = self.shared.focus?;
        let node = &self.tree.nodes[index as usize];
        if !node.live || !usable(&self.tree, index) {
            return None;
        }
        let mut state = node.widget.as_ref()?.text_snapshot()?;
        state.widget = ((node.generation as u64) << 32) | (index as u64 + 1);
        state.revision = 0;
        let (x, y) = self.tree.origin(index);
        let caret = state.caret;
        state.caret = self.shared.scale.rect(Rect::new(
            caret.x.saturating_add(x),
            caret.y.saturating_add(y),
            caret.w,
            caret.h,
        ));
        Some(state)
    }
    fn sync_text_input(&mut self) -> Result<(), BackendError> {
        let state = self.current_text_input();
        let mut previous = self.edit_state.clone();
        if let Some(s) = &mut previous {
            s.revision = 0;
        }
        if state != previous {
            self.text_revision = self.text_revision.wrapping_add(1).max(1);
            self.edit_state = state.map(|mut s| {
                s.revision = self.text_revision;
                s
            });
            self.backend.set_text_input(self.edit_state.clone())?;
        }
        if core::mem::take(&mut self.panel_requested) && self.edit_state.is_some() {
            self.backend.show_input_panel(true)?;
        }
        Ok(())
    }
    fn text_edit(&mut self, edit: oscar_desktop::input::TextEdit) -> Result<(), BackendError> {
        self.sync_text_input()?;
        let valid = self.edit_state.as_ref().is_some_and(|s| {
            s.widget == edit.widget
                && s.revision == edit.revision
                && (!matches!(edit.command, oscar_desktop::input::EditCommand::Action)
                    || s.options.action_enabled)
        });
        let mut accepted = false;
        if valid && let Some(focus) = self.shared.focus {
            accepted = match &edit.command {
                oscar_desktop::input::EditCommand::Key { key, mods } => {
                    self.key(0, *key, KeyState::Press, *mods);
                    if let Key::Character(c) = key
                        && !mods.shortcut()
                        && !mods.has(Mods::ALT)
                    {
                        let mut bytes = [0; 4];
                        self.text(c.encode_utf8(&mut bytes));
                    }
                    true
                }
                oscar_desktop::input::EditCommand::Action
                    if self.edit_state.as_ref().is_some_and(|s| {
                        s.options.action == oscar_desktop::input::EnterAction::Next
                            && s.options.action_enabled
                    }) =>
                {
                    let ok = dispatch(
                        &mut self.tree,
                        &mut self.shared,
                        focus,
                        &InputEvent::TextEdit(&oscar_desktop::input::EditCommand::Finish),
                    ) == Handled::Yes;
                    if ok {
                        let mut order = Vec::new();
                        collect_focusable(&self.tree, self.root, &mut order);
                        order.retain(|i| {
                            self.tree.nodes[*i as usize]
                                .widget
                                .as_ref()
                                .is_some_and(|w| w.text_snapshot().is_some())
                        });
                        if let Some(at) = order.iter().position(|i| *i == focus)
                            && let Some(next) = order.get(at + 1)
                        {
                            set_focus(&mut self.tree, &mut self.shared, Some(*next));
                        }
                    }
                    ok
                }
                _ => {
                    dispatch(
                        &mut self.tree,
                        &mut self.shared,
                        focus,
                        &InputEvent::TextEdit(&edit.command),
                    ) == Handled::Yes
                }
            };
        }
        self.sync_text_input()?;
        if accepted
            && self
                .edit_state
                .as_ref()
                .is_some_and(|s| s.revision == edit.revision)
        {
            self.text_revision = self.text_revision.wrapping_add(1).max(1);
            if let Some(s) = &mut self.edit_state {
                s.revision = self.text_revision;
            }
        }
        self.backend
            .reply_text_input(oscar_desktop::input::TextReply {
                session: edit.session,
                sequence: edit.sequence,
                accepted,
                state: self.edit_state.clone(),
            })
    }

    /// Tells the backend what controls did with the clipboard.
    fn send_clipboard(&mut self) -> Result<(), BackendError> {
        if let Some(text) = self.shared.copied.take() {
            self.backend.set_clipboard(&text)?;
        }
        if self.shared.paste_for.is_some() && !self.shared.paste_asked {
            self.shared.paste_asked = true;
            self.backend.request_clipboard()?;
        }
        Ok(())
    }

    fn paste_arrived(&mut self) {
        self.shared.paste_asked = false;
        let text = self.backend.take_clipboard();
        if let Some(id) = self.shared.paste_for.take()
            && self.tree.valid(id)
            && usable(&self.tree, id.index)
            && !text.is_empty()
        {
            dispatch(
                &mut self.tree,
                &mut self.shared,
                id.index,
                &InputEvent::Paste(&text),
            );
        }
    }

    /// Cancel a failed or stale clipboard read without inserting empty text.
    /// The backend still drains any outstanding reply before another request.
    pub fn cancel_pending_paste(&mut self) {
        self.shared.paste_for = None;
        self.shared.paste_asked = false;
    }

    /// Reads what the window server sent, up to the first thing the application must see: it
    /// answers each event before later input is applied, so text typed after Enter can't land
    /// in the field that Enter just submitted.
    fn pump(&mut self) -> Result<(), BackendError> {
        for _ in 0..BATCH {
            if !self.shared.events.is_empty() {
                return Ok(());
            }
            let Some(event) = self.backend.poll()? else {
                return Ok(());
            };
            match event {
                BackendEvent::TextEdit(edit) => self.text_edit(edit)?,
                BackendEvent::Input(input) => {
                    if matches!(input, Input::Pointer { down: true, .. }) {
                        self.panel_requested = true;
                    }
                    self.since_frame = self.since_frame.saturating_add(1);
                    self.input(input);
                }
                BackendEvent::Text(text) => {
                    self.since_frame = self.since_frame.saturating_add(1);
                    self.text(&text);
                }
                BackendEvent::Preedit(preedit) => {
                    self.since_frame = self.since_frame.saturating_add(1);
                    self.preedit(&preedit);
                }
                BackendEvent::Focus(focused) => {
                    if !focused {
                        self.cancel_pointer();
                        // Its release may go to another window.
                        self.shared.shift_held = false;
                    }
                    self.quiet_tip();
                    self.shared.window_focused = focused;
                    self.shared.events.push_back(Event::WindowFocus(focused));
                    if let Some(focus) = self.shared.focus {
                        let event = if focused {
                            InputEvent::FocusIn
                        } else {
                            InputEvent::FocusOut
                        };
                        dispatch(&mut self.tree, &mut self.shared, focus, &event);
                    }
                }
                BackendEvent::CloseRequested => self.shared.events.push_back(Event::CloseRequested),
                BackendEvent::Resize { width, height } => self.resize(width, height)?,
                BackendEvent::Rescale {
                    scale,
                    width,
                    height,
                } => self.set_scale(scale, width, height)?,
                BackendEvent::Clipboard => self.paste_arrived(),
                BackendEvent::PopupPlaced { placed, room } => self.popup_placed(placed, room),
                BackendEvent::PopupRefused => self.popup_refused(),
                BackendEvent::PopupDismissed => {
                    self.popup = None;
                    self.close_overlay();
                }
                BackendEvent::Woken => self.shared.events.push_back(Event::Woken),
                BackendEvent::Ready(source) => self.shared.events.push_back(Event::Ready(source)),
            }
        }
        Ok(())
    }

    /// When this window next has something to do by itself, for a program waiting on several.
    pub fn next_timer(&self) -> Option<u64> {
        self.tree
            .nodes
            .iter()
            .filter(|n| n.live)
            .filter_map(|n| n.timer)
            .chain(self.tip_at)
            .chain(self.tip.as_ref().map(|t| t.until))
            .chain(
                self.dialogs
                    .iter()
                    .filter_map(|held| held.window.next_timer()),
            )
            .min()
    }

    /// The window of the dialog or alert opened last over this one that's still open, for tests.
    pub fn dialog_window(&mut self) -> Option<&mut Ui<B>> {
        self.dialogs.last_mut().map(|held| &mut held.window)
    }

    /// The tooltip showing now, for tests.
    pub fn tooltip(&self) -> Option<&str> {
        self.tip.as_ref().map(|t| t.text.as_str())
    }

    fn hide_tip(&mut self) {
        if let Some(tip) = self.tip.take() {
            self.shared.add_damage(tip.rect);
        }
    }

    /// The user did something: no tooltip, until the pointer goes to another control and rests.
    fn quiet_tip(&mut self) {
        self.tip_at = None;
        self.hide_tip();
    }

    /// What's under this point that has something to say.
    fn hover_at(&self, x: i32, y: i32) -> Option<Hover> {
        let index = hit(&self.tree, self.root, x, y)?;
        let node = &self.tree.nodes[index as usize];
        let widget = node.widget.as_ref()?;
        let (ox, oy) = self.tree.origin(index);
        let whole = Rect::new(0, 0, node.rect.w, node.rect.h);
        let (text, part) = widget
            .tooltip_at(x.saturating_sub(ox), y.saturating_sub(oy))
            .or_else(|| widget.tooltip().map(|text| (text, whole)))?;
        Some(Hover {
            id: self.tree.any_id(index),
            text: String::from(text),
            part,
        })
    }

    /// Notes what the pointer is over now. A tooltip belongs to one control, or one part of it.
    fn track_hover(&mut self, x: i32, y: i32) {
        let over = if self.shared.overlay.is_none() && self.shared.capture.is_none() {
            self.hover_at(x, y)
        } else {
            None
        };
        if over != self.hover {
            self.tip_at = over
                .as_ref()
                .map(|_| self.backend.now().saturating_add(TIP_DELAY));
            self.hover = over;
            self.hide_tip();
        }
    }

    fn fire_tip(&mut self) {
        let now = self.shared.now;
        if self.tip.as_ref().is_some_and(|t| t.until <= now) {
            self.hide_tip();
        }
        if self.tip_at.is_some_and(|at| at <= now) {
            self.tip_at = None;
            self.show_tip();
        }
    }

    fn show_tip(&mut self) {
        if self.shared.overlay.is_some() {
            return;
        }
        // As things are now, since they may have changed while the pointer rested.
        let Some(hover) = self.hover_at(self.pointer.0, self.pointer.1) else {
            return;
        };
        let text = String::from(clean::display(&hover.text));
        let scale = self.shared.scale;
        let rtl = self.shared.intl.direction() == oscar_intl::Dir::Rtl;
        let style = oscar_text::Style {
            size: scale.text_size(self.shared.theme.text_size),
            locale: Some(&self.shared.language),
            direction: if rtl {
                oscar_text::Direction::Rtl
            } else {
                oscar_text::Direction::Ltr
            },
            ..oscar_text::Style::default()
        };
        let layout = self.shared.text.layout(&text, &style, None);
        let width = scale.logical(layout.width()) + TIP_PAD_X * 2;
        let height = scale.logical(layout.height()) + TIP_PAD_Y * 2;
        // Below the control or the part of it, and from its starting side, kept on screen.
        let (x, y) = self.tree.origin(hover.id.index);
        let (x, y) = (x + hover.part.x, y + hover.part.y);
        let control = hover.part;
        let below = y + control.h as i32 + 2;
        let tip_y = if below + height as i32 <= self.height as i32 {
            below
        } else {
            (y - height as i32 - 2).max(0)
        };
        let wanted = if rtl {
            x + control.w as i32 - width as i32
        } else {
            x
        };
        let tip_x = wanted.clamp(0, (self.width as i32 - width as i32).max(0));
        let rect = Rect::new(tip_x, tip_y, width, height);
        self.shared.add_damage(rect);
        self.tip = Some(Tip {
            text,
            layout,
            rect,
            until: self.shared.now.saturating_add(TIP_HOLD),
        });
    }

    /// Draws the tooltip over everything, in physical pixels, within what's being repainted.
    fn paint_tip(&mut self, clip: Rect) {
        let Some(tip) = &self.tip else {
            return;
        };
        let scale = self.shared.scale;
        let area = scale.rect(tip.rect);
        let clip = clip.intersect(area);
        if clip.w == 0 || clip.h == 0 {
            return;
        }
        let (w, h) = (tip.rect.w, tip.rect.h);
        let mut cx = PaintCx {
            canvas: &mut self.canvas,
            text: &mut self.shared.text,
            theme: &self.shared.theme,
            scale,
            at: (tip.rect.x, tip.rect.y),
            offset: (0, 0),
            clip,
            width: w,
            height: h,
            focused: false,
            window_focused: self.shared.window_focused,
            enabled: true,
            timer: None,
        };
        let (fill, ink) = (cx.theme().tooltip, cx.theme().ink);
        cx.fill(Rect::new(0, 0, w, h), fill);
        cx.outline(Rect::new(0, 0, w, h), ink);
        cx.text(&tip.layout, TIP_PAD_X as i32, TIP_PAD_Y as i32, ink);
    }

    fn fire_timers(&mut self) {
        self.fire_tip();
        let now = self.shared.now;
        for index in 0..self.tree.nodes.len() {
            let node = &mut self.tree.nodes[index];
            if node.live && node.timer.is_some_and(|t| t <= now) {
                node.timer = None;
                let Some(mut widget) = node.widget.take() else {
                    continue;
                };
                let mut cx = Cx {
                    tree: &mut self.tree,
                    shared: &mut self.shared,
                    node: index as u32,
                };
                widget.timer(&mut cx);
                self.tree.nodes[index].widget = Some(widget);
            }
        }
    }

    /// Sets the window's title. The caller formats it in the user's language, and any text will do: it's drawn here as all
    /// text is, cut to fit the title bar, and the window server shows the result.
    pub fn set_title(&mut self, title: &str) -> Result<(), BackendError> {
        if self.title.text != title {
            self.title.text = String::from(title);
            self.send_title()?;
        }
        Ok(())
    }

    /// The most room the title can have in its tab, which takes up to half the window.
    fn title_room(&self) -> u32 {
        (self.canvas.width() / 2)
            .saturating_sub(TITLE_TAB_PAD)
            .clamp(1, MAX_TITLE_MASK_WIDTH)
    }

    fn send_title(&mut self) -> Result<(), BackendError> {
        let room = self.title_room();
        // Far more than fits, and it limits the cost of what a program can pass.
        let end = clean::snap_to_grapheme(&self.title.text, MAX_TITLE);
        let shown = clean::block(&self.title.text[..end]);
        let direction = match self.shared.intl.direction() {
            Dir::Ltr => Direction::Ltr,
            Dir::Rtl => Direction::Rtl,
        };
        // In physical pixels, as the title bar is whatever the window's scale.
        let style = Style {
            size: self.shared.theme.text_size,
            locale: Some(&self.shared.language),
            direction,
            ..Style::default()
        };
        let text = &mut self.shared.text;
        let (layout, cut) = text.layout_truncated(&shown, &style, room, Truncate::End);
        let width = layout.width().min(room);
        let height = layout.height().min(MAX_TITLE_MASK_HEIGHT);
        let plain = plain_title(&self.title.text);
        self.title.width = width;
        self.title.cut = cut;
        if plain.is_empty() || width == 0 || height == 0 {
            return self.backend.set_title(&plain);
        }
        let mut coverage = vec![0u8; width as usize * height as usize];
        // A font taller than the bar loses as much off the top as the bottom.
        let top = (height as i32 - layout.height() as i32) / 2;
        text.paint(&layout, 0, top, |glyph| {
            for row in 0..glyph.height as i32 {
                let y = glyph.y + row;
                if y < 0 || y >= height as i32 {
                    continue;
                }
                for column in 0..glyph.width as i32 {
                    let x = glyph.x + column;
                    if x < 0 || x >= width as i32 {
                        continue;
                    }
                    let alpha = glyph.coverage
                        [row as usize * glyph.width as usize + column as usize]
                        as u32;
                    let pixel = &mut coverage[y as usize * width as usize + x as usize];
                    *pixel = (alpha + *pixel as u32 * (255 - alpha) / 255) as u8;
                }
            }
        });
        self.backend
            .set_title_mask(&plain, width, height, &coverage)
    }

    /// What a copy or cut in this window last put here.
    pub fn clipboard(&self) -> &str {
        &self.shared.clipboard
    }

    /// Starts over at a new size: everything is laid out and painted again.
    fn resize(&mut self, width: u32, height: u32) -> Result<(), BackendError> {
        self.canvas = Canvas::new(width, height).map_err(|_| BackendError::Protocol)?;
        let scale = self.shared.scale;
        (self.width, self.height) = (scale.window(width), scale.window(height));
        self.tip = None;
        self.tip_at = None;
        self.shared.close_overlay = self.shared.overlay.is_some();
        self.shared.needs_layout = true;
        self.shared.damage.clear();
        self.window_damage.clear();
        self.shared
            .add_damage(Rect::new(0, 0, self.width, self.height));
        self.shared.events.push_back(Event::Resized {
            width: self.width,
            height: self.height,
        });
        if self.title.cut || self.title.width > self.title_room() {
            self.send_title()?;
        }
        Ok(())
    }

    /// Puts the window at another scale, with this size in physical pixels, as when it moves to a screen of another
    /// density or the user changes the display's scale. A backend says so with `BackendEvent::Rescale`, which comes here.
    /// Everything is shaped, laid out and painted again at the new scale, so the window looks as one opened at it would;
    /// what the user made, such as text, a selection or how far a view is scrolled, stays. An open popup or tooltip
    /// closes, and what's being composed is kept as typed. The program hears `Event::Resized` with the logical size.
    pub fn set_scale(&mut self, scale: Scale, width: u32, height: u32) -> Result<(), BackendError> {
        if scale == self.shared.scale {
            return self.resize(width, height);
        }
        self.close_overlay();
        self.tip = None;
        self.tip_at = None;
        self.shared.scale = scale;
        for index in 0..self.tree.nodes.len() {
            if !self.tree.nodes[index].live {
                continue;
            }
            let Some(mut widget) = self.tree.nodes[index].widget.take() else {
                continue;
            };
            let mut cx = Cx {
                tree: &mut self.tree,
                shared: &mut self.shared,
                node: index as u32,
            };
            widget.rescale(&mut cx);
            self.tree.nodes[index].widget = Some(widget);
        }
        // The input method hears about the caret again, at its new place.
        self.edit_state = None;
        self.text_state = TextState::default();
        // Every control gets measured again, at the new scale, not from what was measured at the old.
        self.tree.forget_measures();
        self.resize(width, height)
    }

    /// Lets the user resize the window, down to this logical size. Fixed until a program says this.
    pub fn set_resizable(&mut self, min_width: u32, min_height: u32) -> Result<(), BackendError> {
        let scale = self.shared.scale;
        self.backend
            .set_resizable(scale.size(min_width), scale.size(min_height))
    }

    /// Lays out and paints what changed, if the previous frame was taken. Changes wait and
    /// coalesce until it has been.
    pub fn frame(&mut self) -> Result<(), BackendError> {
        self.since_frame = 0;
        if self.shared.needs_layout {
            self.layout();
        }
        self.reveal_input();
        if self.shared.needs_layout {
            self.layout();
        }
        self.send_text_state()?;
        self.sync_text_input()?;
        self.settle_overlay();
        if self.cursor != self.sent_cursor {
            self.sent_cursor = self.cursor;
            self.backend.set_cursor(self.cursor)?;
        }
        if matches!(self.popup, Some(PopupSurface::Placed { .. }))
            && self.cursor != self.popup_cursor
        {
            self.popup_cursor = self.cursor;
            self.backend.set_popup_cursor(self.cursor)?;
        }
        self.sort_damage();
        // The window first, as what a popup leaves out of its rectangle shows it.
        self.present_window()?;
        self.present_popup()
    }

    fn present_window(&mut self) -> Result<(), BackendError> {
        if self.window_damage.is_empty() || !self.backend.can_present() {
            return Ok(());
        }
        let damage = core::mem::take(&mut self.window_damage);
        let scale = self.shared.scale;
        let mut physical = Vec::with_capacity(damage.len());
        for rect in &damage {
            // A fractional scale's last logical pixel can reach past the window's edge.
            let clip = scale.rect(*rect).intersect(self.canvas.bounds());
            physical.push(clip);
            self.paint_node(self.root, (0, 0), (0, 0), clip, true);
            if let Some(overlay) = self.shared.overlay.filter(|_| self.popup.is_none()) {
                self.paint_node(overlay, (0, 0), (0, 0), clip, true);
            }
            self.paint_tip(clip);
        }
        self.backend
            .present(self.canvas.pixels(), self.canvas.width(), &physical)
    }

    /// Hands what changed to what shows it: the window, and a popup on its own surface, which can overlap.
    fn sort_damage(&mut self) {
        let bounds = Rect::new(0, 0, self.width, self.height);
        let popup = self
            .shared
            .overlay
            .map(|index| self.tree.nodes[index as usize].rect);
        for rect in core::mem::take(&mut self.shared.damage) {
            merge_damage(&mut self.window_damage, rect.intersect(bounds));
            if let (Some(PopupSurface::Placed { damage, .. }), Some(popup)) =
                (&mut self.popup, popup)
            {
                merge_damage(damage, rect.intersect(popup));
            }
        }
    }

    /// Paints and presents a popup on its own surface, if it changed and its last frame was taken.
    fn present_popup(&mut self) -> Result<(), BackendError> {
        let Some(overlay) = self.shared.overlay else {
            return Ok(());
        };
        let ready =
            matches!(&self.popup, Some(PopupSurface::Placed { damage, .. }) if !damage.is_empty());
        if !ready || !self.backend.popup_can_present() {
            return Ok(());
        }
        let Some(PopupSurface::Placed { mut canvas, damage }) = self.popup.take() else {
            return Ok(());
        };
        let scale = self.shared.scale;
        let rect = self.tree.nodes[overlay as usize].rect;
        let origin = (-scale.position(rect.x), -scale.position(rect.y));
        let face = self.shared.theme.face;
        // Painting goes to `self.canvas`, so the popup's takes its place for now.
        core::mem::swap(&mut self.canvas, &mut canvas);
        let window = &canvas;
        let mut physical = Vec::with_capacity(damage.len());
        for part in &damage {
            let placed = scale.rect(*part);
            let clip = Rect::new(placed.x + origin.0, placed.y + origin.1, placed.w, placed.h)
                .intersect(self.canvas.bounds());
            physical.push(clip);
            // What a popup leaves out of its rectangle, as between a menu and its submenu, looks like it isn't there:
            // the window, as far as the window goes.
            self.canvas.fill(clip, face);
            copy_from_window(&mut self.canvas, window, origin, clip);
            self.paint_node(overlay, (0, 0), origin, clip, true);
        }
        core::mem::swap(&mut self.canvas, &mut canvas);
        let result = self
            .backend
            .present_popup(canvas.pixels(), canvas.width(), &physical);
        self.popup = Some(PopupSurface::Placed {
            canvas,
            damage: Vec::new(),
        });
        result
    }

    /// Tells the backend what the focused control wants from the keyboard, if that's changed. An open popup takes the
    /// keyboard, so nothing is composed under it.
    fn send_text_state(&mut self) -> Result<(), BackendError> {
        let popup = self.shared.overlay.is_some() || self.shared.open_overlay.is_some();
        let wanted = self.shared.focus.filter(|_| !popup).and_then(|focus| {
            let input = self.tree.nodes[focus as usize]
                .widget
                .as_ref()?
                .text_input()?;
            Some((focus, input))
        });
        let state = wanted.map_or(TextState::default(), |(focus, input)| {
            let (x, y) = self.tree.origin(focus);
            let caret = input.caret;
            TextState {
                enabled: true,
                content_type: input.content_type,
                caret_rect: self.shared.scale.rect(Rect::new(
                    x.saturating_add(caret.x),
                    y.saturating_add(caret.y),
                    caret.w,
                    caret.h,
                )),
            }
        });
        // Off and on again ends what the input method thinks is being composed.
        if core::mem::take(&mut self.shared.composition_ended) && self.text_state.enabled {
            self.text_state = TextState::default();
            self.backend.set_text_state(self.text_state)?;
        }
        if state != self.text_state {
            self.text_state = state;
            self.backend.set_text_state(state)?;
        }
        Ok(())
    }

    fn layout(&mut self) {
        let proposal = Proposal {
            width: Some(self.width),
            height: Some(self.height),
        };
        for _ in 0..LAYOUT_ROUNDS {
            self.shared.needs_layout = false;
            measure_node(&mut self.tree, &mut self.shared, self.root, proposal);
            arrange_node(
                &mut self.tree,
                &mut self.shared,
                self.root,
                Rect::new(0, 0, self.width, self.height),
            );
            self.tell_laid_out();
            if !self.shared.needs_layout {
                break;
            }
        }
        self.settle_focus();
        self.track_cursor();
    }

    fn tell_laid_out(&mut self) {
        for index in 0..self.tree.nodes.len() {
            let node = &mut self.tree.nodes[index];
            if !node.live {
                continue;
            }
            let Some(mut widget) = node.widget.take() else {
                continue;
            };
            let mut cx = Cx {
                tree: &mut self.tree,
                shared: &mut self.shared,
                node: index as u32,
            };
            widget.laid_out(&mut cx);
            self.tree.nodes[index].widget = Some(widget);
        }
    }

    /// When what has focus is hidden or disabled, focus goes to the first control that can take
    /// it in what's around, so that the keyboard never works something the user can't see.
    fn settle_focus(&mut self) {
        if let Some(focus) = self.shared.focus
            && !focusable(&self.tree, focus)
        {
            let heir = heir_of(&self.tree, focus);
            set_focus(&mut self.tree, &mut self.shared, heir);
        }
    }

    /// Paints a control and its children, parents first, within `clip` in physical pixels. `parent` is the logical
    /// corner of what holds it, and `offset` is added to every physical position, as a popup's canvas needs. A control
    /// is enabled only if everything around it is.
    fn paint_node(
        &mut self,
        index: u32,
        parent: (i32, i32),
        offset: (i32, i32),
        clip: Rect,
        around_enabled: bool,
    ) {
        let node = &self.tree.nodes[index as usize];
        let scale = self.shared.scale;
        let at = (
            parent.0.saturating_add(node.rect.x),
            parent.1.saturating_add(node.rect.y),
        );
        let placed = scale.rect(Rect::new(at.0, at.1, node.rect.w, node.rect.h));
        let area = Rect::new(placed.x + offset.0, placed.y + offset.1, placed.w, placed.h);
        let clip = clip.intersect(area);
        if clip.w == 0 || clip.h == 0 {
            return;
        }
        let Some(widget) = node.widget.as_deref() else {
            return;
        };
        let enabled = around_enabled && node.enabled;
        let mut cx = PaintCx {
            canvas: &mut self.canvas,
            text: &mut self.shared.text,
            theme: &self.shared.theme,
            scale,
            at,
            offset,
            clip,
            width: node.rect.w,
            height: node.rect.h,
            focused: self.shared.focus == Some(index),
            window_focused: self.shared.window_focused,
            enabled,
            timer: None,
        };
        widget.paint(&mut cx);
        // One already waiting stands, so that a run of repaints can't keep putting it off.
        if let Some(after) = cx.timer {
            let now = self.shared.now;
            self.tree.nodes[index as usize]
                .timer
                .get_or_insert(now.saturating_add(after));
        }
        let count = self.tree.nodes[index as usize].children.len();
        for nth in 0..count {
            let child = self.tree.nodes[index as usize].children[nth];
            self.paint_node(child, at, offset, clip, enabled);
        }
    }

    /// Routes one input from the window server. Public so that tests and synthetic input
    /// follow the same path as real input.
    pub fn input(&mut self, input: Input) {
        self.last_input = self.backend.now();
        match input {
            Input::Pointer { x, y, down } => self.pointer(x, y, down),
            Input::Wheel { x, y, delta } => self.wheel(x, y, delta),
            Input::SecondaryPress { x, y } => self.secondary(x, y),
            Input::Key {
                usage,
                logical,
                state,
                mods,
            } => self.key(usage, logical, state, mods),
            Input::Touch {
                phase: oscar_desktop::protocol::TouchPhase::Cancel,
                ..
            } => self.cancel_pointer(),
            Input::Touch { .. }
            | Input::TouchFrame { .. }
            | Input::SeatKey { .. }
            | Input::SecondaryRelease { .. }
            | Input::KeyboardState { .. }
            | Input::Gamepad { .. } => {}
        }
    }

    /// Routes text the user typed. Public so that tests and synthetic input follow the same path as real input. A key
    /// that typed it may have been taken already, by a popup.
    pub fn text(&mut self, text: &str) {
        self.quiet_tip();
        let typed = self.typed.take();
        let typed_latin = self.typed_latin.take();
        if core::mem::take(&mut self.eat_text) || self.shared.overlay.is_some() {
            return;
        }
        let commands = self.shared.focus.is_some_and(|focus| {
            self.tree.nodes[focus as usize]
                .widget
                .as_ref()
                .is_some_and(|widget| widget.takes_commands())
        });
        let mut latin = [0; 4];
        let text = match typed_latin {
            Some(Key::Character(c)) if commands => c.encode_utf8(&mut latin),
            _ => text,
        };
        // Text bubbles as keys do.
        let mut at = self.shared.focus;
        while let Some(index) = at {
            if dispatch_text(&mut self.tree, &mut self.shared, index, text) == Handled::Yes {
                self.settle_overlay();
                return;
            }
            at = self.tree.nodes[index as usize].parent;
        }
        if let Some((key, mods)) = typed {
            // A key a program uses for a command is the key, not the letter: on a layout
            // that isn't Latin the same physical key does the same thing, so what the
            // program is offered is the Latin letter on it. What was typed is kept for
            // `retype_in`, which is about typing.
            let key = typed_latin.unwrap_or(key);
            self.unhandled = Some((key, mods, String::from(text)));
            self.shared
                .events
                .push_back(Event::UnhandledKey { key, mods });
        }
        self.settle_overlay();
    }

    /// Routes what the user is composing, as `text` does, to what has focus.
    pub fn preedit(&mut self, preedit: &Preedit) {
        if let Some(focus) = self.shared.focus {
            dispatch(
                &mut self.tree,
                &mut self.shared,
                focus,
                &InputEvent::Preedit(preedit),
            );
        }
    }

    /// Types this as the window server delivers typing: for each scalar, its key's press, its text and the release.
    /// For tests and synthetic input.
    // One key per scalar is what's being imitated.
    #[allow(clippy::disallowed_methods)]
    pub fn type_text(&mut self, text: &str) {
        for scalar in text.chars() {
            let logical = Key::Character(scalar);
            self.input(Input::press(logical, Mods::default()));
            let mut one = [0; 4];
            self.text(scalar.encode_utf8(&mut one));
            self.input(Input::Key {
                usage: 0,
                logical,
                state: KeyState::Release,
                mods: Mods::default(),
            });
        }
    }

    /// Gives focus to this control, or the first one in it that can take it, as Tab would. Says whether one could.
    pub fn focus_first_within(&mut self, id: impl Into<AnyId>) -> bool {
        let id = id.into();
        if !self.tree.valid(id) {
            return false;
        }
        if self.shared.needs_layout {
            self.layout();
        }
        let mut order = Vec::new();
        collect_focusable(&self.tree, id.index, &mut order);
        let Some(first) = order.first().copied() else {
            return false;
        };
        set_focus(&mut self.tree, &mut self.shared, Some(first));
        self.reveal(first);
        true
    }

    /// Whether the key of the event being answered is a repeat, as its `Event::UnhandledKey` doesn't say.
    pub fn key_repeat(&self) -> bool {
        self.shared.key_repeat
    }

    /// Gives this control focus and the key of the last `Event::UnhandledKey`, for a window where typing goes to one
    /// control wherever focus was left. If it had focus already, it's had its chance.
    pub fn retype_in(&mut self, id: impl Into<AnyId>) {
        let id = id.into();
        if self.shared.focus == Some(id.index) && self.tree.valid(id) {
            return;
        }
        self.focus(id);
        match self.unhandled.take() {
            Some((_, _, text)) if !text.is_empty() => self.text(&text),
            Some((key, mods, _)) => self.input(Input::press(key, mods)),
            None => {}
        }
    }

    /// Removes the popup if one asked to close, and shows one that asked to open.
    fn settle_overlay(&mut self) {
        if core::mem::take(&mut self.shared.close_overlay) {
            self.close_overlay();
        }
        if let Some((widget, anchor)) = self.shared.open_overlay.take() {
            if let Some(focus) = self.shared.focus {
                dispatch(
                    &mut self.tree,
                    &mut self.shared,
                    focus,
                    &InputEvent::EndComposition,
                );
            }
            // Asking again replaces a popup on its own surface, which needs no new input from the user, as when a
            // submenu opens under the pointer.
            if self.popup.is_some() {
                self.remove_overlay();
            } else {
                self.close_overlay();
            }
            let (index, _) = self.tree.insert(widget, None);
            self.shared.overlay = Some(index);
            self.overlay_anchor = anchor;
            self.opened_under = self.pointer_down.then_some(self.pointer);
            if !self.ask_for_popup(index, anchor) {
                if self.popup.take().is_some() {
                    let _ = self.backend.close_popup();
                }
                self.place_overlay(index, anchor);
            }
        }
    }

    /// Asks the backend for a surface for the popup, as big as it would like: only the window server knows what fits.
    /// False if it has to draw in the window.
    fn ask_for_popup(&mut self, index: u32, anchor: Rect) -> bool {
        let size = measure_node(&mut self.tree, &mut self.shared, index, Proposal::default());
        let asked = self.ask_backend(anchor, size);
        if asked {
            self.popup = Some(PopupSurface::Asked { widened: false });
        }
        asked
    }

    fn ask_backend(&mut self, anchor: Rect, size: Size) -> bool {
        let scale = self.shared.scale;
        let physical = scale.rect(anchor);
        // The window server cuts it down to the screen anyway, and it scrolls what's cut.
        let most = oscar_desktop::protocol::MAX_DIMENSION;
        let width = scale.size(size.width).clamp(1, most);
        let height = scale.size(size.height).clamp(1, most);
        matches!(self.backend.open_popup(physical, width, height), Ok(true))
    }

    /// The window server said where the popup goes, and maybe cut it down.
    fn popup_placed(&mut self, placed: Rect, room: Rect) {
        let Some(overlay) = self.shared.overlay else {
            return;
        };
        let scale = self.shared.scale;
        let logical = |r: Rect| {
            Rect::new(
                scale.point(r.x),
                scale.point(r.y),
                scale.window(r.w),
                scale.window(r.h),
            )
        };
        let rect = logical(placed);
        self.shared.popup_room = Some(logical(room));
        let proposal = Proposal {
            width: Some(rect.w),
            height: Some(rect.h),
        };
        let size = measure_node(&mut self.tree, &mut self.shared, overlay, proposal);
        // Cut down, a menu scrolls, and its scrollbar wants room. Only this once, in case that doesn't fit either.
        if size.width > rect.w
            && matches!(self.popup, Some(PopupSurface::Asked { widened: false }))
            && self.ask_backend(
                self.overlay_anchor,
                Size {
                    width: size.width,
                    height: rect.h,
                },
            )
        {
            self.popup = Some(PopupSurface::Asked { widened: true });
            return;
        }
        let Ok(canvas) = Canvas::new(placed.w, placed.h) else {
            let _ = self.backend.close_popup();
            self.popup_refused();
            return;
        };
        arrange_node(&mut self.tree, &mut self.shared, overlay, rect);
        self.popup = Some(PopupSurface::Placed {
            canvas,
            damage: vec![rect],
        });
        self.popup_cursor = Cursor::Arrow;
    }

    /// No surface, so it draws in the window after all.
    fn popup_refused(&mut self) {
        self.popup = None;
        if let Some(overlay) = self.shared.overlay {
            self.place_overlay(overlay, self.overlay_anchor);
        }
    }

    fn place_overlay(&mut self, index: u32, anchor: Rect) {
        self.shared.popup_room = None;
        let proposal = Proposal {
            width: Some(self.width),
            height: Some(self.height),
        };
        let size = measure_node(&mut self.tree, &mut self.shared, index, proposal);
        // Below the anchor, kept on screen; mirrored, it hangs from the anchor's far edge.
        let rtl = self.shared.intl.direction() == oscar_intl::Dir::Rtl;
        let wanted = if rtl {
            anchor.x + anchor.w as i32 - size.width as i32
        } else {
            anchor.x
        };
        let x = wanted.clamp(0, (self.width as i32 - size.width as i32).max(0));
        let below = anchor.y + anchor.h as i32;
        let y = if below + size.height as i32 <= self.height as i32 {
            below
        } else {
            (anchor.y - size.height as i32).max(0)
        };
        let rect = Rect::new(x, y, size.width, size.height);
        arrange_node(&mut self.tree, &mut self.shared, index, rect);
        self.shared.add_damage(rect);
    }

    fn close_overlay(&mut self) {
        if self.popup.take().is_some() {
            let _ = self.backend.close_popup();
        } else if let Some(index) = self.shared.overlay {
            self.shared.add_damage(self.tree.nodes[index as usize].rect);
        }
        self.remove_overlay();
    }

    fn remove_overlay(&mut self) {
        if let Some(index) = self.shared.overlay.take() {
            if self.shared.capture == Some(index) {
                self.shared.capture = None;
            }
            self.tree.remove(index);
            self.track_cursor();
        }
    }

    /// Routes the pointer to an open popup. True if nothing else should see this input.
    fn pointer_overlay(&mut self, x: i32, y: i32, moved: bool, down: bool, was_down: bool) -> bool {
        let Some(overlay) = self.shared.overlay else {
            return false;
        };
        let rect = self.tree.nodes[overlay as usize].rect;
        let (lx, ly) = (x.saturating_sub(rect.x), y.saturating_sub(rect.y));
        let inside = rect.contains(x, y);
        if down && !was_down && !inside {
            // A press outside closes the popup and goes no further, nor does its release.
            self.close_overlay();
            self.overlay_press = true;
            return true;
        }
        let event = if down && !was_down {
            Some(InputEvent::PointerDown {
                x: lx,
                y: ly,
                clicks: 1,
            })
        } else if !down && was_down {
            Some(InputEvent::PointerUp { x: lx, y: ly })
        } else if moved {
            Some(InputEvent::PointerMove { x: lx, y: ly })
        } else {
            None
        };
        let held = self.shared.capture == Some(overlay);
        if let Some(event) = event.filter(|_| inside || held) {
            dispatch(&mut self.tree, &mut self.shared, overlay, &event);
        }
        if !down && was_down && held {
            self.shared.capture = None;
        }
        self.settle_overlay();
        true
    }

    fn cancel_pointer(&mut self) {
        if let Some(target) = self.shared.capture.or(self.shared.overlay) {
            dispatch(
                &mut self.tree,
                &mut self.shared,
                target,
                &InputEvent::PointerCancel,
            );
        }
        self.shared.capture = None;
        self.pointer_down = false;
        self.overlay_press = false;
        self.last_click = None;
    }
    fn pointer(&mut self, x: i32, y: i32, down: bool) {
        self.route_pointer(x, y, down);
        self.track_cursor();
    }

    /// Notes what the pointer should look like, after the control under it has heard where it is. The backend hears
    /// with the next frame, and only if it changed.
    fn track_cursor(&mut self) {
        let (x, y) = self.pointer;
        let over = match self.shared.overlay {
            Some(overlay) => self
                .shared
                .capture
                .or_else(|| hit(&self.tree, overlay, x, y)),
            None => self
                .shared
                .capture
                .or_else(|| hit(&self.tree, self.root, x, y)),
        };
        self.cursor = over
            .and_then(|index| self.tree.nodes[index as usize].widget.as_ref())
            .map_or(Cursor::Arrow, |widget| widget.cursor());
    }

    fn route_pointer(&mut self, x: i32, y: i32, down: bool) {
        let scale = self.shared.scale;
        let (x, y) = (scale.point(x), scale.point(y));
        let was_down = core::mem::replace(&mut self.pointer_down, down);
        let moved = self.pointer != (x, y);
        self.pointer = (x, y);
        if down {
            self.quiet_tip();
        } else if moved {
            self.track_hover(x, y);
        }
        if let Some((press_x, press_y)) = self.opened_under {
            // A click isn't always still. Further than a click goes, the user is going somewhere.
            let near = (x - press_x).abs() <= CLICK_SLOP && (y - press_y).abs() <= CLICK_SLOP;
            if !near || !down {
                self.opened_under = None;
            }
            if near && !down && self.shared.overlay.is_some() {
                return;
            }
        }
        if self.pointer_overlay(x, y, moved, down, was_down) {
            return;
        }
        if core::mem::take(&mut self.overlay_press) && !down {
            return;
        }
        // A press goes to what's there now, not what was before the program last changed things.
        if down && !was_down && self.shared.needs_layout {
            self.layout();
        }
        let target = self
            .shared
            .capture
            .or_else(|| hit(&self.tree, self.root, x, y));
        let Some(target) = target else {
            return;
        };
        let (ox, oy) = self.tree.origin(target);
        let (lx, ly) = (x.saturating_sub(ox), y.saturating_sub(oy));
        if down && !was_down {
            let now = self.backend.now();
            let clicks = match self.last_click {
                Some((cx, cy, at, count))
                    if (cx - x).abs() <= CLICK_SLOP
                        && (cy - y).abs() <= CLICK_SLOP
                        && now.saturating_sub(at) <= DOUBLE_CLICK =>
                {
                    count % 3 + 1
                }
                _ => 1,
            };
            self.last_click = Some((x, y, now, clicks));
            // A press moves focus to the nearest control that can take it. Elsewhere, such as
            // on a label or a menu bar, focus stays where it was, so typing keeps working.
            let focus = focus_ancestor(&self.tree, target);
            if focus.is_some() && focus != self.shared.focus {
                set_focus(&mut self.tree, &mut self.shared, focus);
            }
            dispatch(
                &mut self.tree,
                &mut self.shared,
                target,
                &InputEvent::PointerDown {
                    x: lx,
                    y: ly,
                    clicks,
                },
            );
            self.settle_overlay();
        } else if !down && was_down {
            dispatch(
                &mut self.tree,
                &mut self.shared,
                target,
                &InputEvent::PointerUp { x: lx, y: ly },
            );
            self.shared.capture = None;
        } else if moved {
            dispatch(
                &mut self.tree,
                &mut self.shared,
                target,
                &InputEvent::PointerMove { x: lx, y: ly },
            );
        }
    }

    /// Offers the wheel to what the pointer is over, then what's around it.
    fn wheel(&mut self, x: i32, y: i32, delta: i32) {
        self.quiet_tip();
        let scale = self.shared.scale;
        let (x, y) = (scale.point(x), scale.point(y));
        // An open popup takes the wheel, or lets it go nowhere if the pointer's outside it.
        if let Some(overlay) = self.shared.overlay {
            if self.tree.nodes[overlay as usize].rect.contains(x, y) {
                dispatch(
                    &mut self.tree,
                    &mut self.shared,
                    overlay,
                    &InputEvent::Wheel { delta },
                );
            }
            return;
        }
        let mut at = hit(&self.tree, self.root, x, y);
        while let Some(index) = at {
            let event = InputEvent::Wheel { delta };
            if dispatch(&mut self.tree, &mut self.shared, index, &event) == Handled::Yes {
                return;
            }
            at = self.tree.nodes[index as usize].parent;
        }
        // What's under the pointer may have scrolled.
        self.track_cursor();
    }

    /// Offers the other button to what the pointer is over, then what's around it. It moves focus as
    /// a press does. An open popup closes, and the press goes no further.
    fn secondary(&mut self, x: i32, y: i32) {
        self.quiet_tip();
        if self.shared.overlay.is_some() {
            self.close_overlay();
            return;
        }
        if self.shared.needs_layout {
            self.layout();
        }
        let scale = self.shared.scale;
        let (x, y) = (scale.point(x), scale.point(y));
        let mut at = hit(&self.tree, self.root, x, y);
        if let Some(target) = at {
            let focus = focus_ancestor(&self.tree, target);
            if focus.is_some() && focus != self.shared.focus {
                set_focus(&mut self.tree, &mut self.shared, focus);
            }
        }
        while let Some(index) = at {
            let (ox, oy) = self.tree.origin(index);
            let event = InputEvent::SecondaryPress {
                x: x.saturating_sub(ox),
                y: y.saturating_sub(oy),
            };
            if dispatch(&mut self.tree, &mut self.shared, index, &event) == Handled::Yes {
                break;
            }
            at = self.tree.nodes[index as usize].parent;
        }
        self.settle_overlay();
    }

    /// Offers a key to what has focus, then what's around it.
    fn offer_key(&mut self, key: Key, mods: Mods) -> Handled {
        let mut at = self.shared.focus;
        while let Some(index) = at {
            let event = InputEvent::Key { key, mods };
            if dispatch(&mut self.tree, &mut self.shared, index, &event) == Handled::Yes {
                return Handled::Yes;
            }
            at = self.tree.nodes[index as usize].parent;
        }
        Handled::No
    }

    /// Offers an access letter to every control the user could use.
    fn offer_access_key(&mut self, c: char) -> Handled {
        let letter = access_letter(&self.shared.intl, c);
        let reachable = self
            .all()
            .into_iter()
            .filter(|index| usable(&self.tree, *index));
        for index in reachable.collect::<Vec<u32>>() {
            if access_key(&mut self.tree, &mut self.shared, index, letter) == Handled::Yes {
                return Handled::Yes;
            }
        }
        Handled::No
    }

    fn key(&mut self, usage: u8, key: Key, state: KeyState, mods: Mods) {
        // Shift's own key says whether it's down; any other says so in its modifiers.
        self.shared.shift_held = if key == Key::Shift { state != KeyState::Release } else { mods.has(Mods::SHIFT) };
        // Nothing here listens for a key coming up.
        if state == KeyState::Release {
            return;
        }
        self.quiet_tip();
        self.shared.key_repeat = state == KeyState::Repeat;
        self.typed = None;
        self.typed_latin = None;
        self.eat_text = false;
        let plain = !mods.shortcut() && !mods.has(Mods::ALT);
        let typing = plain && matches!(key, Key::Character(_));
        let latin = latin_fallback(usage, key, mods);
        // An open popup takes the keyboard, and what a key types goes nowhere.
        if let Some(overlay) = self.shared.overlay {
            self.eat_text = typing;
            let mut handled = dispatch(
                &mut self.tree,
                &mut self.shared,
                overlay,
                &InputEvent::Key { key, mods },
            );
            if let (Handled::No, Some(latin)) = (handled, latin) {
                let event = InputEvent::Key { key: latin, mods };
                handled = dispatch(&mut self.tree, &mut self.shared, overlay, &event);
            }
            if handled == Handled::No && key == Key::Escape {
                self.close_overlay();
            }
            self.settle_overlay();
            return;
        }
        if let (Key::Character(c), true) = (key, mods.has(Mods::ALT)) {
            let mut handled = self.offer_access_key(c);
            if let (Handled::No, Some(Key::Character(c))) = (handled, latin) {
                handled = self.offer_access_key(c);
            }
            if handled == Handled::Yes {
                self.settle_overlay();
                return;
            }
        }
        let wants_tab = self.shared.focus.is_some_and(|focus| {
            self.tree.nodes[focus as usize]
                .widget
                .as_ref()
                .is_some_and(|w| w.wants_tab())
        });
        // Ctrl-Tab gets the keyboard out of what keeps Tab for itself. Elsewhere it's the program's, as
        // a window with parts might move between them with it.
        if key == Key::Tab && wants_tab == mods.has(Mods::CTRL) {
            self.move_focus(mods.has(Mods::SHIFT));
            return;
        }
        // What a plain character types comes next, as text, and that's what a control wants of it.
        if typing {
            self.typed = Some((key, mods));
            self.typed_latin = latin;
            return;
        }
        // A shortcut looks for the logical key, then the Latin one on the same physical key.
        let latin = latin.filter(|_| !plain);
        let mut handled = self.offer_key(key, mods);
        if let (Handled::No, Some(latin)) = (handled, latin) {
            handled = self.offer_key(latin, mods);
        }
        if handled == Handled::No {
            let role = match key {
                Key::Enter => Some(DefaultRole::Default),
                Key::Escape => Some(DefaultRole::Cancel),
                _ => None,
            };
            if let Some(index) = role.and_then(|role| find_default(&self.tree, self.root, role)) {
                // A key held down does it once.
                if state == KeyState::Press {
                    self.invoke_index(index, &Action::Activate);
                }
                return;
            }
            let key = latin.unwrap_or(key);
            self.unhandled = Some((key, mods, String::new()));
            self.shared
                .events
                .push_back(Event::UnhandledKey { key, mods });
        }
        self.settle_overlay();
    }

    fn move_focus(&mut self, backward: bool) {
        if self.shared.needs_layout {
            self.layout();
        }
        let mut order = Vec::new();
        collect_focusable(&self.tree, self.root, &mut order);
        if order.is_empty() {
            return;
        }
        let at = self
            .shared
            .focus
            .and_then(|f| order.iter().position(|o| *o == f));
        let next = match (at, backward) {
            (Some(at), false) => (at + 1) % order.len(),
            (Some(at), true) => (at + order.len() - 1) % order.len(),
            (None, false) => 0,
            (None, true) => order.len() - 1,
        };
        set_focus(&mut self.tree, &mut self.shared, Some(order[next]));
        self.reveal(order[next]);
    }

    /// Scrolls what holds a control until it can be seen, as the keyboard shouldn't go somewhere out of sight.
    fn reveal(&mut self, index: u32) {
        let node = &self.tree.nodes[index as usize];
        let (mut y, height, mut at) = (node.rect.y, node.rect.h, node.parent);
        while let Some(parent) = at {
            let moved = self.tree.nodes[parent as usize]
                .widget
                .take()
                .map(|mut widget| {
                    let mut cx = Cx {
                        tree: &mut self.tree,
                        shared: &mut self.shared,
                        node: parent,
                    };
                    let moved = (widget.as_mut() as &mut dyn core::any::Any)
                        .downcast_mut::<Scroll>()
                        .map_or(0, |scroll| scroll.reveal(&mut cx, y, height));
                    self.tree.nodes[parent as usize].widget = Some(widget);
                    moved
                });
            let node = &self.tree.nodes[parent as usize];
            y = y + moved.unwrap_or(0) + node.rect.y;
            at = node.parent;
        }
        if self.shared.needs_layout {
            self.layout();
        }
    }

    fn reveal_input(&mut self) {
        if self.shared.capture.is_some() {
            return;
        }
        let Some(index) = self.shared.focus else {
            return;
        };
        let Some(state) = self.tree.nodes[index as usize]
            .widget
            .as_ref()
            .and_then(|w| w.text_snapshot())
        else {
            return;
        };
        let node = &self.tree.nodes[index as usize];
        let (mut y, height, mut at) = (
            node.rect.y + state.caret.y,
            state.caret.h.max(1),
            node.parent,
        );
        while let Some(parent) = at {
            let moved = self.tree.nodes[parent as usize]
                .widget
                .take()
                .map(|mut widget| {
                    let mut cx = Cx {
                        tree: &mut self.tree,
                        shared: &mut self.shared,
                        node: parent,
                    };
                    let moved = (widget.as_mut() as &mut dyn core::any::Any)
                        .downcast_mut::<Scroll>()
                        .map_or(0, |scroll| scroll.reveal(&mut cx, y, height));
                    self.tree.nodes[parent as usize].widget = Some(widget);
                    moved
                });
            let node = &self.tree.nodes[parent as usize];
            y = y + moved.unwrap_or(0) + node.rect.y;
            at = node.parent;
        }
    }
    /// Every control in the tree, in tab order.
    fn all(&self) -> Vec<u32> {
        let mut out = Vec::new();
        let mut pending = vec![self.root];
        pending.extend(self.shared.overlay);
        while let Some(index) = pending.pop() {
            out.push(index);
            pending.extend(self.tree.nodes[index as usize].children.iter().rev());
        }
        out
    }

    fn info_of(&self, index: u32) -> Option<Info> {
        let node = &self.tree.nodes[index as usize];
        let semantics = node.widget.as_ref()?.semantics();
        let (x, y) = self.tree.origin(index);
        let mut items = semantics.items;
        for item in &mut items {
            item.rect.x += x;
            item.rect.y += y;
        }
        Some(Info {
            id: self.tree.any_id(index),
            role: semantics.role,
            name: semantics.name,
            value: semantics.value,
            state: semantics.state,
            items,
            enabled: enabled_all_around(&self.tree, index),
            focused: self.shared.focus == Some(index),
            shown: shown_all_around(&self.tree, index),
            rect: Rect::new(x, y, node.rect.w, node.rect.h),
        })
    }

    /// A description of every control, for tests. Lays out first.
    pub fn describe(&mut self) -> Vec<Info> {
        if self.shared.needs_layout {
            self.layout();
        }
        self.all()
            .into_iter()
            .filter_map(|index| self.info_of(index))
            .collect()
    }

    /// The first control showing with this role and name, ignoring the marks that isolate values.
    pub fn find(&mut self, role: Role, name: &str) -> Option<Info> {
        self.describe().into_iter().find(|info| {
            info.shown
                && info.role == role
                && info.name.replace(['\u{2068}', '\u{2069}'], "") == name
        })
    }

    /// Performs an action as assistive technology or a test would, on a control the user could use.
    pub fn invoke(&mut self, id: AnyId, action: Action) {
        if self.shared.needs_layout {
            self.layout();
        }
        if self.tree.valid(id) && usable(&self.tree, id.index) {
            self.invoke_index(id.index, &action);
            self.settle_overlay();
        }
    }

    fn invoke_index(&mut self, index: u32, action: &Action) {
        let Some(mut widget) = self.tree.nodes[index as usize].widget.take() else {
            return;
        };
        let mut cx = Cx {
            tree: &mut self.tree,
            shared: &mut self.shared,
            node: index,
        };
        widget.action(&mut cx, action);
        self.tree.nodes[index as usize].widget = Some(widget);
    }

    /// True when nothing is waiting to be laid out or painted.
    pub fn is_clean(&self) -> bool {
        !self.shared.needs_layout
            && self.shared.damage.is_empty()
            && self.window_damage.is_empty()
            && !matches!(&self.popup, Some(PopupSurface::Placed { damage, .. }) if !damage.is_empty())
    }

    /// For tests: a control's name and text as a debug string.
    pub fn summary(&mut self) -> String {
        let mut out = String::new();
        for info in self.describe() {
            if !info.name.is_empty() || !info.value.is_empty() {
                out.push_str(&alloc::format!(
                    "{:?} {:?} {:?}\n",
                    info.role,
                    info.name,
                    info.value
                ));
            }
            for item in &info.items {
                out.push_str(&alloc::format!(
                    "{:?} {:?} {:?}\n",
                    item.role,
                    item.name,
                    item.value
                ));
            }
        }
        out
    }
}

/// Copies part of a popup's rectangle from the window it's over. `origin` is the window's corner on the popup.
fn copy_from_window(popup: &mut Canvas, window: &Canvas, origin: (i32, i32), part: Rect) {
    let on_window =
        Rect::new(part.x - origin.0, part.y - origin.1, part.w, part.h).intersect(window.bounds());
    let (popup_width, window_width, wide) = (
        popup.width() as usize,
        window.width() as usize,
        on_window.w as usize,
    );
    for row in 0..on_window.h as i32 {
        let y = on_window.y + row;
        let from = y as usize * window_width + on_window.x as usize;
        let to = (y + origin.1) as usize * popup_width + (on_window.x + origin.0) as usize;
        popup.pixels_mut()[to..to + wide].copy_from_slice(&window.pixels()[from..from + wide]);
    }
}

/// The title as the window server keeps it, for window lists and tests: no isolation marks, which only say how to draw
/// it, nothing the protocol refuses, and whole graphemes up to its limit.
#[allow(clippy::disallowed_methods)] // Marks and controls are single scalars.
fn plain_title(title: &str) -> String {
    let text: String = title
        .chars()
        .filter(|c| !matches!(*c, FSI | PDI))
        .map(|c| if c.is_control() { '\u{FFFD}' } else { c })
        .collect();
    let end = clean::snap_to_grapheme(&text, MAX_TITLE);
    String::from(&text[..end])
}

/// Whether a node has room, and wasn't hidden. The root and a popup stand alone, and have what
/// they're given.
fn has_room(node: &tree::Node) -> bool {
    node.visible && (node.parent.is_none() || (node.rect.w != 0 && node.rect.h != 0))
}

fn enabled_all_around(tree: &Tree, mut index: u32) -> bool {
    loop {
        let node = &tree.nodes[index as usize];
        if !node.enabled {
            return false;
        }
        match node.parent {
            Some(parent) => index = parent,
            None => return true,
        }
    }
}

pub(crate) fn shown_all_around(tree: &Tree, mut index: u32) -> bool {
    loop {
        let node = &tree.nodes[index as usize];
        if !has_room(node) {
            return false;
        }
        match node.parent {
            Some(parent) => index = parent,
            None => return true,
        }
    }
}

/// Whether the user could use this control: it's showing and enabled, as is all around it.
fn usable(tree: &Tree, index: u32) -> bool {
    enabled_all_around(tree, index) && shown_all_around(tree, index)
}

/// One thread's wait over several windows that wake the same notification, as those from [`Ui::open_child`] and
/// `WindowBackend::open_another` do. Windows take turns, so that one busy window can't starve another. The program's
/// main window goes first: what wakes it from outside, such as a waker or a watched channel, is reported there.
#[derive(Default)]
pub struct AnyWindow {
    next: usize,
}
impl AnyWindow {
    pub fn new() -> Self {
        Self::default()
    }

    /// The next event from any of these windows, and which it came from, doing their layout,
    /// painting and input routing meanwhile. Sleeps only when none has anything, until `deadline`,
    /// which is reported as `Event::Timeout` from the first. An error says which window it was.
    pub fn wait<B: Backend>(
        &mut self,
        windows: &mut [&mut Ui<B>],
        deadline: u64,
    ) -> Result<(usize, Event), (usize, BackendError)> {
        let count = windows.len();
        if count == 0 {
            return Ok((0, Event::Timeout));
        }
        loop {
            for step in 0..count {
                let at = (self.next + step) % count;
                let now = windows[at].backend.now();
                match windows[at].wait(now) {
                    Ok(Event::Timeout) => {}
                    Ok(event) => {
                        self.next = (at + 1) % count;
                        return Ok((at, event));
                    }
                    Err(error) => return Err((at, error)),
                }
            }
            if windows[0].backend.now() >= deadline {
                return Ok((0, Event::Timeout));
            }
            let next = windows
                .iter()
                .filter_map(|w| w.next_timer())
                .fold(deadline, u64::min);
            windows[0].backend.wait(next).map_err(|error| (0, error))?;
        }
    }
}

fn focusable(tree: &Tree, index: u32) -> bool {
    usable(tree, index)
        && tree.nodes[index as usize]
            .widget
            .as_ref()
            .is_some_and(|w| w.focusable())
}

fn tab_only(tree: &Tree, index: u32) -> bool {
    tree.nodes[index as usize]
        .widget
        .as_ref()
        .is_some_and(|w| w.tab_only())
}

/// The first control that can take focus in what's nearest around this one.
fn heir_of(tree: &Tree, index: u32) -> Option<u32> {
    let mut at = tree.nodes[index as usize].parent;
    while let Some(index) = at {
        let mut order = Vec::new();
        if usable(tree, index) {
            collect_focusable(tree, index, &mut order);
        }
        if let Some(first) = order.iter().find(|o| !tab_only(tree, **o)) {
            return Some(*first);
        }
        at = tree.nodes[index as usize].parent;
    }
    None
}

fn focus_ancestor(tree: &Tree, mut index: u32) -> Option<u32> {
    loop {
        if focusable(tree, index) && !tab_only(tree, index) {
            return Some(index);
        }
        index = tree.nodes[index as usize].parent?;
    }
}

fn collect_focusable(tree: &Tree, index: u32, out: &mut Vec<u32>) {
    let node = &tree.nodes[index as usize];
    // A control with no room, such as a stack's hidden page, can't take focus.
    if !node.enabled || !has_room(node) {
        return;
    }
    if focusable(tree, index) {
        out.push(index);
    }
    for child in &node.children {
        collect_focusable(tree, *child, out);
    }
}

fn find_default(tree: &Tree, index: u32, role: DefaultRole) -> Option<u32> {
    let node = &tree.nodes[index as usize];
    // Nothing disabled or hidden answers, nor anything inside it.
    if !node.enabled || !has_room(node) {
        return None;
    }
    if node
        .widget
        .as_ref()
        .is_some_and(|w| w.default_role() == role || w.default_role() == DefaultRole::Both)
    {
        return Some(index);
    }
    node.children
        .iter()
        .find_map(|child| find_default(tree, *child, role))
}

fn hit(tree: &Tree, index: u32, x: i32, y: i32) -> Option<u32> {
    let node = &tree.nodes[index as usize];
    let (lx, ly) = (x.saturating_sub(node.rect.x), y.saturating_sub(node.rect.y));
    if lx < 0 || ly < 0 || lx as u32 >= node.rect.w || ly as u32 >= node.rect.h || !node.enabled {
        return None;
    }
    // Later children draw on top.
    for child in node.children.iter().rev() {
        if let Some(found) = hit(tree, *child, lx, ly) {
            return Some(found);
        }
    }
    Some(index)
}

pub(crate) fn dispatch(
    tree: &mut Tree,
    shared: &mut Shared,
    index: u32,
    event: &InputEvent,
) -> Handled {
    let Some(mut widget) = tree
        .nodes
        .get_mut(index as usize)
        .and_then(|n| n.widget.take())
    else {
        return Handled::No;
    };
    let mut cx = Cx {
        tree,
        shared,
        node: index,
    };
    let handled = match event {
        InputEvent::TextEdit(command) => widget.edit_text_input(&mut cx, command),
        _ => widget.event(&mut cx, event),
    };
    if tree.nodes[index as usize].live {
        tree.nodes[index as usize].widget = Some(widget);
    }
    handled
}

fn access_key(tree: &mut Tree, shared: &mut Shared, index: u32, letter: char) -> Handled {
    if !tree.nodes[index as usize].enabled {
        return Handled::No;
    }
    let Some(mut widget) = tree.nodes[index as usize].widget.take() else {
        return Handled::No;
    };
    let mut cx = Cx {
        tree,
        shared,
        node: index,
    };
    let handled = widget.access_key(&mut cx, letter);
    tree.nodes[index as usize].widget = Some(widget);
    handled
}

fn dispatch_text(tree: &mut Tree, shared: &mut Shared, index: u32, text: &str) -> Handled {
    dispatch(tree, shared, index, &InputEvent::Text(text))
}

pub(crate) fn set_focus(tree: &mut Tree, shared: &mut Shared, focus: Option<u32>) {
    let previous = core::mem::replace(&mut shared.focus, focus);
    if previous == focus {
        return;
    }
    if let Some(previous) = previous {
        dispatch(tree, shared, previous, &InputEvent::FocusOut);
        damage_node(tree, shared, previous);
        report_focus(tree, shared, previous, false);
    }
    if let Some(focus) = focus {
        dispatch(tree, shared, focus, &InputEvent::FocusIn);
        damage_node(tree, shared, focus);
        report_focus(tree, shared, focus, true);
    }
}

fn report_focus(tree: &Tree, shared: &mut Shared, index: u32, gained: bool) {
    let node = &tree.nodes[index as usize];
    if node.live && node.reports_focus {
        shared
            .events
            .push_back(Event::FocusChanged(tree.any_id(index), gained));
    }
}

fn damage_node(tree: &Tree, shared: &mut Shared, index: u32) {
    let node = &tree.nodes[index as usize];
    if node.live {
        let (x, y) = tree.origin(index);
        shared.add_damage(Rect::new(x, y, node.rect.w, node.rect.h));
    }
}

pub(crate) fn measure_node(
    tree: &mut Tree,
    shared: &mut Shared,
    index: u32,
    proposal: Proposal,
) -> Size {
    let node = &tree.nodes[index as usize];
    if !node.visible {
        return Size::default();
    }
    for entry in node.measures.iter().flatten() {
        if entry.0 == proposal {
            return entry.1;
        }
    }
    let params = node.params;
    let Some(mut widget) = tree.nodes[index as usize].widget.take() else {
        return Size::default();
    };
    let mut size = {
        let mut cx = Cx {
            tree,
            shared,
            node: index,
        };
        widget.measure(&mut cx, proposal)
    };
    size.width = size.width.max(params.min_width);
    size.height = size.height.max(params.min_height);
    let node = &mut tree.nodes[index as usize];
    node.widget = Some(widget);
    node.measures[1] = node.measures[0];
    node.measures[0] = Some((proposal, size));
    size
}

pub(crate) fn arrange_node(tree: &mut Tree, shared: &mut Shared, index: u32, rect: Rect) {
    let node = &tree.nodes[index as usize];
    if !node.visible {
        return;
    }
    let old = node.rect;
    let resized = old.w != rect.w || old.h != rect.h;
    let moved = old.x != rect.x || old.y != rect.y;
    if moved || resized {
        // The old area needs its background back, and the new area needs this control.
        if old.w != 0 && old.h != 0 {
            let (x, y) = tree.origin(index);
            shared.add_damage(Rect::new(x, y, old.w, old.h));
        }
        tree.nodes[index as usize].rect = rect;
        let (x, y) = tree.origin(index);
        shared.add_damage(Rect::new(x, y, rect.w, rect.h));
    }
    // With no room, as a page that isn't showing has, there's nothing to lay out. Everything inside stays as it is, wrapped and
    // scrolled, for when there's room again.
    if rect.w == 0 || rect.h == 0 {
        return;
    }
    if !resized && !tree.nodes[index as usize].needs_arrange {
        return;
    }
    tree.nodes[index as usize].needs_arrange = false;
    let Some(mut widget) = tree.nodes[index as usize].widget.take() else {
        return;
    };
    {
        let mut cx = Cx {
            tree,
            shared,
            node: index,
        };
        widget.arrange(
            &mut cx,
            Size {
                width: rect.w,
                height: rect.h,
            },
        );
    }
    tree.nodes[index as usize].widget = Some(widget);
}
