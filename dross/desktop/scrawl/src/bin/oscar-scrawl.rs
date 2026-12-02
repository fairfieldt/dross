//! oscar-scrawl: a native program on dross, for files in the directory it is given. Bootstrap: `window`, `files` (a
//! directory capability), `resources` (the resource service: its fonts and its English word list), values `width`, `height`,
//! `locale`, `args` (a file to open). A file's path is relative to the directory; a leading slash means the same.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, string::String, vec::Vec};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    println,
    protocol::filesystem::{Directory, FileError, open_flags},
    sys,
};
use oscar_intl::Intl;
use oscar_scrawl::{
    Failure, HEIGHT, MIN_HEIGHT, MIN_WIDTH, Scrawl, WIDTH, m,
    shell::{self, Files, saving_name},
    spell::Dictionary,
};
use oscar_text::TextSystem;
use oscar_text_native::register_fonts;
use oscar_ui::{FileEntry, Scale, Ui, UiOptions};
use oscar_ui_native::{WindowBackend, preferences};

fn soon() -> Deadline {
    Deadline::from_now(Duration::from_secs(60))
}

fn failure(intl: &Intl, error: FileError) -> Failure {
    Failure::Other(match error {
        FileError::NotFound => intl.format(&m::not_found()),
        FileError::Denied => intl.format(&m::not_allowed()),
        FileError::IsDirectory | FileError::NotDirectory | FileError::Invalid => intl.format(&m::bad_name()),
        FileError::NoSpace => intl.format(&m::disk_full()),
        FileError::TooLarge => return Failure::TooLarge,
        error => format!("{error:?}"),
    })
}

/// The directory the launcher gave, if it did.
struct DrossFiles(Option<Directory>);

impl DrossFiles {
    fn top(&mut self) -> Result<&mut Directory, FileError> {
        self.0.as_mut().ok_or(FileError::Denied)
    }
}

impl Files for DrossFiles {
    type Error = FileError;
    fn read(&mut self, path: &str, most: usize) -> Result<Vec<u8>, FileError> {
        let mut file = self.top()?.open(path, open_flags::READ, soon())?;
        file.read_to_end(most, soon())
    }
    fn write(&mut self, path: &str, content: &[u8]) -> Result<(), FileError> {
        let files = self.top()?;
        let writing = saving_name(path);
        let saved = (|| {
            let flags = open_flags::WRITE | open_flags::CREATE | open_flags::TRUNCATE;
            let mut file = files.open(&writing, flags, soon())?;
            file.write_all(0, content, soon())?;
            file.sync(soon())?;
            drop(file);
            files.rename(&writing, path, soon())?;
            files.sync(soon())
        })();
        saved.inspect_err(|_| {
            let _ = files.remove(&writing, soon());
        })
    }
    fn list(&mut self, folder: &str) -> Result<Vec<FileEntry>, FileError> {
        let top = self.top()?;
        let mut below;
        let directory = if folder.is_empty() {
            top
        } else {
            below = top.open_directory(folder, false, soon())?;
            &mut below
        };
        let (mut listed, mut cursor) = (Vec::new(), 0);
        loop {
            let (entries, next) = directory.list(cursor, soon())?;
            for entry in entries {
                listed.push(FileEntry { is_directory: entry.mode & 0o170000 == 0o040000, name: entry.name });
            }
            if next == 0 {
                return Ok(listed);
            }
            cursor = next;
        }
    }
    fn remove(&mut self, path: &str) -> Result<(), FileError> {
        self.top()?.remove(path, soon())
    }
    fn create_directory(&mut self, path: &str) -> Result<(), FileError> {
        self.top()?.create_directory(path, soon())
    }
    fn failure(&self, intl: &Intl, error: FileError) -> Failure {
        failure(intl, error)
    }
    fn log(&self, line: &str) {
        println!("{line}");
    }
}

dross_rt::main!(main);
fn main(bootstrap: Handle) -> i32 {
    let b = Bootstrap::read(bootstrap).expect("scrawl bootstrap");
    let _ = sys::close(bootstrap);
    let window = b.handle("window").expect("window channel");
    let width = b.value_u64("width").map_or(WIDTH, |v| v as u32);
    let height = b.value_u64("height").map_or(HEIGHT, |v| v as u32);
    let tags = preferences(&b);
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let mut text = TextSystem::new(4 << 20);
    let _ = register_fonts(&mut text, &b);
    if text.families().is_empty() {
        println!("no fonts: start this program with the resources reach");
        return 1;
    }
    let words = oscar_resources::client::bytes(&b, oscar_resources::EN_WORDS).unwrap_or(&[]);
    // It connects again through the launcher's files-view when fsd restarts.
    let mut files = DrossFiles(Directory::from_bootstrap(&b, "files"));
    let intl = Intl::new(&tags);
    let messages = Intl::new(&tags);
    let title = intl.format(&m::title());
    let backend = match WindowBackend::open(window, width, height, &title) {
        Ok(backend) => backend,
        Err(e) => {
            println!("the window server refused the window: {e:?}");
            return 1;
        }
    };
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale: Scale::ONE, text, intl }) {
        Ok(ui) => ui,
        Err(e) => {
            println!("can't open the window: {e:?}");
            return 1;
        }
    };
    let mut app = Scrawl::build(&mut ui, Dictionary::new(words));
    // The server refuses a minimum over the window's own size.
    let _ = ui.set_resizable(MIN_WIDTH.min(width), MIN_HEIGHT.min(height));
    shell::start(&mut app, &mut ui, &mut files, &messages, b.value("args"));
    shell::run(&mut app, &mut ui, &mut files, &messages)
}
