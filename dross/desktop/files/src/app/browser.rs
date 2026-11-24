use super::{Window, soon};
use crate::m;
use alloc::{format, string::String, vec::Vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    owned::OwnedHandle,
    protocol::filesystem::{Directory, File, FileError, open_flags},
    protocol::{directory, schema::PROTOCOL_SETTINGS},
    sys,
};
use oscar_file_chooser::{chosen, file_name, leaf};
use oscar_ui::{
    Event, Id,
    widgets::{Button, Column, Label, List, ListRow, Row, Scroll, TextArea},
};

fn under(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        String::from(name)
    } else {
        format!("{parent}/{name}")
    }
}
struct Item {
    name: String,
    path: String,
    dir: bool,
    original: Option<String>,
}
enum Edit {
    New,
    Rename(String),
    Move(String),
}
pub(super) struct Browser {
    pub page: Id<Column>,
    shortcut: Id<Button>,
    wallpaper: Id<Button>,
    opener: Option<Handle>,
    settings: Option<directory::Client>,
    location: Id<Label>,
    list: Id<List>,
    note: Id<Label>,
    up: Id<Button>,
    trash: Id<Button>,
    open: Id<Button>,
    new: Id<Button>,
    rename: Id<Button>,
    move_to: Id<Button>,
    remove: Id<Button>,
    refresh: Id<Button>,
    actions: Id<Row>,
    form: Id<Row>,
    field: Id<TextArea>,
    accept: Id<Button>,
    cancel: Id<Button>,
    files: Option<Directory>,
    items: Vec<Item>,
    folder: String,
    in_trash: bool,
    edit: Option<Edit>,
}
impl Browser {
    pub fn new(ui: &mut Window, parent: Id<Column>, b: &Bootstrap) -> Self {
        let files = Directory::from_bootstrap(b, "files");
        // SAFETY: only Files takes ownership of the settings view in its bootstrap.
        let settings = b
            .handle("settings")
            .map(|h| directory::Client::new(unsafe { OwnedHandle::from_raw(h) }));
        let opener = b.handle("open-document");
        let page = ui.add(parent, Column::new().gap(4));
        ui.set_flex(page, 1);
        let top = ui.add(page, Row::new().gap(4).wrap());
        let up = ui.add(top, Button::new(m::back()));
        let trash = ui.add(top, Button::new(m::trash()));
        let refresh = ui.add(top, Button::new(m::refresh()));
        let location = ui.add(page, Label::new(m::home()));
        let scroll = ui.add(page, Scroll::new());
        ui.set_flex(scroll, 1);
        let list = ui.add(scroll, List::new().row_least(44));
        let actions = ui.add(page, Row::new().gap(4).wrap());
        let open = ui.add(actions, Button::new(m::open()));
        let new = ui.add(actions, Button::new(m::new_folder()));
        let rename = ui.add(actions, Button::new(m::rename()));
        let move_to = ui.add(actions, Button::new(m::move_file()));
        let remove = ui.add(actions, Button::new(m::to_trash()));
        let shortcut = ui.add(actions, Button::new(m::add_shortcut()));
        let wallpaper = ui.add(actions, Button::new(m::set_background()));
        let form = ui.add(page, Row::new().gap(4).wrap());
        let field = ui.add(
            form,
            TextArea::field()
                .label(m::name())
                .placeholder(m::name())
                .max_bytes(255)
                .submit_on_enter(),
        );
        ui.set_flex(field, 1);
        let accept = ui.add(form, Button::new(m::create()));
        let cancel = ui.add(form, Button::new(m::cancel()));
        let note = ui.add(page, Label::plain(""));
        let mut this = Self {
            page,
            shortcut,
            wallpaper,
            settings,
            opener,
            location,
            list,
            note,
            up,
            trash,
            open,
            new,
            rename,
            move_to,
            remove,
            refresh,
            actions,
            form,
            field,
            accept,
            cancel,
            files,
            items: Vec::new(),
            folder: String::new(),
            in_trash: false,
            edit: None,
        };
        this.refresh(ui);
        this
    }
    fn editing(&mut self, ui: &mut Window, edit: Option<Edit>) {
        self.edit = edit;
        self.controls(ui);
        let Some(edit) = &self.edit else { return };
        let (label, name) = match edit {
            Edit::New => (m::create(), ""),
            Edit::Rename(p) => (m::rename(), leaf(p)),
            Edit::Move(_) => (m::move_here(), ""),
        };
        ui.update(self.accept, |b, _| b.set_message(label));
        ui.update(self.field, |f, cx| {
            f.set_text(cx, name);
            f.select_all(cx);
        });
        if !matches!(edit, Edit::Move(_)) {
            ui.focus(self.field);
        }
    }
    fn controls(&self, ui: &mut Window) {
        let editing = self.edit.is_some();
        let moving = matches!(self.edit, Some(Edit::Move(_)));
        let picked = self.selected(ui).is_some();
        ui.set_visible(self.actions, !editing);
        ui.set_visible(self.form, editing);
        ui.set_visible(self.field, !moving);
        ui.set_visible(self.trash, !self.in_trash && !editing);
        ui.set_enabled(
            self.up,
            (self.in_trash || !self.folder.is_empty()) && (!editing || moving),
        );
        ui.set_enabled(self.list, !editing || moving);
        for button in [self.rename, self.move_to, self.new] {
            ui.set_visible(button, !self.in_trash);
        }
        ui.set_enabled(self.open, picked);
        ui.set_enabled(self.rename, picked);
        ui.set_enabled(self.move_to, picked);
        ui.set_enabled(self.new, self.files.is_some());
        ui.set_enabled(self.remove, picked);
        ui.set_visible(
            self.shortcut,
            picked && !self.in_trash && self.folder != "Desktop",
        );
        ui.set_visible(
            self.wallpaper,
            self.settings.is_some()
                && !self.in_trash
                && self
                    .selected(ui)
                    .is_some_and(|i| is_picture(&i.name) && !i.dir),
        );
        ui.set_visible(self.open, !self.in_trash);
        ui.update(self.remove, |b, _| {
            b.set_message(if self.in_trash {
                m::restore()
            } else {
                m::to_trash()
            })
        });
    }
    fn selected(&self, ui: &Window) -> Option<&Item> {
        self.items.get(ui.get(self.list)?.selected()?)
    }
    fn refresh(&mut self, ui: &mut Window) {
        let result = self
            .files
            .as_mut()
            .map(|fs| entries(fs, &self.folder, self.in_trash));
        self.items.clear();
        match result {
            Some(Ok(items)) => {
                self.items = items;
                ui.update(self.note, |l, _| {
                    if self.items.is_empty() {
                        l.set_message(m::empty())
                    } else {
                        l.set_plain("")
                    }
                });
            }
            Some(Err(_)) => {
                ui.update(self.note, |l, _| l.set_message(m::read_failed()));
            }
            None => {
                ui.update(self.note, |l, _| l.set_message(m::no_storage()));
            }
        }
        self.items.sort_by(|a, b| {
            b.dir
                .cmp(&a.dir)
                .then_with(|| ui.intl().compare(&a.name, &b.name))
        });
        let rows = self
            .items
            .iter()
            .map(|i| {
                let label = if i.dir {
                    format!("{}/", i.name)
                } else {
                    i.name.clone()
                };
                let row = ListRow::item(i.path.clone(), label);
                if let Some(path) = &i.original {
                    row.detail(path.as_str())
                } else {
                    row
                }
            })
            .collect();
        ui.update(self.list, |l, cx| {
            l.set_rows(cx, rows);
            l.clear_selection();
        });
        ui.update(self.location, |l, _| {
            if self.in_trash {
                l.set_message(m::trash())
            } else if self.folder.is_empty() {
                l.set_message(m::home())
            } else {
                l.set_plain(format!("/{}", self.folder))
            }
        });
        self.controls(ui);
    }
    pub fn event(&mut self, ui: &mut Window, event: &Event) -> Option<(String, File)> {
        if matches!(
            event,
            Event::UnhandledKey {
                key: oscar_ui::Key::Back | oscar_ui::Key::Escape,
                ..
            }
        ) {
            if self.edit.is_some() {
                self.editing(ui, None);
            } else if self.in_trash || !self.folder.is_empty() {
                return self.event(ui, &Event::Activated(self.up.into()));
            }
            return None;
        }
        let result = match *event {
            Event::Activated(id) if id == self.up => {
                if self.in_trash {
                    self.in_trash = false;
                } else {
                    self.folder.truncate(self.folder.rfind('/').unwrap_or(0));
                }
                self.refresh(ui);
                return None;
            }
            Event::Activated(id) if id == self.trash => {
                self.in_trash = true;
                self.refresh(ui);
                return None;
            }
            Event::Activated(id) if id == self.refresh => {
                self.refresh(ui);
                return None;
            }
            Event::Activated(id) if id == self.cancel => {
                self.editing(ui, None);
                return None;
            }
            Event::Activated(id) if id == self.new => {
                self.editing(ui, Some(Edit::New));
                return None;
            }
            Event::Activated(id) if id == self.rename || id == self.move_to => {
                let path = self.selected(ui)?.path.clone();
                self.editing(
                    ui,
                    Some(if id == self.rename {
                        Edit::Rename(path)
                    } else {
                        Edit::Move(path)
                    }),
                );
                return None;
            }
            Event::RowChosen(id, _) if id == self.list => {
                self.controls(ui);
                return None;
            }
            Event::Activated(id) if id == self.open => return self.activate(ui),
            Event::RowActivated(id, _) if id == self.list && !self.in_trash => {
                return self.activate(ui);
            }
            Event::Activated(id) if id == self.shortcut => {
                let path = self.selected(ui)?.path.clone();
                let result = make_shortcut(self.files.as_mut()?, &path);
                ui.update(self.note, |l, _| {
                    l.set_message(match result {
                        Ok(()) => m::shortcut_saved(),
                        Err(FileError::Exists) => m::exists(),
                        Err(_) => m::failed(),
                    })
                });
                return None;
            }
            Event::Activated(id) if id == self.wallpaper => {
                let path = self.selected(ui)?.path.clone();
                let saved = set_wallpaper(self.files.as_mut()?, self.settings.as_mut()?, &path);
                ui.update(self.note, |l, _| {
                    l.set_message(if saved {
                        m::background_saved()
                    } else {
                        m::failed()
                    })
                });
                return None;
            }
            Event::Activated(id) if id == self.remove => {
                let item = self.selected(ui)?;
                let path = item.path.clone();
                let original = item.original.clone();
                let fs = self.files.as_mut()?;
                if let Some(to) = original {
                    restore(fs, &path, &to)
                } else {
                    trash(fs, &path)
                }
            }
            Event::Activated(id) | Event::Submitted(id)
                if id == self.accept || id == self.field =>
            {
                let edit = self.edit.as_ref()?;
                let fs = self.files.as_mut()?;
                let name = ui.get(self.field)?.text();
                if !matches!(edit, Edit::Move(_)) && !file_name(&name) {
                    ui.update(self.note, |l, _| l.set_message(m::bad_name()));
                    return None;
                }
                match edit {
                    Edit::New => fs.create_directory(&under(&self.folder, &name), soon()),
                    Edit::Rename(from) => fs.rename_new(from, &under(&self.folder, &name), soon()),
                    Edit::Move(from) => {
                        fs.rename_new(from, &under(&self.folder, leaf(from)), soon())
                    }
                }
            }
            _ => return None,
        };
        match result {
            Ok(()) => {
                self.editing(ui, None);
                self.refresh(ui);
            }
            Err(e) => {
                ui.update(self.note, |l, _| {
                    l.set_message(if matches!(e, FileError::Exists) {
                        m::exists()
                    } else {
                        m::failed()
                    })
                });
            }
        }
        None
    }
    pub(super) fn seen(&self, path: &str) {
        if let Some(opener) = self.opener {
            let _ = sys::channel_write(opener, format!("seen\t{path}").as_bytes(), &[]);
        }
    }
    fn activate(&mut self, ui: &mut Window) -> Option<(String, File)> {
        let item = self.selected(ui)?;
        if item.dir {
            self.folder = item.path.clone();
            self.refresh(ui);
            return None;
        }
        if self.edit.is_some() {
            return None;
        }
        let path = item.path.clone();
        if let Some(group) = oscar_settingsd::documents::for_path(&path)
            && group.default == "automatic"
            && self.opener.is_some()
            && let Some(view) = &mut self.settings
        {
            let until = dross_rt::deadline::Deadline::from_now(
                dross_rt::deadline::Duration::from_millis(500),
            );
            let preferred = view
                .connect(
                    oscar_settingsd::client::SERVICE,
                    PROTOCOL_SETTINGS,
                    directory::ENDPOINT_RIGHTS,
                    until,
                )
                .ok()
                .and_then(|c| {
                    oscar_settingsd::client::Client::new(c.endpoint)
                        .get(group.name, until)
                        .ok()
                });
            if preferred.as_deref() == Some("oscar-media") {
                self.ask_launcher(ui, &path);
                return None;
            }
        }
        self.open_path(ui, &path)
    }
    fn ask_launcher(&mut self, ui: &mut Window, path: &str) {
        let Some(opener) = self.opener else { return };
        let mut status = [1];
        let sent = sys::channel_write(opener, path.as_bytes(), &[]).is_ok();
        let reply = sent
            && sys::channel_read(opener, &mut status, &mut [], sys::after_ms(5000)) == Ok((1, 0));
        if sent && !reply {
            self.opener = None;
            let _ = sys::close(opener);
        }
        if !reply || status[0] != 0 {
            ui.update(self.note, |l, _| l.set_message(m::open_failed()));
        }
    }
    pub(super) fn open_path(&mut self, ui: &mut Window, path: &str) -> Option<(String, File)> {
        if !chosen(path) {
            return None;
        }
        if self
            .files
            .as_mut()?
            .info(path, soon())
            .is_ok_and(|info| info.is_directory())
        {
            self.folder = String::from(path);
            self.refresh(ui);
            return None;
        }
        let ext = path
            .rsplit_once('.')
            .map(|(_, s)| s.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "jpg" | "png" | "jpeg" | "wav" | "mp3" | "avi" | "mp4") && self.opener.is_some()
        {
            self.ask_launcher(ui, path);
            return None;
        }
        match self.files.as_mut()?.open(path, open_flags::READ, soon()) {
            Ok(file) => Some((String::from(path), file)),
            Err(_) => {
                ui.update(self.note, |l, _| l.set_message(m::open_failed()));
                None
            }
        }
    }
}
const TRASH: &str = ".oscar-trash";
fn entries(fs: &mut Directory, folder: &str, trash: bool) -> Result<Vec<Item>, FileError> {
    let path = if trash { TRASH } else { folder };
    let mut sub;
    let dir = if path.is_empty() {
        fs
    } else {
        sub = match fs.open_directory(path, false, soon()) {
            Err(FileError::NotFound) if trash => return Ok(Vec::new()),
            r => r?,
        };
        &mut sub
    };
    let mut items = Vec::new();
    let mut cursor = 0;
    loop {
        let (entries, next) = dir.list(cursor, soon())?;
        for entry in entries.into_iter().filter(|e| file_name(&e.name)) {
            if trash {
                if entry.mode & 0o170000 != 0o040000 {
                    continue;
                }
                let slot = &entry.name;
                let mut meta = match dir.open(&under(slot, "path"), open_flags::READ, soon()) {
                    Err(FileError::NotFound) => continue,
                    r => r?,
                };
                let bytes = match meta.read_to_end(4096, soon()) {
                    Ok(bytes) => bytes,
                    Err(FileError::TooLarge) => continue,
                    Err(error) => return Err(error),
                };
                let Ok(original) = String::from_utf8(bytes) else {
                    continue;
                };
                if !chosen(&original) {
                    continue;
                }
                let file = under(slot, "item");
                let info = match dir.info(&file, soon()) {
                    Err(FileError::NotFound) => continue,
                    r => r?,
                };
                items.push(Item {
                    name: leaf(&original).into(),
                    path: under(TRASH, &file),
                    dir: info.is_directory(),
                    original: Some(original),
                });
            } else {
                items.push(Item {
                    path: under(folder, &entry.name),
                    name: entry.name,
                    dir: entry.mode & 0o170000 == 0o040000,
                    original: None,
                });
            }
        }
        if next == 0 {
            return Ok(items);
        }
        if items.len() > 65536 || next == cursor {
            return Err(FileError::Limit);
        }
        cursor = next;
    }
}
fn trash(fs: &mut Directory, path: &str) -> Result<(), FileError> {
    if !chosen(path) {
        return Err(FileError::Invalid);
    }
    match fs.create_directory(TRASH, soon()) {
        Ok(()) | Err(FileError::Exists) => (),
        Err(e) => return Err(e),
    }
    let slot = under(TRASH, &format!("{:x}", sys::clock()));
    fs.create_directory(&slot, soon())?;
    let meta = under(&slot, "path");
    let result = (|| {
        let mut record = fs.open(
            &meta,
            open_flags::CREATE | open_flags::WRITE | open_flags::EXCLUSIVE,
            soon(),
        )?;
        record.write_all(0, path.as_bytes(), soon())?;
        record.sync(soon())?;
        fs.rename_new(path, &under(&slot, "item"), soon())
    })();
    if result.is_err() {
        // A lost reply can follow a committed rename. Preserve its recovery record.
        if matches!(
            fs.info(&under(&slot, "item"), soon()),
            Err(FileError::NotFound)
        ) {
            let _ = fs.unlink(&meta, false, soon());
            let _ = fs.unlink(&slot, true, soon());
        }
    }
    result
}
fn restore(fs: &mut Directory, item: &str, to: &str) -> Result<(), FileError> {
    fs.rename_new(item, to, soon())?;
    if let Some((slot, _)) = item.rsplit_once('/') {
        let _ = fs.unlink(&under(slot, "path"), false, soon());
        let _ = fs.unlink(slot, true, soon());
    }
    Ok(())
}

fn is_picture(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, s)| {
        ["jpg", "jpeg", "png"]
            .iter()
            .any(|ext| s.eq_ignore_ascii_case(ext))
    })
}
fn write_staged(fs: &mut Directory, dest: &str, bytes: &[u8]) -> Result<(), FileError> {
    let pending = format!(".oscar-files-{:x}.pending", sys::clock());
    let mut f = fs.open(
        &pending,
        open_flags::WRITE | open_flags::EXCLUSIVE | open_flags::CREATE,
        soon(),
    )?;
    let result = (|| {
        f.write_all(0, bytes, soon())?;
        f.sync(soon())?;
        drop(f);
        fs.rename_new(&pending, dest, soon())?;
        fs.sync(soon())
    })();
    if result.is_err() {
        let _ = fs.unlink(&pending, false, soon());
    }
    result
}
fn make_shortcut(fs: &mut Directory, path: &str) -> Result<(), FileError> {
    if !chosen(path) {
        return Err(FileError::Invalid);
    }
    match fs.create_directory("Desktop", soon()) {
        Ok(()) | Err(FileError::Exists) => (),
        Err(e) => return Err(e),
    }
    write_staged(
        fs,
        &format!("Desktop/{}.oscar-link", leaf(path)),
        format!("file\t{path}\n").as_bytes(),
    )
}
fn set_wallpaper(fs: &mut Directory, view: &mut directory::Client, path: &str) -> bool {
    let Ok(conn) = view.connect(
        oscar_settingsd::client::SERVICE,
        PROTOCOL_SETTINGS,
        directory::ENDPOINT_RIGHTS,
        soon(),
    ) else {
        return false;
    };
    let Ok(f) = fs.open(path, open_flags::READ, soon()) else {
        return false;
    };
    let Ok(endpoint) = f.duplicate_endpoint() else {
        return false;
    };
    oscar_settingsd::client::Client::new(conn.endpoint)
        .wallpaper(
            endpoint,
            dross_rt::deadline::Deadline::from_now(dross_rt::deadline::Duration::from_secs(15)),
        )
        .is_ok()
}
