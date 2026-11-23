//! Mirror complete Stint records to webb3, continuing from its durable byte offset.
use crate::Frame;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Default)]
pub struct Mirror {
    heads: BTreeMap<String, Cursor>,
}
struct Cursor {
    generation: u64,
    offset: u64,
    tail: Option<String>,
    pending: Option<u64>,
}
impl Cursor {
    fn from(msg: &Value, length: &str) -> Self {
        Self {
            generation: msg["gen"].as_u64().unwrap_or(1),
            offset: msg[length].as_u64().unwrap_or(0),
            tail: msg["tailSha"].as_str().map(String::from),
            pending: None,
        }
    }
}
impl Mirror {
    pub fn welcome(&mut self, heads: &Value) {
        self.heads.clear();
        if let Some(heads) = heads.as_object() {
            for (key, value) in heads {
                if let Some(id) = key.strip_prefix("stint/") {
                    self.heads.insert(id.into(), Cursor::from(value, "len"));
                }
            }
        }
    }
    pub fn acknowledge(&mut self, msg: &Value) {
        let Some(id) = msg["source"]
            .as_str()
            .and_then(|s| s.strip_prefix("stint/"))
        else {
            return;
        };
        if msg["t"] == "nack" {
            self.heads.insert(id.into(), Cursor::from(msg, "len"));
        } else if let Some(c) = self.heads.get_mut(id) {
            if msg["gen"].as_u64() == Some(c.generation)
                && c.pending.is_some()
                && c.pending == msg["end"].as_u64()
            {
                c.offset = c.pending.take().unwrap();
            }
        }
    }
    pub fn poll(&mut self, out: &mut Vec<Frame>) -> io::Result<()> {
        for entry in fs::read_dir("/sessions")? {
            let entry = entry?;
            let Some(id) = entry
                .file_name()
                .to_str()
                .filter(|s| super::valid_id(s))
                .map(String::from)
            else {
                continue;
            };
            let c = self
                .heads
                .entry(id.clone())
                .or_insert_with(|| Cursor::from(&Value::Null, "len"));
            if c.pending.is_some() {
                continue;
            }
            let path = entry.path().join("transcript.jsonl");
            let mut file = match File::open(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let len = file.metadata()?.len();
            let mut matches = c.offset <= len;
            if let Some(tail) = c.tail.take().filter(|_| matches && c.offset > 0) {
                let start = c.offset.saturating_sub(4096);
                file.seek(SeekFrom::Start(start))?;
                let mut bytes = vec![0; (c.offset - start) as usize];
                file.read_exact(&mut bytes)?;
                matches = format!("{:x}", Sha256::digest(bytes)) == tail;
            }
            if !matches {
                c.generation += 1;
                c.offset = 0;
            }
            if len == c.offset {
                continue;
            }
            file.seek(SeekFrom::Start(c.offset))?;
            let Some(bytes) = records(&mut file)? else {
                continue;
            };
            let header = json!({"source":{"key":format!("stint/{id}"),"session":format!("stint:{id}"),
                "kind":"transcript","harness":"stint","path": Path::new(&id).join("transcript.jsonl")},
                "gen":c.generation,"off":c.offset,"len":bytes.len(),"zstd":false}).to_string();
            let mut frame = vec![b'R'];
            frame.extend_from_slice(&(header.len() as u32).to_be_bytes());
            frame.extend_from_slice(header.as_bytes());
            frame.extend_from_slice(&bytes);
            c.pending = Some(c.offset + bytes.len() as u64);
            out.push(Frame::Binary(frame));
            // Bound memory when many completed sessions need to catch up.
            break;
        }
        Ok(())
    }
}
fn records(file: &mut File) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 16384];
    loop {
        let n = file.read(&mut chunk)?;
        bytes.extend_from_slice(&chunk[..n]);
        if n == 0 || bytes.len() >= 1024 * 1024 {
            if let Some(end) = bytes.iter().rposition(|b| *b == b'\n') {
                bytes.truncate(end + 1);
                return Ok(Some(bytes));
            }
            if n == 0 {
                return Ok(None);
            }
            if bytes.len() >= 511 * 1024 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "transcript line exceeds webb3 frame limit",
                ));
            }
        }
    }
}
