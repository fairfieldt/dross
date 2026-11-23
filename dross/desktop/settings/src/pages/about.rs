//! About: what helps report a problem, each line only where the platform says, and Copy to take them all.
use super::Frame;
use crate::{ROW, m};
use alloc::{format, string::String, vec::Vec};
use oscar_intl::Msg;
use oscar_ui::{
    AnyId, Backend, Event, Id, Ui,
    widgets::{Button, Grid, Label, Row, Stack},
};

/// What the program knows of the machine and the image.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Machine {
    pub version: Option<String>,
    pub model: Option<String>,
    pub chip: Option<String>,
    pub processors: Option<u32>,
    /// In bytes.
    pub memory: Option<u64>,
    /// Volume capacity and free space, in bytes, at launch.
    pub storage: Option<(u64, u64)>,
}

/// The image's commit and the day it was built, from `image-commit` and `image-time` (unix seconds).
pub fn version(commit: Option<&str>, time: Option<u64>) -> Option<String> {
    let commit = commit.map(str::trim).filter(|c| !c.is_empty()).map(|c| &c[..c.len().min(12)]);
    let day = time.filter(|t| *t > 0).map(|t| {
        let (y, m, d) = civil(t as i64 / 86400);
        format!("{y:04}-{m:02}-{d:02}")
    });
    match (commit, day) {
        (Some(commit), Some(day)) => Some(format!("{commit}, {day}")),
        (Some(commit), None) => Some(String::from(commit)),
        (None, Some(day)) => Some(day),
        (None, None) => None,
    }
}

/// Days since 1970 to a Gregorian date, by 400-year eras counted from March.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (era * 400 + yoe + if m <= 2 { 1 } else { 0 }, m, d)
}

/// A machine's model from its board's compatible name. Unknown boards are shown as given.
pub fn model(board: &str) -> String {
    let name = match board.trim() {
        "apple,j274" => "Mac mini (M1, 2020)",
        "apple,j293" => "MacBook Pro (13-inch, M1, 2020)",
        "apple,j313" => "MacBook Air (M1, 2020)",
        "apple,j413" => "MacBook Air (M2, 2022)",
        "apple,j415" => "MacBook Air (15-inch, M2, 2023)",
        "apple,j473" => "Mac mini (M2, 2023)",
        "apple,j493" => "MacBook Pro (13-inch, M2, 2022)",
        other => other,
    };
    String::from(name)
}

/// The chip's name from its number, where it's one we know.
pub fn chip(number: u64) -> Option<String> {
    let name = match number {
        0x8103 => "Apple M1",
        0x6000 => "Apple M1 Pro",
        0x6001 => "Apple M1 Max",
        0x6002 => "Apple M1 Ultra",
        0x8112 => "Apple M2",
        0x6020 => "Apple M2 Pro",
        0x6021 => "Apple M2 Max",
        0x8122 => "Apple M3",
        _ => return None,
    };
    Some(String::from(name))
}

pub struct About {
    /// Its labels and controls, which a narrow window lays out a column each.
    pub form: Id<Grid>,
    pub frame: Frame,
    copy: Id<Button>,
    /// Each line's label and value, for Copy.
    lines: Vec<(Msg, String)>,
}

impl About {
    pub fn build<B: Backend>(ui: &mut Ui<B>, stack: Id<Stack>, machine: &Machine) -> Self {
        let frame = Frame::scrolling(ui, stack, m::page_about());
        let intl = ui.intl();
        let memory = machine.memory.filter(|b| *b > 0).map(|bytes| {
            let gb = (bytes + (1 << 29)) >> 30;
            intl.format(&m::memory_gb(gb.max(1) as i64))
        });
        let storage = machine.storage.filter(|(total, free)| free <= total);
        let size = |bytes: u64| {
            let (divisor, unit) = if bytes >= 1_000_000_000 { (1_000_000_000, "GB") } else { (1_000_000, "MB") };
            format!("{} {unit}", intl.number((bytes / divisor) as i64))
        };
        let lines: Vec<(Msg, String)> = [
            (m::version(), machine.version.clone()),
            (m::model(), machine.model.clone()),
            (m::chip(), machine.chip.clone()),
            (m::processors(), machine.processors.map(|n| intl.number(n as i64))),
            (m::memory(), memory),
            (m::storage_used(), storage.map(|(total, free)| size(total - free))),
            (m::storage_free(), storage.map(|(_, free)| size(free))),
        ]
        .into_iter()
        .filter_map(|(label, value)| Some((label, value?)))
        .collect();
        let grid = ui.add(frame.body, Grid::new(2).gap(8));
        for (label, value) in &lines {
            ui.add(grid, Label::new(label.clone()));
            ui.add(grid, Label::plain(value.as_str()));
        }
        let row = ui.add(frame.body, Row::new());
        let copy = ui.add(row, Button::new(m::copy()));
        ui.set_min_size(copy, crate::ROW_BUTTON, ROW);
        Self { frame, form: grid, copy, lines }
    }
    /// The lines as Copy puts them on the clipboard.
    pub fn text<B: Backend>(&self, ui: &Ui<B>) -> String {
        let intl = ui.intl();
        let text: String = self.lines.iter().map(|(label, value)| format!("{}: {value}\n", intl.format(label))).collect();
        // Plain text for anywhere: without the marks that keep a value's direction to itself.
        text.replace(['\u{2068}', '\u{2069}'], "")
    }
    pub fn targets(&self) -> Vec<(Msg, AnyId)> {
        self.lines.iter().map(|(label, _)| (label.clone(), self.copy.into())).collect()
    }
    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        if event == Event::Activated(self.copy.into()) {
            let text = self.text(ui);
            ui.update(self.copy, |_, cx| cx.set_clipboard(&text));
        }
    }
}
