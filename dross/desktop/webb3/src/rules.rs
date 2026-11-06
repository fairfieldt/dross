//! What the task list and the Inbox mean, as pure functions on what the server said: the rules of
//! `windows/Webb.Core/Rules.cs` and `TaskHierarchy.cs`, and `web/src/`. Nothing here uses the UI or the network.
use alloc::string::String;

/// Which tasks a list is of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Tasks,
    Agents,
    Archived,
}

/// What a list of tasks is narrowed to. An empty `machine` or `harness` means any.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskFilter {
    pub mode: Mode,
    pub query: String,
    pub machine: String,
    pub harness: String,
}
