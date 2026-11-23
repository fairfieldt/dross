//! Persist Home's arrangement through the launcher's existing home-directory capability.
use super::*;
use dross_rt::protocol::filesystem::FileError;
use oscar_desktop::server::HOME_ORDER_BYTES;

const FILE: &str = ".oscar-home-layout";
impl Desktop<'_> {
    /// The disk can arrive after Home, so retain an unsaved edit and retry during catalog refresh.
    pub(super) fn sync_home_order(&mut self) {
        if self.b.value("touch") != Some("1")
            || (self.home_order_loaded && self.home_order_pending.is_none())
        {
            return;
        }
        let until = Deadline::from_now(Duration::from_millis(500));
        let Some(mut dir) = self.home_directory(until) else {
            return;
        };
        if let Some(layout) = &self.home_order_pending {
            let pending = format!(".home-layout-{:x}.pending", sys::clock());
            let Ok(mut file) = dir.open(
                &pending,
                open_flags::CREATE | open_flags::WRITE | open_flags::EXCLUSIVE,
                until,
            ) else {
                return;
            };
            let saved = file
                .write_all(0, layout.as_bytes(), until)
                .and_then(|_| file.sync(until));
            drop(file);
            if saved
                .and_then(|_| dir.rename(&pending, FILE, until))
                .and_then(|_| dir.sync(until))
                .is_ok()
            {
                self.home_order_pending = None;
                self.home_order_loaded = true;
            } else {
                let _ = dir.remove(&pending, until);
            }
            return;
        }
        let bytes = match dir
            .open(FILE, open_flags::READ, until)
            .and_then(|mut f| f.read_to_end(HOME_ORDER_BYTES, until))
        {
            Ok(bytes) => bytes,
            Err(FileError::NotFound) => Vec::new(),
            Err(_) => return,
        };
        let mut message = b"HORD".to_vec();
        message.extend_from_slice(&bytes);
        self.home_order_loaded = sys::channel_write(self.windowd, &message, &[]).is_ok();
    }
}
