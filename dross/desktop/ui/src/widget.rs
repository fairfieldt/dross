//! What a control is, and what it may ask of the toolkit.
use crate::{AnyId, ContentType, Cursor, Event, Key, Mods, PaintCx, Preedit, Rect, Scale, Theme, tree::Tree, widgets::Scroll};
use alloc::{string::String, vec::Vec};
use core::any::Any;
use oscar_intl::{Dir, Intl, Msg};
use oscar_text::{Direction, Style, TextSystem};

/// The most room a parent offers, in logical pixels. `None` is unconstrained.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Proposal {
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handled {
    Yes,
    No,
}

/// What a control that takes typed text tells the input method while it has focus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextInput {
    pub content_type: ContentType,
    /// Where the caret is, in the control.
    pub caret: Rect,
}

/// Input as a control sees it, with coordinates relative to its own corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent<'a> {
    PointerDown {
        x: i32,
        y: i32,
        clicks: u8,
    },
    PointerUp {
        x: i32,
        y: i32,
    },
    /// Contact was revoked without a release or activation.
    PointerCancel,
    PointerMove {
        x: i32,
        y: i32,
    },
    /// The mouse's other button was pressed, usually to ask for a context menu.
    SecondaryPress {
        x: i32,
        y: i32,
    },
    Key {
        key: Key,
        mods: Mods,
    },
    /// Text from the keyboard. Replaces what's being composed, if anything is.
    Text(&'a str),
    /// What the user is composing is now this, shown at the caret and not yet part of the text. Empty if it was
    /// cancelled. Only a control with a [`Widget::text_input`] gets it.
    Preedit(&'a Preedit),
    TextEdit(&'a oscar_desktop::input::EditCommand),
    /// Keep what's being composed as typed text, as a popup is taking the keyboard.
    EndComposition,
    /// What the user pasted, after this control's `Cx::request_paste`.
    Paste(&'a str),
    /// The wheel turned, `delta` notches away from the user if positive, over this control.
    Wheel {
        delta: i32,
    },
    FocusIn,
    FocusOut,
}

/// A control's role for tests and, later, for assistive technology.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Group,
    Label,
    Button,
    Tab,
    MenuBar,
    Menu,
    MenuItem,
    Terminal,
    TextField,
    ScrollArea,
    Image,
    Document,
    Select,
    List,
    /// A list of a window's parts, to go between them.
    Navigation,
    /// A list's row that can be selected.
    ListItem,
    /// A list's row that names those below it.
    Heading,
    /// A list's row that opens and closes those below it. `State::expanded` says which it is.
    Disclosure,
    Checkbox,
    Radio,
    RadioGroup,
    Slider,
    ProgressBar,
    Splitter,
    NumberField,
}

/// What's true of a control or a part of it just now. Whether a control is enabled comes from the
/// tree, as `Info::enabled`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub checked: bool,
    /// Neither checked nor unchecked, as when some of what it stands for is and some isn't.
    pub mixed: bool,
    pub selected: bool,
    pub expanded: bool,
}

/// A part of a control that isn't a control itself, such as a radio button or a menu's line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Item {
    pub role: Role,
    pub name: String,
    pub value: String,
    pub state: State,
    pub enabled: bool,
    /// Relative to the control in `Semantics`, and in window coordinates in `Info`.
    pub rect: Rect,
}

/// What a control reports about itself.
#[derive(Clone, Debug, Default)]
pub struct Semantics {
    pub role: Role,
    pub name: String,
    pub value: String,
    pub state: State,
    /// Its parts, in order, for those who'd otherwise have to look at pixels.
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Activate,
    SetValue(String),
    /// Chooses a row of a list, as a click does.
    Choose(usize),
    /// Uses a row of a list, as Enter does.
    ActivateRow(usize),
    /// Opens or closes a list's disclosure row.
    ToggleRow(usize),
}

/// A place in long content that stays the same place when the content rewraps or grows above it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub section: u64,
    pub block: u32,
    pub byte: u32,
}

/// A control. Coordinates are logical; `measure` and `arrange` may recurse through `Cx`.
pub trait Widget: Any {
    /// The size wanted within `proposal`. Must be a pure result of the state and proposal.
    fn measure(&mut self, cx: &mut Cx, proposal: Proposal) -> Size;
    /// Takes the final size and places children. Children are relative to this control.
    fn arrange(&mut self, _cx: &mut Cx, _size: Size) {}
    /// Everything has its place. For what depends on what shows, with [`Cx::view_rect`]: a change of
    /// size here, with [`Cx::relayout`], is laid out again before anything's drawn.
    fn laid_out(&mut self, _cx: &mut Cx) {}
    /// Draws the control. Children paint themselves afterward, clipped to this control.
    fn paint(&self, _cx: &mut PaintCx) {}
    fn event(&mut self, _cx: &mut Cx, _event: &InputEvent) -> Handled {
        Handled::No
    }
    /// Whether keyboard focus can land here.
    fn focusable(&self) -> bool {
        false
    }
    /// Says it takes typed text, as a field does rather than a terminal, with what the input method should know.
    fn text_input(&self) -> Option<TextInput> {
        None
    }
    /// A bounded committed snapshot for the system virtual keyboard.
    fn text_snapshot(&self) -> Option<oscar_desktop::input::TextState> {
        let hint = self.text_input()?;
        let privacy = if hint.content_type == ContentType::Password {
            oscar_desktop::input::Privacy::Secret
        } else {
            oscar_desktop::input::Privacy::Normal
        };
        Some(oscar_desktop::input::TextState {
            widget: 0,
            revision: 0,
            options: oscar_desktop::input::InputOptions {
                privacy,
                ..Default::default()
            },
            context: String::new(),
            anchor: 0,
            focus: 0,
            caret: hint.caret,
            complete: false,
        })
    }
    /// Applies a virtual-keyboard transaction. The default adapts context-free widgets to existing events.
    /// Editors that validate ranges or revisions override this; rejection must not fall back to plain text.
    fn edit_text_input(
        &mut self,
        cx: &mut Cx,
        command: &oscar_desktop::input::EditCommand,
    ) -> Handled {
        use oscar_desktop::input::EditCommand;
        match command {
            EditCommand::Commit(text) => self.event(cx, &InputEvent::Text(text)),
            EditCommand::Action => self.event(
                cx,
                &InputEvent::Key {
                    key: Key::Enter,
                    mods: Mods::default(),
                },
            ),
            EditCommand::Finish => self.event(cx, &InputEvent::EndComposition),
            EditCommand::Cancel => self.event(cx, &InputEvent::Preedit(&Preedit::default())),
            _ => Handled::No,
        }
    }
    /// Says plain keys are commands here just now, as in an editor's Normal mode, so that they mean the same whatever the layout
    /// types. `InputEvent::Text` then says what's on the key's Latin layer, as shortcuts already go by.
    fn takes_commands(&self) -> bool {
        false
    }
    /// Whether focus comes here only by Tab, so that a press leaves it where it was, as on the bar of a
    /// split: dragging that shouldn't take the keyboard from what's being typed in.
    fn tab_only(&self) -> bool {
        false
    }
    /// Whether Tab goes to this control rather than moving focus, as in a terminal. Ctrl-Tab still does.
    fn wants_tab(&self) -> bool {
        false
    }
    /// The first text baseline from the control's top, in logical pixels, for aligning along a row. Text measures
    /// itself in physical pixels, `scale` of them to a logical one: a logical pixel is all a row can move a control.
    fn baseline(&self, _scale: Scale) -> Option<i32> {
        None
    }
    /// The window's scale changed (see [`Ui::set_scale`](crate::Ui::set_scale)): drop whatever was shaped, measured or
    /// drawn in physical pixels, so that the next layout makes it again at the new scale. What the user made, such as
    /// text, a selection or how far it's scrolled, stays. A control that keeps nothing physical needs nothing here.
    fn rescale(&mut self, _cx: &mut Cx) {}
    /// A timer set with [`Cx::set_timer`] expired.
    fn timer(&mut self, _cx: &mut Cx) {}
    fn semantics(&self) -> Semantics {
        Semantics::default()
    }
    fn action(&mut self, _cx: &mut Cx, _action: &Action) {}
    /// The place at this height, for content a `Scroll` should hold still when it changes.
    fn anchor_at(&self, _y: u32) -> Option<Anchor> {
        None
    }
    /// The height of a place from [`Widget::anchor_at`], as things are now.
    fn anchor_y(&self, _anchor: &Anchor) -> Option<u32> {
        None
    }
    /// Responds to Enter or Escape when nothing focused took it.
    fn default_role(&self) -> DefaultRole {
        DefaultRole::None
    }
    /// What to say about this control when the pointer rests on it, if its meaning is otherwise hidden.
    fn tooltip(&self) -> Option<&str> {
        None
    }
    /// For a control whose parts say different things: what to say about the part at this point, and
    /// the part, relative to this control.
    fn tooltip_at(&self, _x: i32, _y: i32) -> Option<(&str, Rect)> {
        None
    }
    /// Alt and this lowercase letter were pressed. Yes if it's this control's access letter.
    fn access_key(&mut self, _cx: &mut Cx, _letter: char) -> Handled {
        Handled::No
    }
    /// What the pointer should look like over this control. One that depends on where the pointer is
    /// follows it through `InputEvent::PointerMove`, which comes first.
    fn cursor(&self) -> Cursor {
        Cursor::Arrow
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultRole {
    None,
    /// Enter activates it.
    Default,
    /// Escape activates it.
    Cancel,
    /// Enter and Escape both do, for a button that's the only choice or the safe one.
    Both,
}

/// A control that can hold others, so `Ui::add` can check its parent at compile time.
pub trait Container: Widget {}

/// State shared by every control in a window.
pub(crate) struct Shared {
    /// What the backend says shortcuts are pressed with.
    pub shortcut_key: crate::ShortcutKey,
    pub text: TextSystem,
    pub intl: Intl,
    pub theme: Theme,
    pub scale: Scale,
    pub events: alloc::collections::VecDeque<Event>,
    pub needs_layout: bool,
    pub damage: Vec<Rect>,
    pub focus: Option<u32>,
    pub capture: Option<u32>,
    pub window_focused: bool,
    /// Shift is held, as the keyboard last said, so that a press can extend a selection.
    pub shift_held: bool,
    pub now: u64,
    pub language: String,
    pub clipboard: String,
    /// Other programs can have what's copied, through the backend.
    pub(crate) system_clipboard: bool,
    /// Copied text the backend hasn't heard about.
    pub(crate) copied: Option<String>,
    /// The control waiting for what's copied, and whether the backend has been asked.
    pub(crate) paste_for: Option<AnyId>,
    pub(crate) paste_asked: bool,
    /// The key being handled is still held from before.
    pub key_repeat: bool,
    /// A control finished what was being composed by itself, so the input method should forget it.
    pub composition_ended: bool,
    pub overlay: Option<u32>,
    /// Where a popup on a surface of its own can go, in window coordinates, once a window server has said.
    pub popup_room: Option<Rect>,
    pub open_overlay: Option<(alloc::boxed::Box<dyn Widget>, Rect)>,
    pub close_overlay: bool,
}

// More damage rectangles than this aren't worth tracking separately.
const MAX_DAMAGE: usize = 8;

impl Shared {
    /// Adds a rectangle, in logical window coordinates, to what must be redrawn.
    pub fn add_damage(&mut self, rect: Rect) {
        merge_damage(&mut self.damage, rect);
    }
}

/// Adds a rectangle to a list of what must be redrawn. An empty one adds nothing.
pub(crate) fn merge_damage(list: &mut Vec<Rect>, rect: Rect) {
    if rect.w == 0 || rect.h == 0 || list.iter().any(|d| contains(*d, rect)) {
        return;
    }
    list.retain(|d| !contains(rect, *d));
    list.push(rect);
    if list.len() > MAX_DAMAGE {
        let all = list.iter().copied().reduce(union).unwrap_or(rect);
        list.clear();
        list.push(all);
    }
}

fn contains(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x as i64 + inner.w as i64 <= outer.x as i64 + outer.w as i64
        && inner.y as i64 + inner.h as i64 <= outer.y as i64 + outer.h as i64
}

pub(crate) fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let right = (a.x as i64 + a.w as i64).max(b.x as i64 + b.w as i64);
    let bottom = (a.y as i64 + a.h as i64).max(b.y as i64 + b.h as i64);
    Rect::new(x, y, (right - x as i64) as u32, (bottom - y as i64) as u32)
}

/// A control's view of the toolkit while one of its methods runs.
pub struct Cx<'a> {
    pub(crate) tree: &'a mut Tree,
    pub(crate) shared: &'a mut Shared,
    pub(crate) node: u32,
}
impl Cx<'_> {
    pub fn theme(&self) -> &Theme {
        &self.shared.theme
    }
    pub fn scale(&self) -> Scale {
        self.shared.scale
    }
    pub fn direction(&self) -> Dir {
        self.shared.intl.direction()
    }
    pub fn text_system(&mut self) -> &mut TextSystem {
        &mut self.shared.text
    }
    pub fn intl(&self) -> &Intl {
        &self.shared.intl
    }
    pub fn format(&self, message: &Msg) -> String {
        self.shared.intl.format(message)
    }
    /// What the program's shortcuts are pressed with, as the window system calls it.
    pub fn shortcut_key(&self) -> crate::ShortcutKey {
        self.shared.shortcut_key
    }
    /// The text system and the style of the program's own words at this logical size: its language
    /// and reading direction. Change the style with `Style { family, ..style }`.
    pub fn interface_text(&mut self, size: u32) -> (&mut TextSystem, Style<'_>) {
        let direction = match self.direction() {
            Dir::Ltr => Direction::Ltr,
            Dir::Rtl => Direction::Rtl,
        };
        self.text_styled(size, direction)
    }
    /// The same for content that isn't the program's: its direction comes from the content itself.
    pub fn content_text(&mut self, size: u32) -> (&mut TextSystem, Style<'_>) {
        self.text_styled(size, Direction::Auto)
    }
    fn text_styled(&mut self, size: u32, direction: Direction) -> (&mut TextSystem, Style<'_>) {
        let shared = &mut *self.shared;
        let style = Style {
            size: shared.scale.text_size(size),
            locale: Some(&shared.language),
            direction,
            ..Style::default()
        };
        (&mut shared.text, style)
    }
    /// Physical pixels to logical, rounding up so that contents always fit.
    pub fn to_logical(&self, physical: u32) -> u32 {
        self.shared.scale.logical(physical)
    }
    /// Logical pixels to physical, rounding down so that what's laid out to them fits wherever they are.
    pub fn to_physical(&self, logical: u32) -> u32 {
        self.shared.scale.physical(logical)
    }

    pub fn children(&self) -> &[u32] {
        &self.tree.nodes[self.node as usize].children
    }
    /// The children that take room, leaving out those hidden with `Ui::set_visible`. A container
    /// that puts space between its children counts these.
    pub fn shown_children(&self) -> Vec<u32> {
        let children = self.children().iter().copied();
        children.filter(|child| self.tree.nodes[*child as usize].visible).collect()
    }
    pub fn measure_child(&mut self, child: u32, proposal: Proposal) -> Size {
        crate::ui::measure_node(self.tree, self.shared, child, proposal)
    }
    /// Places a child relative to this control.
    pub fn place_child(&mut self, child: u32, rect: Rect) {
        crate::ui::arrange_node(self.tree, self.shared, child, rect);
    }
    /// What's at this height of a child. A child that can't say leaves it to its own first child, at the top of it,
    /// as a column under a document does.
    pub(crate) fn child_anchor_at(&self, child: u32, y: u32) -> Option<Anchor> {
        let node = &self.tree.nodes[child as usize];
        node.widget.as_ref()?.anchor_at(y).or_else(|| self.child_anchor_at(*node.children.first()?, y))
    }
    pub(crate) fn child_anchor_y(&self, child: u32, anchor: &Anchor) -> Option<u32> {
        let node = &self.tree.nodes[child as usize];
        node.widget.as_ref()?.anchor_y(anchor).or_else(|| self.child_anchor_y(*node.children.first()?, anchor))
    }
    /// The nearest `Scroll` around this control.
    fn scroll_ancestor(&self) -> Option<u32> {
        let mut at = self.tree.nodes[self.node as usize].parent;
        while let Some(index) = at {
            let node = &self.tree.nodes[index as usize];
            let widget = node.widget.as_deref()? as &dyn Any;
            if widget.is::<Scroll>() {
                return Some(index);
            }
            at = node.parent;
        }
        None
    }
    /// The part of this control the nearest `Scroll` shows, relative to this control's corner.
    pub fn view_rect(&self) -> Option<Rect> {
        let scroll = self.scroll_ancestor()?;
        let (x, y) = self.tree.origin(self.node);
        let (sx, sy) = self.tree.origin(scroll);
        let rect = self.tree.nodes[scroll as usize].rect;
        Some(Rect::new(sx - x, sy - y, rect.w, rect.h))
    }
    fn with_scroll(&mut self, change: impl FnOnce(&mut Scroll, &mut Cx)) {
        let Some(index) = self.scroll_ancestor() else {
            return;
        };
        let Some(mut widget) = self.tree.nodes[index as usize].widget.take() else {
            return;
        };
        {
            let mut cx = Cx {
                tree: &mut *self.tree,
                shared: &mut *self.shared,
                node: index,
            };
            if let Some(scroll) = (&mut *widget as &mut dyn Any).downcast_mut::<Scroll>() {
                change(scroll, &mut cx);
            }
        }
        self.tree.nodes[index as usize].widget = Some(widget);
    }
    /// Whether this control and everything around it have room.
    pub(crate) fn shown(&self) -> bool {
        crate::ui::shown_all_around(self.tree, self.node)
    }
    /// Keeps this place at the top of the nearest `Scroll`'s view through the next layout.
    pub(crate) fn hold_scroll(&mut self, anchor: Anchor) {
        self.with_scroll(|scroll, _| scroll.hold_at(anchor));
    }
    /// Moves the nearest `Scroll`'s view by this many logical pixels.
    pub fn scroll_by(&mut self, delta: i32) {
        self.with_scroll(|scroll, cx| {
            let offset = (scroll.offset() as i64 + delta as i64).max(0) as u32;
            scroll.scroll_to(cx, offset);
        });
    }
    /// Moves the nearest `Scroll`'s view, if need be, so that this part of the control shows. True if
    /// that moved it.
    pub fn scroll_to_show(&mut self, rect: Rect) -> bool {
        let Some(view) = self.view_rect() else {
            return false;
        };
        let delta = if rect.y < view.y {
            rect.y - view.y
        } else if rect.y + rect.h as i32 > view.y + view.h as i32 {
            (rect.y + rect.h as i32 - view.y - view.h as i32).min(rect.y - view.y)
        } else {
            0
        };
        let mut moved = false;
        if delta != 0 {
            self.with_scroll(|scroll, cx| {
                let before = scroll.offset();
                let offset = (before as i64 + delta as i64).max(0) as u32;
                scroll.scroll_to(cx, offset);
                moved = scroll.offset() != before;
            });
        }
        moved
    }
    pub fn child_flex(&self, child: u32) -> u16 {
        self.tree.nodes[child as usize].params.flex
    }
    /// The least width and height this child was given with `Ui::set_min_size`.
    pub fn child_min(&self, child: u32) -> (u32, u32) {
        let params = &self.tree.nodes[child as usize].params;
        (params.min_width, params.min_height)
    }
    pub fn child_baseline(&self, child: u32) -> Option<i32> {
        self.tree.nodes[child as usize]
            .widget
            .as_ref()
            .and_then(|w| w.baseline(self.shared.scale))
    }
    /// Moves a child without remeasuring it, as scrolling does.
    pub fn move_child(&mut self, child: u32, x: i32, y: i32) {
        let rect = &mut self.tree.nodes[child as usize].rect;
        rect.x = x;
        rect.y = y;
    }
    pub fn size(&self) -> Size {
        let rect = self.tree.nodes[self.node as usize].rect;
        Size {
            width: rect.w,
            height: rect.h,
        }
    }

    pub fn id(&self) -> AnyId {
        self.tree.any_id(self.node)
    }
    pub fn emit(&mut self, event: Event) {
        self.shared.events.push_back(event);
    }
    /// The content changed: redraw this control.
    pub fn repaint(&mut self) {
        let size = self.size();
        self.repaint_rect(Rect::new(0, 0, size.width, size.height));
    }
    /// Redraw part of this control.
    pub fn repaint_rect(&mut self, rect: Rect) {
        let (x, y) = self.tree.origin(self.node);
        self.shared.add_damage(Rect::new(
            x.saturating_add(rect.x),
            y.saturating_add(rect.y),
            rect.w,
            rect.h,
        ));
    }
    /// The size may have changed: measure again before the next frame.
    pub fn relayout(&mut self) {
        self.tree.invalidate(self.node);
        self.shared.needs_layout = true;
    }
    /// Keep receiving pointer events until released.
    pub fn capture_pointer(&mut self) {
        self.shared.capture = Some(self.node);
    }
    pub fn has_capture(&self) -> bool {
        self.shared.capture == Some(self.node)
    }
    pub fn release_pointer(&mut self) {
        if self.shared.capture == Some(self.node) {
            self.shared.capture = None;
        }
    }
    /// Shows a popup under `anchor`, relative to this control, past the window's edges if the window server
    /// allows, and inside the window if not. It closes on a press outside it, on Escape, or when it asks to.
    pub fn open_popup(&mut self, widget: impl Widget, anchor: Rect) {
        let (x, y) = self.tree.origin(self.node);
        let anchor = Rect::new(
            x.saturating_add(anchor.x),
            y.saturating_add(anchor.y),
            anchor.w,
            anchor.h,
        );
        self.shared.open_overlay = Some((alloc::boxed::Box::new(widget), anchor));
    }
    /// Like `open_popup`, with `anchor` in window coordinates.
    pub(crate) fn open_popup_at(&mut self, widget: impl Widget, anchor: Rect) {
        self.shared.open_overlay = Some((alloc::boxed::Box::new(widget), anchor));
    }
    /// Where a popup with a surface of its own can go, relative to the window, if a window server has said.
    pub(crate) fn popup_room(&self) -> Option<Rect> {
        self.shared.popup_room
    }
    pub fn close_popup(&mut self) {
        self.shared.close_overlay = true;
    }
    pub fn clipboard(&self) -> &str {
        &self.shared.clipboard
    }
    /// Asks for what's copied. Returns it at once if it stays in this program. Otherwise this
    /// control gets an `InputEvent::Paste`, if there's anything to paste.
    pub fn request_paste(&mut self) -> Option<String> {
        if self.shared.system_clipboard {
            self.shared.paste_for = Some(self.id());
            None
        } else {
            Some(self.shared.clipboard.clone())
        }
    }
    pub fn set_clipboard(&mut self, text: &str) {
        self.shared.clipboard = String::from(text);
        if self.shared.system_clipboard {
            self.shared.copied = Some(String::from(text));
        }
    }
    /// Whether the key being handled is a repeat of one held down, so that a held key doesn't do twice what it should
    /// do once, such as sending a message.
    pub fn key_repeat(&self) -> bool {
        self.shared.key_repeat
    }
    /// Whether Shift is held now, for a pointer press that extends a selection.
    pub fn shift_held(&self) -> bool {
        self.shared.shift_held
    }
    /// Says this control has dealt with what was being composed by itself, as when focus leaves it.
    pub fn end_composition(&mut self) {
        self.shared.composition_ended = true;
    }
    pub fn request_focus(&mut self) {
        crate::ui::set_focus(self.tree, self.shared, Some(self.node));
    }
    pub fn is_focused(&self) -> bool {
        self.shared.focus == Some(self.node)
    }
    pub fn window_focused(&self) -> bool {
        self.shared.window_focused
    }
    /// Calls `timer` after this many nanoseconds.
    pub fn set_timer(&mut self, after: u64) {
        self.tree.nodes[self.node as usize].timer = Some(self.shared.now.saturating_add(after));
    }
    pub fn cancel_timer(&mut self) {
        self.tree.nodes[self.node as usize].timer = None;
    }
}
