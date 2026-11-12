//! Asynchronous text clipboard over the existing Oscar window connection.
//! The main UI loop is its only reader; no clipboard contents are cached here.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const LIMIT: usize = 16;
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target<T> {
    Page(T),
    Chrome(T),
}

fn change_target<R, T: Copy + Eq>(
    state: &mut State<R>,
    current: &mut Option<Target<T>>,
    next: Option<Target<T>>,
) -> Vec<Finished<R>> {
    if *current == next {
        return Vec::new();
    }
    *current = next;
    let finished = state.focus(false);
    if next.is_some() {
        state.focus(true);
    }
    finished
}

fn chrome_reply_current<T: Copy + Eq>(
    target: Option<Target<T>>,
    generation: u64,
    tab: T,
    reply_generation: u64,
) -> bool {
    target == Some(Target::Chrome(tab)) && generation == reply_generation
}

#[derive(Debug)]
enum Kind<R> {
    Read(R),
    Write(String),
}

#[derive(Debug)]
struct Command<R> {
    kind: Kind<R>,
    deadline: Instant,
}

struct Pending<R> {
    // None means a focus change cancelled the request. Its reply must still be
    // consumed before another read can use this uncorrelated wire protocol.
    reply: Option<R>,
    deadline: Instant,
}

#[derive(Debug, PartialEq, Eq)]
enum Finished<R> {
    Reply(R, Result<String, &'static str>),
    WriteFailed(&'static str),
}

struct State<R> {
    queue: VecDeque<Command<R>>,
    pending: Option<Pending<R>>,
    focused: bool,
    poisoned: bool,
    closed: bool,
}

impl<R> Default for State<R> {
    fn default() -> Self {
        Self {
            queue: VecDeque::new(),
            pending: None,
            focused: false,
            poisoned: false,
            closed: false,
        }
    }
}

impl<R> State<R> {
    fn enqueue(&mut self, kind: Kind<R>, now: Instant) -> Result<(), (Kind<R>, &'static str)> {
        let reason = if self.closed {
            Some("Native clipboard is closed")
        } else if self.poisoned {
            Some("Native clipboard reply stream is unavailable")
        } else if !self.focused {
            Some("Clipboard window is not focused")
        } else if self.pending.as_ref().is_some_and(|p| p.reply.is_none()) {
            Some("Previous native clipboard reply is pending")
        } else if self.queue.len() + usize::from(self.pending.is_some()) >= LIMIT {
            Some("Native clipboard request queue is full")
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err((kind, reason));
        }
        self.queue.push_back(Command {
            kind,
            deadline: now + TIMEOUT,
        });
        Ok(())
    }

    fn next(&mut self) -> Option<Command<R>> {
        if self.closed || self.poisoned || !self.focused || self.pending.is_some() {
            return None;
        }
        self.queue.pop_front()
    }

    fn sent_read(&mut self, reply: R, deadline: Instant) {
        debug_assert!(self.pending.is_none());
        self.pending = Some(Pending {
            reply: Some(reply),
            deadline,
        });
    }

    fn drain(&mut self, reason: &'static str) -> Vec<Finished<R>> {
        self.queue
            .drain(..)
            .map(|command| match command.kind {
                Kind::Read(reply) => Finished::Reply(reply, Err(reason)),
                Kind::Write(_) => Finished::WriteFailed(reason),
            })
            .collect()
    }

    fn poison(&mut self, reason: &'static str) -> Vec<Finished<R>> {
        self.poisoned = true;
        let mut finished = Vec::new();
        if let Some(reply) = self.pending.take().and_then(|p| p.reply) {
            finished.push(Finished::Reply(reply, Err(reason)));
        }
        finished.extend(self.drain(reason));
        finished
    }

    fn expire(&mut self, now: Instant) -> Vec<Finished<R>> {
        if self.pending.as_ref().is_some_and(|p| now >= p.deadline) {
            // A later packet has no request identifier in Event::Clipboard.
            // Never let it complete a newer request after this deadline.
            return self.poison("Native clipboard read timed out");
        }
        let mut kept = VecDeque::new();
        let mut finished = Vec::new();
        for command in self.queue.drain(..) {
            if now < command.deadline {
                kept.push_back(command);
            } else {
                finished.push(match command.kind {
                    Kind::Read(reply) => {
                        Finished::Reply(reply, Err("Native clipboard request expired"))
                    }
                    Kind::Write(_) => Finished::WriteFailed("Native clipboard offer expired"),
                });
            }
        }
        self.queue = kept;
        finished
    }

    fn receive(&mut self, text: String, now: Instant) -> Vec<Finished<R>> {
        let mut finished = self.expire(now);
        if self.closed || self.poisoned {
            return finished;
        }
        let Some(pending) = self.pending.take() else {
            finished.extend(self.poison("Unexpected native clipboard reply"));
            return finished;
        };
        if let Some(reply) = pending.reply {
            finished.push(Finished::Reply(reply, Ok(text)));
        }
        finished
    }

    fn cancel_read(&mut self, matches: impl Fn(&R) -> bool) -> Vec<Finished<R>> {
        let mut finished = Vec::new();
        if let Some(pending) = self.pending.as_mut() {
            if pending.reply.as_ref().is_some_and(&matches) {
                finished.push(Finished::Reply(
                    pending.reply.take().unwrap(),
                    Err("Clipboard owner changed"),
                ));
            }
        }
        let mut kept = VecDeque::new();
        for command in self.queue.drain(..) {
            match command.kind {
                Kind::Read(reply) if matches(&reply) => {
                    finished.push(Finished::Reply(reply, Err("Clipboard owner changed")))
                }
                kind => kept.push_back(Command {
                    kind,
                    deadline: command.deadline,
                }),
            }
        }
        self.queue = kept;
        finished
    }

    fn focus(&mut self, focused: bool) -> Vec<Finished<R>> {
        self.focused = focused;
        if focused {
            return Vec::new();
        }
        let mut finished = Vec::new();
        if let Some(reply) = self.pending.as_mut().and_then(|p| p.reply.take()) {
            finished.push(Finished::Reply(reply, Err("Clipboard window lost focus")));
        }
        finished.extend(self.drain("Clipboard window lost focus"));
        finished
    }

    fn shutdown(&mut self) -> Vec<Finished<R>> {
        self.closed = true;
        self.poison("Native clipboard is shutting down")
    }
}

#[cfg(target_os = "dross")]
mod native {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, HashMap};
    use std::rc::Rc;

    use crate::messages::{Event, Events, Owner};
    use dross_rt::Error;
    use oscar_browser_shell::{chrome::TabId, window::BrowserWindow};
    use oscar_desktop::protocol::MAX_CLIPBOARD;
    use servo::{ClipboardDelegate, StringRequest, WebView, WebViewDocumentId, WebViewId};

    enum Reply {
        Page { id: u64, owner: Owner },
        Chrome { owner: Owner, generation: u64 },
    }

    /// Main-thread-only owner of the one uncorrelated native clipboard stream.
    pub struct NativeClipboard {
        state: State<Reply>,
        target: Option<Target<Owner>>,
        generation: u64,
        chrome_replies: VecDeque<(Owner, u64, Result<String, &'static str>)>,
        page_replies: VecDeque<(u64, Owner, Result<String, &'static str>)>,
    }

    impl NativeClipboard {
        pub fn new() -> Self {
            Self {
                state: State::default(),
                target: None,
                generation: 0,
                chrome_replies: VecDeque::new(),
                page_replies: VecDeque::new(),
            }
        }

        fn complete(&mut self, finished: Vec<Finished<Reply>>) {
            for item in finished {
                match item {
                    Finished::Reply(Reply::Page { id, owner }, result) => {
                        self.page_replies.push_back((id, owner, result))
                    }
                    Finished::Reply(Reply::Chrome { owner, generation }, result) => {
                        self.chrome_replies.push_back((owner, generation, result))
                    }
                    Finished::WriteFailed(reason) => {
                        eprintln!("browser: clipboard offer failed: {reason}")
                    }
                }
            }
        }

        fn enqueue(&mut self, kind: Kind<Reply>) {
            if let Err((kind, reason)) = self.state.enqueue(kind, Instant::now()) {
                self.complete(vec![match kind {
                    Kind::Read(reply) => Finished::Reply(reply, Err(reason)),
                    Kind::Write(_) => Finished::WriteFailed(reason),
                }]);
            }
        }

        pub fn pump(&mut self, window: &mut BrowserWindow) -> Result<(), Error> {
            loop {
                let expired = self.state.expire(Instant::now());
                self.complete(expired);
                let Some(Command { kind, deadline }) = self.state.next() else {
                    break;
                };
                match kind {
                    Kind::Write(text) => match window.set_clipboard(&text) {
                        Ok(()) => {}
                        Err(Error::ShouldWait) => {
                            self.state.queue.push_front(Command {
                                kind: Kind::Write(text),
                                deadline,
                            });
                            break;
                        }
                        Err(error) => {
                            let failed = self.state.poison("Native clipboard offer failed");
                            self.complete(failed);
                            return Err(error);
                        }
                    },
                    Kind::Read(reply) => match window.request_clipboard() {
                        Ok(()) => {
                            self.state.sent_read(reply, deadline);
                            break;
                        }
                        Err(Error::ShouldWait) => {
                            self.state.queue.push_front(Command {
                                kind: Kind::Read(reply),
                                deadline,
                            });
                            break;
                        }
                        Err(error) => {
                            let mut failed = self.state.poison("Native clipboard request failed");
                            failed.push(Finished::Reply(
                                reply,
                                Err("Native clipboard request failed"),
                            ));
                            self.complete(failed);
                            return Err(error);
                        }
                    },
                }
            }
            Ok(())
        }

        pub fn receive(&mut self, text: String) {
            let finished = self.state.receive(text, Instant::now());
            self.complete(finished);
        }

        pub fn set_target(&mut self, target: Option<Target<Owner>>) {
            if self.target == target {
                return;
            }
            let finished = change_target(&mut self.state, &mut self.target, target);
            self.generation = self
                .generation
                .checked_add(1)
                .expect("clipboard focus generation");
            self.complete(finished);
        }

        pub fn read_chrome(&mut self) {
            if let Some(Target::Chrome(owner)) = self.target {
                self.enqueue(Kind::Read(Reply::Chrome {
                    owner,
                    generation: self.generation,
                }));
            }
        }

        pub fn write_chrome(&mut self, text: String) {
            if matches!(self.target, Some(Target::Chrome(_))) && text.len() <= MAX_CLIPBOARD {
                self.enqueue(Kind::Write(text));
            }
        }

        pub fn read_page(&mut self, id: u64, owner: Owner) {
            if self.target == Some(Target::Page(owner)) {
                self.enqueue(Kind::Read(Reply::Page { id, owner }));
            } else {
                self.page_replies
                    .push_back((id, owner, Err("Clipboard page is not focused")));
            }
        }

        pub fn write_page(&mut self, owner: Owner, text: String) {
            if self.target == Some(Target::Page(owner)) && text.len() <= MAX_CLIPBOARD {
                self.enqueue(Kind::Write(text));
            }
        }

        pub fn cancel_page(&mut self, id: u64, owner: Owner) {
            let matches = |reply: &Reply| matches!(reply,Reply::Page { id:pending,owner:scope } if *pending==id && *scope==owner);
            let finished = self.state.cancel_read(matches);
            self.complete(finished);
        }

        pub fn take_chrome_reply(&mut self) -> Option<Result<String, &'static str>> {
            while let Some((owner, generation, result)) = self.chrome_replies.pop_front() {
                if chrome_reply_current(self.target, self.generation, owner, generation) {
                    return Some(result);
                }
            }
            None
        }

        pub fn take_page_reply(&mut self) -> Option<(u64, Owner, Result<String, &'static str>)> {
            self.page_replies.pop_front()
        }
        pub fn shutdown(&mut self) {
            let finished = self.state.shutdown();
            self.complete(finished);
        }
    }

    struct ViewOwner {
        id: WebViewId,
        document: u64,
        actual: Option<WebViewDocumentId>,
    }

    /// Engine-thread-only callback table. StringRequest never enters a Send message.
    pub struct EngineClipboard {
        owner: Cell<Option<Owner>>,
        next: Cell<u64>,
        requests: RefCell<BTreeMap<u64, (Owner, StringRequest)>>,
        views: RefCell<HashMap<TabId, ViewOwner>>,
        events: Rc<Events>,
    }

    pub struct PageClipboard {
        tab: TabId,
        transport: Rc<EngineClipboard>,
    }

    impl EngineClipboard {
        pub fn new(events: Rc<Events>) -> Rc<Self> {
            Rc::new(Self {
                owner: Cell::new(None),
                next: Cell::new(0),
                requests: RefCell::new(BTreeMap::new()),
                views: RefCell::new(HashMap::new()),
                events,
            })
        }
        pub fn page(self: &Rc<Self>, tab: TabId) -> Rc<PageClipboard> {
            Rc::new(PageClipboard {
                tab,
                transport: self.clone(),
            })
        }
        pub fn document(&self, tab: TabId, document: u64, actual: Option<WebViewDocumentId>) {
            if let Some(view) = self.views.borrow_mut().get_mut(&tab) {
                view.document = document;
                view.actual = actual;
            }
        }
        pub fn set_owner(&self, owner: Option<Owner>) {
            if self.owner.replace(owner) == owner {
                return;
            }
            let pending = std::mem::take(&mut *self.requests.borrow_mut());
            for (id, (owner, request)) in pending {
                let _ = self.events.emit(Event::ClipboardCancel { id, owner });
                request.failure("Clipboard focus changed".into());
            }
        }
        pub fn close(&self, tab: TabId) {
            if self.owner.get().is_some_and(|owner| owner.tab == tab) {
                self.set_owner(None);
            }
            self.views.borrow_mut().remove(&tab);
        }
        pub fn reply(&self, id: u64, owner: Owner, result: Result<String, &'static str>) {
            if self.owner.get() != Some(owner) {
                return;
            }
            if !self
                .requests
                .borrow()
                .get(&id)
                .is_some_and(|(expected, _)| *expected == owner)
            {
                return;
            }
            let (_, request) = self.requests.borrow_mut().remove(&id).unwrap();
            match result {
                Ok(text) => request.success(text),
                Err(reason) => request.failure(reason.into()),
            }
        }
        pub fn shutdown(&self) {
            self.set_owner(None);
        }
    }

    impl PageClipboard {
        pub fn bind(&self, view: &WebView) {
            let old = self.transport.views.borrow_mut().insert(
                self.tab,
                ViewOwner {
                    id: view.id(),
                    document: 0,
                    actual: None,
                },
            );
            assert!(old.is_none(), "clipboard page already bound");
        }
        fn owner(&self, view: &WebView) -> Option<Owner> {
            let owner = self.transport.owner.get()?;
            let views = self.transport.views.borrow();
            let known = views.get(&self.tab)?;
            (owner.tab == self.tab
                && owner.document != 0
                && owner.document == known.document
                && known.id == view.id()
                && known.actual == view.committed_document())
            .then_some(owner)
        }
    }

    impl ClipboardDelegate for PageClipboard {
        fn clear(&self, view: WebView) {
            self.set_text(view, String::new());
        }
        fn set_text(&self, view: WebView, text: String) {
            if text.len() > MAX_CLIPBOARD {
                eprintln!("browser: clipboard offer exceeds native text limit");
                return;
            }
            if let Some(owner) = self.owner(&view) {
                let _ = self
                    .transport
                    .events
                    .emit(Event::ClipboardWrite { owner, text });
            }
        }
        fn get_text(&self, view: WebView, request: StringRequest) {
            let Some(owner) = self.owner(&view) else {
                request.failure("Clipboard page is not focused".into());
                return;
            };
            if self.transport.requests.borrow().len() >= LIMIT {
                request.failure("Native clipboard request queue is full".into());
                return;
            }
            let id = self
                .transport
                .next
                .get()
                .checked_add(1)
                .expect("clipboard request identity");
            self.transport.next.set(id);
            self.transport
                .requests
                .borrow_mut()
                .insert(id, (owner, request));
            if self
                .transport
                .events
                .emit(Event::ClipboardRead { id, owner })
                .is_err()
            {
                let (_, request) = self.transport.requests.borrow_mut().remove(&id).unwrap();
                request.failure("Native clipboard is closed".into());
            }
        }
    }
}

#[cfg(target_os = "dross")]
pub use native::{EngineClipboard, NativeClipboard};

#[cfg(test)]
mod tests {
    use super::*;

    fn focused() -> State<u8> {
        let mut state = State::default();
        state.focus(true);
        state
    }

    fn send(state: &mut State<u8>) {
        let Command { kind, deadline } = state.next().unwrap();
        let Kind::Read(reply) = kind else {
            panic!("read expected")
        };
        state.sent_read(reply, deadline);
    }

    #[test]
    fn document_cancel_keeps_wire_tombstone_and_removes_only_matching_queued_callback() {
        let mut state = focused();
        let now = Instant::now();
        state.enqueue(Kind::Read(1), now).unwrap();
        send(&mut state);
        state.enqueue(Kind::Read(2), now).unwrap();
        state.enqueue(Kind::Read(3), now).unwrap();
        assert_eq!(
            state.cancel_read(|id| *id == 1 || *id == 3),
            [
                Finished::Reply(1, Err("Clipboard owner changed")),
                Finished::Reply(3, Err("Clipboard owner changed"))
            ]
        );
        assert!(state.pending.as_ref().unwrap().reply.is_none());
        assert!(state.next().is_none());
        assert!(state.enqueue(Kind::Read(4), now).is_err());
        assert!(
            state
                .receive("late old-document secret".into(), now)
                .is_empty()
        );
        send(&mut state);
        assert_eq!(
            state.receive("current".into(), now),
            [Finished::Reply(2, Ok("current".into()))]
        );
        assert!(state.queue.is_empty());
    }

    #[test]
    fn fifo_and_only_one_wire_read() {
        let mut state = focused();
        let now = Instant::now();
        state.enqueue(Kind::Write("copied".into()), now).unwrap();
        state.enqueue(Kind::Read(1), now).unwrap();
        state.enqueue(Kind::Read(2), now).unwrap();
        assert!(matches!(state.next().unwrap().kind, Kind::Write(text) if text == "copied"));
        send(&mut state);
        assert!(state.next().is_none());
        assert_eq!(
            state.receive("actual".into(), now),
            [Finished::Reply(1, Ok("actual".into()))]
        );
        send(&mut state);
        assert_eq!(
            state.receive(String::new(), now),
            [Finished::Reply(2, Ok(String::new()))]
        );
    }

    #[test]
    fn timeout_and_late_reply_cannot_complete_new_read() {
        let mut state = focused();
        let now = Instant::now();
        state.enqueue(Kind::Read(1), now).unwrap();
        send(&mut state);
        state.enqueue(Kind::Read(2), now).unwrap();
        let result = state.expire(now + TIMEOUT);
        assert_eq!(result.len(), 2);
        assert!(
            result
                .iter()
                .all(|x| matches!(x, Finished::Reply(_, Err(_))))
        );
        assert!(state.enqueue(Kind::Read(3), now + TIMEOUT).is_err());
        assert!(state.receive("late".into(), now + TIMEOUT).is_empty());
        assert!(state.pending.is_none());
    }

    #[test]
    fn focus_loss_cancels_and_old_reply_is_drained_before_reuse() {
        let mut state = focused();
        let now = Instant::now();
        state.enqueue(Kind::Read(1), now).unwrap();
        send(&mut state);
        assert!(matches!(
            &state.focus(false)[..],
            [Finished::Reply(1, Err(_))]
        ));
        state.focus(true);
        assert!(state.enqueue(Kind::Read(2), now).is_err());
        assert!(state.receive("old".into(), now).is_empty());
        state.enqueue(Kind::Read(3), now).unwrap();
        send(&mut state);
        assert_eq!(
            state.receive("new".into(), now),
            [Finished::Reply(3, Ok("new".into()))]
        );
    }

    #[test]
    fn shutdown_drains_all_callbacks_and_rejects_new_work() {
        let mut state = focused();
        let now = Instant::now();
        state.enqueue(Kind::Read(1), now).unwrap();
        send(&mut state);
        state.enqueue(Kind::Read(2), now).unwrap();
        assert_eq!(state.shutdown().len(), 2);
        assert!(state.shutdown().is_empty());
        assert!(state.receive("late".into(), now).is_empty());
        assert!(state.enqueue(Kind::Read(3), now).is_err());
    }

    #[test]
    fn queue_bound_and_unsent_deadlines_are_enforced() {
        let mut state = focused();
        let now = Instant::now();
        for reply in 0..LIMIT as u8 {
            state.enqueue(Kind::Read(reply), now).unwrap();
        }
        assert!(state.enqueue(Kind::Read(255), now).is_err());
        assert_eq!(state.expire(now + TIMEOUT).len(), LIMIT);
        assert!(!state.poisoned);
        assert!(state.enqueue(Kind::Read(255), now + TIMEOUT).is_ok());
    }

    #[test]
    fn unsolicited_reply_is_not_cached_for_a_later_read() {
        let mut state = focused();
        let now = Instant::now();
        assert!(state.receive("unsolicited".into(), now).is_empty());
        assert!(state.enqueue(Kind::Read(1), now).is_err());
    }

    #[test]
    fn every_page_chrome_tab_or_close_transition_cancels_then_drains_old_wire_read() {
        for next in [
            Some(Target::Chrome(1)),
            Some(Target::Page(2)),
            Some(Target::Chrome(2)),
            None,
        ] {
            let mut state = State::default();
            let mut target = None;
            change_target(&mut state, &mut target, Some(Target::Page(1)));
            let now = Instant::now();
            state.enqueue(Kind::Read(7), now).unwrap();
            send(&mut state);
            assert!(matches!(
                &change_target(&mut state, &mut target, next)[..],
                [Finished::Reply(7, Err(_))]
            ));
            assert!(
                state
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.reply.is_none())
            );
            assert!(state.enqueue(Kind::Read(8), now).is_err());
            assert!(state.receive("old page secret".into(), now).is_empty());
            if next.is_some() {
                state.enqueue(Kind::Read(9), now).unwrap();
                send(&mut state);
                assert_eq!(
                    state.receive("new owner".into(), now),
                    [Finished::Reply(9, Ok("new owner".into()))]
                );
            } else {
                assert!(state.enqueue(Kind::Read(9), now).is_err());
            }
        }
    }

    #[test]
    fn address_tab_transition_and_stale_completion_generation_never_retarget() {
        let mut state = State::default();
        let mut target = None;
        change_target(&mut state, &mut target, Some(Target::Chrome(1)));
        let now = Instant::now();
        state.enqueue(Kind::Read(1), now).unwrap();
        send(&mut state);
        assert!(matches!(
            &change_target(&mut state, &mut target, Some(Target::Chrome(2)))[..],
            [Finished::Reply(1, Err(_))]
        ));
        assert!(state.enqueue(Kind::Read(2), now).is_err());
        assert!(state.receive("old address".into(), now).is_empty());
        assert!(!chrome_reply_current(target, 2, 1, 1));
        assert!(!chrome_reply_current(target, 2, 2, 1));
        assert!(chrome_reply_current(target, 2, 2, 2));
        assert!(!chrome_reply_current(Some(Target::Page(2)), 2, 2, 2));
        assert!(!chrome_reply_current(None, 2, 2, 2));
    }

    #[test]
    fn same_tab_document_replacement_cannot_reuse_an_old_native_read() {
        for owner in [Target::Page(1), Target::Chrome(1)] {
            let mut state = State::default();
            let mut target = None;
            change_target(&mut state, &mut target, Some(owner));
            let now = Instant::now();
            state.enqueue(Kind::Read(1), now).unwrap();
            send(&mut state);
            assert!(matches!(
                &change_target(&mut state, &mut target, None)[..],
                [Finished::Reply(1, Err(_))]
            ));
            change_target(&mut state, &mut target, Some(owner));
            assert!(state.enqueue(Kind::Read(2), now).is_err());
            assert!(state.receive("previous document".into(), now).is_empty());
            state.enqueue(Kind::Read(3), now).unwrap();
            send(&mut state);
            assert_eq!(
                state.receive("current document".into(), now),
                [Finished::Reply(3, Ok("current document".into()))]
            );
        }
        assert!(!chrome_reply_current(Some(Target::Chrome(1)), 3, 1, 1));
        assert!(chrome_reply_current(Some(Target::Chrome(1)), 3, 1, 3));
    }
}
