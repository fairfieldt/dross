//! What settingsd does with a request, apart from its connections and owners, so that it runs on the host. A change
//! is applied to its owner first and kept only if the owner takes it.
use crate::{
    keys::{self, KEYS, Key, Owner},
    store::{Permissions, Settings},
    wire::{Described, Message, op, status},
};
use alloc::{string::String, vec::Vec};

/// Who a key's value goes to, as the program reaches them.
pub trait Owners {
    /// Whether the key's owner is on this machine and the key means something here (no battery: no battery time).
    /// A key that isn't is not described, read or set.
    fn present(&self, key: &Key) -> bool;
    /// Gives the owner a key's value, as `values` has it now. False if the owner refused or didn't answer.
    fn apply(&mut self, key: &'static Key, values: &Keeper) -> bool;
}

/// What a connection may do: the launcher's view of settingsd gives `Read`, Settings and the tray `Change`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Authority {
    Read,
    Change,
}

/// The values: saved, else the boot value of the same name, else what the owner reported, else the built-in default.
#[derive(Debug, Default)]
pub struct Keeper {
    pub settings: Settings,
    pub permissions: Permissions,
    boot: Vec<(&'static str, String)>,
    reported: Vec<(&'static str, String)>,
    /// The settings or the permissions have changed since they were last stored.
    pub unsaved: bool,
    pub permissions_unsaved: bool,
}

impl Keeper {
    /// `boot` gives the boot value of a name, if the program was given one.
    pub fn new(settings: Settings, permissions: Permissions, boot: impl Fn(&str) -> Option<String>) -> Self {
        let boot = KEYS
            .iter()
            .filter_map(|key| Some((key.name, key.kind.normal(&boot(key.name)?)?)))
            .collect();
        Self { settings, permissions, boot, reported: Vec::new(), unsaved: false, permissions_unsaved: false }
    }
    pub fn default_of(&self, key: &Key) -> String {
        let find = |list: &Vec<(&'static str, String)>| list.iter().find(|(n, _)| *n == key.name).map(|(_, v)| v.clone());
        find(&self.boot).or_else(|| find(&self.reported)).unwrap_or_else(|| String::from(key.default))
    }
    pub fn value(&self, key: &Key) -> String {
        self.settings.get(key.name).map(String::from).unwrap_or_else(|| self.default_of(key))
    }
    pub fn value_of(&self, name: &str) -> Option<String> {
        keys::find(name).map(|key| self.value(key))
    }
    /// What an owner says its value is, when nothing else gives one: the panel's brightness.
    pub fn report(&mut self, name: &'static str, value: &str) {
        let Some(value) = keys::find(name).and_then(|key| key.kind.normal(value)) else { return };
        self.reported.retain(|(n, _)| *n != name);
        self.reported.push((name, value));
    }
    /// Takes the settings saved before settingsd, where none is saved now.
    pub fn import(&mut self, settings: &Settings, permissions: &Permissions) {
        self.settings.import(settings);
        self.settings.mark_imported();
        self.permissions.import(permissions);
        self.unsaved = true;
        self.permissions_unsaved = true;
    }
}

pub struct Service<O> {
    pub keeper: Keeper,
    pub owners: O,
    /// Changes for the watchers, as `KEY VALUE` or `permissions`, taken by the program.
    pub events: Vec<String>,
}

impl<O: Owners> Service<O> {
    pub fn new(keeper: Keeper, owners: O) -> Self {
        Self { keeper, owners, events: Vec::new() }
    }

    fn key(&self, name: &str) -> Option<&'static Key> {
        keys::find(name.trim()).filter(|key| self.owners.present(key) && !self.keeper.value(key).is_empty())
    }

    /// The keys on this machine.
    pub fn describe(&self) -> Vec<Described> {
        KEYS.iter()
            .filter(|key| self.key(key.name).is_some())
            .map(|key| Described {
                name: String::from(key.name),
                kind: key.kind,
                value: self.keeper.value(key),
                default: self.keeper.default_of(key),
            })
            .collect()
    }

    /// Gives the keys of `owner` their values again: settingsd has started, or the owner has come back. With `every`
    /// false, only those saved or given at boot: the rest are the owner's own defaults already, and a radio or a panel
    /// isn't touched for nothing.
    pub fn apply_all(&mut self, owner: Owner, every: bool) -> bool {
        let mut all = true;
        for key in KEYS.iter().filter(|key| key.owner == owner) {
            let chosen = self.keeper.settings.get(key.name).is_some() || self.keeper.boot.iter().any(|(n, _)| *n == key.name);
            if self.key(key.name).is_some() && (every || chosen) {
                all &= self.owners.apply(key, &self.keeper);
            }
        }
        all
    }

    /// Sets a key, or with `None` returns it to its default. The owner takes it first; if it refuses, nothing changes.
    fn change(&mut self, key: &'static Key, value: Option<String>) -> bool {
        let old = self.keeper.settings.get(key.name).map(String::from);
        let before = self.keeper.value(key);
        match &value {
            Some(value) => self.keeper.settings.set(key.name, value),
            None => {
                self.keeper.settings.remove(key.name);
            }
        }
        if !self.owners.apply(key, &self.keeper) {
            match old {
                Some(old) => self.keeper.settings.set(key.name, &old),
                None => {
                    self.keeper.settings.remove(key.name);
                }
            }
            return false;
        }
        if old != value {
            self.keeper.unsaved = true;
        }
        let now = self.keeper.value(key);
        if now != before {
            self.events.push(alloc::format!("{} {}", key.name, now));
        }
        true
    }

    /// Answers one request.
    pub fn handle(&mut self, authority: Authority, request: &Message) -> Message {
        let reply = |status: i32, body: &str| Message::reply(status, request.id, body);
        let changes = matches!(request.word as u32, op::SET | op::RESET | op::GRANT | op::REVOKE);
        if changes && authority != Authority::Change {
            return reply(status::DENIED, "");
        }
        let body = request.body.as_str();
        match request.word as u32 {
            op::DESCRIBE => {
                let lines: Vec<String> = self.describe().iter().map(Described::line).collect();
                reply(status::DONE, &lines.join("\n"))
            }
            op::GET => match self.key(body) {
                Some(key) => reply(status::DONE, &self.keeper.value(key)),
                None => reply(status::UNKNOWN, ""),
            },
            op::SET => {
                let Some((name, text)) = crate::wire::pair(body) else { return reply(status::INVALID, "") };
                let Some(key) = self.key(name) else { return reply(status::UNKNOWN, "") };
                let Some(value) = key.kind.normal(text) else { return reply(status::INVALID, &self.keeper.value(key)) };
                let done = self.change(key, Some(value));
                reply(if done { status::DONE } else { status::FAILED }, &self.keeper.value(key))
            }
            op::RESET if body.trim() == "all" => {
                let keys: Vec<&'static Key> = KEYS.iter().filter(|key| self.key(key.name).is_some()).collect();
                let mut all = true;
                for key in keys {
                    if self.keeper.settings.get(key.name).is_some() {
                        all &= self.change(key, None);
                    }
                }
                reply(if all { status::DONE } else { status::FAILED }, "")
            }
            op::RESET => {
                let Some(key) = self.key(body) else { return reply(status::UNKNOWN, "") };
                let done = self.keeper.settings.get(key.name).is_none() || self.change(key, None);
                reply(if done { status::DONE } else { status::FAILED }, &self.keeper.value(key))
            }
            op::WATCH => reply(status::DONE, ""),
            op::GRANTS => {
                let all = self.keeper.permissions.text();
                if all.trim_end().len() > crate::wire::MAX_BODY { reply(status::FAILED, "") }
                else { reply(status::DONE, all.trim_end()) }
            },
            op::APP_ACCESS => {
                let denied: Vec<_> = crate::store::PRIVATE_INPUTS.into_iter().filter(|input| {
                    crate::store::deny_line(body, input).is_some_and(|line| self.keeper.permissions.lines().contains(&line))
                }).collect();
                reply(status::DONE, &denied.join(" "))
            }
            op::GRANT => {
                if !self.keeper.permissions.add(body) {
                    return reply(status::INVALID, "");
                }
                self.keeper.permissions_unsaved = true;
                self.events.push(String::from("permissions"));
                reply(status::DONE, "")
            }
            op::REVOKE => {
                if !self.keeper.permissions.remove(body) {
                    return reply(status::UNKNOWN, "");
                }
                self.keeper.permissions_unsaved = true;
                self.events.push(String::from("permissions"));
                reply(status::DONE, "")
            }
            _ => reply(status::INVALID, ""),
        }
    }
}
