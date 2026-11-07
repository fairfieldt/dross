//! Questions to answer, as an inbox item and a permission both ask them: one choice in a `RadioGroup`, any number of
//! them as `Checkbox`es, the user's own words in a field, masked for a secret, and pictures that enlarge. A set of
//! questions is one form, and it goes when every one of them has an answer.
use alloc::{collections::BTreeMap, string::{String, ToString}, sync::Arc, vec::Vec};
use super::{MAX_INPUT, Shared};
use crate::{
    api::{Question, QuestionImage, QuestionOption},
    endpoints::Answers,
    image, m, markdown,
    net::Request,
    text,
};
use oscar_ui::{
    AnyId, Backend, Container, Dialog, Event, Id, OpenDialog, Ui,
    widgets::{Activated, Align, Checkbox, Column, Document, Frame, Image, Picture, RadioGroup, Row, Section, TextArea},
};
use serde_json::{Map, Value, json};

/// A picture under a question is no taller than this, and one beside an option is this square.
const OVERVIEW_HEIGHT: u32 = 360;
const OVERVIEW_WIDTH: u32 = image::KEPT_WIDTH;
const THUMB: u32 = 72;
/// How large a picture shows when it's enlarged, which is all that's kept of it: `image::KEPT_WIDTH`.
const ENLARGED_WIDTH: u32 = image::KEPT_WIDTH;
const ENLARGED_HEIGHT: u32 = image::KEPT_HEIGHT;
/// Around the picture in its window: the padding, the gap and the button.
const ENLARGED_ROOM: u32 = 72;

/// How the options of a question are shown.
enum Choices {
    None,
    One { group: Id<RadioGroup>, labels: Vec<String> },
    /// Any of them, or with `single`, only one: options with pictures can't be in a radio group, and these clear each other.
    Boxes { boxes: Vec<(Id<Checkbox>, String)>, single: bool },
}

/// One question on screen.
struct Asked {
    id: String,
    choices: Choices,
    field: Option<Id<TextArea>>,
    multiple: bool,
    secret: bool,
}

/// A picture on screen.
struct Shown {
    image: Id<Image>,
    blob: String,
    alt: String,
    /// Whether this client can read it, and so whether to ask for it.
    readable: bool,
    picture: Option<Arc<Picture>>,
}

/// What's been chosen and typed so far, by question.
#[derive(Clone, Default)]
pub(super) struct Kept(BTreeMap<String, (Vec<String>, String)>);

/// What's on screen for some questions.
#[derive(Default)]
pub(super) struct QuestionForm {
    groups: Vec<Id<Frame>>,
    texts: Vec<Id<Document>>,
    asked: Vec<Asked>,
    pictures: Vec<Shown>,
    enlarged: Option<OpenDialog>,
}

impl QuestionForm {
    /// Adds these questions to `parent`.
    pub(super) fn add<B: Backend>(&mut self, ui: &mut Ui<B>, parent: Id<Column>, questions: &[Question]) {
        for question in questions {
            // Controls stand on the window's face, wherever this is.
            let frame = ui.add(parent, Frame::raised());
            self.groups.push(frame);
            let group = ui.add(frame, Column::new().padding(6).gap(4));
            let words = ui.add(group, Document::new().padding(0));
            let section = Section { key: question.id.clone(), blocks: markdown::blocks(&text::strip_ansi(&question.text)) };
            ui.update(words, |document, _| document.set_sections(vec![section]));
            self.texts.push(words);
            for picture in &question.images {
                self.add_picture(ui, group, picture, false);
            }
            let choices = self.add_choices(ui, group, question);
            let field = question.takes_text().then(|| {
                let label = if question.options.is_empty() { m::answer_label } else { m::another_answer };
                // A secret's words stay on one line, as nothing else is known of them.
                let field = if question.secret { TextArea::secret() } else { TextArea::lines(1, 4) };
                ui.add(group, field.label(label()).placeholder(label()).max_bytes(MAX_INPUT))
            });
            self.asked.push(Asked { id: question.id.clone(), choices, field, multiple: question.multi, secret: question.secret });
        }
    }

    fn add_choices<B: Backend>(&mut self, ui: &mut Ui<B>, group: Id<Column>, question: &Question) -> Choices {
        let options = &question.options;
        if options.is_empty() {
            return Choices::None;
        }
        if !question.multi && !options.iter().any(|option| option.image.is_some()) {
            let first_line = markdown::plain_lines(&question.text).into_iter().next().unwrap_or_default();
            let name = crate::rules::clipped(&first_line, 80);
            let labels: Vec<String> = options.iter().map(|option| option.label.clone()).collect();
            let radio = RadioGroup::new(m::question_choices(name.as_str()), labels.clone()).details(options.iter().map(description));
            return Choices::One { group: ui.add(group, radio), labels };
        }
        let mut boxes = Vec::with_capacity(options.len());
        for option in options {
            let mut check = Checkbox::new(option.label.clone());
            if let Some(words) = description(option) {
                check = check.detail(words);
            }
            let check = match &option.image {
                Some(picture) => {
                    let row = ui.add(group, Row::new().gap(8).align(Align::Center));
                    self.add_picture(ui, row, picture, true);
                    let check = ui.add(row, check);
                    ui.set_flex(check, 1);
                    check
                }
                None => ui.add(group, check),
            };
            boxes.push((check, option.label.clone()));
        }
        Choices::Boxes { boxes, single: !question.multi }
    }

    fn add_picture<B: Backend, C: Container>(&mut self, ui: &mut Ui<B>, parent: Id<C>, picture: &QuestionImage, thumbnail: bool) {
        let alt = picture.alt.trim();
        let mut shown = if alt.is_empty() { Image::new(m::question_picture()) } else { Image::new(alt) };
        shown = if thumbnail { shown.fixed_size(THUMB, THUMB) } else { shown.max_size(OVERVIEW_WIDTH, OVERVIEW_HEIGHT) };
        // Picking a picture only enlarges it, which needs one to enlarge.
        let readable = image::readable(&picture.media_type);
        if readable {
            shown = shown.clickable();
        }
        self.pictures.push(Shown { image: ui.add(parent, shown), blob: picture.blob.clone(), alt: alt.to_string(), readable, picture: None });
    }

    /// Takes it all off the screen.
    pub(super) fn clear<B: Backend>(&mut self, ui: &mut Ui<B>) {
        if let Some(dialog) = &self.enlarged {
            dialog.close(ui);
        }
        for group in self.groups.drain(..) {
            ui.remove(group);
        }
        *self = Self::default();
    }

    /// The pictures it wants, each once.
    pub(super) fn wanted_pictures(&self) -> Vec<String> {
        let mut wanted: Vec<String> = Vec::new();
        for shown in self.pictures.iter().filter(|shown| shown.readable && shown.picture.is_none()) {
            if !wanted.contains(&shown.blob) {
                wanted.push(shown.blob.clone());
            }
        }
        wanted
    }

    pub(super) fn ask_for_pictures(&self, shared: &mut Shared) {
        for blob in self.wanted_pictures() {
            shared.ask(Request::Image(blob));
        }
    }

    /// A picture has come, if this shows it. One that can't be had shows its words.
    pub(super) fn picture_arrived<B: Backend>(&mut self, ui: &mut Ui<B>, blob: &str, picture: &Option<Arc<Picture>>) {
        for shown in self.pictures.iter_mut().filter(|shown| shown.blob == blob) {
            shown.picture = picture.clone();
            ui.update(shown.image, |image, _| image.set_picture(picture.clone()));
        }
    }

    /// The question whose field is being typed in, if one is.
    pub(super) fn typing_in<B: Backend>(&self, ui: &mut Ui<B>) -> Option<String> {
        let focused = ui.describe().into_iter().find(|info| info.focused)?.id;
        self.asked.iter().find(|asked| asked.field.is_some_and(|field| focused == field)).map(|asked| asked.id.clone())
    }

    /// Goes back to typing in this question's field.
    pub(super) fn type_in<B: Backend>(&self, ui: &mut Ui<B>, question: &str) {
        if let Some(field) = self.asked.iter().find(|asked| asked.id == question).and_then(|asked| asked.field) {
            ui.focus(field);
        }
    }

    /// The first thing to use.
    pub(super) fn first_control(&self) -> Option<AnyId> {
        self.asked.first().and_then(Asked::first_control)
    }

    /// The first thing to use of the first question with no answer.
    pub(super) fn first_missing<B: Backend>(&self, ui: &Ui<B>) -> Option<AnyId> {
        self.asked.iter().find(|asked| asked.answer(ui).is_empty()).and_then(Asked::first_control)
    }

    /// Whether the event was for this.
    pub(super) fn handle<B: Backend>(&mut self, ui: &mut Ui<B>, shared: &mut Shared, event: Event) -> bool {
        if let Some(dialog) = &self.enlarged
            && dialog.handle(&event).is_some()
        {
            dialog.close(ui);
            self.enlarged = None;
            return true;
        }
        match event {
            Event::Activated(id) => {
                if let Some(words) = self.texts.iter().find(|words| id == **words).copied() {
                    if let Some(Activated::Link(url)) = ui.update(words, |document, _| document.take_activated()).flatten() {
                        shared.follow(ui, words, &url);
                    }
                    return true;
                }
                let Some(at) = self.pictures.iter().position(|shown| id == shown.image) else { return false };
                self.enlarge(ui, at);
                true
            }
            Event::Changed(id) => self.changed(ui, id),
            _ => false,
        }
    }

    /// Shows a picture over the window. Closing it leaves the question as it was: nothing is picked or sent.
    fn enlarge<B: Backend>(&mut self, ui: &mut Ui<B>, at: usize) {
        let shown = &self.pictures[at];
        let Some(picture) = shown.picture.clone() else { return };
        let (title, name) = if shown.alt.is_empty() {
            (m::question_picture(), Image::new(m::question_picture()))
        } else {
            (m::question_picture_named(shown.alt.as_str()), Image::new(shown.alt.as_str()))
        };
        let mut dialog = Dialog::new(ui, title).dismiss(m::question_close()).max_size(ENLARGED_WIDTH + ENLARGED_ROOM, ENLARGED_HEIGHT + ENLARGED_ROOM);
        let body = dialog.body();
        dialog.window().add(body, name.picture(picture).max_size(ENLARGED_WIDTH, ENLARGED_HEIGHT));
        self.enlarged = dialog.open(ui).ok();
    }

    /// With one answer to give, a choice replaces what was typed and typing replaces what was chosen.
    fn changed<B: Backend>(&mut self, ui: &mut Ui<B>, id: AnyId) -> bool {
        for asked in &self.asked {
            let clear_field = |ui: &mut Ui<B>| {
                if let Some(field) = asked.field {
                    ui.update(field, |field, cx| field.set_text(cx, ""));
                }
            };
            match &asked.choices {
                Choices::One { group, .. } if id == *group => {
                    clear_field(ui);
                    return true;
                }
                Choices::Boxes { boxes, single } => {
                    if let Some(at) = boxes.iter().position(|(check, _)| id == *check) {
                        if *single && ui.get(boxes[at].0).is_some_and(Checkbox::is_checked) {
                            for (other, _) in boxes.iter().filter(|(check, _)| id != *check) {
                                ui.update(*other, |check, _| check.set_checked(false));
                            }
                            clear_field(ui);
                        }
                        return true;
                    }
                }
                _ => {}
            }
            if asked.field.is_some_and(|field| id == field) {
                let typed = asked.field.and_then(|field| ui.get(field)).is_some_and(|field| !field.text().trim().is_empty());
                if typed && !asked.multiple {
                    asked.clear_choices(ui);
                }
                return true;
            }
        }
        false
    }

    /// What's been answered, or `None` while any question has no answer.
    pub(super) fn answers<B: Backend>(&self, ui: &Ui<B>) -> Option<Answers> {
        let mut answers = Answers::new();
        for asked in &self.asked {
            let answer = asked.answer(ui);
            if answer.is_empty() {
                return None;
            }
            answers.insert(asked.id.clone(), answer);
        }
        Some(answers)
    }

    /// Whether it asks anything.
    pub(super) fn is_empty(&self) -> bool {
        self.asked.is_empty()
    }

    /// Choices stop working, as the question can't be answered now. Fields stay as they are, to go on with or copy from.
    pub(super) fn disable_choices<B: Backend>(&self, ui: &mut Ui<B>) {
        for asked in &self.asked {
            match &asked.choices {
                Choices::None => {}
                Choices::One { group, .. } => ui.set_enabled(*group, false),
                Choices::Boxes { boxes, .. } => {
                    for (check, _) in boxes {
                        ui.set_enabled(*check, false);
                    }
                }
            }
        }
    }

    /// What's been typed, but for a secret: each field's words as they are, with a blank line between fields.
    pub(super) fn typed<B: Backend>(&self, ui: &Ui<B>) -> String {
        let fields = self.asked.iter().filter(|asked| !asked.secret).filter_map(|asked| asked.field);
        let words: Vec<String> = fields.filter_map(|field| ui.get(field)).map(TextArea::text).filter(|text| !text.trim().is_empty()).collect();
        words.join("\n\n")
    }

    /// Empties the fields.
    pub(super) fn clear_typed<B: Backend>(&self, ui: &mut Ui<B>) {
        for field in self.asked.iter().filter(|asked| !asked.secret).filter_map(|asked| asked.field) {
            ui.update(field, |field, cx| field.set_text(cx, ""));
        }
    }

    /// A secret goes with what it was sent in, and isn't here to send again.
    pub(super) fn clear_secrets<B: Backend>(&self, ui: &mut Ui<B>) {
        for field in self.asked.iter().filter(|asked| asked.secret).filter_map(|asked| asked.field) {
            ui.update(field, |field, cx| field.set_text(cx, ""));
        }
    }

    /// What's been chosen and typed. A secret is kept only if this asks for it, to put straight back.
    pub(super) fn kept<B: Backend>(&self, ui: &Ui<B>, with_secrets: bool) -> Kept {
        let mut kept = BTreeMap::new();
        for asked in self.asked.iter().filter(|asked| with_secrets || !asked.secret) {
            let typed = asked.field.and_then(|field| ui.get(field)).map_or(String::new(), TextArea::text);
            kept.insert(asked.id.clone(), (asked.chosen(ui), typed));
        }
        Kept(kept)
    }

    /// Puts it back, as far as these questions are the same.
    pub(super) fn restore<B: Backend>(&self, ui: &mut Ui<B>, kept: &Kept) {
        for asked in &self.asked {
            let Some((chosen, typed)) = kept.0.get(&asked.id) else { continue };
            match &asked.choices {
                Choices::None => {}
                Choices::One { group, labels } => {
                    let at = chosen.first().and_then(|label| labels.iter().position(|l| l == label));
                    ui.update(*group, |group, _| group.set_chosen(at));
                }
                Choices::Boxes { boxes, .. } => {
                    for (check, label) in boxes {
                        let on = chosen.contains(label);
                        ui.update(*check, |check, _| check.set_checked(on));
                    }
                }
            }
            if let Some(field) = asked.field {
                ui.update(field, |field, cx| field.set_text(cx, typed));
            }
        }
    }
}

impl Kept {
    /// Whether nothing's been chosen or typed.
    pub(super) fn is_empty(&self) -> bool {
        self.0.values().all(|(chosen, typed)| chosen.is_empty() && typed.is_empty())
    }
    /// As it's kept between runs.
    pub(super) fn to_json(&self) -> Value {
        let answers = self.0.iter().filter(|(_, (chosen, typed))| !chosen.is_empty() || !typed.is_empty());
        Value::Object(answers.map(|(id, (chosen, typed))| (id.clone(), json!({"chosen": chosen, "typed": typed}))).collect::<Map<_, _>>())
    }
    pub(super) fn from_json(value: &Value) -> Self {
        let answers = value.as_object().into_iter().flatten().map(|(id, answer)| {
            let chosen = crate::api::texts(answer, "chosen");
            let typed = answer.get("typed").and_then(Value::as_str).unwrap_or("").to_string();
            (id.clone(), (chosen, typed))
        });
        Self(answers.collect())
    }
}

impl Asked {
    fn first_control(&self) -> Option<AnyId> {
        match &self.choices {
            Choices::One { group, .. } => Some((*group).into()),
            Choices::Boxes { boxes, .. } => boxes.first().map(|(check, _)| (*check).into()),
            Choices::None => self.field.map(Into::into),
        }
    }
    /// What's chosen, in the order the options come.
    fn chosen<B: Backend>(&self, ui: &Ui<B>) -> Vec<String> {
        match &self.choices {
            Choices::None => Vec::new(),
            Choices::One { group, labels } => ui.get(*group).and_then(RadioGroup::chosen).and_then(|at| labels.get(at)).cloned().into_iter().collect(),
            Choices::Boxes { boxes, .. } => {
                boxes.iter().filter(|(check, _)| ui.get(*check).is_some_and(Checkbox::is_checked)).map(|(_, label)| label.clone()).collect()
            }
        }
    }
    fn answer<B: Backend>(&self, ui: &Ui<B>) -> Vec<String> {
        let mut answer = self.chosen(ui);
        let typed = self.field.and_then(|field| ui.get(field)).map_or(String::new(), |field| field.text().trim().to_string());
        if !typed.is_empty() {
            answer.push(typed);
        }
        answer
    }
    fn clear_choices<B: Backend>(&self, ui: &mut Ui<B>) {
        match &self.choices {
            Choices::None => {}
            Choices::One { group, .. } => {
                ui.update(*group, |group, _| group.set_chosen(None));
            }
            Choices::Boxes { boxes, .. } => {
                for (check, _) in boxes {
                    ui.update(*check, |check, _| check.set_checked(false));
                }
            }
        }
    }
}

/// An option's description, unless it says no more than its label.
fn description(option: &QuestionOption) -> Option<String> {
    option.description.clone().filter(|words| !words.is_empty() && *words != option.label)
}
