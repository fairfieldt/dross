//! Real WebViews share Servo and own separate page targets. Delegates retain no WebView handles.
use dpi::PhysicalSize;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use oscar_browser_shell::chrome::{Tab as Snapshot, TabId};
use oscar_desktop::canvas::Rect;
use oscar_desktop::protocol::{ContentType, Cursor, TextState};
use servo::{
    EmbedderControl, EmbedderControlId, InputMethodType, LoadStatus, RenderingContext, Servo,
    WebView, WebViewBuilder, WebViewDelegate, WebViewDocumentId,
};
use url::Url;

use crate::{
    clipboard::EngineClipboard,
    context::{Graphics, NativeRenderingContext},
    input::{InputState, Seat},
    navigation::{Admission, Navigation},
};

#[path = "input_method.rs"]
mod input_method;

pub struct Delegate {
    snapshot: RefCell<Snapshot>,
    pub redraw: Cell<bool>,
    // Scheduling only; the actual painted document identity gates readback.
    pub has_frame: Cell<bool>,
    pub closed: Cell<bool>,
    pub failed: RefCell<Option<String>>,
    pub cursor: Cell<Option<Cursor>>,
    pub last_cursor: Cell<Cursor>,
    input_method: RefCell<input_method::Owner<WebViewDocumentId, EmbedderControlId>>,
    pub text_state: Cell<TextState>,
    pub text_dirty: Cell<bool>,
    terminal: Cell<u64>,
    admission: RefCell<Option<(u64, Admission<WebViewDocumentId>)>>,
    admitted_document: Cell<Option<WebViewDocumentId>>,
    admission_commit: Cell<Option<WebViewDocumentId>>,
    /// When the current load started, until its first frame has been reported.
    load_started: Cell<Option<std::time::Instant>>,
    frame_reported: Cell<bool>,
    /// The page's controls to show (controls.rs), with the page that asks, and those it withdrew.
    controls: RefCell<Vec<(String, EmbedderControl)>>,
    hidden: RefCell<Vec<EmbedderControlId>>,
}

impl Delegate {
    fn new(id: TabId, url: &Url) -> Self {
        Self {
            snapshot: RefCell::new(Snapshot {
                id,
                title: "New tab".into(),
                url: url.to_string(),
                can_go_back: false,
                can_go_forward: false,
                loading: true,
            }),
            redraw: Cell::new(true),
            has_frame: Cell::new(false),
            closed: Cell::new(false),
            failed: RefCell::new(None),
            cursor: Cell::new(Some(Cursor::Arrow)),
            last_cursor: Cell::new(Cursor::Arrow),
            input_method: RefCell::new(Default::default()),
            text_state: Cell::new(TextState::default()),
            text_dirty: Cell::new(true),
            terminal: Cell::new(0),
            admission: RefCell::new(None),
            admitted_document: Cell::new(None),
            admission_commit: Cell::new(None),
            load_started: Cell::new(None),
            frame_reported: Cell::new(false),
            controls: RefCell::new(Vec::new()),
            hidden: RefCell::new(Vec::new()),
        }
    }
    fn update_input_document(&self, document: Option<WebViewDocumentId>) {
        if self.input_method.borrow_mut().document_changed(document) {
            self.text_state.set(TextState::default());
        }
        self.text_dirty.set(true);
    }
}

impl WebViewDelegate for Delegate {
    fn notify_navigation_admission(
        &self,
        _: WebView,
        request: servo::NavigationRequestId,
        result: Result<WebViewDocumentId, servo::NavigationRejection>,
    ) {
        self.admitted_document.set(result.as_ref().ok().copied());
        let result = match result {
            Ok(document) => Admission::Accepted(document),
            Err(servo::NavigationRejection::Busy) => Admission::Busy,
            Err(servo::NavigationRejection::Closed) => Admission::Closed,
            Err(servo::NavigationRejection::Rejected) => Admission::Rejected,
        };
        assert!(
            self.admission
                .borrow_mut()
                .replace((request.0, result))
                .is_none(),
            "multiple outstanding browser navigation admissions"
        );
    }
    fn notify_new_frame_ready(&self, _: WebView) {
        if let Some(started) = self.load_started.get().filter(|_| !self.frame_reported.get()) {
            self.frame_reported.set(true);
            println!("browser: load frame tab={} ms={}", self.snapshot.borrow().id.0, started.elapsed().as_millis());
        }
        self.has_frame.set(true);
        self.redraw.set(true);
    }
    fn notify_url_changed(&self, view: WebView, url: Url) {
        // Constellation sends admission before this pipeline's HistoryChanged.
        // Preserve the exact observation even if another document commits later
        // in the same owner pump. No URL is used as identity.
        if let Some(document) = view.committed_document() {
            if self.admitted_document.get() == Some(document) {
                self.admission_commit.set(Some(document));
            }
        }
        let mut snapshot = self.snapshot.borrow_mut();
        println!("browser: tab={} URL changed", snapshot.id.0);
        snapshot.url = url.to_string();
    }
    fn notify_history_changed(&self, _: WebView, entries: Vec<Url>, current: usize) {
        let mut snapshot = self.snapshot.borrow_mut();
        snapshot.can_go_back = current > 0;
        snapshot.can_go_forward = current
            .checked_add(1)
            .is_some_and(|next| next < entries.len());
        println!(
            "browser: tab={} history={current}/{}",
            snapshot.id.0,
            entries.len()
        );
    }
    fn notify_load_status_changed(&self, _: WebView, status: LoadStatus) {
        let mut snapshot = self.snapshot.borrow_mut();
        snapshot.loading = status != LoadStatus::Complete;
        if status == LoadStatus::Complete {
            self.terminal.set(
                self.terminal
                    .get()
                    .checked_add(1)
                    .expect("browser terminal load counter exhausted"),
            );
        }
        if status == LoadStatus::Started {
            self.load_started.set(Some(std::time::Instant::now()));
            self.frame_reported.set(false);
        }
        match self.load_started.get() {
            Some(started) if status != LoadStatus::Started => println!(
                "browser: load={status:?} tab={} ms={}",
                snapshot.id.0,
                started.elapsed().as_millis()
            ),
            _ => println!("browser: load={status:?} tab={}", snapshot.id.0),
        }
    }
    fn notify_page_title_changed(&self, _: WebView, title: Option<String>) {
        let mut snapshot = self.snapshot.borrow_mut();
        snapshot.title = title
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "New tab".into());
        println!("browser: tab={} title changed", snapshot.id.0);
    }
    fn notify_closed(&self, _: WebView) {
        self.closed.set(true);
    }
    fn notify_crashed(&self, _: WebView, reason: String, _: Option<String>) {
        *self.failed.borrow_mut() = Some(reason);
    }
    fn notify_cursor_changed(&self, _: WebView, cursor: servo::Cursor) {
        let cursor = match cursor {
            servo::Cursor::Text | servo::Cursor::VerticalText => Cursor::IBeam,
            servo::Cursor::Pointer => Cursor::Hand,
            servo::Cursor::EResize
            | servo::Cursor::WResize
            | servo::Cursor::EwResize
            | servo::Cursor::ColResize => Cursor::ResizeHorizontal,
            servo::Cursor::NResize
            | servo::Cursor::SResize
            | servo::Cursor::NsResize
            | servo::Cursor::RowResize => Cursor::ResizeVertical,
            _ => Cursor::Arrow,
        };
        self.last_cursor.set(cursor);
        self.cursor.set(Some(cursor));
    }
    fn show_embedder_control(&self, view: WebView, control: EmbedderControl) {
        match control {
            EmbedderControl::InputMethod(control) => {
                if control.id().webview_id != view.id() {
                    return;
                }
                let position = control.position();
                self.text_state.set(TextState {
                    enabled: true,
                    content_type: match control.input_method_type() {
                        InputMethodType::Password => ContentType::Password,
                        InputMethodType::Number => ContentType::Number,
                        _ => ContentType::Text,
                    },
                    caret_rect: Rect::new(
                        position.min.x,
                        position.min.y,
                        position.width().max(0) as u32,
                        position.height().max(0) as u32,
                    ),
                });
                self.text_dirty.set(true);
                // Patch91 dispatches only after real active-tree membership
                // agrees with this committed root, including valid iframes.
                self.input_method
                    .borrow_mut()
                    .show(view.committed_document(), control.id());
            }
            control => {
                // The page that asks, as its dialog says: the scheme, host and port of its address.
                let origin = view.url().map_or_else(String::new, |url| url.origin().ascii_serialization());
                self.controls.borrow_mut().push((origin, control));
            }
        }
    }
    fn hide_embedder_control(&self, _: WebView, id: EmbedderControlId) {
        if self.input_method.borrow_mut().hide(&id) {
            self.text_state.set(TextState::default());
            self.text_dirty.set(true);
        } else {
            self.hidden.borrow_mut().push(id);
        }
    }
}

pub struct Tab {
    pub id: TabId,
    pub view: WebView,
    pub context: Rc<NativeRenderingContext>,
    pub delegate: Rc<Delegate>,
    pub input: InputState,
    document: Option<WebViewDocumentId>,
    document_generation: u64,
    navigation: Navigation<WebViewDocumentId>,
}

impl Tab {
    pub fn url(&self) -> String {
        self.view
            .url()
            .map(|url| url.to_string())
            .unwrap_or_else(|| self.delegate.snapshot.borrow().url.clone())
    }

    pub fn supersede_navigation(&mut self) -> Option<u64> {
        self.navigation.supersede()
    }

    pub fn navigate(&mut self, sequence: u64, url: String) -> Result<Option<u64>, &'static str> {
        self.navigation.queue(sequence, url)
    }

    fn navigation_updates(&mut self) -> Result<Vec<crate::messages::Event>, String> {
        use crate::messages::Event;
        let mut updates = Vec::new();
        self.navigation
            .observe(self.view.committed_document(), self.delegate.terminal.get())
            .map_err(str::to_owned)?;
        if let Some((token, result)) = self.delegate.admission.borrow_mut().take() {
            if let Some((sequence, status)) = self.navigation.admit(token, result) {
                updates.push(Event::NavigationStatus {
                    tab: self.id,
                    sequence,
                    status,
                });
            }
        }
        if let Some(sequence) = self
            .navigation
            .committed(self.delegate.admission_commit.take())
        {
            let document = self.document_id();
            if document == 0 {
                return Err("admitted browser document has no committed generation".into());
            }
            updates.push(Event::NavigationCommitted {
                tab: self.id,
                sequence,
                url: self.url(),
                document,
            });
        }
        if let Some(attempt) = self.navigation.attempt().map_err(str::to_owned)? {
            self.delegate.admitted_document.set(None);
            self.delegate.admission_commit.set(None);
            self.view.load_tracked(
                Url::parse(&attempt.url).map_err(|e| e.to_string())?,
                servo::NavigationRequestId(attempt.token),
            );
        }
        Ok(updates)
    }

    pub fn document_id(&self) -> u64 {
        if self.document.is_some() && self.document == self.view.committed_document() {
            self.document_generation
        } else {
            0
        }
    }
}

pub struct Tabs {
    entries: Vec<Tab>,
    active: Option<TabId>,
    size: PhysicalSize<u32>,
    graphics: Graphics,
    retiring: Vec<(Rc<NativeRenderingContext>, Instant)>,
}

impl Tabs {
    pub fn new(size: PhysicalSize<u32>, graphics: Graphics) -> Self {
        Self {
            entries: Vec::new(),
            active: None,
            size,
            graphics,
            retiring: Vec::new(),
        }
    }
    pub fn active_id(&self) -> Option<TabId> {
        self.active
    }
    pub fn active(&self) -> Option<&Tab> {
        self.active
            .and_then(|id| self.entries.iter().find(|tab| tab.id == id))
    }
    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        self.active
            .and_then(|id| self.entries.iter_mut().find(|tab| tab.id == id))
    }
    pub fn get_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.entries.iter_mut().find(|tab| tab.id == id)
    }

    pub fn get(&self, id: TabId) -> Option<&Tab> {
        self.entries.iter().find(|tab| tab.id == id)
    }
    pub fn snapshots(&self) -> Vec<Snapshot> {
        self.entries
            .iter()
            .map(|tab| tab.delegate.snapshot.borrow().clone())
            .collect()
    }

    pub fn navigation_updates(&mut self) -> Result<Vec<crate::messages::Event>, String> {
        let mut updates = Vec::new();
        for tab in &mut self.entries {
            updates.extend(tab.navigation_updates()?);
        }
        Ok(updates)
    }

    pub fn metadata(&self) -> Vec<crate::messages::EngineTab> {
        self.entries
            .iter()
            .map(|tab| crate::messages::EngineTab {
                tab: tab.delegate.snapshot.borrow().clone(),
                document: tab.document_id(),
            })
            .collect()
    }

    pub fn open(
        &mut self,
        servo: &Servo,
        clipboard: &Rc<EngineClipboard>,
        id: TabId,
        url: Url,
        seat: &Seat,
    ) -> TabId {
        let context = Rc::new(
            match self.graphics {
                Graphics::Software => NativeRenderingContext::software(self.size),
                Graphics::Hardware => NativeRenderingContext::hardware(self.size),
            }
            .expect("tab rendering context"),
        );
        assert!(
            id.0 != 0 && self.get(id).is_none(),
            "duplicate browser tab identity"
        );
        let delegate = Rc::new(Delegate::new(id, &url));
        let page_clipboard = clipboard.page(id);
        let view = WebViewBuilder::new(servo, context.clone())
            .url(url)
            .delegate(delegate.clone())
            .clipboard_delegate(page_clipboard.clone())
            .build();
        page_clipboard.bind(&view);
        view.set_focused(false);
        view.hide();
        self.entries.push(Tab {
            id,
            view,
            context,
            delegate,
            input: InputState::default(),
            document: None,
            document_generation: 0,
            navigation: Navigation::default(),
        });
        self.activate(id, seat);
        println!("browser: tab={} created", id.0);
        id
    }

    pub fn activate(&mut self, id: TabId, seat: &Seat) {
        if self.active == Some(id) || self.get(id).is_none() {
            return;
        }
        if let Some(tab) = self.active_mut() {
            tab.input.cancel(&tab.view, seat);
            tab.view.set_focused(false);
            tab.view.hide();
        }
        self.active = Some(id);
        self.active_mut()
            .unwrap()
            .input
            .suppress_pointer_until_release(seat.primary);
        let tab = self.active().unwrap();
        if tab.context.size() != self.size {
            tab.view.resize(self.size);
        }
        tab.view.show();
        seat.reconcile(&tab.view);
        tab.delegate.redraw.set(true);
        tab.delegate.text_dirty.set(true);
        tab.delegate
            .cursor
            .set(Some(tab.delegate.last_cursor.get()));
        println!("browser: tab={} active", id.0);
    }

    pub fn set_page_focus(&mut self, focused: bool, seat: &Seat) {
        if let Some(tab) = self.active_mut() {
            if tab.view.focused() != focused {
                if !focused {
                    tab.input.cancel(&tab.view, seat);
                }
                tab.view.set_focused(focused);
                seat.reconcile(&tab.view);
                tab.delegate.text_dirty.set(true);
            }
        }
    }

    pub fn close(&mut self, id: TabId, seat: &Seat) {
        let Some(index) = self.entries.iter().position(|tab| tab.id == id) else {
            return;
        };
        let mut tab = self.entries.remove(index);
        tab.input.cancel(&tab.view, seat);
        tab.view.set_focused(false);
        tab.view.hide();
        self.retiring.push((tab.context.clone(), Instant::now()));
        if self.active == Some(id) {
            self.active = None;
            if let Some(next) = self
                .entries
                .get(index.min(self.entries.len().saturating_sub(1)))
                .map(|tab| tab.id)
            {
                self.activate(next, seat);
            }
        }
        // No delegate or clipboard wrapper retains a WebView clone. Dropping this
        // final embedding handle initiates Servo's ordinary per-view cleanup.
        drop(tab);
        println!("browser: tab={} closed", id.0);
    }

    pub fn closed(&self) -> Vec<TabId> {
        self.entries
            .iter()
            .filter(|tab| tab.delegate.closed.get())
            .map(|tab| tab.id)
            .collect()
    }

    pub fn check_failures(&self) {
        for tab in &self.entries {
            if let Some(reason) = tab.delegate.failed.borrow_mut().take() {
                panic!("browser tab {} engine: {reason}", tab.id.0);
            }
            if let Some(reason) = tab.context.take_failure() {
                panic!("browser tab {} rendering: {reason}", tab.id.0);
            }
        }
    }

    pub fn document_changes(&mut self) -> Vec<TabId> {
        let mut changed = Vec::new();
        for tab in &mut self.entries {
            let document = tab.view.committed_document();
            if tab.document != document {
                tab.document = document;
                tab.document_generation = tab
                    .document_generation
                    .checked_add(1)
                    .expect("document generation exhausted");
                tab.input.document_changed();
                tab.delegate.update_input_document(document);
                changed.push(tab.id);
            }
        }
        changed
    }

    pub fn shutdown(&mut self, seat: &Seat) {
        self.active = None;
        for mut tab in self.entries.drain(..) {
            tab.input.cancel(&tab.view, seat);
            tab.view.set_focused(false);
            tab.view.hide();
            self.retiring.push((tab.context.clone(), Instant::now()));
        }
    }

    pub fn resize(&mut self, size: PhysicalSize<u32>) {
        self.size = size;
        for tab in &self.entries {
            tab.view.resize(size);
            tab.delegate.redraw.set(true);
        }
    }

    pub fn reap_contexts(&mut self) {
        let mut at = 0;
        while at < self.retiring.len() {
            if Rc::strong_count(&self.retiring[at].0) == 1 {
                let (context, _) = self.retiring.remove(at);
                context.make_current().expect("retired tab context current");
                drop(context);
            } else {
                assert!(
                    self.retiring[at].1.elapsed() < Duration::from_secs(5),
                    "closed tab rendering context retained by engine"
                );
                at += 1;
            }
        }
    }

    /// Whether the GPU under the tabs is gone: its owner restarted or failed, and a tab's context can't be made
    /// current again (NativeGl(ContextLost)). Then nothing of it can be drained or released either.
    pub fn gpu_lost(&self) -> bool {
        matches!(self.graphics, Graphics::Hardware)
            && self.entries.iter().any(|tab| tab.context.make_current().is_err())
    }

    /// The tabs' addresses, the active one first.
    pub fn urls(&self) -> Vec<String> {
        let mut tabs: Vec<&Tab> = self.entries.iter().collect();
        tabs.sort_by_key(|tab| Some(tab.id) != self.active);
        tabs.iter().map(|tab| tab.url()).collect()
    }

    /// The pages' new controls, by tab, and the ones they withdrew.
    pub fn take_controls(&self) -> (Vec<(TabId, String, EmbedderControl)>, Vec<EmbedderControlId>) {
        let mut new = Vec::new();
        let mut hidden = Vec::new();
        for tab in &self.entries {
            new.extend(tab.delegate.controls.borrow_mut().drain(..).map(|(origin, control)| (tab.id, origin, control)));
            hidden.append(&mut tab.delegate.hidden.borrow_mut());
        }
        (new, hidden)
    }

    pub fn take_contexts(&mut self) -> Vec<Rc<NativeRenderingContext>> {
        self.retiring
            .drain(..)
            .map(|(context, _)| context)
            .collect()
    }
}
