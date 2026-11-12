//! Private acceptance driver: real Notepad UI/requests with synthetic input.
//! The caller supplies either Headless or the ordinary native window backend.
extern crate alloc;
use alloc::string::String;
use oscar_notepad::{Failure, Notepad, Request};
use oscar_ui::{Backend, Event, Input, Key, Mods, Role, Ui};

pub fn settle<B: Backend>(ui: &mut Ui<B>, app: &mut Notepad) -> Result<(), &'static str> {
    // Bound both time-independent event churn and each scenario's work.
    for _ in 0..4096 {
        match ui.wait(ui.backend().now()).map_err(|_| "UI wait")? {
            Event::Timeout => return Ok(()),
            event => {
                app.handle(ui, event);
            }
        }
    }
    Err("event limit")
}
fn ctrl<B: Backend>(ui: &mut Ui<B>, c: char) {
    ui.input(Input::press(Key::Character(c), Mods(Mods::CTRL)));
}
fn value<B: Backend>(ui: &mut Ui<B>) -> Result<String, &'static str> {
    ui.find(Role::TextField, "Document")
        .map(|n| n.value)
        .ok_or("document missing")
}
/// Every callback follows a UI-generated request, including Save/Open path prompts.
/// The caller must destroy the saved UI before constructing the open UI.
pub fn save<B: Backend>(
    ui: &mut Ui<B>,
    app: &mut Notepad,
    path: &str,
    text: &str,
    io: &mut impl FnMut(Request) -> Result<Option<String>, Failure>,
) -> Result<(), &'static str> {
    ui.type_text(text);
    settle(ui, app)?;
    if value(ui)? != text || !app.is_changed() {
        return Err("typing");
    }
    ctrl(ui, 's');
    settle(ui, app)?;
    if !app.take_requests().is_empty() || ui.find(Role::TextField, "File path").is_none() {
        return Err("save prompt");
    }
    ui.type_text(path);
    ui.input(Input::press(Key::Enter, Mods::default()));
    settle(ui, app)?;
    let requests = app.take_requests();
    if requests != [Request::Save(path.into(), text.into())] {
        return Err("save request");
    }
    if io(requests.into_iter().next().unwrap())
        .map_err(|_| "save IO")?
        .is_some()
    {
        return Err("save reply");
    }
    app.saved(ui, path, text);
    settle(ui, app)?;
    if app.is_changed() {
        return Err("saved state");
    }
    Ok(())
}
pub fn open<B: Backend>(
    ui: &mut Ui<B>,
    app: &mut Notepad,
    path: &str,
    expected: &str,
    io: &mut impl FnMut(Request) -> Result<Option<String>, Failure>,
) -> Result<(), &'static str> {
    if value(ui)? != "" || app.path().is_some() {
        return Err("open requires fresh app");
    }
    ctrl(ui, 'o');
    settle(ui, app)?;
    ui.type_text(path);
    ui.input(Input::press(Key::Enter, Mods::default()));
    settle(ui, app)?;
    let requests = app.take_requests();
    if requests != [Request::Open(path.into())] {
        return Err("open request");
    }
    let text = io(requests.into_iter().next().unwrap())
        .map_err(|_| "open IO")?
        .ok_or("open reply")?;
    app.opened(ui, path, &text);
    settle(ui, app)?;
    if value(ui)? != expected || app.path() != Some(path) || app.is_changed() {
        return Err("readback mismatch");
    }
    Ok(())
}
