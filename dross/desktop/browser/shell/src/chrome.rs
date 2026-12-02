//! Native browser controls. Servo owns the tabs; this module owns only their UI.
mod backend;
#[cfg(test)]
mod tests;

use oscar_desktop::input;
use oscar_desktop::protocol::{
    ContentType, Cursor, Input, Key, KeyState, Mods, Preedit, TextState,
};
use oscar_intl::Intl;
use oscar_text::TextSystem;
use oscar_ui::widgets::{Button, Column, Icon, Label, Row, Scroll, TabBar, TextArea, ToolButton};
use oscar_ui::{AnyId, BackendError, BackendEvent, Event as UiEvent, Id, Rect, Scale, Ui, UiOptions};

use crate::pixels::{PixelError, RowOrder, rgba_to_xrgb};
use backend::CanvasBackend;

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const CHROME_HEIGHT: u32 = 88;
/// A window narrower than this gets the phone layout: the address above a row of finger-sized buttons, and the tabs
/// on a sheet over the page instead of in a strip.
pub const MIN_WIDTH: u32 = 440;
/// What the phone layout's controls take from the top of the window.
pub const PHONE_CHROME_HEIGHT: u32 = 100;
/// What a control is at least high and wide for a finger, as the touch shell's are (`oscar_desktop::server::TOUCH`).
pub const TOUCH: u32 = oscar_desktop::server::TOUCH;
pub const MIN_HEIGHT: u32 = 180;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TabId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub id: TabId,
    pub title: String,
    pub url: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub loading: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Navigate { tab: TabId, url: String },
    Back(TabId),
    Forward(TabId),
    Reload(TabId),
    NewTab,
    Activate(TabId),
    Close(TabId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(Input),
    Text(String),
    Preedit(Preedit),
    TextEdit(input::TextEdit),
    Focus(bool),
    /// Only the runtime may route the outcome of a matching native read here.
    Clipboard(Result<String, &'static str>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageEvent {
    Input(Input),
    Text(String),
    Preedit(Preedit),
    Focus(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    ClipboardRead,
    ClipboardWrite(String),
    TextState(TextState),
    TextInput(Option<input::TextState>),
    TextReply(input::TextReply),
    Cursor(Cursor),
    ShowInputPanel(bool),
    PageFocus(bool),
}

#[derive(Default, Debug)]
pub struct Effects {
    pub actions: Vec<Action>,
    pub page_events: Vec<PageEvent>,
    pub commands: Vec<Command>,
    pub redraw: bool,
}

pub struct PageFrame<'a> {
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromeError {
    Geometry,
    Pixels(PixelError),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Chrome,
    Page,
}

struct Draft {
    id: TabId,
    text: String,
    edited: bool,
    pending_from: Option<String>,
    navigation: Option<Navigation>,
    invalid: bool,
}

struct Navigation {
    sequence: u64,
    admitted: bool,
}

/// What only the phone layout has.
struct Phone {
    buttons: Id<Row>,
    tabs: Id<Button>,
    bar: Id<Column>,
    sheet: Id<Column>,
    list: Id<Column>,
    new_tab: Id<Button>,
    done: Id<Button>,
    /// A row of the sheet for each tab: the button that shows it, and the one that closes it.
    rows: Vec<(TabId, Id<Row>, Id<Button>, Id<ToolButton>)>,
}

struct Controls {
    top: Vec<AnyId>,
    tabs_widget: Id<TabBar>,
    address: Id<TextArea>,
    error: Id<Label>,
    back: Id<ToolButton>,
    forward: Id<ToolButton>,
    reload: Id<ToolButton>,
    phone: Option<Phone>,
}

fn address_field() -> TextArea {
    TextArea::field()
        .label(m::address())
        .content_type(ContentType::Text)
        .submit_on_enter()
        .input_options(input::InputOptions {
            purpose: input::Purpose::Url,
            action: input::EnterAction::Go,
            ..Default::default()
        })
}

/// Puts the controls in an empty window, for a desk or for a phone.
fn build(ui: &mut Ui<CanvasBackend>, phone: bool) -> Controls {
    let root = ui.root();
    let face = ui.theme().face;
    ui.update(root, |column, _| {
        *column = Column::new().background(face).gap(if phone { 4 } else { 3 }).padding(4);
    });
    let tabs_widget = ui.add(root, TabBar::new().with_new_button(m::new_tab()));
    if !phone {
        let row = ui.add(root, Row::new().gap(4));
        let back = ui.add(row, ToolButton::new(BACK, m::back()).mirrors());
        let forward = ui.add(row, ToolButton::new(FORWARD, m::forward()).mirrors());
        let reload = ui.add(row, ToolButton::new(RELOAD, m::reload()));
        let address = ui.add(row, address_field());
        ui.set_flex(address, 1);
        let error = ui.add(root, Label::new(m::invalid_address()).size(12).color(0x9b2020));
        return Controls {
            top: vec![tabs_widget.into(), row.into(), error.into()],
            tabs_widget, address, error, back, forward, reload, phone: None,
        };
    }
    // The strip keeps the list of tabs for the keyboard's shortcuts. A phone shows the sheet instead.
    ui.set_visible(tabs_widget, false);
    let bar = ui.add(root, Column::new().gap(4));
    let address = ui.add(bar, address_field());
    ui.set_min_size(address, 0, TOUCH);
    let buttons = ui.add(bar, Row::new().gap(4));
    let back = ui.add(buttons, ToolButton::new(BACK, m::back()).mirrors());
    let forward = ui.add(buttons, ToolButton::new(FORWARD, m::forward()).mirrors());
    let reload = ui.add(buttons, ToolButton::new(RELOAD, m::reload()));
    let tabs = ui.add(buttons, Button::new(m::tabs()));
    for id in [AnyId::from(back), forward.into(), reload.into(), tabs.into()] {
        ui.set_min_size(id, TOUCH, TOUCH);
        ui.set_flex(id, 1);
    }
    let error = ui.add(bar, Label::new(m::invalid_address()).color(0x9b2020));
    ui.set_min_size(error, 0, TOUCH);
    let sheet = ui.add(root, Column::new().gap(4));
    ui.set_flex(sheet, 1);
    let scroll = ui.add(sheet, Scroll::new());
    ui.set_flex(scroll, 1);
    let list = ui.add(scroll, Column::new().gap(4));
    let foot = ui.add(sheet, Row::new().gap(4));
    let new_tab = ui.add(foot, Button::new(m::new_tab()));
    let done = ui.add(foot, Button::new(m::done()));
    for id in [new_tab, done] {
        ui.set_min_size(id, TOUCH, TOUCH);
        ui.set_flex(id, 1);
    }
    ui.set_visible(sheet, false);
    Controls {
        top: vec![tabs_widget.into(), bar.into(), sheet.into()],
        tabs_widget, address, error, back, forward, reload,
        phone: Some(Phone { buttons, tabs, bar, sheet, list, new_tab, done, rows: Vec::new() }),
    }
}

/// What a tab is called where there's room for a line: its title, or failing that its address.
fn tab_label<'a>(tab: &'a Tab, fallback: &'a str) -> &'a str {
    let label = if !tab.title.is_empty() {
        &tab.title
    } else if tab.url == "about:blank" || tab.url.is_empty() {
        fallback
    } else {
        &tab.url
    };
    &label[..oscar_text::clean::snap_to_grapheme(label, oscar_desktop::protocol::MAX_TITLE)]
}

/// One native window's chrome. Stable TabIds keep callbacks separate from indices.
pub struct Chrome {
    ui: Ui<CanvasBackend>,
    top: Vec<AnyId>,
    phone: Option<Phone>,
    /// The phone layout's sheet of tabs is over the page.
    sheet: bool,
    tabs_widget: Id<TabBar>,
    address: Id<TextArea>,
    error: Id<Label>,
    back: Id<ToolButton>,
    forward: Id<ToolButton>,
    reload: Id<ToolButton>,
    tabs: Vec<Tab>,
    visible: Vec<TabId>,
    drafts: Vec<Draft>,
    active: Option<TabId>,
    width: u32,
    height: u32,
    page_focus: bool,
    window_focus: bool,
    pointer_down: bool,
    captured: Option<Target>,
    pointer_target: Option<Target>,
    sync_cursor: bool,
    suppressed: Vec<(u8, Key)>,
    paste_pending: bool,
    new_tab_focus: bool,
    commands: Vec<Command>,
    redraw: bool,
}

const BACK: Icon = Icon([
    0, 0, 0x0800, 0x1800, 0x3800, 0x7800, 0xffe0, 0xffe0, 0x7800, 0x3800, 0x1800, 0x0800, 0, 0, 0,
    0,
]);
const FORWARD: Icon = Icon([
    0, 0, 0x0010, 0x0018, 0x001c, 0x001e, 0x7fff, 0x7fff, 0x001e, 0x001c, 0x0018, 0x0010, 0, 0, 0,
    0,
]);
const CLOSE: Icon = Icon({
    let mut rows = [0u16; 16];
    let mut row = 3;
    while row < 13 {
        rows[row] = (0xc000 >> row) | (0xc000 >> (14 - row));
        row += 1;
    }
    rows
});
const RELOAD: Icon = Icon([
    0, 0x07e0, 0x0c30, 0x1818, 0x300c, 0x2004, 0x2004, 0x0004, 0x0004, 0x2004, 0x300c, 0x1818,
    0x0c30, 0x07e0, 0, 0,
]);

impl Chrome {
    pub fn new(text: TextSystem, intl: Intl) -> Result<Self, BackendError> {
        let mut ui = Ui::open(
            CanvasBackend::default(),
            UiOptions {
                width: 800,
                height: CHROME_HEIGHT,
                scale: Scale::ONE,
                text,
                intl,
            },
        )?;
        let Controls { top, tabs_widget, address, error, back, forward, reload, phone } = build(&mut ui, false);
        ui.set_visible(error, false);
        ui.set_enabled(back, false);
        ui.set_enabled(forward, false);
        ui.report_focus(address);
        ui.backend_mut()
            .pending
            .push_back(BackendEvent::Focus(false));
        Ok(Self {
            ui,
            top,
            phone,
            sheet: false,
            tabs_widget,
            address,
            error,
            back,
            forward,
            reload,
            tabs: Vec::new(),
            visible: Vec::new(),
            drafts: Vec::new(),
            active: None,
            width: 800,
            height: 600,
            page_focus: true,
            window_focus: true,
            pointer_down: false,
            captured: None,
            pointer_target: None,
            sync_cursor: false,
            suppressed: Vec::new(),
            paste_pending: false,
            new_tab_focus: false,
            commands: Vec::new(),
            redraw: true,
        })
    }

    /// Where the page is. Opening the phone layout's sheet covers it and doesn't move it.
    pub fn viewport(&self) -> Rect {
        let chrome = self.chrome_height();
        Rect::new(0, chrome.min(self.height) as i32, self.width, self.height.saturating_sub(chrome))
    }
    pub fn chrome_height(&self) -> u32 {
        if self.phone.is_some() { PHONE_CHROME_HEIGHT } else { CHROME_HEIGHT }
    }
    /// Whether this window has the phone layout.
    pub fn is_phone(&self) -> bool {
        self.phone.is_some()
    }
    /// Whether the phone layout's sheet of tabs is open.
    pub fn sheet_open(&self) -> bool {
        self.sheet
    }
    /// How much of the window the controls draw: their band, or all of it under the sheet.
    fn canvas_height(&self) -> u32 {
        if self.sheet { self.height } else { self.chrome_height() }
    }
    /// What takes the page's input: nothing while the sheet is over it.
    fn page_rect(&self) -> Rect {
        if self.sheet { Rect::default() } else { self.viewport() }
    }
    fn show_error(&mut self, visible: bool) {
        self.ui.set_visible(self.error, visible);
        // A phone has room for the message or the buttons. The message goes when the address is edited.
        if let Some(phone) = &self.phone {
            self.ui.set_visible(phone.buttons, !visible);
        }
    }
    fn set_sheet(&mut self, open: bool) {
        let Some(phone) = &self.phone else { return };
        let (bar, sheet, done) = (phone.bar, phone.sheet, phone.done);
        self.sheet = open;
        self.ui.set_visible(bar, !open);
        self.ui.set_visible(sheet, open);
        let (width, height) = (self.width, self.canvas_height());
        self.enqueue(BackendEvent::Resize { width, height });
        if open {
            if self.page_focus {
                self.commands.push(Command::PageFocus(false));
            }
            self.page_focus = false;
            self.enqueue(BackendEvent::Focus(self.window_focus));
            self.ui.focus(done);
        } else {
            self.focus_page();
        }
        self.redraw = true;
    }
    /// Changes between the two layouts, keeping the tabs, what's typed and which has the keys.
    fn relayout(&mut self, phone: bool) {
        self.remember_draft();
        self.cancel_paste();
        for id in std::mem::take(&mut self.top) {
            self.ui.remove(id);
        }
        let controls = build(&mut self.ui, phone);
        self.top = controls.top;
        self.tabs_widget = controls.tabs_widget;
        self.address = controls.address;
        self.error = controls.error;
        self.back = controls.back;
        self.forward = controls.forward;
        self.reload = controls.reload;
        self.phone = controls.phone;
        self.sheet = false;
        let draft = self.drafts.iter().find(|d| Some(d.id) == self.active);
        let (text, invalid) = draft.map_or((String::new(), false), |d| (d.text.clone(), d.invalid));
        self.ui.update(self.address, |field, cx| field.set_text(cx, &text));
        self.show_error(invalid);
        let tab = self.tabs.iter().find(|t| Some(t.id) == self.active);
        let (back, forward) = tab.map_or((false, false), |t| (t.can_go_back, t.can_go_forward));
        self.ui.set_enabled(self.back, back);
        self.ui.set_enabled(self.forward, forward);
        self.ui.report_focus(self.address);
        if !self.page_focus {
            self.ui.focus(self.address);
        }
    }
    pub fn page_focused(&self) -> bool {
        self.page_focus && self.window_focus
    }
    pub fn next_timer(&self) -> Option<u64> {
        self.ui.next_timer()
    }
    pub fn active(&self) -> Option<TabId> {
        self.active
    }
    pub fn address_text(&self) -> String {
        self.ui
            .get(self.address)
            .map_or_else(String::new, TextArea::text)
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<Effects, BackendError> {
        let phone = width < MIN_WIDTH;
        let chrome = if phone { PHONE_CHROME_HEIGHT } else { CHROME_HEIGHT };
        if width == 0 || height <= chrome || width > 4096 || height > 4096 {
            return Err(BackendError::Protocol);
        }
        if phone != self.phone.is_some() {
            self.relayout(phone);
        }
        self.width = width;
        self.height = height;
        let height = self.canvas_height();
        self.ui
            .backend_mut()
            .pending
            .push_back(BackendEvent::Resize { width, height });
        self.rebuild_tabs();
        self.redraw = true;
        self.pump()
    }

    pub fn set_tabs(&mut self, tabs: &[Tab], active: TabId) -> Result<Effects, BackendError> {
        if !tabs.iter().any(|t| t.id == active)
            || tabs
                .iter()
                .enumerate()
                .any(|(i, t)| tabs[..i].iter().any(|p| p.id == t.id))
        {
            return Err(BackendError::Protocol);
        }
        if self.tabs == tabs && self.active == Some(active) && !self.new_tab_focus {
            return self.pump();
        }
        self.remember_draft();
        let switched = self.active != Some(active);
        if switched {
            self.cancel_paste();
        }
        self.tabs = tabs.to_vec();
        self.active = Some(active);
        self.drafts.retain(|d| tabs.iter().any(|t| t.id == d.id));
        for tab in tabs {
            if let Some(draft) = self.drafts.iter_mut().find(|d| d.id == tab.id) {
                let committed = draft
                    .pending_from
                    .as_ref()
                    .is_some_and(|old| old != &tab.url);
                if draft.navigation.is_none()
                    && (committed || (!draft.edited && draft.pending_from.is_none()))
                {
                    draft.text = tab.url.clone();
                    draft.pending_from = None;
                    draft.edited = false;
                    draft.invalid = false;
                }
            } else {
                self.drafts.push(Draft {
                    id: tab.id,
                    text: tab.url.clone(),
                    edited: false,
                    pending_from: None,
                    navigation: None,
                    invalid: false,
                });
            }
        }
        if switched {
            let tab = tabs.iter().find(|t| t.id == active).unwrap();
            let draft = self.drafts.iter_mut().find(|d| d.id == active).unwrap();
            if draft.navigation.is_none() {
                draft.text = tab.url.clone();
                draft.edited = false;
                draft.pending_from = None;
                draft.invalid = false;
            }
        }
        self.rebuild_tabs();
        let draft = self.drafts.iter().find(|d| d.id == active).unwrap();
        if self.address_text() != draft.text {
            let text = draft.text.clone();
            self.ui
                .update(self.address, |field, cx| field.set_text(cx, &text));
        }
        self.show_error(draft.invalid);
        let tab = tabs.iter().find(|t| t.id == active).unwrap();
        self.ui.set_enabled(self.back, tab.can_go_back);
        self.ui.set_enabled(self.forward, tab.can_go_forward);
        if switched {
            if std::mem::take(&mut self.new_tab_focus) {
                self.focus_address(true);
            } else {
                self.focus_page();
            }
        }
        self.redraw = true;
        self.pump()
    }

    /// The UI has submitted this owner command. Metadata emitted before its
    /// dispatch must still update page identity, but cannot replace its draft.
    pub fn navigation_queued(&mut self, tab: TabId, sequence: u64) -> Result<(), BackendError> {
        let draft = self
            .drafts
            .iter_mut()
            .find(|draft| draft.id == tab)
            .ok_or(BackendError::Protocol)?;
        draft.navigation = Some(Navigation {
            sequence,
            admitted: false,
        });
        Ok(())
    }

    /// Admission is distinct from commit. Older request outcomes cannot adopt
    /// the latest submitted draft, including after tab switches.
    pub fn navigation_admitted(&mut self, tab: TabId, sequence: u64) {
        if let Some(navigation) = self
            .drafts
            .iter_mut()
            .find(|draft| draft.id == tab)
            .and_then(|draft| draft.navigation.as_mut())
            .filter(|navigation| navigation.sequence == sequence)
        {
            navigation.admitted = true;
        }
    }

    pub fn navigation_superseded(&mut self, tab: TabId, sequence: u64) {
        let Some(url) = self
            .tabs
            .iter()
            .find(|model| model.id == tab)
            .map(|model| model.url.clone())
        else {
            return;
        };
        let mut reset = false;
        if let Some(draft) = self
            .drafts
            .iter_mut()
            .find(|draft| draft.id == tab)
            .filter(|draft| {
                draft
                    .navigation
                    .as_ref()
                    .is_some_and(|n| n.sequence == sequence)
            })
        {
            draft.navigation = None;
            draft.pending_from = None;
            draft.edited = false;
            draft.invalid = false;
            draft.text = url.clone();
            reset = true;
        }
        if reset && self.active == Some(tab) {
            self.ui
                .update(self.address, |field, cx| field.set_text(cx, &url));
            self.show_error(false);
            self.redraw = true;
        }
    }

    pub fn navigation_rejected(&mut self, tab: TabId, sequence: u64) {
        if let Some(draft) = self
            .drafts
            .iter_mut()
            .find(|draft| draft.id == tab)
            .filter(|draft| {
                draft
                    .navigation
                    .as_ref()
                    .is_some_and(|n| n.sequence == sequence)
            })
        {
            draft.navigation = None;
            draft.pending_from = None;
            draft.edited = true;
        }
    }

    /// The engine owner observed this request's exact accepted document commit,
    /// then sent the actual current metadata before this notification. Redirects do not compare URLs.
    pub fn navigation_committed(&mut self, tab: TabId, sequence: u64, url: &str, document: u64) {
        let mut committed = false;
        if let Some(draft) = self.drafts.iter_mut().find(|draft| draft.id == tab) {
            committed = document != 0
                && draft.navigation.as_ref().is_some_and(|navigation| {
                    navigation.sequence == sequence && navigation.admitted
                });
            if committed {
                draft.text = url.into();
                draft.edited = false;
                draft.invalid = false;
                draft.navigation = None;
                draft.pending_from = None;
            }
        }
        if committed && self.active == Some(tab) {
            self.ui
                .update(self.address, |field, cx| field.set_text(cx, url));
            self.show_error(false);
            self.redraw = true;
        }
    }

    pub fn navigate_error(&mut self, tab: TabId, _reason: &str) -> Result<Effects, BackendError> {
        if let Some(draft) = self.drafts.iter_mut().find(|d| d.id == tab) {
            draft.invalid = true;
            draft.pending_from = None;
            draft.navigation = None;
            draft.edited = true;
        }
        if self.active == Some(tab) {
            self.show_error(true);
            self.focus_address(false);
        }
        self.pump()
    }

    pub fn event(&mut self, event: Event, now: u64) -> Result<Effects, BackendError> {
        self.ui.backend_mut().now = now;
        let mut direct = Effects::default();
        match event {
            Event::Input(input) => self.route_input(input, &mut direct),
            Event::Text(_) | Event::Preedit(_) if !self.window_focus => {}
            Event::Text(text) => {
                if self.page_focus {
                    direct.page_events.push(PageEvent::Text(text));
                } else {
                    self.enqueue(BackendEvent::Text(text));
                }
            }
            Event::Preedit(preedit) => {
                if self.page_focus {
                    direct.page_events.push(PageEvent::Preedit(preedit));
                } else {
                    self.enqueue(BackendEvent::Preedit(preedit));
                }
            }
            Event::TextEdit(edit) => {
                if self.page_focus {
                    direct.commands.push(Command::TextReply(input::TextReply {
                        session: edit.session,
                        sequence: edit.sequence,
                        accepted: false,
                        state: None,
                    }));
                } else {
                    self.enqueue(BackendEvent::TextEdit(edit));
                }
            }
            Event::Focus(focused) => {
                self.window_focus = focused;
                if !focused {
                    self.cancel_paste();
                }
                self.enqueue(BackendEvent::Focus(focused && !self.page_focus));
                if self.page_focus {
                    direct.page_events.push(PageEvent::Focus(focused));
                }
            }
            Event::Clipboard(result) => {
                if self.paste_pending {
                    self.paste_pending = false;
                    match result {
                        Ok(text) if !self.page_focus && self.window_focus => {
                            self.ui.backend_mut().clipboard = text;
                            self.enqueue(BackendEvent::Clipboard);
                        }
                        _ => self.ui.cancel_pending_paste(),
                    }
                }
            }
        }
        let mut pumped = self.pump()?;
        direct.actions.append(&mut pumped.actions);
        direct.page_events.append(&mut pumped.page_events);
        direct.commands.append(&mut pumped.commands);
        direct.redraw |= pumped.redraw;
        Ok(direct)
    }
    pub fn tick(&mut self, now: u64) -> Result<Effects, BackendError> {
        self.ui.backend_mut().now = now;
        self.pump()
    }

    /// Page caret coordinates are local to its viewport, unlike native window coordinates.
    pub fn page_text_state(&self, mut state: TextState) -> TextState {
        state.caret_rect.x = state.caret_rect.x.saturating_add(self.viewport().x);
        state.caret_rect.y = state.caret_rect.y.saturating_add(self.viewport().y);
        state.caret_rect = state.caret_rect.intersect(self.viewport());
        state
    }

    /// Builds owned pixels. The caller publishes them only after the real FrameDone.
    pub fn compose(
        &self,
        page: Option<PageFrame<'_>>,
        out: &mut Vec<u32>,
    ) -> Result<(), ChromeError> {
        let viewport = self.viewport();
        if let Some(page) = &page {
            if page.width != viewport.w
                || page.height != viewport.h
                || page.rgba.len() != viewport.w as usize * viewport.h as usize * 4
            {
                return Err(ChromeError::Geometry);
            }
        }
        out.resize(self.width as usize * self.height as usize, 0xffff_ffff);
        out.fill(0xffff_ffff);
        let chrome = self.ui.canvas().pixels();
        if chrome.len() != self.width as usize * self.canvas_height() as usize {
            return Err(ChromeError::Geometry);
        }
        if let Some(page) = page.filter(|_| !self.sheet) {
            rgba_to_xrgb(
                page.rgba,
                viewport.w as usize,
                viewport.h as usize,
                viewport.w as usize * 4,
                RowOrder::TopDown,
                &mut out[self.width as usize * viewport.y as usize..],
            )
            .map_err(ChromeError::Pixels)?;
        }
        out[..chrome.len()].copy_from_slice(chrome);
        Ok(())
    }

    fn enqueue(&mut self, event: BackendEvent) {
        self.ui.backend_mut().pending.push_back(event);
    }
    fn cancel_paste(&mut self) {
        self.paste_pending = false;
        self.ui.cancel_pending_paste();
    }
    fn remember_draft(&mut self) {
        let text = self.address_text();
        if let Some(d) = self.drafts.iter_mut().find(|d| Some(d.id) == self.active) {
            d.text = text;
        }
    }
    fn focus_address(&mut self, select: bool) {
        if self.page_focus {
            self.commands.push(Command::PageFocus(false));
        }
        self.page_focus = false;
        self.enqueue(BackendEvent::Focus(self.window_focus));
        self.ui.focus(self.address);
        if select {
            self.ui
                .update(self.address, |field, cx| field.select_all(cx));
        }
        if let Some(d) = self.drafts.iter_mut().find(|d| Some(d.id) == self.active) {
            d.edited = true;
        }
    }
    fn focus_page(&mut self) {
        self.cancel_paste();
        if !self.page_focus {
            self.commands.push(Command::PageFocus(true));
        }
        self.page_focus = true;
        self.enqueue(BackendEvent::Focus(false));
    }
    fn rebuild_tabs(&mut self) {
        // Keep the active tab and new-tab button reachable at every window width.
        // Ctrl-Tab visits the whole model even when its labels cannot all fit.
        let count = ((self.width.saturating_sub(36)) / 56).max(1) as usize;
        let active = self
            .tabs
            .iter()
            .position(|t| Some(t.id) == self.active)
            .unwrap_or(0);
        let start = active
            .saturating_sub(count - 1)
            .min(self.tabs.len().saturating_sub(count));
        let shown: Vec<_> = self.tabs.iter().skip(start).take(count).cloned().collect();
        self.visible = shown.iter().map(|t| t.id).collect();
        let fallback = self.ui.intl().format(&m::new_tab());
        let selected = shown
            .iter()
            .position(|t| Some(t.id) == self.active)
            .unwrap_or(0);
        self.ui.update(self.tabs_widget, |bar, _| {
            while !bar.is_empty() {
                bar.remove(bar.len() - 1);
            }
            for tab in &shown {
                bar.push(tab_label(tab, &fallback));
            }
            bar.select(selected);
        });
        let Some(phone) = &mut self.phone else { return };
        for (_, row, _, _) in phone.rows.drain(..) {
            self.ui.remove(row);
        }
        for tab in &self.tabs {
            // The tab that's showing has the yellow of an active window's title tab around it.
            let row = Row::new().gap(4).padding(3);
            let row = if Some(tab.id) == self.active { row.background(oscar_desktop::theme::Theme::TAB) } else { row };
            let row = self.ui.add(phone.list, row);
            let show = self.ui.add(row, Button::plain(tab_label(tab, &fallback)));
            let close = self.ui.add(row, ToolButton::new(CLOSE, m::close_tab()));
            self.ui.set_flex(show, 1);
            self.ui.set_min_size(show, 0, TOUCH);
            self.ui.set_min_size(close, TOUCH, TOUCH);
            phone.rows.push((tab.id, row, show, close));
        }
    }
    fn route_input(&mut self, input: Input, out: &mut Effects) {
        // Windowd can deliver activation input before its coalesced focus notification.
        if !self.window_focus
            && !matches!(
                input,
                Input::Pointer { .. }
                    | Input::Key {
                        state: KeyState::Release,
                        ..
                    }
            )
        {
            return;
        }
        match input {
            Input::Pointer { x, y, down } => {
                let hit = if self.page_rect().contains(x, y) {
                    Target::Page
                } else {
                    Target::Chrome
                };
                if down && !self.pointer_down {
                    self.captured = Some(hit);
                    if hit == Target::Page {
                        self.focus_page();
                    } else {
                        self.page_focus = false;
                        self.commands.push(Command::PageFocus(false));
                        self.enqueue(BackendEvent::Focus(self.window_focus));
                    }
                }
                let target = self.captured.unwrap_or(hit);
                if self.pointer_target != Some(target) {
                    self.pointer_target = Some(target);
                    self.sync_cursor = target == Target::Chrome;
                }
                if target == Target::Page {
                    out.page_events.push(PageEvent::Input(Input::Pointer {
                        x: x.saturating_sub(self.viewport().x),
                        y: y.saturating_sub(self.viewport().y),
                        down,
                    }));
                } else {
                    self.enqueue(BackendEvent::Input(input));
                }
                if !down {
                    self.captured = None;
                }
                self.pointer_down = down;
            }
            Input::Wheel { x, y, delta } => {
                if self.page_rect().contains(x, y) {
                    out.page_events.push(PageEvent::Input(Input::Wheel {
                        x: x.saturating_sub(self.viewport().x),
                        y: y.saturating_sub(self.viewport().y),
                        delta,
                    }));
                } else {
                    self.enqueue(BackendEvent::Input(input));
                }
            }
            Input::SecondaryPress { x, y } => {
                if self.page_rect().contains(x, y) {
                    self.focus_page();
                    out.page_events
                        .push(PageEvent::Input(Input::SecondaryPress {
                            x: x.saturating_sub(self.viewport().x),
                            y: y.saturating_sub(self.viewport().y),
                        }));
                } else {
                    self.enqueue(BackendEvent::Input(input));
                }
            }
            Input::Key {
                usage,
                logical,
                state,
                mods,
            } => {
                if state == KeyState::Release {
                    if let Some(at) = self.suppressed.iter().position(|key| {
                        if usage != 0 {
                            key.0 == usage
                        } else {
                            *key == (usage, logical)
                        }
                    }) {
                        self.suppressed.remove(at);
                        return;
                    }
                } else if self.shortcut(logical, mods, out) {
                    if !self.suppressed.contains(&(usage, logical)) {
                        self.suppressed.push((usage, logical));
                    }
                    return;
                }
                if self.page_focus {
                    out.page_events.push(PageEvent::Input(input));
                } else {
                    self.enqueue(BackendEvent::Input(input));
                }
            }
            _ => {
                if self.page_focus {
                    out.page_events.push(PageEvent::Input(input));
                } else {
                    self.enqueue(BackendEvent::Input(input));
                }
            }
        }
    }
    fn shortcut(&mut self, key: Key, mods: Mods, out: &mut Effects) -> bool {
        let Some(active) = self.active else {
            return false;
        };
        if mods.shortcut() && !mods.has(Mods::ALT) {
            match key {
                Key::Character('l' | 'L') => {
                    self.focus_address(true);
                    return true;
                }
                Key::Character('t' | 'T') => {
                    self.new_tab_focus = true;
                    out.actions.push(Action::NewTab);
                    return true;
                }
                Key::Character('w' | 'W') => {
                    out.actions.push(Action::Close(active));
                    return true;
                }
                Key::Character('r' | 'R') => {
                    out.actions.push(Action::Reload(active));
                    return true;
                }
                Key::Tab => {
                    let at = self.tabs.iter().position(|t| t.id == active).unwrap();
                    let n = self.tabs.len();
                    let next = if mods.has(Mods::SHIFT) {
                        (at + n - 1) % n
                    } else {
                        (at + 1) % n
                    };
                    out.actions.push(Action::Activate(self.tabs[next].id));
                    return true;
                }
                _ => {}
            }
        }
        let action = match key {
            Key::Back => Some(Action::Back(active)),
            Key::Forward => Some(Action::Forward(active)),
            Key::Left if mods.has(Mods::ALT) => Some(Action::Back(active)),
            Key::Right if mods.has(Mods::ALT) => Some(Action::Forward(active)),
            _ => None,
        };
        if let Some(action) = action {
            out.actions.push(action);
            return true;
        }
        if !self.page_focus && key == Key::Escape {
            if let Some(tab) = self.tabs.iter().find(|t| t.id == active) {
                let url = tab.url.clone();
                self.ui
                    .update(self.address, |field, cx| field.set_text(cx, &url));
            }
            self.remember_draft();
            if let Some(draft) = self.drafts.iter_mut().find(|d| d.id == active) {
                draft.edited = false;
                draft.invalid = false;
                draft.pending_from = None;
                draft.navigation = None;
            }
            self.show_error(false);
            self.focus_page();
            return true;
        }
        false
    }
    fn pump(&mut self) -> Result<Effects, BackendError> {
        let mut out = Effects::default();
        loop {
            let event = self.ui.wait(self.ui.backend().now)?;
            match event {
                UiEvent::Timeout => break,
                UiEvent::Submitted(id) if id == self.address => {
                    if let Some(active) = self.active {
                        let text = self.address_text();
                        if let Some(d) = self.drafts.iter_mut().find(|d| d.id == active) {
                            d.text = text.clone();
                            d.invalid = false;
                            d.edited = false;
                            d.navigation = None;
                            d.pending_from = self
                                .tabs
                                .iter()
                                .find(|t| t.id == active)
                                .map(|t| t.url.clone());
                        }
                        self.show_error(false);
                        out.actions.push(Action::Navigate {
                            tab: active,
                            url: text,
                        });
                        self.focus_page();
                    }
                }
                UiEvent::Changed(id) if id == self.address => {
                    self.remember_draft();
                    if let Some(d) = self.drafts.iter_mut().find(|d| Some(d.id) == self.active) {
                        d.edited = true;
                        d.invalid = false;
                        d.pending_from = None;
                        d.navigation = None;
                    }
                    self.show_error(false);
                }
                UiEvent::FocusChanged(id, false) if id == self.address => self.cancel_paste(),
                UiEvent::Activated(id) if self.phone.as_ref().is_some_and(|phone| id == phone.tabs) => self.set_sheet(true),
                UiEvent::Activated(id) if self.phone.as_ref().is_some_and(|phone| id == phone.done) => self.set_sheet(false),
                UiEvent::Activated(id) if self.phone.as_ref().is_some_and(|phone| id == phone.new_tab) => {
                    self.set_sheet(false);
                    self.new_tab_focus = true;
                    out.actions.push(Action::NewTab);
                }
                UiEvent::Activated(id) if self.phone.as_ref().is_some_and(|phone| phone.rows.iter().any(|row| id == row.2)) => {
                    let tab = self.phone.as_ref().and_then(|phone| phone.rows.iter().find(|row| id == row.2)).map(|row| row.0);
                    self.set_sheet(false);
                    out.actions.extend(tab.map(Action::Activate));
                }
                UiEvent::Activated(id) if self.phone.as_ref().is_some_and(|phone| phone.rows.iter().any(|row| id == row.3)) => {
                    let tab = self.phone.as_ref().and_then(|phone| phone.rows.iter().find(|row| id == row.3)).map(|row| row.0);
                    out.actions.extend(tab.map(Action::Close));
                }
                UiEvent::Activated(id) => {
                    if let Some(active) = self.active {
                        if id == self.back {
                            out.actions.push(Action::Back(active));
                        } else if id == self.forward {
                            out.actions.push(Action::Forward(active));
                        } else if id == self.reload {
                            out.actions.push(Action::Reload(active));
                        }
                    }
                }
                UiEvent::TabSelected(id, index) if id == self.tabs_widget => {
                    if let Some(id) = self.visible.get(index) {
                        out.actions.push(Action::Activate(*id));
                    }
                }
                UiEvent::TabClosed(id, index) if id == self.tabs_widget => {
                    if let Some(id) = self.visible.get(index) {
                        out.actions.push(Action::Close(*id));
                    }
                }
                UiEvent::TabAdded(id) if id == self.tabs_widget => {
                    self.new_tab_focus = true;
                    out.actions.push(Action::NewTab);
                }
                _ => {}
            }
        }
        for command in std::mem::take(&mut self.ui.backend_mut().commands) {
            if matches!(command, Command::Cursor(_)) && self.pointer_target == Some(Target::Page) {
                continue;
            }
            if command == Command::ClipboardRead {
                self.paste_pending = true;
            }
            out.commands.push(command);
        }
        if std::mem::take(&mut self.sync_cursor) {
            out.commands.push(Command::Cursor(self.ui.backend().cursor));
        }
        out.commands.append(&mut self.commands);
        out.redraw = std::mem::take(&mut self.ui.backend_mut().changed);
        out.redraw |= std::mem::take(&mut self.redraw);
        Ok(out)
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    use std::{path::Path, sync::Arc};

    fn tab(url: &str) -> Tab {
        Tab {
            id: TabId(1),
            title: "Page".into(),
            url: url.into(),
            can_go_back: false,
            can_go_forward: false,
            loading: false,
        }
    }
    fn chrome() -> Chrome {
        let mut text = TextSystem::new(1 << 20);
        let font = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fonts/NotoSans-Regular.ttf"),
        )
        .unwrap();
        text.register_owned(Arc::from(font));
        let mut chrome = Chrome::new(text, Intl::new(&["en"])).unwrap();
        chrome
            .set_tabs(&[tab("https://a.example/")], TabId(1))
            .unwrap();
        chrome.event(Event::Focus(true), 0).unwrap();
        chrome
    }
    fn submit(chrome: &mut Chrome, url: &str, sequence: u64) {
        chrome.focus_address(true);
        chrome.event(Event::Text(url.into()), 0).unwrap();
        let effects = chrome
            .event(Event::Input(Input::press(Key::Enter, Mods::default())), 0)
            .unwrap();
        chrome
            .event(
                Event::Input(Input::Key {
                    usage: 0,
                    logical: Key::Enter,
                    state: KeyState::Release,
                    mods: Mods::default(),
                }),
                0,
            )
            .unwrap();
        assert!(
            effects.actions.iter().any(
                |action| matches!(action, Action::Navigate {url:submitted,..} if submitted==url)
            )
        );
        chrome.navigation_queued(TabId(1), sequence).unwrap();
    }
    fn metadata(chrome: &mut Chrome, url: &str, document: u64) {
        let _ = document; // Unattributed real metadata must never release a submitted draft.
        chrome.set_tabs(&[tab(url)], TabId(1)).unwrap();
    }

    #[test]
    fn unattributed_old_commits_cannot_replace_submission_and_admitted_redirect_commits() {
        let mut chrome = chrome();
        submit(&mut chrome, "https://c.example/", 11);
        metadata(&mut chrome, "https://b.example/", 2);
        assert_eq!(chrome.tabs[0].url, "https://b.example/");
        assert_eq!(chrome.address_text(), "https://c.example/");
        chrome.navigation_admitted(TabId(1), 10);
        metadata(&mut chrome, "https://b.example/", 2);
        assert_eq!(chrome.address_text(), "https://c.example/");
        chrome.navigation_admitted(TabId(1), 11);
        metadata(&mut chrome, "https://b.example/", 2);
        assert_eq!(chrome.address_text(), "https://c.example/");
        metadata(&mut chrome, "https://redirect.example/", 3);
        assert_eq!(chrome.address_text(), "https://c.example/");
        chrome.navigation_committed(TabId(1), 11, "https://redirect.example/", 3);
        assert_eq!(chrome.address_text(), "https://redirect.example/");
    }

    #[test]
    fn superseded_admission_and_absent_document_do_not_release_newer_submission() {
        let mut chrome = chrome();
        submit(&mut chrome, "https://first.example/", 11);
        submit(&mut chrome, "b.example", 12);
        chrome.navigation_admitted(TabId(1), 11);
        chrome.navigation_committed(TabId(1), 11, "https://old.example/", 1);
        metadata(&mut chrome, "https://b.example/", 2);
        assert_eq!(chrome.address_text(), "b.example");
        chrome.navigation_admitted(TabId(1), 12);
        chrome.navigation_committed(TabId(1), 12, "https://b.example/", 0);
        metadata(&mut chrome, "https://b.example/", 0);
        assert_eq!(chrome.address_text(), "b.example");
        metadata(&mut chrome, "https://b.example/", 3);
        assert_eq!(chrome.address_text(), "b.example");
        chrome.navigation_committed(TabId(1), 12, "https://b.example/", 3);
        assert_eq!(chrome.address_text(), "https://b.example/");
    }
    #[test]
    fn rejected_navigation_keeps_editable_submission_and_old_metadata_cannot_replace_it() {
        let mut chrome = chrome();
        submit(&mut chrome, "https://c.example/", 11);
        chrome.navigation_rejected(TabId(1), 10);
        metadata(&mut chrome, "https://b.example/", 2);
        assert_eq!(chrome.address_text(), "https://c.example/");
        chrome.navigation_rejected(TabId(1), 11);
        metadata(&mut chrome, "https://d.example/", 3);
        assert_eq!(chrome.address_text(), "https://c.example/");
        assert!(chrome.drafts[0].navigation.is_none());
        assert!(chrome.drafts[0].edited);
    }

    #[test]
    fn closed_tab_late_admission_and_commit_cannot_resurrect_its_draft() {
        let mut chrome = chrome();
        submit(&mut chrome, "https://c.example/", 11);
        let mut remaining = tab("https://remaining.example/");
        remaining.id = TabId(2);
        chrome.set_tabs(&[remaining], TabId(2)).unwrap();
        chrome.navigation_admitted(TabId(1), 11);
        chrome.navigation_committed(TabId(1), 11, "https://c.example/", 3);
        assert_eq!(chrome.active, Some(TabId(2)));
        assert_eq!(chrome.address_text(), "https://remaining.example/");
        assert_eq!(chrome.drafts.len(), 1);
        assert_eq!(chrome.drafts[0].id, TabId(2));
    }
    #[test]
    fn history_supersession_resets_only_the_matching_submitted_guard() {
        let mut chrome = chrome();
        submit(&mut chrome, "https://c.example/", 11);
        chrome.navigation_superseded(TabId(1), 11);
        assert_eq!(chrome.address_text(), "https://a.example/");
        submit(&mut chrome, "https://new.example/", 12);
        chrome.navigation_superseded(TabId(1), 11);
        assert_eq!(chrome.address_text(), "https://new.example/");
        chrome.navigation_admitted(TabId(1), 12);
        chrome.navigation_committed(TabId(1), 12, "https://new.example/", 4);
        assert_eq!(chrome.address_text(), "https://new.example/");
    }
}
