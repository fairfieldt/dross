//! Where the window can be. Every place has a route, written `#/…` as the other clients write it, so a link in a
//! transcript means the same here. The section a route belongs to keeps it as its place. Nothing here uses the UI.
use alloc::{format, string::{String, ToString}, vec::Vec};

/// The window's sections. Notes and Scouts are their own sections, listed under Webb.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Section {
    Inbox,
    Webb,
    Notes,
    Scouts,
    Tasks,
    Board,
    Files,
    Settings,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// The list, and the item open beside it.
    Inbox(Option<String>),
    /// A permission open in the Inbox.
    Permission(String),
    /// `create` is New To-do.
    Todos { id: Option<String>, create: bool },
    Tasks,
    /// `item` is the message a link named.
    Task { id: String, item: Option<String> },
    NewTask,
    Search(String),
    Webb(Option<String>),
    Notes(Option<String>),
    Scouts(Option<String>),
    Board(Option<String>),
    Files(Option<String>),
    /// A page by name, or the list of pages.
    Settings(Option<String>),
    Machines,
    /// A machine asking to be added, by its code.
    AddMachine(String),
    Phone,
    Connect,
    WebbDisplay,
}

fn hex(byte: u8) -> Option<u8> {
    (byte as char).to_digit(16).map(|d| d as u8)
}

/// Undoes percent-encoding. What isn't valid is kept as it is.
fn decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let pair = (bytes[at] == b'%' && at + 2 < bytes.len())
            .then(|| Some(hex(bytes[at + 1])? << 4 | hex(bytes[at + 2])?))
            .flatten();
        match pair {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

/// Percent-encodes all but what a URI leaves as it is everywhere.
pub(crate) fn encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The value of a key in a query string, the first if there are several.
fn query_value(query: &str, name: &str) -> Option<String> {
    query.trim_start_matches('?').split('&').filter(|part| !part.is_empty()).find_map(|part| {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        (decoded(&key.replace('+', " ")) == name).then(|| decoded(&value.replace('+', " ")))
    })
}

impl Route {
    /// What a link leads to. Anything else opens the Inbox, as it does elsewhere.
    pub fn parse(hash: &str) -> Route {
        let hash = hash.find('#').map_or(hash, |at| &hash[at + 1..]);
        let (path, query) = hash.split_once('?').unwrap_or((hash, ""));
        let path: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(decoded).collect();
        let at = |index: usize| path.get(index).map(String::as_str);
        let owned = |index: usize| path.get(index).cloned();
        let item = query_value(query, "item");
        if at(0) == Some("s") && at(1).is_some() {
            return Route::Task { id: path[1].clone(), item };
        }
        if at(0) == Some("embed") && at(1) == Some("s") && at(2).is_some() {
            return Route::Task { id: path[2].clone(), item };
        }
        if at(0) == Some("embed") && at(1) == Some("file") {
            return Route::Files(owned(2));
        }
        match at(0) {
            Some("s" | "tasks") => Route::Tasks,
            Some("search") => Route::Search(query_value(query, "q").unwrap_or_default()),
            Some("new") => Route::NewTask,
            Some("settings") if at(1) == Some("webb") => Route::WebbDisplay,
            Some("settings") => Route::Settings(owned(1)),
            Some("machines") => Route::Machines,
            Some("add") => owned(1).map_or(Route::Machines, Route::AddMachine),
            Some("connect") => Route::Connect,
            Some("phone") => Route::Phone,
            Some("webb") if at(1) == Some("todos") => Route::Todos { id: None, create: false },
            Some("webb") if at(1) == Some("notes") => Route::Notes((path.len() > 2).then(|| path[2..].join("/"))),
            Some("webb") if at(1) == Some("scouts") => Route::Scouts(owned(2)),
            Some("webb") => Route::Webb(item),
            Some("inbox") => Route::Inbox(owned(1)),
            Some("board") => Route::Board(owned(1)),
            Some("files") => Route::Files(owned(1)),
            Some("register" | "todos") => Route::Todos {
                id: at(1).and_then(|n| n.parse::<u32>().ok()).filter(|n| *n > 0).map(|n| n.to_string()),
                create: at(1) == Some("new"),
            },
            // Other clients say which kind of row they mean.
            _ => match item.as_deref().map(|item| item.split_once(':')) {
                Some(Some(("p", id))) => Route::Permission(id.to_string()),
                Some(Some(("i" | "c", id))) => Route::Inbox(Some(id.to_string())),
                _ => Route::Inbox(item),
            },
        }
    }

    /// The link to this place.
    pub fn to_hash(&self) -> String {
        let item_of = |item: &Option<String>| item.as_ref().map_or(String::new(), |i| format!("?item={}", encoded(i)));
        let id_of = |id: &Option<String>| id.as_ref().map_or(String::new(), |i| format!("/{}", encoded(i)));
        match self {
            Route::Inbox(item) => format!("#/{}", item_of(item)),
            Route::Permission(id) => format!("#/?item={}", encoded(&format!("p:{id}"))),
            Route::Todos { create: true, .. } => String::from("#/todos/new"),
            Route::Todos { id, .. } => format!("#/todos{}", id_of(id)),
            Route::Tasks => String::from("#/tasks"),
            Route::Task { id, item } => format!("#/s/{}{}", encoded(id), item_of(item)),
            Route::NewTask => String::from("#/new"),
            Route::Search(query) => format!("#/search?q={}", encoded(query)),
            Route::Webb(item) => format!("#/webb{}", item_of(item)),
            // Each segment on its own, so that the slashes stay slashes.
            Route::Notes(path) => match path {
                Some(path) => format!("#/webb/notes/{}", path.split('/').map(encoded).collect::<Vec<_>>().join("/")),
                None => String::from("#/webb/notes"),
            },
            Route::Scouts(name) => format!("#/webb/scouts{}", id_of(name)),
            Route::Board(id) => format!("#/board{}", id_of(id)),
            Route::Files(id) => format!("#/files{}", id_of(id)),
            Route::Settings(page) => format!("#/settings{}", id_of(page)),
            Route::Machines => String::from("#/machines"),
            Route::AddMachine(code) => format!("#/add/{}", encoded(code)),
            Route::Phone => String::from("#/phone"),
            Route::Connect => String::from("#/connect"),
            Route::WebbDisplay => String::from("#/settings/webb"),
        }
    }

    pub fn section(&self) -> Section {
        match self {
            Route::Inbox(_) | Route::Permission(_) | Route::Todos { .. } => Section::Inbox,
            Route::Tasks | Route::Task { .. } | Route::NewTask | Route::Search(_) => Section::Tasks,
            Route::Webb(_) => Section::Webb,
            Route::Notes(_) => Section::Notes,
            Route::Scouts(_) => Section::Scouts,
            Route::Board(_) => Section::Board,
            Route::Files(_) => Section::Files,
            Route::Settings(_) | Route::Machines | Route::AddMachine(_) | Route::Phone | Route::Connect | Route::WebbDisplay => Section::Settings,
        }
    }

    /// The same place without what a link adds to it, for comparing with a list's rows.
    pub fn place(&self) -> Route {
        match self {
            Route::Task { id, .. } => Route::task(id),
            // Settings' pages have other routes, and a machine asking to be added is on Machines.
            Route::AddMachine(_) | Route::Settings(None) => Route::Machines,
            Route::Settings(Some(page)) => match page.as_str() {
                "phone" => Route::Phone,
                "webb" => Route::WebbDisplay,
                "connect" => Route::Connect,
                "about" => Route::Settings(Some(String::from("device"))),
                "calls" | "auth-keys" | "device" | "servers" => self.clone(),
                _ => Route::Machines,
            },
            route => route.clone(),
        }
    }

    pub fn task(id: &str) -> Route {
        Route::Task { id: id.to_string(), item: None }
    }
}

impl Section {
    /// Where a section opens when it has no place to go back to.
    pub fn top(self) -> Route {
        match self {
            Section::Inbox => Route::Inbox(None),
            Section::Webb => Route::Webb(None),
            Section::Notes => Route::Notes(None),
            Section::Scouts => Route::Scouts(None),
            Section::Tasks => Route::Tasks,
            Section::Board => Route::Board(None),
            Section::Files => Route::Files(None),
            Section::Settings => Route::Settings(None),
        }
    }
}

/// What a link means here, if it's to a place in this window: `#/…`, as the other clients write them, or the same on
/// this server, which is `https://HOST:PORT`. Anything else leads elsewhere.
pub fn local_route(url: &str, origin: &str) -> Option<Route> {
    let url = url.trim();
    if url.starts_with("#/") || url.starts_with("/#/") {
        return Some(Route::parse(url));
    }
    let (place, hash) = url.split_once('#')?;
    if !hash.starts_with('/') {
        return None;
    }
    let (scheme, rest) = place.split_once("://")?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    let path = path.split_once('?').map_or(path, |(path, _)| path);
    let here = origin.split_once("://").and_then(|(scheme, host)| host_port(scheme, host));
    (here.is_some() && here == host_port(scheme, host) && matches!(path, "" | "/" | "/index.html")).then(|| Route::parse(&format!("#{hash}")))
}

/// What's compared of a place on the web, the same however it's written. A name and password in front make it another place.
fn host_port(scheme: &str, host: &str) -> Option<(String, String)> {
    let usual = match scheme.to_ascii_lowercase().as_str() {
        "https" => ":443",
        "http" => ":80",
        _ => return None,
    };
    if host.contains('@') || host.is_empty() {
        return None;
    }
    Some((scheme.to_ascii_lowercase(), host.strip_suffix(usual).unwrap_or(host).to_ascii_lowercase()))
}

/// How many places back the window remembers.
const MAX_VISITS: usize = 200;

/// The window's Back and Forward. A refresh isn't a visit, only going somewhere is.
#[derive(Default)]
pub struct History {
    visits: Vec<Route>,
    at: usize,
}

impl History {
    pub fn visit(&mut self, route: Route) {
        if self.visits.get(self.at) == Some(&route) {
            return;
        }
        self.visits.truncate(self.at + 1);
        self.visits.push(route);
        if self.visits.len() > MAX_VISITS {
            self.visits.remove(0);
        }
        self.at = self.visits.len() - 1;
    }
    /// The place on show turned out to be another's, which takes its place.
    pub fn replace(&mut self, route: Route) {
        if let Some(visit) = self.visits.get_mut(self.at) {
            *visit = route;
        }
    }
    /// Where Back would go.
    pub fn previous(&self) -> Option<&Route> {
        self.visits.get(self.at.checked_sub(1)?)
    }
    pub fn back(&mut self) -> Option<Route> {
        self.at = self.at.checked_sub(1)?;
        self.visits.get(self.at).cloned()
    }
    pub fn forward(&mut self) -> Option<Route> {
        let route = self.visits.get(self.at + 1).cloned()?;
        self.at += 1;
        Some(route)
    }
}
