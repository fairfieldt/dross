//! File activation uses the same app catalog as Home. A shortcut is a small data file,
//! never shell input. A media app receives just the file opened for reading.
use super::*;
use oscar_file_chooser::{chosen, file_name, leaf};

const EXT: &str = ".oscar-link";
const MAX_ENTRIES: usize = 128;

impl Desktop<'_> {
    pub(super) fn app_inventory(
        &self,
        mut boot: dross_rt::bootstrap::Builder,
    ) -> dross_rt::bootstrap::Builder {
        for app in self.available.iter().filter(|app| !app.test) {
            let mut items = alloc::vec![app.program.as_str(), app.name.as_str()];
            for service in &app.services {
                items.push(if *service == SOURCE {
                    "source"
                } else {
                    service.0
                });
            }
            if app.gpu {
                items.push("gpu");
            }
            if app.audio {
                items.push("audio");
            }
            if app.picker {
                items.push("picker");
            }
            if app.helper.is_some() {
                items.push("linux");
            }
            if app.program == "oscar-browser-window" {
                items.push("network");
            }
            let folder;
            if let Some(name) = &app.folder {
                folder = format!("folder:{name}");
                items.push(&folder);
            }
            if items.iter().all(|item| !item.chars().any(char::is_control)) {
                boot = boot.value("catalog-app", &items.join("\t"));
            }
        }
        boot
    }
    pub(super) fn home_directory(&mut self, until: Deadline) -> Option<Directory> {
        let connection = self
            .services
            .as_mut()?
            .connect(FILES.1, FILES.2, ENDPOINT_RIGHTS, until)
            .ok()?;
        Directory::new(connection.endpoint).ok()
    }
    fn desktop_folder(&mut self) -> Option<&mut Directory> {
        if self.desktop_directory.is_none() {
            let until = Deadline::from_now(Duration::from_millis(400));
            let mut root = self.home_directory(until)?;
            if root.info("Desktop", until).is_err() {
                let _ = root.create_directory("Desktop", until);
            }
            self.desktop_directory = root
                .open_directory("Desktop", true, until)
                .or_else(|_| root.open_directory("Desktop", false, until))
                .ok();
        }
        self.desktop_directory.as_mut()
    }
    pub(super) fn publish_desktop(&mut self) {
        if self.b.value("touch") == Some("1") {
            return;
        }
        let mut entries = Vec::new();
        let until = Deadline::from_now(Duration::from_millis(400));
        if let Some(dir) = self.desktop_folder() {
            let mut cursor = 0;
            loop {
                let Ok((part, next)) = dir.list(cursor, until) else {
                    self.desktop_directory = None;
                    return;
                };
                for entry in part.into_iter().filter(|e| file_name(&e.name)) {
                    let kind = if entry.mode & 0o170000 == 0o040000 {
                        "folder"
                    } else if entry.name.ends_with(EXT) {
                        "link"
                    } else {
                        "file"
                    };
                    entries.push((entry.name, kind));
                    if entries.len() > MAX_ENTRIES {
                        break;
                    }
                }
                if next == 0 || next == cursor || entries.len() > MAX_ENTRIES {
                    break;
                }
                cursor = next;
            }
        }
        let overflow = entries.len() > MAX_ENTRIES;
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut msg = LAUNCHER_DESKTOP_FILES.to_vec();
        for (name, kind) in entries.into_iter().take(MAX_ENTRIES) {
            msg.extend_from_slice(format!("{kind}\t{name}\n").as_bytes());
        }
        if overflow {
            msg.extend_from_slice(b"more\tDesktop\n");
        }
        if self.desktop_listing != msg && sys::channel_write(self.windowd, &msg, &[]).is_ok() {
            self.desktop_listing = msg;
        }
    }
    pub(super) fn pin(&mut self, app: &App) -> Result<(), Error> {
        let name = format!("{}{EXT}", app.name);
        if !file_name(&name) {
            return Err(Error::InvalidArgs);
        }
        let until = Deadline::from_now(Duration::from_secs(2));
        let dir = self.desktop_folder().ok_or(Error::NotFound)?;
        let contents = format!("app\t{}\n", app.command);
        let mut file = dir
            .open(
                &name,
                open_flags::CREATE | open_flags::WRITE | open_flags::EXCLUSIVE,
                until,
            )
            .map_err(|_| Error::Busy)?;
        if file
            .write_all(0, contents.as_bytes(), until)
            .and_then(|_| file.sync(until))
            .is_err()
        {
            drop(file);
            let _ = dir.remove(&name, until);
            return Err(Error::Io);
        }
        self.publish_desktop();
        Ok(())
    }
    pub(super) fn open_desktop(&mut self, name: &str) -> Result<(), Error> {
        if name.is_empty() {
            return self.open_document("Desktop");
        }
        if !file_name(name) {
            return Err(Error::InvalidArgs);
        }
        self.open_document(&format!("Desktop/{name}"))
    }
    pub(super) fn open_document(&mut self, path: &str) -> Result<(), Error> {
        self.follow_document(path, 4)
    }
    fn follow_document(&mut self, path: &str, remaining_links: usize) -> Result<(), Error> {
        if !chosen(path) {
            return Err(Error::InvalidArgs);
        }
        let until = Deadline::from_now(Duration::from_secs(2));
        let mut home = self.home_directory(until).ok_or(Error::NotFound)?;
        let info = home.info(path, until).map_err(|_| Error::NotFound)?;
        if !info.is_directory() && path.ends_with(EXT) {
            if remaining_links == 0 {
                return Err(Error::InvalidArgs);
            }
            let text = home
                .open(path, open_flags::READ, until)
                .and_then(|mut f| f.read_to_end(1032, until))
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .ok_or(Error::InvalidArgs)?;
            let (kind, target) = text
                .trim_end_matches('\n')
                .split_once('\t')
                .ok_or(Error::InvalidArgs)?;
            return match kind {
                "file" => self.follow_document(target, remaining_links - 1),
                "app" => {
                    let app = self
                        .available
                        .iter()
                        .find(|a| !a.test && a.command == target)
                        .cloned()
                        .ok_or(Error::NotFound)?;
                    self.start(&app)
                }
                _ => Err(Error::InvalidArgs),
            };
        }
        let preferred;
        let program = if info.is_directory() {
            "oscar-files"
        } else {
            let key = oscar_settingsd::documents::for_path(path).ok_or(Error::NotSupported)?;
            let until = Deadline::from_now(Duration::from_millis(500));
            preferred = self
                .services
                .as_mut()
                .and_then(|s| {
                    s.connect(SETTINGS.1, SETTINGS.2, ENDPOINT_RIGHTS, until)
                        .ok()
                })
                .and_then(|c| {
                    oscar_settingsd::client::Client::new(c.endpoint)
                        .get(key.name, until)
                        .ok()
                });
            let selected = preferred.as_deref().unwrap_or(key.default);
            let oscar_settingsd::keys::Kind::Choice(allowed) = key.kind else {
                return Err(Error::InvalidArgs);
            };
            let candidate = |name: &str| {
                allowed.contains(&name)
                    && self.available.iter().any(|a| !a.test && a.program == name)
            };
            if candidate(selected) {
                selected
            } else {
                allowed
                    .iter()
                    .copied()
                    .find(|name| candidate(name))
                    .ok_or(Error::NotFound)?
            }
        };
        let mut app = self
            .available
            .iter()
            .find(|a| !a.test && a.program == program)
            .cloned()
            .ok_or(Error::NotFound)?;
        app.document = Some(String::from(path));
        self.start(&app)?;
        if !info.is_directory() {
            self.remember_file(path);
        }
        Ok(())
    }
    pub(super) fn remember_file(&mut self, path: &str) {
        if !chosen(path) {
            return;
        }
        self.read_recents();
        self.recent_files.retain(|p| p != path);
        self.recent_files.insert(0, String::from(path));
        self.recent_files.truncate(16);
        let bytes = self.recent_files.join("\n");
        let until = Deadline::from_now(Duration::from_secs(2));
        let pending = format!(".recent-documents-{:x}.pending", sys::clock());
        if let Some(mut dir) = self.home_directory(until)
            && let Ok(mut f) = dir.open(
                &pending,
                open_flags::CREATE | open_flags::WRITE | open_flags::EXCLUSIVE,
                until,
            )
        {
            let result = f
                .write_all(0, bytes.as_bytes(), until)
                .and_then(|_| f.sync(until));
            drop(f);
            if result
                .and_then(|_| dir.rename(&pending, ".recent-documents", until))
                .is_err()
            {
                let _ = dir.remove(&pending, until);
            } else {
                let _ = dir.sync(until);
            }
        }
    }
    fn read_recents(&mut self) {
        if self.read_recent_files {
            return;
        }
        let until = Deadline::from_now(Duration::from_millis(500));
        let Some(mut dir) = self.home_directory(until) else {
            return;
        };
        match dir
            .open(".recent-documents", open_flags::READ, until)
            .and_then(|mut f| f.read_to_end(16 * 1025, until))
        {
            Ok(bytes) => {
                let text = core::str::from_utf8(&bytes).unwrap_or("");
                for path in text.lines().filter(|p| chosen(p)).take(16) {
                    if !self.recent_files.iter().any(|p| p == path) {
                        self.recent_files.push(path.into());
                    }
                }
                self.read_recent_files = true;
            }
            Err(FileError::NotFound) => self.read_recent_files = true,
            _ => {}
        }
    }
    pub(super) fn search_entries(&mut self, intl: &Intl) -> Vec<App> {
        let mut entries = Vec::new();
        self.read_recents();
        if let Some(files) = self.available.iter().find(|a| a.program == "oscar-files") {
            for path in &self.recent_files {
                let mut entry = files.clone();
                entry.document = Some(path.clone());
                entry.name = String::from(leaf(path));
                entry.command = path.clone();
                entries.push(entry);
            }
        }
        let Some(settings) = self
            .available
            .iter()
            .find(|a| a.program == "oscar-settings")
            .cloned()
        else {
            return entries;
        };
        let until = Deadline::from_now(Duration::from_millis(350));
        let services = self
            .services
            .as_mut()
            .and_then(|s| s.list(until).ok())
            .unwrap_or_default();
        let keys = self
            .services
            .as_mut()
            .and_then(|s| {
                s.connect(SETTINGS.1, SETTINGS.2, ENDPOINT_RIGHTS, until)
                    .ok()
            })
            .and_then(|c| {
                oscar_settingsd::client::Client::new(c.endpoint)
                    .describe(until)
                    .ok()
            })
            .unwrap_or_default();
        for page in oscar_settings::PAGES {
            let words: Vec<_> = keys
                .iter()
                .filter(|k| oscar_settings::Page::of(&k.name) == page)
                .map(|k| match oscar_settings::label_of(&k.name) {
                    Some(m) => intl.format(&m),
                    None => k.name.clone(),
                })
                .collect();
            let available = match page {
                oscar_settings::Page::About => true,
                oscar_settings::Page::Bluetooth => services.iter().any(|s| s.name == BLUETOOTH.1),
                oscar_settings::Page::Wifi => services.iter().any(|s| s.name == WIFI.1),
                oscar_settings::Page::Permissions | oscar_settings::Page::All => {
                    services.iter().any(|s| s.name == SETTINGS.1)
                }
                _ => !words.is_empty(),
            };
            if !available {
                continue;
            }
            let mut entry = settings.clone();
            let title = intl.format(&page.name());
            entry.name = format!("{} · {}", title, settings.name);
            entry.command = format!("{} {}", page.key(), words.join(" "));
            entry.settings_page = Some(String::from(page.key()));
            entries.push(entry);
        }
        entries
    }
    pub(super) fn serve_documents(&mut self) {
        for channel in core::mem::take(&mut self.documents) {
            let raw = channel.as_handle().as_raw();
            let mut bytes = [0; oscar_file_chooser::MAX_PATH + 5];
            match sys::channel_read(raw, &mut bytes, &mut [], 0) {
                Ok((n, 0)) => {
                    let path = core::str::from_utf8(&bytes[..n]).unwrap_or("");
                    if let Some(seen) = path.strip_prefix("seen\t") {
                        self.remember_file(seen);
                    } else {
                        let ok = self.open_document(path).is_ok();
                        if sys::channel_write(raw, &[u8::from(!ok)], &[]).is_err() {
                            continue;
                        }
                    }
                }
                Err(Error::ShouldWait | Error::TimedOut) => {}
                _ => continue,
            }
            self.documents.push(channel);
        }
    }
}
