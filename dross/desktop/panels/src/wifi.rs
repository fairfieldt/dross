//! Wi-Fi: the radio switch, the networks in range and saved, and joining one, over a `Wifi` control connection.
use crate::{Outcome, m};
use alloc::{format, string::String, vec::Vec};
use oscar_ui::{
    Backend, Event, Id, Ui,
    widgets::{Button, Checkbox, Column, Icon, Label, List, ListRow, Mark, Row, Scroll, TextArea},
};
use oscar_wifi_control::{
    Bss, Error, Link, Radio, Result, ScanRequest, ScanState, Security, Ssid, Status, capability,
    profile::ProfileId,
    wire::{NetworkRequest, Reply, Request, SavedNetwork},
};

pub const WIFI_SIZE: (u32, u32) = (300, 340);

/// A Wi-Fi control connection: one request, one answer. The program's is the broker's `wifi/control`.
pub trait Wifi {
    fn call(&mut self, request: Request) -> Result<Reply>;
}

/// Bars for a signal strength. A connection whose strength isn't known shows all four.
pub fn bars(dbm: Option<i16>) -> u8 {
    match dbm {
        None => 4,
        Some(dbm) if dbm >= -55 => 4,
        Some(dbm) if dbm >= -67 => 3,
        Some(dbm) if dbm >= -78 => 2,
        Some(_) => 1,
    }
}

pub fn connected(status: &Status) -> bool {
    status.radio == Radio::On && status.link == Link::Authorized
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Joined {
    No,
    /// The one being joined now.
    Joining,
    Yes,
}

/// A row of the network list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub ssid: Ssid,
    pub name: String,
    /// None for a saved network that the last scan didn't find.
    pub bars: Option<u8>,
    pub security: Security,
    pub saved: Option<ProfileId>,
    pub joined: Joined,
}
impl Network {
    /// Whether a join can be tried: one in range, of a kind this machine can join.
    pub fn joinable(&self) -> bool {
        self.bars.is_some() && matches!(self.security, Security::Open | Security::Wpa2PersonalCcmp)
    }
    /// Whether joining needs a password first.
    pub fn needs_password(&self) -> bool {
        self.saved.is_none() && self.security == Security::Wpa2PersonalCcmp
    }
}

pub const MAX_ROWS: usize = 64;

pub fn name(ssid: &Ssid) -> String {
    String::from_utf8_lossy(ssid.as_bytes()).into_owned()
}

/// The networks to list: the one in use first, then those in range from the strongest, then saved ones out of
/// range, which can still be forgotten. Access points of one name are one network, at its strongest. Networks
/// that hide their name aren't listed.
pub fn networks(scan: &[Bss], saved: &[SavedNetwork], status: &Status, joining: Option<Ssid>) -> Vec<Network> {
    let mut found: Vec<(i16, Network)> = Vec::new();
    let is_saved = |ssid: &Ssid| saved.iter().find(|s| s.ssid == *ssid);
    let joined = |ssid: &Ssid| {
        if connected(status) && status.ssid == *ssid {
            Joined::Yes
        } else if joining == Some(*ssid) {
            Joined::Joining
        } else {
            Joined::No
        }
    };
    for bss in scan.iter().filter(|bss| !bss.ssid.as_bytes().is_empty()) {
        if let Some((best, network)) = found.iter_mut().find(|(_, n)| n.ssid == bss.ssid) {
            if bss.signal_dbm > *best {
                *best = bss.signal_dbm;
                network.bars = Some(bars(Some(bss.signal_dbm)));
            }
            continue;
        }
        let profile = is_saved(&bss.ssid);
        found.push((
            bss.signal_dbm,
            Network {
                ssid: bss.ssid,
                name: name(&bss.ssid),
                bars: Some(bars(Some(bss.signal_dbm))),
                // A saved network is joined as it was saved.
                security: profile.map_or(bss.security, |p| p.security),
                saved: profile.map(|p| p.id),
                joined: joined(&bss.ssid),
            },
        ));
    }
    // The network in use is there even when the scan missed it.
    if connected(status) && !status.ssid.as_bytes().is_empty() && !found.iter().any(|(_, n)| n.ssid == status.ssid) {
        let profile = is_saved(&status.ssid);
        found.push((
            status.signal_dbm.unwrap_or(0),
            Network {
                ssid: status.ssid,
                name: name(&status.ssid),
                bars: Some(bars(status.signal_dbm)),
                security: profile.map_or(Security::Unknown, |p| p.security),
                saved: profile.map(|p| p.id),
                joined: Joined::Yes,
            },
        ));
    }
    found.sort_by(|(a, x), (b, y)| (y.joined == Joined::Yes).cmp(&(x.joined == Joined::Yes)).then(b.cmp(a)).then(x.name.cmp(&y.name)));
    let mut rows: Vec<Network> = found.into_iter().map(|(_, network)| network).collect();
    let mut away: Vec<Network> = saved
        .iter()
        .filter(|s| !rows.iter().any(|n| n.ssid == s.ssid))
        .map(|s| Network { ssid: s.ssid, name: name(&s.ssid), bars: None, security: s.security, saved: Some(s.id), joined: Joined::No })
        .collect();
    away.sort_by(|a, b| a.name.cmp(&b.name));
    rows.extend(away);
    rows.truncate(MAX_ROWS);
    rows
}

/// The bars alone, for a row of the network list.
pub fn bars_icon(count: u8) -> [u16; 16] {
    let mut rows = [0; 16];
    for bar in 0..(count.min(4) as usize) {
        let height = 4 + bar * 3;
        rect(&mut rows, 1 + bar * 4, 14 - height, 3, height);
    }
    rows
}
/// All four bars, drawn dim under `bars`.
pub fn bars_room() -> [u16; 16] {
    bars_icon(4)
}

const SECOND: u64 = 1_000_000_000;
/// How long after one scan the next starts, while the panel is open. Starting one holds a real radio's service, and
/// so this window, for a few seconds.
const RESCAN: u64 = 60 * SECOND;
/// How long a join may take, and how long it may sit with the link down before that's a refusal.
const JOIN_LIMIT: u64 = 30 * SECOND;
const JOIN_SETTLE: u64 = 4 * SECOND;


fn status(wifi: &mut dyn Wifi, request: Request) -> Result<Status> {
    match wifi.call(request)? {
        Reply::Status(status) => Ok(status),
        _ => Err(Error::Malformed),
    }
}

struct Joining {
    ssid: Ssid,
    name: String,
    id: ProfileId,
    /// Saved for this join, so a refusal forgets it rather than keeping a wrong password.
    fresh: bool,
    protected: bool,
    started: u64,
    /// The service has been asked. It's asked at the next refresh, after the panel has said it's joining, as the
    /// call can hold a real radio's service for seconds.
    sent: bool,
}
enum Notice {
    Failed { name: String, password: bool },
    PasswordLength,
    Unavailable,
}

pub struct WifiPanel {
    radio: Option<Id<Checkbox>>,
    line: Id<Label>,
    view: Id<Scroll>,
    list: Id<List>,
    actions: Id<Row>,
    join: Id<Button>,
    disconnect: Id<Button>,
    forget: Id<Button>,
    form: Id<Column>,
    prompt: Id<Label>,
    password: Id<TextArea>,
    form_join: Id<Button>,
    form_cancel: Id<Button>,
    last: Option<Status>,
    saved: Vec<SavedNetwork>,
    found: Vec<Bss>,
    rows: Vec<Network>,
    /// The generation of a scan that hasn't finished.
    scanning: Option<u64>,
    scanned: bool,
    next_scan: u64,
    joining: Option<Joining>,
    asking: Option<Network>,
    notice: Option<Notice>,
}

fn key(ssid: &Ssid) -> String {
    ssid.as_bytes().iter().map(|byte| format!("{byte:02x}")).collect()
}

impl WifiPanel {
    /// Builds the panel in `parent`. `operations` is what the service's `Describe` says this radio does.
    pub fn build<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>, operations: u32) -> Self {
        Self::build_sized(ui, parent, operations, 0)
    }
    /// The same, with rows and buttons at least `row` high, for a touch screen.
    pub fn build_sized<B: Backend>(ui: &mut Ui<B>, parent: Id<Column>, operations: u32, row: u32) -> Self {
        let page = ui.add(parent, Column::new().padding(8).gap(6));
        ui.set_flex(page, 1);
        let radio = (operations & capability::SET_RADIO != 0).then(|| ui.add(page, Checkbox::new(m::wifi_switch())));
        let line = ui.add(page, Label::plain(""));
        let view = ui.add(page, Scroll::new().background(ui.theme().paper));
        ui.set_flex(view, 1);
        let list = ui.add(view, List::new().label(m::networks()).without_type_ahead().row_least(row));
        let actions = ui.add(page, Row::new().gap(4).at_end());
        let forget = ui.add(actions, Button::new(m::forget()));
        let disconnect = ui.add(actions, Button::new(m::disconnect()));
        let join = ui.add(actions, Button::new(m::join()).default());
        let form = ui.add(page, Column::new().gap(6));
        ui.set_flex(form, 1);
        let prompt = ui.add(form, Label::plain(""));
        let password = ui.add(form, TextArea::secret().label(m::wifi_password()).submit_on_enter());
        let buttons = ui.add(form, Row::new().gap(4).at_end());
        let form_cancel = ui.add(buttons, Button::new(m::cancel()).cancel());
        let form_join = ui.add(buttons, Button::new(m::join()));
        for id in [forget, disconnect, join, form_cancel, form_join] {
            ui.set_min_size(id, 0, row);
        }
        if let Some(radio) = radio {
            ui.set_min_size(radio, 0, row);
        }
        ui.set_visible(form, false);
        for id in [forget, disconnect, join] {
            ui.set_visible(id, false);
        }
        // The arrow keys choose a network at once.
        ui.focus(list);
        Self {
            radio, line, view, list, actions, join, disconnect, forget, form, prompt, password, form_join, form_cancel,
            last: None, saved: Vec::new(), found: Vec::new(), rows: Vec::new(), scanning: None, scanned: false,
            next_scan: 0, joining: None, asking: None, notice: None,
        }
    }

    /// What the service last said, for the taskbar's icon.
    pub fn status(&self) -> Option<&Status> {
        self.last.as_ref()
    }

    /// Asks the service where things stand, moves a scan and a join along, and shows the result.
    pub fn refresh<B: Backend>(&mut self, ui: &mut Ui<B>, wifi: &mut dyn Wifi, now: u64) {
        let current = match status(wifi, Request::Status) {
            Ok(current) => current,
            Err(_) => {
                self.notice = Some(Notice::Unavailable);
                self.last = None;
                self.show(ui);
                return;
            }
        };
        if matches!(self.notice, Some(Notice::Unavailable)) {
            self.notice = None;
        }
        if let Ok(Reply::Networks(saved)) = wifi.call(Request::ListNetworks) {
            self.saved = saved;
        }
        if current.radio == Radio::On {
            // The first scan waits for the next refresh, so that the panel is drawn, saying it's looking, before it.
            if self.last.is_none() && self.next_scan == 0 {
                self.next_scan = now + 1;
            } else {
                self.scan(wifi, now);
            }
        } else {
            self.found.clear();
            self.scanning = None;
            self.scanned = false;
            self.next_scan = 0;
        }
        self.last = Some(current);
        self.follow_join(wifi, now);
        self.show(ui);
    }

    fn scan(&mut self, wifi: &mut dyn Wifi, now: u64) {
        // A scan takes the radio off its channel, so none starts while a join is under way.
        if self.scanning.is_none() && now >= self.next_scan && self.joining.is_none() {
            match wifi.call(Request::Scan(ScanRequest { generation: 0, cursor: 0 })) {
                Ok(Reply::Scan(page)) => self.scanning = Some(page.generation),
                _ => self.next_scan = now + 5 * SECOND,
            }
        }
        let Some(generation) = self.scanning else { return };
        let mut entries = Vec::new();
        let mut cursor = Some(0);
        let mut state = ScanState::Running;
        while let Some(at) = cursor {
            match wifi.call(Request::Scan(ScanRequest { generation, cursor: at })) {
                Ok(Reply::Scan(page)) => {
                    state = page.state;
                    // A page that doesn't move on would be read for ever.
                    cursor = page.next_cursor.filter(|next| *next > at);
                    entries.extend(page.entries);
                }
                _ => {
                    state = ScanState::Failed;
                    cursor = None;
                }
            }
        }
        match state {
            ScanState::Running => {
                // What's been heard so far is worth showing while the first scan runs.
                if !self.scanned && !entries.is_empty() {
                    self.found = entries;
                }
            }
            ScanState::Complete => {
                self.found = entries;
                self.scanning = None;
                self.scanned = true;
                self.next_scan = now + RESCAN;
            }
            ScanState::Failed | ScanState::Idle => {
                self.scanning = None;
                self.scanned = true;
                self.next_scan = now + RESCAN / 2;
            }
        }
    }

    /// Whether a scan or a join is under way, so that `refresh` is worth calling often.
    pub fn busy(&self) -> bool {
        self.scanning.is_some() || self.joining.is_some()
    }

    /// Whether `refresh` should run again at once, rather than at its usual time.
    pub fn wants_refresh(&self) -> bool {
        self.joining.as_ref().is_some_and(|joining| !joining.sent)
    }

    fn follow_join(&mut self, wifi: &mut dyn Wifi, now: u64) {
        if let Some(joining) = self.joining.as_mut().filter(|joining| !joining.sent) {
            joining.sent = true;
            joining.started = now;
            let id = joining.id;
            match status(wifi, Request::Join(id)) {
                Ok(current) => self.last = Some(current),
                Err(_) => {
                    self.fail(wifi);
                    return;
                }
            }
        }
        let (Some(joining), Some(current)) = (&self.joining, &self.last) else { return };
        if connected(current) && current.ssid == joining.ssid {
            self.joining = None;
            return;
        }
        let waited = now.saturating_sub(joining.started);
        let refused = current.radio != Radio::On || (current.link == Link::Down && waited > JOIN_SETTLE) || waited > JOIN_LIMIT;
        if refused {
            self.fail(wifi);
        }
    }

    fn fail(&mut self, wifi: &mut dyn Wifi) {
        let Some(joining) = self.joining.take() else { return };
        if joining.fresh {
            let _ = wifi.call(Request::ForgetNetwork(joining.id));
            self.saved.retain(|saved| saved.id != joining.id);
        }
        self.notice = Some(Notice::Failed { name: joining.name, password: joining.fresh && joining.protected });
    }

    fn selected<B: Backend>(&self, ui: &Ui<B>) -> Option<&Network> {
        let chosen = ui.get(self.list)?.selected_key()?;
        self.rows.iter().find(|row| key(&row.ssid) == chosen)
    }

    fn show<B: Backend>(&mut self, ui: &mut Ui<B>) {
        let on = self.last.as_ref().is_some_and(|status| status.radio == Radio::On);
        if let Some(radio) = self.radio {
            ui.update(radio, |check, _| check.set_checked(on));
            ui.set_enabled(radio, self.last.is_some());
        }
        let rows = match &self.last {
            Some(current) if on => networks(&self.found, &self.saved, current, self.joining.as_ref().map(|j| j.ssid)),
            _ => Vec::new(),
        };
        if rows != self.rows {
            let intl = ui.intl();
            let says = |message| intl.format(&message);
            let ink = ui.theme().ink;
            let listed: Vec<ListRow> = rows
                .iter()
                .map(|network| {
                    let row = ListRow::item(key(&network.ssid), network.name.clone());
                    let row = match network.bars {
                        Some(bars) => row.mark(Mark::Icon(Icon(bars_icon(bars)), ink)),
                        None => row.mark(Mark::NoDot),
                    };
                    let detail = if network.joined == Joined::Yes {
                        Some(says(m::row_connected()))
                    } else if network.bars.is_none() {
                        Some(says(m::row_away()))
                    } else if network.saved.is_some() {
                        Some(says(m::row_saved()))
                    } else if network.security == Security::Wpa2PersonalCcmp {
                        Some(says(m::row_password()))
                    } else if network.security != Security::Open {
                        Some(says(m::row_unsupported()))
                    } else {
                        None
                    };
                    match detail {
                        Some(detail) => row.detail(detail),
                        None => row,
                    }
                })
                .collect();
            ui.update(self.list, |list, cx| list.set_rows(cx, listed));
            self.rows = rows;
        }
        let asking = self.asking.is_some();
        ui.set_visible(self.view, !asking);
        ui.set_visible(self.actions, !asking);
        ui.set_visible(self.form, asking);
        let busy = self.joining.is_some();
        let (join, disconnect, forget) = match self.selected(ui) {
            Some(network) if !asking => (
                network.joinable() && network.joined == Joined::No,
                network.joined == Joined::Yes,
                network.saved.is_some() && network.joined != Joined::Joining,
            ),
            _ => (false, false, false),
        };
        ui.set_visible(self.join, join);
        ui.set_enabled(self.join, !busy);
        ui.set_visible(self.disconnect, disconnect);
        ui.set_visible(self.forget, forget);
        let line = match (&self.notice, &self.joining, &self.last) {
            (Some(Notice::Unavailable), ..) | (None, None, None) => m::wifi_unavailable(),
            (Some(Notice::PasswordLength), ..) => m::wifi_password_length(),
            (Some(Notice::Failed { name, password: true }), ..) => m::wifi_failed_password(name.as_str()),
            (Some(Notice::Failed { name, password: false }), ..) => m::wifi_failed(name.as_str()),
            (None, Some(joining), _) => m::wifi_joining(joining.name.as_str()),
            (None, None, Some(current)) if current.radio != Radio::On => m::wifi_off(),
            (None, None, Some(current)) if connected(current) => m::wifi_connected(name(&current.ssid).as_str()),
            (None, None, Some(_)) if self.rows.is_empty() && !self.scanned => m::wifi_searching(),
            (None, None, Some(_)) if self.rows.is_empty() => m::wifi_none(),
            (None, None, Some(_)) => m::wifi_not_connected(),
        };
        ui.update(self.line, |label, _| label.set_message(line));
    }

    fn begin<B: Backend>(&mut self, ui: &mut Ui<B>, wifi: &mut dyn Wifi, network: Network, now: u64) {
        if self.joining.is_some() || !network.joinable() || network.joined != Joined::No {
            return;
        }
        self.notice = None;
        if network.needs_password() {
            let prompt = m::wifi_password_for(network.name.as_str());
            ui.update(self.prompt, |label, _| label.set_message(prompt));
            ui.update(self.password, |field, cx| field.set_text(cx, ""));
            self.asking = Some(network);
            self.show(ui);
            ui.focus(self.password);
            return;
        }
        let saved = match network.saved {
            Some(id) => Ok((id, false)),
            None => NetworkRequest::new(Security::Open, network.ssid.as_bytes(), b"").and_then(|request| self.save(wifi, request)),
        };
        self.join_saved(&network, saved, now);
    }

    fn save(&mut self, wifi: &mut dyn Wifi, request: NetworkRequest) -> Result<(ProfileId, bool)> {
        match wifi.call(Request::SaveNetwork(request))? {
            Reply::Saved(id) => Ok((id, true)),
            _ => Err(Error::Malformed),
        }
    }

    fn join_saved(&mut self, network: &Network, saved: Result<(ProfileId, bool)>, now: u64) {
        let Ok((id, fresh)) = saved else {
            self.notice = Some(Notice::Failed { name: network.name.clone(), password: false });
            return;
        };
        if fresh {
            self.saved.retain(|saved| saved.ssid != network.ssid);
            self.saved.push(SavedNetwork { id, security: network.security, ssid: network.ssid });
        }
        self.joining = Some(Joining {
            ssid: network.ssid,
            name: network.name.clone(),
            id,
            fresh,
            protected: network.security == Security::Wpa2PersonalCcmp,
            started: now,
            sent: false,
        });
    }

    fn submit<B: Backend>(&mut self, ui: &mut Ui<B>, wifi: &mut dyn Wifi, now: u64) {
        let Some(network) = self.asking.clone() else { return };
        let typed = ui.get(self.password).map(|field| field.text()).unwrap_or_default();
        let Ok(request) = NetworkRequest::new(Security::Wpa2PersonalCcmp, network.ssid.as_bytes(), typed.as_bytes()) else {
            self.notice = Some(Notice::PasswordLength);
            return;
        };
        self.notice = None;
        self.asking = None;
        ui.update(self.password, |field, cx| field.set_text(cx, ""));
        let saved = self.save(wifi, request);
        self.join_saved(&network, saved, now);
    }

    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, wifi: &mut dyn Wifi, event: Event, now: u64) -> Outcome {
        match event {
            Event::CloseRequested | Event::WindowFocus(false) => return Outcome::Close,
            Event::Changed(id) if self.radio.is_some_and(|radio| id == radio) => {
                let on = self.radio.and_then(|radio| ui.get(radio)).is_some_and(|check| check.is_checked());
                self.notice = None;
                if !on {
                    self.joining = None;
                    self.asking = None;
                }
                let _ = wifi.call(Request::SetRadio(on));
                self.refresh(ui, wifi, now);
            }
            Event::RowActivated(id, _) if id == self.list => {
                if let Some(network) = self.selected(ui).cloned() {
                    self.begin(ui, wifi, network, now);
                }
            }
            Event::Activated(id) if id == self.join => {
                if let Some(network) = self.selected(ui).cloned() {
                    self.begin(ui, wifi, network, now);
                }
            }
            Event::Activated(id) if id == self.disconnect => {
                self.notice = None;
                let _ = wifi.call(Request::Disconnect);
                self.refresh(ui, wifi, now);
            }
            Event::Activated(id) if id == self.forget => {
                if let Some(id) = self.selected(ui).and_then(|network| network.saved) {
                    self.notice = None;
                    let _ = wifi.call(Request::ForgetNetwork(id));
                    self.refresh(ui, wifi, now);
                }
            }
            Event::Activated(id) if id == self.form_join => self.submit(ui, wifi, now),
            Event::Submitted(id) if id == self.password => self.submit(ui, wifi, now),
            Event::Activated(id) if id == self.form_cancel => {
                self.asking = None;
                self.notice = None;
                ui.update(self.password, |field, cx| field.set_text(cx, ""));
            }
            _ => {}
        }
        self.show(ui);
        Outcome::Stay
    }
}


fn rect(rows: &mut [u16; 16], x: usize, y: usize, w: usize, h: usize) {
    for row in &mut rows[y..y + h] {
        for at in x..x + w {
            *row |= 0x8000 >> at;
        }
    }
}

