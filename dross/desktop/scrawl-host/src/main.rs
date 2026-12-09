//! Scrawl on Windows, macOS and Linux: the same program as on dross, in a window of the OS.
//!
//! `scrawl [FILE]` opens FILE, with the folder it's in as the folder Scrawl works in; with no FILE it starts on a new
//! document in the user's Documents/Scrawl. Pictures, autosaves and the user's own words go in that folder, as on
//! dross. The fonts and the word list are part of the program.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod research;
use oscar_intl::Intl;
use oscar_scrawl::{
    Failure, HEIGHT, MIN_HEIGHT, MIN_WIDTH, Scrawl, WIDTH, m,
    shell::{self, Files, saving_name},
    spell::Dictionary,
};
use oscar_text::TextSystem;
use oscar_ui::{FileEntry, Ui, UiOptions};
use oscar_ui_host::Desktop;
use std::{
    fs,
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

mod update;

macro_rules! fonts {
    ($($name:literal),* $(,)?) => {
        &[$(include_bytes!(concat!("../../fonts/", $name))),*]
    };
}

/// The fonts dross's resource service gives programs, less the CJK ones it downloads separately.
const FONTS: &[&[u8]] = fonts!(
    "IBMPlexMono-Bold.ttf",
    "IBMPlexMono-BoldItalic.ttf",
    "IBMPlexMono-Italic.ttf",
    "IBMPlexMono-Regular.ttf",
    "NotoEmoji-Regular.ttf",
    "NotoSans-Bold.ttf",
    "NotoSans-BoldItalic.ttf",
    "NotoSans-Italic.ttf",
    "NotoSans-Regular.ttf",
    "NotoSansArabic-Regular.ttf",
    "NotoSansDevanagari-Regular.ttf",
    "NotoSansHebrew-Regular.ttf",
    "NotoSansMono-Bold.ttf",
    "NotoSansMono-Regular.ttf",
    "NotoSansSymbols2-Regular.ttf",
    "NotoSansThai-Regular.ttf",
    "texgyreheros-bold.otf",
    "texgyreheros-bolditalic.otf",
    "texgyreheros-italic.otf",
    "texgyreheros-regular.otf",
    "texgyretermes-bold.otf",
    "texgyretermes-bolditalic.otf",
    "texgyretermes-italic.otf",
    "texgyretermes-regular.otf",
);

/// English words, one a line, sorted: the same list dross serves as `words/en.txt`.
const WORDS: &[u8] = include_bytes!("../../scrawl/data/en-words.txt");

/// Japanese and Chinese faces from the OS's own fonts, for programs that ship without Noto's CJK fonts (each is about
/// 16 MB): the toolkit falls back to these after Noto's.
fn system_cjk_fonts() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let fonts = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join("Fonts");
        ["YuGothR.ttc", "msyh.ttc"].iter().map(|name| fonts.join(name)).filter(|path| path.exists()).collect()
    }
    #[cfg(not(windows))]
    Vec::new()
}

/// The folder Scrawl works in, as an ordinary directory of the OS.
struct Folder(PathBuf, research::Worker);

impl Folder {
    fn at(&self, path: &str) -> Result<PathBuf, io::Error> {
        let mut full = self.0.clone();
        for name in path.split('/').filter(|n| !n.is_empty()) {
            // Paths come from the user's documents: nothing in them may climb out of the folder.
            if name == ".." || name.contains(['\\', ':']) {
                return Err(io::Error::new(ErrorKind::InvalidInput, "a name that leaves the folder"));
            }
            full.push(name);
        }
        Ok(full)
    }
}

/// Makes what was written to a directory's entries durable, where the OS can.
fn sync_directory(directory: &Path) {
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(directory) {
        let _ = dir.sync_all();
    }
    // Windows has no way to flush a directory: the rename is journaled by NTFS.
    #[cfg(not(unix))]
    let _ = directory;
}

impl Files for Folder {
    type Error = io::Error;
    fn read(&mut self, path: &str, most: usize) -> Result<Vec<u8>, io::Error> {
        let file = fs::File::open(self.at(path)?)?;
        let mut bytes = Vec::new();
        file.take(most as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > most {
            return Err(io::Error::new(ErrorKind::FileTooLarge, "too large"));
        }
        Ok(bytes)
    }
    fn write(&mut self, path: &str, content: &[u8]) -> Result<(), io::Error> {
        let target = self.at(path)?;
        let writing = self.at(&saving_name(path))?;
        let saved = (|| {
            let mut file = fs::File::create(&writing)?;
            file.write_all(content)?;
            file.sync_all()?;
            drop(file);
            // Replaces the file in one step on every OS, Windows included.
            fs::rename(&writing, &target)?;
            sync_directory(target.parent().unwrap_or(&self.0));
            Ok(())
        })();
        saved.inspect_err(|_| {
            let _ = fs::remove_file(&writing);
        })
    }
    fn list(&mut self, folder: &str) -> Result<Vec<FileEntry>, io::Error> {
        let mut listed = Vec::new();
        for entry in fs::read_dir(self.at(folder)?)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let is_directory = entry.file_type().is_ok_and(|t| t.is_dir());
            listed.push(FileEntry { is_directory, name });
        }
        Ok(listed)
    }
    fn remove(&mut self, path: &str) -> Result<(), io::Error> {
        fs::remove_file(self.at(path)?)
    }
    fn create_directory(&mut self, path: &str) -> Result<(), io::Error> {
        fs::create_dir_all(self.at(path)?)
    }
    fn failure(&self, intl: &Intl, error: io::Error) -> Failure {
        Failure::Other(match error.kind() {
            ErrorKind::NotFound => intl.format(&m::not_found()),
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => intl.format(&m::not_allowed()),
            ErrorKind::InvalidInput | ErrorKind::InvalidFilename | ErrorKind::IsADirectory | ErrorKind::NotADirectory => {
                intl.format(&m::bad_name())
            }
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => intl.format(&m::disk_full()),
            ErrorKind::FileTooLarge => return Failure::TooLarge,
            _ => error.to_string(),
        })
    }
    fn log(&self, line: &str) {
        eprintln!("{line}");
    }
    fn research_start(&mut self, ask: oscar_scrawl::research::Ask) -> Result<(), String> {
        self.1.start(ask)
    }
    fn research_context(&mut self, path: Option<String>, sign_in: bool) { let folder = path.as_deref().and_then(|p| self.at(p).ok()).and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| self.0.clone()); self.1.request_context(folder, path, sign_in); }
    fn context_poll(&mut self) -> Option<(Option<String>, oscar_scrawl::research::Context)> { self.1.context_poll() }
    fn research_poll(&mut self) -> Option<Result<oscar_scrawl::research::Reply, String>> {
        self.1.poll()
    }
}

/// The folder to work in and the document to open, from the command line.
fn place() -> Result<(PathBuf, Option<String>), String> {
    match std::env::args_os().nth(1) {
        Some(arg) => {
            let path = std::path::absolute(PathBuf::from(arg)).map_err(|e| e.to_string())?;
            let name = path.file_name().and_then(|n| n.to_str()).ok_or("that file's name isn't text")?.to_owned();
            let folder = path.parent().ok_or("that file has no folder")?.to_path_buf();
            Ok((folder, Some(name)))
        }
        None => {
            let documents = dirs::document_dir().or_else(dirs::home_dir).ok_or("no Documents folder")?;
            let folder = documents.join("Scrawl");
            fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
            Ok((folder, None))
        }
    }
}

fn main() -> ExitCode {
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--version") {
        println!("Scrawl {}", update::VERSION);
        return ExitCode::SUCCESS;
    }
    let (folder, document) = match place() {
        Ok(place) => place,
        Err(e) => {
            eprintln!("scrawl: {e}");
            return ExitCode::FAILURE;
        }
    };
    let tags: Vec<String> = sys_locale::get_locales().collect();
    let tags: Vec<&str> = if tags.is_empty() { vec!["en"] } else { tags.iter().map(String::as_str).collect() };
    let mut text = TextSystem::new(4 << 20);
    for font in FONTS {
        text.register(font);
    }
    for path in system_cjk_fonts() {
        if let Ok(bytes) = fs::read(&path) {
            text.register_owned(bytes.into());
        }
    }
    let intl = Intl::new(&tags);
    let messages = Intl::new(&tags);
    let title = intl.format(&m::title());
    let desktop = match Desktop::new() {
        Ok(desktop) => desktop,
        Err(e) => {
            eprintln!("scrawl: no windows here: {e:?}");
            return ExitCode::FAILURE;
        }
    };
    let backend = match desktop.open(WIDTH, HEIGHT, &title) {
        Ok(backend) => backend,
        Err(e) => {
            eprintln!("scrawl: can't open a window: {e:?}");
            return ExitCode::FAILURE;
        }
    };
    let scale = backend.scale();
    let (width, height) = (scale.physical(WIDTH), scale.physical(HEIGHT));
    let mut ui = match Ui::open(backend, UiOptions { width, height, scale, text, intl }) {
        Ok(ui) => ui,
        Err(e) => {
            eprintln!("scrawl: can't open the window: {e:?}");
            return ExitCode::FAILURE;
        }
    };
    let mut app = Scrawl::build(&mut ui, Dictionary::new(WORDS));
    let _ = ui.set_resizable(MIN_WIDTH.min(WIDTH), MIN_HEIGHT.min(HEIGHT));
    // The window is up, so a version that an update started is one that works.
    update::Updater::tidy_after_update();
    let worker = research::Worker::new();
    app.manage_research_context();
    let mut files = Folder(folder, worker);
    let mut updater = update::Updater::new();
    match shell::run_with(&mut app, &mut ui, &mut files, &messages, document.as_deref(), &mut updater) {
        0 => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
