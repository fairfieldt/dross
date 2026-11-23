//! Stint speaks MCP over guest loopback. Only the machine worker speaks webb3's authenticated wire protocol.
use super::Session;
use crate::Frame;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Read},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use tiny_http::{Header, Method, Request, Response, Server};

const TOOLS: [&str; 2] = ["send_message", "acknowledge_task_delivery"];
const TIMEOUT: Duration = Duration::from_secs(90);

pub(super) fn secret() -> io::Result<String> {
    let mut bytes = [0; 32];
    dross_rt::sys::random(&mut bytes).map_err(|_| io::Error::other("kernel random unavailable"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
struct Call {
    auth: String,
    rpc: Value,
    generation: u64,
    deadline: Instant,
    reply: SyncSender<Value>,
}
struct Pending {
    list: bool,
    id: Value,
    deadline: Instant,
    reply: SyncSender<Value>,
}
fn error(id: &Value, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":message}})
}
fn receive(mut req: Request, tx: &SyncSender<Call>, generation: u64) {
    if req.url() != "/mcp" || req.method() != &Method::Post {
        let _ = req.respond(Response::empty(405));
        return;
    }
    let Some(auth) = req
        .headers()
        .iter()
        .find(|h| h.field.equiv("Authorization"))
        .and_then(|h| h.value.as_str().strip_prefix("Bearer "))
        .filter(|s| s.len() == 64)
        .map(str::to_owned)
    else {
        let _ = req.respond(Response::empty(401));
        return;
    };
    const LIMIT: u64 = 1 << 20;
    let mut bytes = Vec::new();
    if req
        .as_reader()
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > LIMIT
    {
        let _ = req.respond(Response::empty(413));
        return;
    }
    let Ok(rpc) = serde_json::from_slice::<Value>(&bytes) else {
        let _ = req.respond(Response::empty(400));
        return;
    };
    if rpc.get("id").is_none() {
        // Notifications have no response and are never forwarded as actions.
        let _ = req.respond(Response::empty(202));
        return;
    }
    let id = rpc["id"].clone();
    let (reply, rx) = mpsc::sync_channel(1);
    let call = Call {
        auth,
        rpc,
        generation,
        deadline: Instant::now() + TIMEOUT,
        reply,
    };
    let result = if generation % 2 == 0 || tx.try_send(call).is_err() {
        error(&id, "Webb3 connection unavailable or busy")
    } else {
        rx.recv_timeout(TIMEOUT)
            .unwrap_or_else(|_| error(&id, "No reply from webb3; check delivery before retrying"))
    };
    let response = Response::from_data(result.to_string())
        .with_header(Header::from_bytes("Content-Type", "application/json").unwrap());
    let _ = req.respond(response);
}
pub(super) struct Bridge {
    url: String,
    requests: Receiver<Call>,
    pending: HashMap<String, Pending>,
    generation: Arc<AtomicU64>,
    worker_id: String,
    next: u64,
}
impl Bridge {
    pub fn new() -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let url = format!("http://{}/mcp", listener.local_addr()?);
        let server = Arc::new(Server::from_listener(listener, None).map_err(io::Error::other)?);
        let (tx, requests) = mpsc::sync_channel(8);
        let generation = Arc::new(AtomicU64::new(0));
        for _ in 0..4 {
            let (server, tx, generation) = (server.clone(), tx.clone(), generation.clone());
            thread::Builder::new().spawn(move || {
                for req in server.incoming_requests() {
                    receive(req, &tx, generation.load(Ordering::Acquire));
                }
            })?;
        }
        Ok(Self {
            url,
            requests,
            pending: HashMap::new(),
            generation,
            worker_id: secret()?,
            next: 0,
        })
    }
    pub fn tools(&self, key: &str) -> Value {
        json!([{"name":"webb3","url":self.url,"headers":{"Authorization":format!("Bearer {key}")},
                "effects":["outward"],"allow":TOOLS,"wait":30}])
    }
    pub fn connected(&self) {
        self.generation.fetch_or(1, Ordering::Release);
    }
    pub fn disconnected(&mut self) {
        if self.generation.load(Ordering::Acquire) % 2 == 1 {
            self.generation.fetch_add(1, Ordering::Release);
        }
        self.pending.clear();
    }
    pub fn poll(&mut self, live: &BTreeMap<String, Session>, out: &mut Vec<Frame>) {
        self.pending.retain(|_, p| p.deadline > Instant::now());
        while let Ok(call) = self.requests.try_recv() {
            let id = &call.rpc["id"];
            if call.deadline <= Instant::now()
                || call.generation != self.generation.load(Ordering::Acquire)
            {
                continue;
            }
            let Some((sid, _)) = live.iter().find(|(_, s)| s.mcp_key == call.auth) else {
                let _ = call.reply.send(error(id, "Invalid session grant"));
                continue;
            };
            let method = call.rpc["method"].as_str().unwrap_or("");
            let p = &call.rpc["params"];
            // Construct the upstream request. Caller identity and privilege metadata never come from MCP arguments.
            let params = match method {
                "initialize" => json!({"protocolVersion":p["protocolVersion"]}),
                "server/discover" | "ping" | "tools/list" => json!({}),
                "tools/call"
                    if p["name"].as_str().is_some_and(|n| TOOLS.contains(&n))
                        && p["arguments"].is_object() =>
                {
                    json!({"name":p["name"],"arguments":p["arguments"]})
                }
                _ => {
                    let _ = call.reply.send(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported method or tool"}}));
                    continue;
                }
            };
            self.next += 1;
            let wire = format!("{}-{}", self.worker_id, self.next);
            let rpc = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
            out.push(Frame::Text(
                json!({"t":"mcp","id":wire,"caller":{"session":sid},"request":rpc}),
            ));
            self.pending.insert(
                wire,
                Pending {
                    id: id.clone(),
                    list: method == "tools/list",
                    deadline: call.deadline,
                    reply: call.reply,
                },
            );
        }
    }
    pub fn reply(&mut self, msg: &Value) {
        let Some(p) = msg["id"].as_str().and_then(|id| self.pending.remove(id)) else {
            return;
        };
        let mut rpc = msg["response"].clone();
        if rpc["id"] != p.id {
            rpc = error(&p.id, "Unexpected webb3 reply")
        }
        if p.list {
            if let Some(tools) = rpc
                .pointer_mut("/result/tools")
                .and_then(Value::as_array_mut)
            {
                tools.retain(|t| t["name"].as_str().is_some_and(|n| TOOLS.contains(&n)));
            }
        }
        let _ = p.reply.send(rpc);
    }
}
