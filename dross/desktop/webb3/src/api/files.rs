//! Shared files and blobs: `crates/server/src/files.rs`.
use alloc::{string::String, vec::Vec};
use serde_json::Value;
use super::{flag, number, optional, rows, text};

/// A file agents shared. Its bytes are at `GET /api/files/{id}/content`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedFile {
    pub id: String,
    pub name: String,
    pub media_type: String,
    /// `image`, `video`, `audio`, `document`, `text`, `archive` or `other`.
    pub kind: String,
    pub bytes: i64,
    pub sha256: String,
    pub uploader: String,
    pub machine: Option<String>,
    pub session_id: Option<String>,
    pub task_number: Option<i64>,
    pub note: Option<String>,
    pub created_at: i64,
}
impl SharedFile {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.into(),
            name: text(value, "name"),
            media_type: text(value, "mediaType"),
            kind: text(value, "kind"),
            bytes: number(value, "bytes"),
            sha256: text(value, "sha256"),
            uploader: text(value, "uploader"),
            machine: optional(value, "machine"),
            session_id: optional(value, "sessionId"),
            task_number: value.get("taskNumber").and_then(Value::as_i64),
            note: optional(value, "note"),
            created_at: number(value, "createdAt"),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedFileList {
    pub files: Vec<SharedFile>,
    pub more: bool,
}
impl SharedFileList {
    pub fn parse(value: &Value) -> Self {
        Self { files: rows(value, "files").iter().filter_map(SharedFile::parse).collect(), more: flag(value, "more") }
    }
}

/// What `POST /api/blobs` says it stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlobUpload {
    pub blob: String,
    pub media_type: Option<String>,
}
impl BlobUpload {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self { blob: value.get("blob")?.as_str()?.into(), media_type: optional(value, "mediaType") })
    }
}
