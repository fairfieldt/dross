use crate::Usage;
use alloc::{format, string::String, vec::Vec};
use core::cmp::Reverse;
use oscar_ui::{
    Backend, Event, Id, Msg, Ui,
    widgets::{Column, Label, List, ListRow, ProgressBar, Row, Scroll, Select},
};

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

pub const WIDTH: u32 = 500;
pub const HEIGHT: u32 = 400;

pub struct Monitor {
    summary: Id<Column>,
    cpu: Id<Label>,
    ram: Id<Label>,
    meter: Id<ProgressBar>,
    note: Id<Label>,
    sort: Id<Select>,
    tasks: Id<List>,
    usage: Option<Usage>,
    order: usize,
}

impl Monitor {
    pub fn build<B: Backend>(ui: &mut Ui<B>) -> Self {
        let panel = ui.add(ui.root(), Column::new().gap(8).padding(12));
        ui.set_flex(panel, 1);
        let note = ui.add(panel, Label::new(m::waiting()));
        let summary = ui.add(panel, Column::new().gap(4));
        let mut metric = |name| {
            let row = ui.add(summary, Row::new().gap(8));
            let label = ui.add(row, Label::new(name));
            ui.set_flex(label, 1);
            ui.add(row, Label::plain(""))
        };
        let cpu = metric(m::cpu());
        let ram = metric(m::ram());
        let meter = ui.add(summary, ProgressBar::new(m::ram()));
        let controls = ui.add(summary, Row::new().gap(8));
        ui.add(controls, Label::new(m::sort()));
        let options = [m::mapped_ram(), m::cpu(), m::pid()].map(|name| ui.intl().format(&name));
        let sort = ui.add(
            controls,
            Select::new(m::sort(), options.into()).width_between(124, 180),
        );
        ui.set_min_size(sort, 0, 32);
        ui.update(sort, |select, _| select.set_chosen(Some(0)));
        let columns = ui.add(summary, Row::new().gap(8));
        let processes = ui.add(columns, Label::new(m::processes()));
        ui.set_flex(processes, 1);
        ui.add(columns, Label::new(m::mapped_ram()));
        let scroll = ui.add(panel, Scroll::new());
        ui.set_flex(scroll, 1);
        let tasks = ui.add(scroll, List::new().label(m::processes()).row_least(44));
        ui.set_visible(summary, false);
        Self {
            summary,
            cpu,
            ram,
            meter,
            note,
            sort,
            tasks,
            usage: None,
            order: 0,
        }
    }

    pub fn show<B: Backend>(&mut self, ui: &mut Ui<B>, usage: Option<Usage>) {
        let previous = self.usage.as_ref();
        ui.set_visible(self.summary, usage.is_some());
        let note = match &usage {
            Some(usage) if usage.truncated => Some(m::limited(&format!("{}", usage.tasks.len()))),
            Some(_) => None,
            None => Some(m::unavailable()),
        };
        ui.set_visible(self.note, note.is_some());
        if let Some(note) = note {
            ui.update(self.note, |label, _| label.set_message(note));
        }
        if let Some(current) = &usage {
            if !previous.is_some_and(|old| old.cpu == current.cpu) {
                ui.update(self.cpu, |label, _| label.set_message(cpu(current.cpu)));
            }
            if !previous.is_some_and(|old| {
                (old.free_ram, old.total_ram) == (current.free_ram, current.total_ram)
            }) {
                let free = ui.intl().format(&memory(current.free_ram));
                let total = ui.intl().format(&memory(current.total_ram));
                ui.update(self.ram, |label, _| {
                    label.set_message(m::memory_free(&free, &total))
                });
                ui.update_in_place(self.meter, |meter, cx| {
                    meter.set_progress(current.total_ram - current.free_ram, current.total_ram);
                    cx.repaint();
                });
            }
        }
        let rows_changed = match (previous, usage.as_ref()) {
            (Some(old), Some(new)) => old.tasks != new.tasks,
            _ => true,
        };
        self.usage = usage;
        if rows_changed {
            self.rows(ui);
        }
    }

    pub fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, event: Event) {
        if let Event::RowChosen(id, order @ 0..=2) = event
            && id == self.sort
            && self.order != order
        {
            self.order = order;
            self.rows(ui);
        }
    }

    fn rows<B: Backend>(&self, ui: &mut Ui<B>) {
        let rows = if let Some(usage) = &self.usage {
            let mut tasks: Vec<_> = usage.tasks.iter().collect();
            match self.order {
                0 => tasks.sort_unstable_by_key(|usage| (Reverse(usage.mapped_ram), usage.pid)),
                1 => tasks.sort_unstable_by_key(|usage| (Reverse(usage.cpu), usage.pid)),
                _ => {}
            }
            tasks
                .into_iter()
                .map(|task| {
                    let name = task
                        .name
                        .split(|&byte| byte == 0)
                        .next()
                        .unwrap_or_default();
                    let id = format!("{}/{}", task.pid, task.started_ns);
                    let cpus = ui.intl().format(&cpu(task.cpu));
                    ListRow::item(id, String::from_utf8_lossy(name).into_owned())
                        .trailing(ui.intl().format(&memory(task.mapped_ram)))
                        .detail(
                            ui.intl()
                                .format(&m::process_details(&format!("{}", task.pid), &cpus)),
                        )
                })
                .collect()
        } else {
            Vec::new()
        };
        ui.update(self.tasks, |list, cx| list.set_rows(cx, rows));
    }
}

fn cpu(percent: Option<u8>) -> Msg {
    percent.map_or_else(m::not_sampled, |percent| m::percent(&format!("{percent}")))
}

fn memory(bytes: u64) -> Msg {
    if bytes < 1 << 20 {
        m::bytes_kib(&format!("{}", bytes >> 10))
    } else {
        m::bytes_mib(
            &format!("{}", bytes >> 20),
            &format!("{}", ((bytes % (1 << 20)) * 10) >> 20),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TaskUsage;
    use alloc::vec;
    use oscar_intl::Intl;
    use oscar_text::TextSystem;
    use oscar_ui::{Headless, Role, Scale, UiOptions};

    fn process(pid: u64, name: &[u8], mapped_ram: u64, cpu: Option<u8>) -> TaskUsage {
        let mut task = TaskUsage {
            pid,
            started_ns: 1,
            name: [0; 32],
            mapped_ram,
            cpu,
        };
        task.name[..name.len()].copy_from_slice(name);
        task
    }

    #[test]
    fn displays_samples_sorts_processes_and_clears_on_disconnect() {
        let mut text = TextSystem::new(1 << 20);
        text.register(include_bytes!("../../fonts/NotoSans-Regular.ttf"));
        let options = UiOptions {
            width: 320,
            height: 360,
            scale: Scale::ONE,
            text,
            intl: Intl::new(&["en"]),
        };
        let mut ui = Ui::open(Headless::default(), options).unwrap();
        let mut monitor = Monitor::build(&mut ui);
        let usage = Usage {
            cpu: Some(32),
            total_ram: 128 << 20,
            free_ram: 22 << 20,
            truncated: true,
            tasks: vec![
                process(1, b"desktop", 4 << 20, Some(25)),
                process(3, b"browser", 32 << 20, Some(7)),
            ],
        };
        monitor.show(&mut ui, Some(usage));
        assert!(ui.find(Role::Label, "32%").is_some());
        assert!(ui.find(Role::Label, "22.0 MiB free of 128.0 MiB").is_some());
        assert!(
            ui.find(Role::Label, "Showing the first 2 processes.")
                .is_some()
        );
        let rows = |ui: &mut Ui<Headless>| -> Vec<String> {
            ui.describe()
                .into_iter()
                .find(|item| item.name == "Processes" && !item.items.is_empty())
                .unwrap()
                .items
                .into_iter()
                .map(|item| item.name)
                .collect()
        };
        assert_eq!(rows(&mut ui), ["browser", "desktop"]);
        monitor.handle(&mut ui, Event::RowChosen(monitor.sort.into(), 1));
        assert_eq!(rows(&mut ui), ["desktop", "browser"]);
        monitor.show(&mut ui, None);
        assert!(
            ui.find(Role::Label, "Resource usage is unavailable.")
                .is_some()
        );
        assert!(ui.find(Role::Label, "32%").is_none());
    }
}
