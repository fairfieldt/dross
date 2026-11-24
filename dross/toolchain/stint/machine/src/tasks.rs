//! Translate webb3 machine commands to the Stint control protocol.
mod mcp;
mod transcripts;
use crate::{Frame, config};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, BufRead, BufReader, Write},
    path::{Component, Path},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};

/// Oscar's part of the prompt of a Stint 0.2.0 session.
const OSCAR_PROMPT: &str = "Oscar:\n\
- This machine runs Oscar. Shell commands run in Oscar's native shell, which has its built-in commands. \
Only programs built for Oscar run here.";

/// `true` when the installed Stint is 0.2.0 or later: its model has one tool,
/// run_lua, and it writes the system prompt itself. Asked once.
fn script_only() -> bool {
    static ANSWER: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ANSWER.get_or_init(|| {
        let Ok(out) = Command::new("/bin/stint").arg("--version").output() else { return false };
        let text = String::from_utf8_lossy(&out.stdout);
        let Some(version) = text.lines().next().and_then(|l| l.strip_prefix("stint ")) else { return false };
        let mut parts = version.trim().split(['.', '-', '+']).map(|p| p.parse::<u64>().ok());
        match (parts.next().flatten(), parts.next().flatten()) {
            (Some(major), Some(minor)) => (major, minor) >= (0, 2),
            _ => false,
        }
    })
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}
fn string<'a>(v: &'a Value, key: &str) -> io::Result<&'a str> {
    v[key]
        .as_str()
        .ok_or_else(|| invalid(&format!("missing {key}")))
}
fn valid_id(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
fn workspace(s: &str) -> io::Result<&str> {
    let p = Path::new(s);
    if !p.starts_with("/workspace")
        || p.components().any(|c| c == Component::ParentDir)
        || !p.is_dir()
    {
        return Err(invalid("working directory must exist under /workspace"));
    }
    Ok(s)
}
fn status(id: &str, state: &str, session: &str, error: Option<String>) -> Frame {
    Frame::Text(json!({"t":"commandStatus","commandId":id,"state":state,
        "session": (!session.is_empty()).then_some(session),"error":error}))
}
fn model_catalog() -> io::Result<Value> {
    let models: Value = serde_json::from_slice(&config::read("models.json")?)?;
    let map = models["models"]
        .as_object()
        .ok_or_else(|| invalid("models.json requires models"))?;
    if !map.contains_key(string(&models, "default")?) {
        return Err(invalid("default model is absent"));
    }
    for entry in map.values() {
        if !entry.is_object()
            || !entry["id"].is_string()
            || !entry["api"].is_string()
            || !(entry["properties"].is_null() || entry["properties"].is_object())
        {
            return Err(invalid(
                "each model needs an id, api and optional properties object",
            ));
        }
    }
    Ok(models)
}
fn picker() -> io::Result<Value> {
    if let Some(catalog) = config::provider_request(json!({"op":"catalog"}))? {
        return Ok(catalog);
    }
    let catalog = model_catalog()?;
    let models = catalog["models"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, g)| json!({"id":name,"resolved":g["id"],"efforts":[],"name":name}))
        .collect::<Vec<_>>();
    Ok(json!({"models":models,"defaultModel":catalog["default"]}))
}
fn grant(key: &str, effort: Option<&str>) -> io::Result<Value> {
    if let Some(g) = config::provider_request(json!({"op":"grant","model":key,"effort":effort}))? {
        return Ok(g);
    }
    let mut g = model_catalog()?["models"][key].clone();
    if !g.is_object() {
        return Err(invalid("unknown Stint model"));
    }
    if let Some(e) = effort {
        g["properties"]["effort"] = json!(e);
    }
    g["properties"]["webb3Model"] = json!(key);
    Ok(g)
}
fn parts(value: &Value) -> io::Result<Value> {
    let parts = value
        .as_array()
        .ok_or_else(|| invalid("expected message parts"))?;
    let parts: io::Result<Vec<_>> = parts
        .iter()
        .map(|p| match p["type"].as_str() {
            Some("text") => Ok(json!({"type":"text","text":string(p,"text")?})),
            Some("image") => Ok(
                json!({"type":"image","mediaType":string(p,"mediaType")?,"data":string(p,"data")?}),
            ),
            _ => Err(invalid("unsupported message attachment")),
        })
        .collect();
    Ok(Value::Array(parts?))
}
struct Session {
    mcp_key: String,
    child: Child,
    input: ChildStdin,
    model: String,
    effort: Option<String>,
    idle: bool,
    last_grant: Instant,
    waiting: HashMap<String, String>,
}
impl Session {
    fn send(&mut self, msg: Value) -> io::Result<()> {
        serde_json::to_writer(&mut self.input, &msg)?;
        self.input.write_all(b"\n")?;
        self.input.flush()
    }
}
pub struct Tasks {
    bridge: mcp::Bridge,
    live: BTreeMap<String, Session>,
    tx: SyncSender<(String, Option<Value>)>,
    rx: Receiver<(String, Option<Value>)>,
    queue: Vec<Frame>,
    mirror: transcripts::Mirror,
    announce: bool,
    last_catalog: Option<Instant>,
    last_presence: Option<Instant>,
    last_scan: Option<Instant>,
}
pub fn new() -> io::Result<Tasks> {
    fs::create_dir_all("/sessions")?;
    let (tx, rx) = mpsc::sync_channel(128);
    Ok(Tasks {
        bridge: mcp::Bridge::new()?,
        live: BTreeMap::new(),
        tx,
        rx,
        queue: vec![],
        mirror: Default::default(),
        announce: false,
        last_catalog: None,
        last_presence: None,
        last_scan: None,
    })
}
impl Tasks {
    pub fn incoming(&mut self, msg: &Value) -> io::Result<()> {
        match msg["t"].as_str() {
            Some("welcome") => {
                self.bridge.connected();
                self.mirror.welcome(&msg["heads"]);
                self.announce = true;
                self.last_presence = None;
            }
            Some("mcpReply") => self.bridge.reply(msg),
            Some("ack" | "nack") => self.mirror.acknowledge(msg),
            Some("listDirs") => {
                let requested = msg["path"].as_str().unwrap_or("~");
                let path = if matches!(requested, "~" | "/" | "") {
                    "/workspace"
                } else {
                    requested
                };
                let list = workspace(path).and_then(fs::read_dir).map(|list| {
                    let mut dirs: Vec<_> = list
                        .flatten()
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect();
                    dirs.sort();
                    dirs
                });
                let (dirs, error) = match list {
                    Ok(d) => (d, None),
                    Err(e) => (vec![], Some(e.to_string())),
                };
                self.queue.push(Frame::Text(
                    json!({"t":"dirs","id":msg["id"],"path":path,"dirs":dirs,"error":error}),
                ));
            }
            Some("command" | "durableSend") => {
                if let Err(e) = self.command(msg) {
                    self.queue.push(status(
                        string(msg, "id")?,
                        "failed",
                        msg["sessionId"].as_str().unwrap_or(""),
                        Some(e.to_string()),
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn open(
        &mut self,
        sid: &str,
        cwd: &str,
        fresh: bool,
        model: &str,
        effort: Option<&str>,
        command_id: &str,
    ) -> io::Result<()> {
        let id = sid
            .strip_prefix("stint:")
            .filter(|s| valid_id(s))
            .ok_or_else(|| invalid("invalid Stint session ID"))?;
        let dir = format!("/sessions/{id}");
        let mut cmd = Command::new("/bin/stint");
        cmd.args(["run", "--dir", &dir]);
        if fresh && !Path::new(&dir).join("transcript.jsonl").exists() {
            cmd.args(["--new", "--id", id, "--cwd", cwd]);
        }
        cmd.current_dir(cwd)
            .env("PATH", "/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mcp_key = mcp::secret()?;
        let model_grant = grant(model, effort)?;
        let mut child = config::spawn_stint(&mut cmd)?;
        let input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let tx = self.tx.clone();
        let name = sid.to_owned();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(event) = serde_json::from_str(&line) {
                    if tx.send((name.clone(), Some(event))).is_err() {
                        return;
                    }
                }
            }
            let _ = tx.send((name, None));
        });
        let mut s = Session {
            mcp_key,
            child,
            input,
            model: model.into(),
            effort: effort.map(String::from),
            idle: false,
            last_grant: Instant::now(),
            waiting: HashMap::new(),
        };
        let prompt = if script_only() {
            // Stint 0.2.0 writes the role, the work rules, the environment and
            // the user's instruction files itself; this is Oscar's part.
            OSCAR_PROMPT.to_string()
        } else {
            let mut prompt = format!("You are a coding agent working in {cwd} on Oscar.");
            for file in ["AGENTS.md", "CLAUDE.md"] {
                if let Ok(text) = fs::read_to_string(Path::new(cwd).join(file)) {
                    prompt.push_str("\n\n");
                    prompt.extend(text.chars().take(65536));
                    break;
                }
            }
            prompt
        };
        let setup = (|| {
            s.send(
                json!({"type":"prompt","command":format!("prompt-{command_id}"),"text":prompt}),
            )?;
            s.send(
                json!({"type":"tools","command":format!("tools-{command_id}"),"builtin":"all","mcp":self.bridge.tools(&s.mcp_key)}),
            )?;
            s.send(
                json!({"type":"model","command":format!("model-{command_id}"),"grant":model_grant}),
            )
        })();
        if let Err(err) = setup {
            let _ = s.child.kill();
            let _ = s.child.wait();
            return Err(err);
        }
        self.live.insert(sid.into(), s);
        self.last_presence = None;
        Ok(())
    }
    fn command(&mut self, msg: &Value) -> io::Result<()> {
        let kind = string(msg, "kind")?;
        let id = string(msg, "id")?;
        let key = string(msg, "clientMessageId")?;
        let p = &msg["payload"];
        let sid = if kind == "startSession" {
            if p["harness"] != "stint"
                || !p["worktree"].is_null()
                || !p["permissionMode"].is_null()
                || !p["resident"].is_null()
                || !p["fastMode"].is_null()
            {
                return Err(invalid("unsupported Oscar session options"));
            }
            if !valid_id(id) {
                return Err(invalid("expected a UUID for the start command"));
            }
            format!("stint:{id}")
        } else {
            string(msg, "sessionId")?.into()
        };
        let command = match kind {
            "startSession" | "send" => {
                let content = parts(if kind == "send" {
                    &p["content"]
                } else {
                    &p["prompt"]
                })?;
                if !self.live.contains_key(&sid) {
                    let settings = if kind == "send" { &p["resume"] } else { p };
                    let cwd = workspace(string(settings, "cwd")?)?;
                    let catalog = picker()?;
                    let model = settings["model"]
                        .as_str()
                        .or(catalog["defaultModel"].as_str())
                        .ok_or_else(|| invalid("no default model"))?;
                    self.open(
                        &sid,
                        cwd,
                        kind == "startSession",
                        model,
                        settings["effort"].as_str(),
                        id,
                    )?;
                }
                let delivery = match p["delivery"].as_str() {
                    Some("queue") => "queue",
                    Some("interruptThenSend") => "interrupt",
                    _ => "steer",
                };
                json!({"type":"input","command":key,"delivery":delivery,"composed":msg["composed"].as_bool().unwrap_or(false),"content":content})
            }
            "interrupt" => json!({"type":"interrupt","command":key}),
            "configure" => {
                let s = self
                    .live
                    .get_mut(&sid)
                    .ok_or_else(|| invalid("session is offline"))?;
                if !p["permissionMode"].is_null() || !p["fastMode"].is_null() {
                    return Err(invalid("unsupported Stint configuration"));
                }
                let model = p["model"].as_str().unwrap_or(&s.model).to_owned();
                let effort = p["effort"]
                    .as_str()
                    .or_else(|| (model == s.model).then_some(s.effort.as_deref()).flatten())
                    .map(String::from);
                let g = grant(&model, effort.as_deref())?;
                s.model = model;
                s.effort = effort;
                json!({"type":"model","command":key,"grant":g})
            }
            _ => return Err(invalid("unsupported Oscar command")),
        };
        let s = self
            .live
            .get_mut(&sid)
            .ok_or_else(|| invalid("session is offline"))?;
        s.send(command)?;
        s.waiting.insert(key.to_owned(), id.to_owned());
        self.queue.push(status(id, "sent", &sid, None));
        Ok(())
    }
    pub fn disconnected(&mut self) {
        self.bridge.disconnected();
    }
    pub fn outgoing(&mut self) -> io::Result<Vec<Frame>> {
        self.bridge.poll(&self.live, &mut self.queue);
        if self.announce
            || self
                .last_catalog
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(1800))
        {
            self.queue.push(Frame::Text(
                json!({"t":"models","harnesses":{"stint":picker()?}}),
            ));
            self.last_catalog = Some(Instant::now());
            self.announce = false;
        }
        for _ in 0..128 {
            let Ok((sid, event)) = self.rx.try_recv() else {
                break;
            };
            let Some(s) = self.live.get_mut(&sid) else {
                continue;
            };
            let Some(e) = event else {
                let mut s = self.live.remove(&sid).unwrap();
                let _ = s.child.wait();
                for id in s.waiting.into_values() {
                    self.queue.push(status(
                        &id,
                        "failed",
                        &sid,
                        Some("Stint exited before acknowledgment".into()),
                    ));
                }
                self.last_presence = None;
                continue;
            };
            match e["type"].as_str() {
                Some("ack") => {
                    if let Some(id) = e["command"].as_str().and_then(|key| s.waiting.remove(key)) {
                        let err = (e["code"] == "rejected").then(|| {
                            e["text"]
                                .as_str()
                                .unwrap_or("Stint rejected the command")
                                .to_owned()
                        });
                        self.queue.push(status(
                            &id,
                            if err.is_some() { "failed" } else { "accepted" },
                            &sid,
                            err,
                        ));
                    }
                }
                Some("state" | "hello") => {
                    let idle = e["state"] == "idle";
                    if idle != s.idle {
                        s.idle = idle;
                        self.last_presence = None;
                    }
                }
                Some("delta") => {
                    let stream = format!("stint:{}:{}", e["call"], e["index"]);
                    self.queue.push(Frame::Text(json!({"t":"delta","session":sid,"kind":if e["block"]=="reasoning"{"reasoning"}else{"text"},"stream":stream,"text":e["text"]})));
                }
                Some("need")
                    if e["what"] == "model" && s.last_grant.elapsed() > Duration::from_secs(60) =>
                {
                    s.last_grant = Instant::now();
                    s.send(json!({"type":"model","command":format!("refresh-{}",std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),"grant":grant(&s.model,s.effort.as_deref())?}))?;
                }
                _ => {}
            }
        }
        if self
            .last_presence
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(15))
        {
            self.last_presence = Some(Instant::now());
            let sessions=self.live.iter().map(|(id,s)|json!({"session":id,"pid":s.child.id(),"state":if s.idle{"idle"}else{"running"},
                "control":{"via":"owned","sendAs":"user","can":{"send":true,"steer":true,"queue":true,"interrupt":true,"approve":false,"configure":true}}})).collect::<Vec<_>>();
            self.queue
                .push(Frame::Text(json!({"t":"presence","sessions":sessions})));
        }
        if self
            .last_scan
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(250))
        {
            self.last_scan = Some(Instant::now());
            self.mirror.poll(&mut self.queue)?;
        }
        Ok(std::mem::take(&mut self.queue))
    }
}
