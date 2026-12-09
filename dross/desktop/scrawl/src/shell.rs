//! What every Scrawl program does around the editor, whatever system it runs on: it opens the first document, serves
//! the editor's requests from the files it was given, and runs the windows until the user closes Scrawl. A program
//! brings its window system as an `oscar_ui::Backend` and its files as [`Files`].
use crate::{Failure, MAX_FILE, Request, Scrawl, WORDS_FILE, autosave_path, research};
use alloc::{collections::BTreeSet, format, string::String, vec::Vec};
use oscar_intl::Intl;
use oscar_ui::{AnyWindow, Backend, Event, FileEntry, Ui};

/// The directory a Scrawl program was given. Paths are relative to it, with `/` between names; a leading slash has
/// been taken off.
pub trait Files {
    type Error: core::fmt::Debug;
    /// The file's bytes, failing if there are more than `most`.
    fn read(&mut self, path: &str, most: usize) -> Result<Vec<u8>, Self::Error>;
    /// Replaces the file only once the new bytes are on the disk, so that a crash leaves one or the other.
    fn write(&mut self, path: &str, content: &[u8]) -> Result<(), Self::Error>;
    /// What's in a directory, "" being the top.
    fn list(&mut self, folder: &str) -> Result<Vec<FileEntry>, Self::Error>;
    fn remove(&mut self, path: &str) -> Result<(), Self::Error>;
    fn create_directory(&mut self, path: &str) -> Result<(), Self::Error>;
    /// Why it failed, in the user's words.
    fn failure(&self, intl: &Intl, error: Self::Error) -> Failure;
    /// A line for whoever reads the program's log.
    fn log(&self, line: &str);
    /// Starts an editorial and research pass for the document in `ask`. The reply comes from `research_poll`, which the
    /// shell asks for every [`crate::RESEARCH_POLL`] until it has one. A driver without research says so.
    fn research_start(&mut self, _ask: research::Ask) -> Result<(), String> {
        Err(String::from("Research isn't available in this program."))
    }
    /// The reply to the last [`Files::research_start`], if it's ready. `None` while the backend is still working.
    fn research_context(&mut self, _path: Option<String>, _sign_in: bool) {}
    fn context_poll(&mut self) -> Option<(Option<String>, research::Context)> { None }
    fn research_poll(&mut self) -> Option<Result<research::Reply, String>> {
        None
    }
}

/// The temporary name a file is written under before it replaces the file: hidden, beside it.
pub fn saving_name(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((above, name)) => format!("{above}/.{name}.saving"),
        None => format!(".{path}.saving"),
    }
}

fn relative(path: &str) -> &str {
    path.trim_start_matches('/')
}

/// The documents whose files end their lines with CR LF, as Windows' programs often write them. The editor's text
/// ends lines with LF only, so they're read that way and written back as they were.
#[derive(Default)]
struct LineEndings(BTreeSet<String>);

impl LineEndings {
    /// The text with LF line endings, noting if the file had CR LF.
    fn read(&mut self, path: &str, text: String) -> String {
        if text.contains("\r\n") {
            self.0.insert(String::from(relative(path)));
            text.replace("\r\n", "\n")
        } else {
            self.0.remove(relative(path));
            text
        }
    }
    /// The text as the file at `path` ends its lines.
    fn write(&self, path: &str, text: &str) -> String {
        if self.0.contains(relative(path)) { text.replace('\n', "\r\n") } else { String::from(text) }
    }
}

fn read<F: Files>(files: &mut F, path: &str, intl: &Intl) -> Result<String, Failure> {
    let bytes = files.read(relative(path), MAX_FILE).map_err(|e| files.failure(intl, e))?;
    String::from_utf8(bytes).map_err(|_| Failure::NotText)
}

fn read_text<F: Files>(files: &mut F, path: &str) -> Option<String> {
    String::from_utf8(files.read(relative(path), MAX_FILE).ok()?).ok().map(|text| text.replace("\r\n", "\n"))
}

fn write<F: Files>(files: &mut F, path: &str, content: &[u8]) -> Result<(), F::Error> {
    files.write(relative(path), content)
}

/// Reads the document at `path`, with what was autosaved for it, and gives both to the editor.
fn open<B: Backend, F: Files>(app: &mut Scrawl, ui: &mut Ui<B>, files: &mut F, endings: &mut LineEndings, messages: &Intl, path: &str) {
    match read(files, path, messages) {
        Ok(content) => {
            let content = endings.read(path, content);
            let autosave = read_text(files, &autosave_path(Some(path)));
            app.opened(ui, path, &content, autosave);
        }
        Err(failure) => app.open_failed(ui, path, &failure),
    }
}

fn make_parent<F: Files>(files: &mut F, path: &str) {
    if let Some((above, _)) = relative(path).rsplit_once('/') {
        let _ = files.create_directory(above);
    }
}

/// Reads the user's own words, then opens `path` if there is one, else starts on an empty document, either with what
/// was autosaved for it.
fn start<B: Backend, F: Files>(
    app: &mut Scrawl,
    ui: &mut Ui<B>,
    files: &mut F,
    endings: &mut LineEndings,
    messages: &Intl,
    path: Option<&str>,
) {
    if let Some(own) = read_text(files, WORDS_FILE) {
        app.set_own_words(ui, &own);
    }
    match path {
        Some(path) => open(app, ui, files, endings, messages, path),
        None => {
            let autosave = read_text(files, &autosave_path(None));
            app.started(ui, autosave);
        }
    }
}

/// Does what the editor asked for. True if it asked for anything.
fn serve<B: Backend, F: Files>(
    app: &mut Scrawl,
    ui: &mut Ui<B>,
    tool: &mut Option<Ui<B>>,
    files: &mut F,
    endings: &mut LineEndings,
    messages: &Intl,
) -> bool {
    let requests = app.take_requests();
    let any = !requests.is_empty();
    for request in requests {
        match request {
            Request::OpenTool(chosen) => {
                // Its pixels go back to the window server's budget first.
                *tool = None;
                *tool = app.open_tool(ui, chosen);
            }
            Request::ListFiles(folder) => {
                if let Some(window) = tool {
                    let entries = files.list(relative(&folder)).unwrap_or_default();
                    app.files_listed(window, &folder, entries);
                }
            }
            Request::Open(path) => open(app, ui, files, endings, messages, &path),
            Request::Save { path, text, backup } => {
                if let Some((backup, previous)) = backup {
                    let _ = write(files, &backup, endings.write(&path, &previous).as_bytes());
                }
                match write(files, &path, endings.write(&path, &text).as_bytes()) {
                    Ok(()) => app.saved(ui, &path, &text),
                    Err(error) => {
                        let failure = files.failure(messages, error);
                        app.save_failed(ui, &path, &failure)
                    }
                }
            }
            Request::Autosave { path, text } => {
                if let Err(error) = write(files, &path, text.as_bytes()) {
                    files.log(&format!("autosave: {error:?}"));
                }
            }
            Request::DropAutosave(path) => {
                let _ = files.remove(relative(&path));
            }
            Request::ReadPicture(path) => {
                let bytes = files.read(relative(&path), oscar_image::MAX_FILE).ok();
                app.picture_read(ui, &path, bytes.as_deref());
            }
            Request::CopyPicture { from, to } => {
                let bytes = files.read(relative(&from), oscar_image::MAX_FILE).ok();
                let good = bytes.as_deref().is_some_and(|b| oscar_image::decode(b, 1, 1).is_some());
                make_parent(files, &to);
                let copied = good && bytes.as_deref().is_some_and(|b| write(files, &to, b).is_ok());
                app.picture_copied(ui, copied.then_some(to.as_str()), &from);
            }
            Request::SaveWords(text) => {
                if let Err(error) = write(files, WORDS_FILE, text.as_bytes()) {
                    files.log(&format!("own words: {error:?}"));
                }
            }
            Request::ResearchContext { path, sign_in } => files.research_context(path, sign_in),
            Request::ReadNotes(path) => {
                let text = read_text(files, &path);
                app.notes_read(ui, &path, text);
            }
            Request::SaveNotes { path, text } => {
                if let Err(error) = write(files, &path, text.as_bytes()) {
                    files.log(&format!("notes: {error:?}"));
                }
            }
        }
    }
    if let Some(ask) = app.take_research()
        && let Err(error) = files.research_start(ask)
    {
        app.research_failed(ui, &error);
    }
    any
}

/// What a program around the editor does besides editing: an updater, say. The loop calls [`Host::tick`] after serving
/// each event and [`Host::event`] before the editor handles one, so a host can offer its own windows over the page and
/// take their answers. Everything it does through the editor's own requests still goes through [`Files`].
pub trait Host {
    /// Called after every served event. Opens windows, answers what came back from whatever it started.
    fn tick<B: Backend, F: Files>(&mut self, _app: &mut Scrawl, _ui: &mut Ui<B>, _files: &mut F) {}
    /// Called with each event of the main window before the editor sees it. True if the host took the event.
    fn event<B: Backend, F: Files>(&mut self, _app: &mut Scrawl, _ui: &mut Ui<B>, _files: &mut F, _event: &Event) -> bool { false }
    /// The next time the host wants the loop up, as `Backend::now` counts it, so work a thread finished is looked at
    /// without an event. The editor's own next deadline still wins if it comes first.
    fn deadline(&self, _now: u64) -> u64 { u64::MAX }
}

/// A host that wants nothing beyond the editor.
pub struct Plain;

impl Host for Plain {}

/// Opens `path` if there is one, else starts on an empty document, then runs Scrawl's windows until the user closes it:
/// 0, or 1 if the window system went away.
pub fn run<B: Backend, F: Files>(app: &mut Scrawl, ui: &mut Ui<B>, files: &mut F, messages: &Intl, path: Option<&str>) -> i32 {
    run_with(app, ui, files, messages, path, &mut Plain)
}

/// [`run`], with a host around the editor: where a program adds what only it has, such as updates.
pub fn run_with<B: Backend, F: Files, H: Host>(
    app: &mut Scrawl,
    ui: &mut Ui<B>,
    files: &mut F,
    messages: &Intl,
    path: Option<&str>,
    host: &mut H,
) -> i32 {
    let mut endings = LineEndings::default();
    start(app, ui, files, &mut endings, messages, path);
    let mut tool: Option<Ui<B>> = None;
    let mut retitle = true;
    let mut waiter = AnyWindow::new();
    // Requests served may have changed something to answer at once.
    let mut deadline = ui.backend().now();
    loop {
        if app.research_context_waiting() && let Some((path, answer)) = files.context_poll() { app.research_context_ready(ui, path, answer); }
        if app.research_waiting()
            && let Some(answered) = files.research_poll()
        {
            match answered {
                Ok(reply) => app.research_ready(ui, reply),
                Err(why) => app.research_failed(ui, &why),
            }
        }
        if let Some(window) = &mut tool {
            app.sync_tool(ui, window);
        }
        let mut open: Vec<&mut Ui<B>> = Vec::with_capacity(2);
        open.push(&mut *ui);
        open.extend(tool.as_mut());
        let (from, event) = match waiter.wait(&mut open, deadline) {
            Ok(answer) => answer,
            // A tool window that's gone is one the user closed.
            Err((1, _)) => (1, Event::CloseRequested),
            Err((_, e)) => {
                files.log(&format!("lost the window server: {e:?}"));
                return 1;
            }
        };
        drop(open);
        match (from, &mut tool) {
            (1, Some(window)) => app.handle_tool(ui, window, event),
            _ => {
                if !host.event(app, ui, files, &event) {
                    retitle |= app.handle(ui, event);
                }
            }
        }
        if !app.tool_open() {
            tool = None;
        }
        let served = serve(app, ui, &mut tool, files, &mut endings, messages);
        host.tick(app, ui, files);
        if retitle || served {
            retitle = false;
            let title = ui.intl().format(&app.title());
            let _ = ui.set_title(&title);
        }
        if app.closed {
            return 0;
        }
        deadline = if served { ui.backend().now() } else { app.deadline().min(host.deadline(ui.backend().now())) };
    }
}

#[cfg(test)]
mod tests {
    use super::LineEndings;

    #[test]
    fn crlf_documents_are_edited_with_lf_and_saved_with_crlf() {
        let mut endings = LineEndings::default();
        let text = endings.read("/notes/a.md", "# A\r\n\r\nSome **bold** text.\r\n".into());
        assert_eq!(text, "# A\n\nSome **bold** text.\n");
        assert_eq!(endings.write("notes/a.md", "# A\n\nSome **bold** text. More\n"), "# A\r\n\r\nSome **bold** text. More\r\n");
        // Another file, or a new name, is written as the editor has it.
        assert_eq!(endings.write("b.md", "x\n"), "x\n");
    }

    #[test]
    fn a_file_read_again_with_lf_is_written_with_lf() {
        let mut endings = LineEndings::default();
        endings.read("a.md", "x\r\n".into());
        assert_eq!(endings.read("a.md", "x\n".into()), "x\n");
        assert_eq!(endings.write("a.md", "x\n"), "x\n");
    }
}
