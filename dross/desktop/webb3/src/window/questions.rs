//! Questions to answer, as an inbox item and a permission both ask them.
use alloc::{collections::BTreeMap, string::{String, ToString}, vec::Vec};
use super::{MAX_INPUT, QUIET, Shared};
use crate::{api::Question, endpoints::Answers, m, markdown, text};
use oscar_ui::{
    Backend, Event, Id, Ui,
    widgets::{Activated, Button, Column, Document, Label, Section, TextArea},
};

/// One option of a question.
struct Choice {
    question: String,
    label: String,
    multiple: bool,
}

/// What's on screen for some questions, and what's chosen so far.
#[derive(Default)]
pub(super) struct QuestionForm {
    groups: Vec<Id<Column>>,
    texts: Vec<Id<Document>>,
    choices: Vec<(Id<Button>, Choice)>,
    chosen: BTreeMap<String, (Id<Label>, Vec<String>)>,
    fields: BTreeMap<String, Id<TextArea>>,
    multiple: BTreeMap<String, bool>,
}

impl QuestionForm {
    /// Adds these questions to `parent`.
    pub(super) fn add<B: Backend>(&mut self, ui: &mut Ui<B>, parent: Id<Column>, questions: &[Question]) {
        for question in questions {
            let group = ui.add(parent, Column::new().gap(4));
            self.groups.push(group);
            let words = ui.add(group, Document::new());
            let section = Section { key: question.id.clone(), blocks: markdown::blocks(&text::strip_ansi(&question.text)) };
            ui.update(words, |document, _| document.set_sections(vec![section]));
            self.texts.push(words);
            let row = ui.add(group, Column::new().gap(2));
            for option in &question.options {
                let button = ui.add(row, Button::plain(option.label.clone()));
                self.choices.push((button, Choice { question: question.id.clone(), label: option.label.clone(), multiple: question.multi }));
                if let Some(description) = option.description.as_ref().filter(|d| !d.is_empty()) {
                    ui.add(row, Label::plain(description.clone()).color(QUIET));
                }
            }
            let chosen = ui.add(group, Label::plain("").color(QUIET));
            self.chosen.insert(question.id.clone(), (chosen, Vec::new()));
            self.multiple.insert(question.id.clone(), question.multi);
            if question.takes_text() {
                let label = if question.options.is_empty() { m::answer_label() } else { m::another_answer() };
                // A secret answer needs its own field, and this one shows what's typed. It becomes `TextArea::secret`
                // once that's in the toolkit.
                let field = ui.add(group, TextArea::lines(1, 4).label(label).max_bytes(MAX_INPUT));
                self.fields.insert(question.id.clone(), field);
            }
        }
    }

    /// Takes it all off the screen.
    pub(super) fn clear<B: Backend>(&mut self, ui: &mut Ui<B>) {
        for group in self.groups.drain(..) {
            ui.remove(group);
        }
        *self = Self::default();
    }

    /// The first thing to type in, if there is one.
    pub(super) fn first_field(&self, questions: &[Question]) -> Option<Id<TextArea>> {
        questions.iter().find_map(|q| self.fields.get(&q.id)).copied()
    }

    /// Whether the event was for this.
    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        match event {
            Event::Activated(id) => {
                if let Some(words) = self.texts.iter().find(|words| id == **words).copied() {
                    if let Some(Activated::Link(url)) = ui.update(words, |document, _| document.take_activated()).flatten() {
                        shared.follow(ui, words, &url);
                    }
                    return true;
                }
                let picked = self.choices.iter().find(|(b, _)| id == *b).map(|(_, c)| (c.question.clone(), c.label.clone(), c.multiple));
                let Some((question, label, multiple)) = picked else { return false };
                self.pick(ui, &question, label, multiple);
                true
            }
            // With one answer to give, typing one replaces what was picked.
            Event::Changed(id) => {
                let Some(question) = self.fields.iter().find(|(_, field)| id == **field).map(|(q, _)| q.clone()) else { return false };
                let typed = ui.get(self.fields[&question]).is_some_and(|field| !field.text().trim().is_empty());
                if typed && !self.multiple.get(&question).copied().unwrap_or(false) {
                    self.show_picked(ui, &question, Vec::new());
                }
                true
            }
            _ => false,
        }
    }

    fn pick<B: Backend>(&mut self, ui: &mut Ui<B>, question: &str, label: String, multiple: bool) {
        let Some((_, picked)) = self.chosen.get(question) else { return };
        let mut picked = picked.clone();
        if multiple {
            match picked.iter().position(|p| *p == label) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(label),
            }
        } else {
            picked = vec![label];
            if let Some(field) = self.fields.get(question).copied() {
                ui.update(field, |field, cx| field.set_text(cx, ""));
            }
        }
        self.show_picked(ui, question, picked);
    }

    fn show_picked<B: Backend>(&mut self, ui: &mut Ui<B>, question: &str, picked: Vec<String>) {
        let Some((label, kept)) = self.chosen.get_mut(question) else { return };
        let shown = picked.join(", ");
        *kept = picked;
        let label = *label;
        ui.update(label, |label, _| label.set_plain(shown));
    }

    /// What's been answered, or `None` while any question has no answer.
    pub(super) fn answers<B: Backend>(&self, ui: &Ui<B>, questions: &[Question]) -> Option<Answers> {
        let mut answers = Answers::new();
        for question in questions {
            let mut picked = self.chosen.get(&question.id).map_or(Vec::new(), |(_, p)| p.clone());
            let typed = self.fields.get(&question.id).and_then(|field| ui.get(*field)).map_or(String::new(), |field| field.text().trim().to_string());
            if !typed.is_empty() {
                picked.push(typed);
            }
            if picked.is_empty() {
                return None;
            }
            answers.insert(question.id.clone(), picked);
        }
        Some(answers)
    }
}
