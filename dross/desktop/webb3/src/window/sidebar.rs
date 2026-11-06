//! The sidebar: the window's sections, with their counts. Notes and Scouts fold under Webb, and Settings stays at the
//! bottom, whatever else there is.
use alloc::{string::String, vec, vec::Vec};
use super::{QUIET, list::replace};
use crate::{m, route::Section, store::Store};
use oscar_ui::{
    AnyId, Backend, Container, Id, Msg, Ui,
    widgets::{Icon, List, ListRow, Mark},
};

/// The preference that says Notes and Scouts are folded away.
const FOLDED_PREF: &str = "webb-folded";
const WEBB_PURPLE: u32 = 0x6d28d9;

const fn icon(rows: [&str; 16]) -> Icon {
    let mut bits = [0u16; 16];
    let mut y = 0;
    while y < 16 {
        let row = rows[y].as_bytes();
        let mut x = 0;
        while x < row.len() {
            if row[x] == b'#' {
                bits[y] |= 0x8000 >> x;
            }
            x += 1;
        }
        y += 1;
    }
    Icon(bits)
}

const INBOX: Icon = icon([
    "................",
    "................",
    "..############..",
    "..#..........#..",
    "..#..........#..",
    "..#..........#..",
    ".##..........##.",
    ".#............#.",
    ".#####....#####.",
    ".#....#..#....#.",
    ".#.....##.....#.",
    ".#............#.",
    ".##############.",
    "................",
    "................",
    "................",
]);
const WEBB: Icon = icon([
    "................",
    "..############..",
    ".##############.",
    ".##############.",
    ".##############.",
    ".##############.",
    ".##############.",
    ".##############.",
    ".##############.",
    ".##############.",
    "..############..",
    "...###..........",
    "...##...........",
    "...#............",
    "................",
    "................",
]);
const NOTES: Icon = icon([
    "................",
    "...#########....",
    "...#.......##...",
    "...#.......#.#..",
    "...#.......####.",
    "...#..........#.",
    "...#..######..#.",
    "...#..........#.",
    "...#..######..#.",
    "...#..........#.",
    "...#..######..#.",
    "...#..........#.",
    "...#..........#.",
    "...############.",
    "................",
    "................",
]);
const SCOUTS: Icon = icon([
    "................",
    "....#####.......",
    "...##...##......",
    "..##.....##.....",
    "..#.......#.....",
    "..#.......#.....",
    "..#.......#.....",
    "..##.....##.....",
    "...##...###.....",
    "....#####.###...",
    "...........###..",
    "............###.",
    ".............##.",
    "................",
    "................",
    "................",
]);
const TASKS: Icon = icon([
    "................",
    "................",
    "..#.............",
    "..##...########.",
    "..#.............",
    "................",
    "................",
    "..#.............",
    "..##...########.",
    "..#.............",
    "................",
    "................",
    "..#.............",
    "..##...########.",
    "..#.............",
    "................",
]);
const FILES: Icon = icon([
    "................",
    "................",
    ".######.........",
    ".#....#.........",
    ".#....########..",
    ".#...........#..",
    ".##############.",
    ".#............#.",
    ".#............#.",
    ".#............#.",
    ".#............#.",
    ".#............#.",
    ".##############.",
    "................",
    "................",
    "................",
]);
const SETTINGS: Icon = icon([
    "................",
    ".......##.......",
    "...##..##..##...",
    "...##########...",
    "....###..###....",
    "...##......##...",
    ".###........###.",
    ".###........###.",
    "...##......##...",
    "....###..###....",
    "...##########...",
    "...##..##..##...",
    ".......##.......",
    "................",
    "................",
    "................",
]);

pub(super) struct Sidebar {
    list: Id<List>,
    settings: Id<List>,
    /// The sections of `list`'s rows.
    sections: Vec<Section>,
    folded: bool,
}

fn section_row(key: &str, label: String, icon: Icon, section: Section) -> (ListRow, Section) {
    (ListRow::item(key, label).mark(Mark::Icon(icon, QUIET)).chevron_room(), section)
}

impl Sidebar {
    pub(super) fn build<B: Backend, C: Container>(ui: &mut Ui<B>, parent: Id<C>) -> Self {
        let list = ui.add(parent, List::new().label(m::sidebar_label()).navigation().without_type_ahead());
        ui.set_flex(list, 1);
        let settings = ui.add(parent, List::new().label(m::sidebar_settings()).navigation().without_type_ahead());
        Self { list, settings, sections: Vec::new(), folded: false }
    }

    /// Remembers what it was told when last run.
    pub(super) fn attach(&mut self, store: &Store) {
        self.folded = store.pref(FOLDED_PREF).and_then(|folded| folded.as_bool()).unwrap_or(false);
    }

    pub(super) fn list(&self) -> Id<List> {
        self.list
    }

    /// Whether this control is part of it.
    pub(super) fn owns(&self, id: AnyId) -> bool {
        id == self.list || id == self.settings
    }

    /// Whether it was the keyboard that chose a row just now, so that it's still moving through the sections.
    pub(super) fn chosen_by_key<B: Backend>(&self, ui: &Ui<B>, id: AnyId) -> bool {
        let list = if id == self.settings { self.settings } else { self.list };
        ui.get(list).is_some_and(List::chosen_by_key)
    }

    /// The section of a row that's been chosen.
    pub(super) fn section_at(&self, id: AnyId, row: usize) -> Option<Section> {
        if id == self.settings { Some(Section::Settings) } else { self.sections.get(row).copied() }
    }

    /// Only the chevron folds Webb's row, and the fold stays as it's left.
    pub(super) fn set_folded(&mut self, store: &mut Store, folded: bool) {
        self.folded = folded;
        store.set_pref(FOLDED_PREF, folded.into());
    }
    pub(super) fn folded(&self) -> bool {
        self.folded
    }

    /// Shows the sections, with this one selected and these counts. A count of nothing doesn't show.
    pub(super) fn show<B: Backend>(&mut self, ui: &mut Ui<B>, showing: Section, inbox: usize, webb: usize) {
        let words = |message: &Msg| ui.intl().format(message);
        let counted = |row: ListRow, count: usize| if count > 0 { row.badge(count as u32) } else { row };
        let (inbox_row, inbox_section) = section_row("inbox", words(&m::inbox()), INBOX, Section::Inbox);
        let webb_row = ListRow::disclosure("webb", words(&m::sidebar_webb()), !self.folded).chevron_only().mark(Mark::Icon(WEBB, WEBB_PURPLE)).bold();
        let mut rows = vec![(counted(inbox_row, inbox), inbox_section), (counted(webb_row, webb), Section::Webb)];
        if !self.folded {
            rows.push(section_row("notes", words(&m::sidebar_notes()), NOTES, Section::Notes));
            rows.push(section_row("scouts", words(&m::sidebar_scouts()), SCOUTS, Section::Scouts));
            for (row, _) in &mut rows[2..] {
                row.depth = 1;
                row.chevron_room = false;
            }
        }
        rows.push(section_row("tasks", words(&m::tasks()), TASKS, Section::Tasks));
        rows.push(section_row("files", words(&m::sidebar_files()), FILES, Section::Files));
        let bottom = vec![section_row("settings", words(&m::sidebar_settings()), SETTINGS, Section::Settings).0];
        // What's folded away shows as what it's under.
        let selected = match showing {
            Section::Inbox => Some("inbox"),
            Section::Notes if !self.folded => Some("notes"),
            Section::Scouts if !self.folded => Some("scouts"),
            Section::Webb | Section::Notes | Section::Scouts => Some("webb"),
            Section::Tasks => Some("tasks"),
            Section::Files => Some("files"),
            Section::Settings | Section::Board => None,
        };
        let (rows, sections): (Vec<ListRow>, Vec<Section>) = rows.into_iter().unzip();
        self.sections = sections;
        replace(ui, self.list, rows, selected);
        replace(ui, self.settings, bottom, (showing == Section::Settings).then_some("settings"));
    }
}
