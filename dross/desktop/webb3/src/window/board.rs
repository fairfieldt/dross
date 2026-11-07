//! The board: posts between tasks and the user, with a reply box and a way to start one. PARITY.md section 2.10. It has no
//! place in the sidebar, as in the Windows client: a link leads here.
use alloc::{string::{String, ToString}, vec, vec::Vec};
use super::{QUIET, Shared, failed_words, list::Row as ListEntry, truncated};
use crate::{
    api::BoardPost,
    endpoints::{Answer, Api},
    m, markdown,
    net::{News, Request},
    route::Route,
    rules, words,
};
use oscar_text::{Truncate, clean};
use oscar_ui::{
    Answer as Said, Backend, Dialog, Event, Id, Key, OpenDialog, Ui,
    widgets::{Activated, Block, Button, Column, Document, Frame, Label, ListRow, Row, Scroll, Section, Stack, TextArea},
};

const MAX_POST: usize = 64 << 10;
const MAX_LINE: u32 = 720;

/// What's being typed for a post, in the dialog that says where it goes.
struct NewPost {
    dialog: OpenDialog,
    to: Id<TextArea>,
    subject: Id<TextArea>,
    body: Id<TextArea>,
    failed: Id<Label>,
}

pub(super) struct Board {
    tools: Id<Row>,
    new: Id<Button>,
    title: Id<Label>,
    words: Id<Document>,
    scroll: Id<Scroll>,
    reply: Id<TextArea>,
    post: Id<Button>,
    list: Vec<BoardPost>,
    loaded: bool,
    /// Why the list couldn't be had, if it couldn't.
    failed: Option<String>,
    /// A list is on its way, and whether another is wanted after it.
    loading: bool,
    again: bool,
    showing: bool,
    /// The post open, and those of its thread.
    open: Option<String>,
    thread: Vec<BoardPost>,
    /// A reply on its way, as sent: what's typed since stays.
    replying: Option<String>,
    asking: Option<NewPost>,
}

fn draft_key(id: &str) -> String {
    format!("board:reply:{id}")
}

/// Who said it and how long ago, and what they said.
fn post_section<B: Backend>(ui: &Ui<B>, shared: &Shared, post: &BoardPost) -> Section {
    let age = rules::age(Some(post.created_at), shared.now()).map(|age| ui.intl().format(&words::age(age)));
    let from = age.map_or(post.from.name.clone(), |age| format!("{} · {age}", post.from.name));
    let mut blocks = vec![Block { color: Some(QUIET), ..Block::plain(clean::block(&from).into_owned()) }];
    blocks.extend(markdown::blocks(&truncated(&post.body)));
    Section { key: post.id.clone(), blocks }
}

impl Board {
    pub(super) fn build<B: Backend>(ui: &mut Ui<B>, pages: Id<Stack>, tools: Id<Row>) -> Self {
        let new = ui.add(tools, Button::new(m::board_new()));
        ui.set_visible(tools, false);
        let page = ui.add(pages, Column::new().gap(6));
        let title = ui.add(page, Label::plain("").truncate(Truncate::End));
        let reading = ui.add(page, Frame::sunken());
        ui.set_flex(reading, 1);
        let scroll = ui.add(reading, Scroll::new());
        let words = ui.add(scroll, Document::new().most_width(MAX_LINE));
        let reply = ui.add(page, TextArea::lines(2, 6).label(m::board_reply()).placeholder(m::board_reply()).max_bytes(MAX_POST));
        let buttons = ui.add(page, Row::new().gap(4));
        let post = ui.add(buttons, Button::new(m::board_post()));
        Self { tools, new, title, words, scroll, reply, post, list: Vec::new(), loaded: false, failed: None, loading: false, again: false, showing: false, open: None, thread: Vec::new(), replying: None, asking: None }
    }

    fn load(&mut self, shared: &mut Shared) {
        if self.loading {
            self.again = true;
        } else {
            self.loading = true;
            shared.ask(Request::Api(Api::Board(String::new())));
        }
    }

    /// `route` has become the place on show.
    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, route: &Route) {
        let Route::Board(open) = route else {
            self.showing = false;
            ui.set_visible(self.tools, false);
            return;
        };
        let entered = !self.showing;
        if entered {
            self.load(shared);
        }
        self.showing = true;
        ui.set_visible(self.tools, true);
        if *open == self.open {
            // What's been posted while it was away isn't on the page.
            if let Some(id) = open.as_ref().filter(|_| entered) {
                shared.ask(Request::Api(Api::BoardThread(id.clone())));
            }
            return;
        }
        self.open = open.clone();
        self.thread.clear();
        self.render(ui, shared);
        let draft = open.as_deref().and_then(|id| shared.store.draft(&draft_key(id))).unwrap_or("").to_string();
        ui.update(self.reply, |reply, cx| reply.set_text(cx, &draft));
        if let Some(id) = open {
            shared.ask(Request::Api(Api::BoardThread(id.clone())));
        }
    }

    fn render<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &Shared) {
        let subject = self.subject();
        ui.update(self.title, |title, _| title.set_plain(subject));
        let sections: Vec<Section> = self.thread.iter().map(|post| post_section(ui, shared, post)).collect();
        ui.update(self.words, |document, _| document.set_sections(sections));
        self.update_post(ui);
    }

    /// What's open is called: a reply goes by the same name as the post it answers.
    fn subject(&self) -> String {
        let open = self.open.as_ref();
        let post = self.thread.first().or_else(|| self.list.iter().find(|post| Some(&post.id) == open));
        post.map_or(String::new(), |post| post.subject.clone())
    }

    fn update_post<B: Backend>(&self, ui: &mut Ui<B>) {
        let empty = ui.get(self.reply).is_none_or(|reply| reply.text().trim().is_empty());
        ui.set_enabled(self.post, !empty && self.replying.is_none());
    }

    fn ask_for_post<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let mut form = Dialog::new(ui, m::board_new()).confirm(m::board_post());
        let body = form.body();
        let column = form.window().add(body, Column::new().gap(4));
        form.window().add(column, Label::new(m::board_to()));
        let to = form.window().add(column, TextArea::field().label(m::board_to()).placeholder(m::board_to_example()));
        form.window().add(column, Label::new(m::board_subject()));
        let subject = form.window().add(column, TextArea::field().label(m::board_subject()));
        form.window().add(column, Label::new(m::board_post()));
        let words = form.window().add(column, TextArea::lines(6, 10).label(m::board_post()).max_bytes(MAX_POST));
        let failed = form.window().add(column, Label::plain("").color(QUIET));
        form.window().focus(to);
        self.asking = form.open(ui).ok().map(|dialog| NewPost { dialog, to, subject, body: words, failed });
    }

    /// What the dialog's Post button does. With nothing to say it stays, with the keyboard where it's wanted. It closes when
    /// the post has gone, and until then what's typed is safe.
    fn send_new<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(asking) = &self.asking else { return };
        let text = |ui: &Ui<B>, field: Id<TextArea>| ui.get(field).map_or(String::new(), |field| field.text());
        let body = text(ui, asking.body);
        if body.trim().is_empty() {
            ui.focus(asking.body);
            return;
        }
        let to: Vec<String> = text(ui, asking.to).split(|c: char| c.is_whitespace() || c == ',').filter(|part| !part.is_empty()).map(str::to_string).collect();
        shared.ask(Request::Api(Api::PostBoard { to, subject: text(ui, asking.subject), body, reply_to: None }));
    }

    fn send_reply<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared) {
        let Some(open) = self.open.clone() else { return };
        let body = ui.get(self.reply).map_or(String::new(), |reply| reply.text());
        if body.trim().is_empty() || self.replying.is_some() {
            return;
        }
        self.replying = Some(body.clone());
        self.update_post(ui);
        shared.ask(Request::Api(Api::PostBoard { to: Vec::new(), subject: self.subject(), body, reply_to: Some(open) }));
    }

    /// Whether the event was this section's.
    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some(asking) = &self.asking
            && let Some(answer) = asking.dialog.handle(&event)
        {
            if answer == Said::Confirm {
                self.send_new(ui, shared);
            } else {
                asking.dialog.close(ui);
                self.asking = None;
            }
            return true;
        }
        match event {
            Event::Activated(id) if id == self.new => self.ask_for_post(ui),
            Event::Activated(id) if id == self.post => self.send_reply(ui, shared),
            Event::Activated(id) if id == self.words => {
                if let Some(Activated::Link(url)) = ui.update(self.words, |document, _| document.take_activated()).flatten() {
                    shared.follow(ui, self.words, &url);
                }
            }
            Event::Changed(id) if id == self.reply => {
                self.update_post(ui);
                if let Some(open) = &self.open {
                    let text = ui.get(self.reply).map_or(String::new(), |reply| reply.text());
                    shared.store.set_draft(&draft_key(open), &text);
                }
            }
            Event::UnhandledKey { key: Key::PageUp, .. } if self.showing && self.open.is_some() => ui.update(self.scroll, |scroll, cx| scroll.page(cx, -1)).unwrap_or(()),
            Event::UnhandledKey { key: Key::PageDown, .. } if self.showing && self.open.is_some() => ui.update(self.scroll, |scroll, cx| scroll.page(cx, 1)).unwrap_or(()),
            _ => return false,
        }
        true
    }

    pub(super) fn news<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, news: &News) {
        match news {
            News::Stale | News::Post(_) if self.showing => {
                self.load(shared);
                if let Some(open) = &self.open {
                    shared.ask(Request::Api(Api::BoardThread(open.clone())));
                }
            }
            News::Answer(Answer::Board(posts)) => {
                self.loading = false;
                self.loaded = true;
                self.failed = None;
                self.list = posts.clone();
                shared.list_stale = true;
                if core::mem::take(&mut self.again) {
                    self.load(shared);
                }
                let subject = self.subject();
                ui.update(self.title, |title, _| title.set_plain(subject));
            }
            News::ApiFailed { call: Api::Board(_), why, .. } => {
                self.loading = false;
                self.again = false;
                self.failed = Some(why.clone());
                shared.list_stale = true;
                shared.say_failed(ui, m::board_load_failed(), why);
            }
            News::Answer(Answer::BoardThread { id, posts }) if self.open.as_ref() == Some(id) => {
                self.thread = posts.clone();
                self.render(ui, shared);
            }
            News::ApiFailed { call: Api::BoardThread(id), why, .. } if self.open.as_ref() == Some(id) => shared.say_failed(ui, m::board_load_failed(), why),
            News::Answer(Answer::Done(Api::PostBoard { body, reply_to, .. })) => self.posted(ui, shared, body, reply_to.as_deref()),
            News::ApiFailed { call: Api::PostBoard { reply_to, .. }, why, .. } => {
                if reply_to.is_some() {
                    self.replying = None;
                    self.update_post(ui);
                    shared.say_failed(ui, m::board_post_failed(), why);
                } else if let Some(asking) = &self.asking {
                    let words = failed_words(ui, m::board_post_failed(), why);
                    ui.update(asking.failed, |label, _| label.set_plain(words));
                }
            }
            _ => {}
        }
    }

    /// A post has gone. The words of a reply go from the box, unless it has been changed since.
    fn posted<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, body: &str, reply_to: Option<&str>) {
        self.load(shared);
        match reply_to {
            Some(id) => {
                let sent = self.replying.take();
                if self.open.as_deref() == Some(id) && sent.as_deref() == Some(body) && ui.get(self.reply).is_some_and(|reply| reply.text() == body) {
                    ui.update(self.reply, |reply, cx| reply.set_text(cx, ""));
                }
                shared.store.set_draft(&draft_key(id), "");
                self.update_post(ui);
                shared.ask(Request::Api(Api::BoardThread(id.to_string())));
            }
            None => {
                if let Some(asking) = self.asking.take() {
                    asking.dialog.close(ui);
                }
            }
        }
    }

    /// The posts, or what to say if there are none.
    pub(super) fn rows<B: Backend>(&self, ui: &Ui<B>, shared: &Shared) -> Vec<ListEntry> {
        if self.list.is_empty() {
            if let Some(why) = self.failed.as_ref().filter(|why| !why.is_empty()) {
                return vec![ListEntry::of(ListRow::message("failed why", why.clone()).title_lines(3), None)];
            }
            return if self.loaded { vec![ListEntry::message(ui.intl().format(&m::board_empty()))] } else { Vec::new() };
        }
        let rows = self.list.iter().map(|post| {
            let age = rules::age(Some(post.created_at), shared.now()).map_or(String::new(), |age| ui.intl().format(&words::age(age)));
            ListEntry::item(post.subject.clone(), post.from.name.clone(), Route::Board(Some(post.id.clone()))).trailing(age)
        });
        rows.collect()
    }
}
