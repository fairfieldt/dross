//! The page's own controls that Servo asks the browser to show: a `<select>`'s list, a colour picker, a file picker,
//! a script's `alert`, `confirm` and `prompt`, and a context menu. The engine keeps each one until the UI answers:
//! the UI gets only a description of it (Prompt), shows it in a window of the toolkit's over the browser's, and sends
//! back what the user chose (Answer). The text of a dialog comes from the page, so the UI says which page asks.
use servo::{
    ContextMenuItem, EmbedderControl, RgbColor, SelectElementOption, SelectElementOptionOrOptgroup, SimpleDialog,
};

pub use oscar_browser_shell::page_control::{Answer, Choice, Prompt};

/// What to show for `control`, or None for a control the UI doesn't show (the input method has its own path).
pub fn describe(control: &EmbedderControl) -> Option<Prompt> {
    Some(match control {
        EmbedderControl::SelectElement(select) => {
            let mut choices = Vec::new();
            let option = |option: &SelectElementOption, group: Option<&String>| Choice {
                id: option.id,
                label: option.label.clone(),
                group: group.cloned(),
                disabled: option.is_disabled,
            };
            for entry in select.options() {
                match entry {
                    SelectElementOptionOrOptgroup::Option(one) => choices.push(option(one, None)),
                    SelectElementOptionOrOptgroup::Optgroup { label, options } => {
                        choices.extend(options.iter().map(|one| option(one, Some(label))))
                    }
                }
            }
            Prompt::Select { choices, selected: select.selected_options(), multiple: select.allow_select_multiple() }
        }
        EmbedderControl::ColorPicker(picker) => Prompt::Color {
            current: picker.current_color().map(|color| [color.red, color.green, color.blue]),
        },
        EmbedderControl::FilePicker(picker) => Prompt::Files {
            multiple: picker.allow_select_multiple(),
            extensions: extensions(picker.filter_patterns().iter().map(|pattern| pattern.0.as_str())),
        },
        EmbedderControl::SimpleDialog(SimpleDialog::Alert(dialog)) => Prompt::Alert { message: dialog.message().into() },
        EmbedderControl::SimpleDialog(SimpleDialog::Confirm(dialog)) => {
            Prompt::Confirm { message: dialog.message().into() }
        }
        EmbedderControl::SimpleDialog(SimpleDialog::Prompt(dialog)) => Prompt::Prompt {
            message: dialog.message().into(),
            value: dialog.current_value().into(),
        },
        EmbedderControl::ContextMenu(menu) => Prompt::Menu {
            items: menu
                .items()
                .iter()
                .map(|item| match item {
                    ContextMenuItem::Item { label, enabled, .. } => Some((label.clone(), *enabled)),
                    ContextMenuItem::Separator => None,
                })
                .collect(),
        },
        EmbedderControl::InputMethod(_) => return None,
    })
}

/// Gives Servo the user's answer to `control`. An answer that doesn't fit the control (a stale one, or a choice
/// that isn't there) dismisses it.
pub fn resolve(control: EmbedderControl, answer: Answer) {
    match (control, answer) {
        (EmbedderControl::SelectElement(mut select), Answer::Select(chosen)) => {
            let allowed = selectable(select.options());
            let chosen: Vec<usize> = chosen.into_iter().filter(|id| allowed.contains(id)).collect();
            if select.allow_select_multiple() || chosen.len() == 1 {
                select.select(chosen);
            }
            select.submit();
        }
        (EmbedderControl::SelectElement(select), _) => select.submit(),
        (EmbedderControl::ColorPicker(mut picker), Answer::Color([red, green, blue])) => {
            picker.select(Some(RgbColor { red, green, blue }));
            picker.submit();
        }
        (EmbedderControl::ColorPicker(picker), _) => picker.submit(),
        // Only what the picker gave: a path under /picked/, which is all of the user's files this browser can open.
        (EmbedderControl::FilePicker(mut picker), Answer::Files(paths))
            if !paths.is_empty() && paths.iter().all(|path| path.starts_with("/picked/")) =>
        {
            picker.select(&paths.into_iter().map(std::path::PathBuf::from).collect::<Vec<_>>());
            picker.submit();
        }
        (EmbedderControl::FilePicker(picker), _) => picker.dismiss(),
        (EmbedderControl::SimpleDialog(SimpleDialog::Prompt(mut dialog)), Answer::Confirm(text)) => {
            if let Some(text) = text {
                dialog.set_current_value(&text);
            }
            dialog.confirm();
        }
        (EmbedderControl::SimpleDialog(dialog), Answer::Confirm(_)) => dialog.confirm(),
        (EmbedderControl::SimpleDialog(dialog), _) => dialog.dismiss(),
        (EmbedderControl::ContextMenu(menu), Answer::Menu(index)) => {
            let action = match menu.items().get(index) {
                Some(ContextMenuItem::Item { action, enabled: true, .. }) => Some(*action),
                _ => None,
            };
            match action {
                Some(action) => menu.select(action),
                None => menu.dismiss(),
            }
        }
        (EmbedderControl::ContextMenu(menu), _) => menu.dismiss(),
        (EmbedderControl::InputMethod(_), _) => {}
    }
}

/// An input's `accept` patterns as extensions the picker takes: `.png` or `png` as `png`. A MIME type (`image/*`) says
/// no extension, so with any of them the picker shows every file.
pub fn extensions<'a>(patterns: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut extensions = Vec::new();
    for pattern in patterns {
        let extension = pattern.trim().trim_start_matches('.').to_ascii_lowercase();
        if !oscar_file_chooser::extension(&extension) {
            return Vec::new();
        }
        if !extensions.contains(&extension) {
            extensions.push(extension);
        }
    }
    extensions.truncate(oscar_file_chooser::MAX_EXTENSIONS);
    extensions
}

fn selectable(options: &[SelectElementOptionOrOptgroup]) -> Vec<usize> {
    let mut ids = Vec::new();
    for entry in options {
        match entry {
            SelectElementOptionOrOptgroup::Option(option) if !option.is_disabled => ids.push(option.id),
            SelectElementOptionOrOptgroup::Optgroup { options, .. } => {
                ids.extend(options.iter().filter(|option| !option.is_disabled).map(|option| option.id))
            }
            _ => {}
        }
    }
    ids
}

/// The kind of prompt, for the log.
pub fn name(prompt: &Prompt) -> &'static str {
    match prompt {
        Prompt::Select { .. } => "select",
        Prompt::Color { .. } => "color",
        Prompt::Files { .. } => "files",
        Prompt::Alert { .. } => "alert",
        Prompt::Confirm { .. } => "confirm",
        Prompt::Prompt { .. } => "prompt",
        Prompt::Menu { .. } => "menu",
    }
}

/// The kind of answer, for the log (never what the user typed).
pub fn kind(answer: &Answer) -> &'static str {
    match answer {
        Answer::Select(_) => "select",
        Answer::Color(_) => "color",
        Answer::Confirm(_) => "confirm",
        Answer::Dismiss => "dismiss",
        Answer::Menu(_) => "menu",
        Answer::Files(_) => "files",
    }
}
