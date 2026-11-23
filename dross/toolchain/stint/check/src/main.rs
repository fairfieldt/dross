//! Booted acceptance for the real Stint loop, supervisor and job protocol.
use dross_rt::{
    deadline::{Deadline, Duration as NativeDuration},
    owned::OwnedHandle,
    protocol::filesystem::{FileError, open_flags::WRITE},
    sys,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, Write},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const STINT: &str = "/bin/stint";

fn loop_once(new: bool) {
    let mut cmd = Command::new(STINT);
    cmd.args(["run", "--dir", "/session"])
        .env("STINT_SUPERVISOR_IDLE_SECONDS", "3");
    if new {
        cmd.arg("--new");
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let id = if new { "first" } else { "second" };
    let mut input = child.stdin.take().unwrap();
    if new {
        writeln!(input, "{}", json!({"type":"tools","command":"discover","builtin":[],"mcp":[{"name":"fixture","argv":["/bin/stint-check","mcp"]}]})).unwrap();
    }
    writeln!(
        input,
        "{}",
        json!({"type":"shutdown","command":id,"stop":"none"})
    )
    .unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "Stint error: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(events.iter().any(|e| e["type"] == "hello"), "{events:?}");
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "ack" && e["command"] == id),
        "{events:?}"
    );
}

struct Client {
    endpoint: OwnedHandle,
    pending: Vec<u8>,
}

impl Client {
    fn connect() -> Self {
        let end = Deadline::from_now(NativeDuration::from_secs(5));
        let mut directory = dross_host::files(end).unwrap();
        let endpoint = loop {
            let result = directory
                .open("session/supervisor.sock", WRITE, end)
                .and_then(|mut file| file.connect_local(end));
            match result {
                Ok(handle) => break handle,
                Err(FileError::NotFound) if !end.has_elapsed() => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(e) => panic!("supervisor connect: {e:?}"),
            }
        };
        Self {
            endpoint,
            pending: Vec::new(),
        }
    }

    fn request(&mut self, msg: Value) -> Value {
        let mut bytes = serde_json::to_vec(&msg).unwrap();
        bytes.push(b'\n');
        let id = msg["id"].as_u64().unwrap();
        let handle = self.endpoint.as_handle().as_raw();
        sys::channel_write(handle, &bytes, &[]).unwrap();
        let end = sys::after_ms(6000);
        loop {
            if let Some(i) = self.pending.iter().position(|&c| c == b'\n') {
                let answer: Value = serde_json::from_slice(&self.pending[..i]).unwrap();
                self.pending.drain(..=i);
                if answer["id"] == id {
                    assert!(answer["error"].is_null(), "{answer}");
                    return answer;
                }
            } else {
                let mut bytes = [0; 4096];
                let n = sys::channel_read_bytes(handle, &mut bytes, end).unwrap();
                self.pending.extend_from_slice(&bytes[..n]);
            }
        }
    }
}

fn job(id: u64, args: &[&str]) -> Value {
    json!({"id":id,"req":"start","job":id,"runner":"process","session":"check","for":1,"tool":"exec","title":"probe","maxBytes":65536,"argv":args})
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("mcp") => {
            for line in std::io::stdin().lock().lines() {
                let msg: Value = serde_json::from_str(&line.unwrap()).unwrap();
                let Some(id) = msg.get("id") else { continue };
                let result = match msg["method"].as_str() {
                    Some("initialize") => {
                        json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"probe","version":"1"}})
                    }
                    Some("tools/list") => {
                        json!({"tools":[{"name":"native_probe","description":"Check native process startup.","inputSchema":{"type":"object"}}]})
                    }
                    _ => {
                        println!(
                            "{}",
                            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"method not found"}})
                        );
                        continue;
                    }
                };
                println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
            }
            return;
        }
        Some("grandchild") => {
            let lock = fs::File::create("/grandchild-lock").unwrap();
            lock.lock().unwrap();
            fs::write("/started", b"1").unwrap();
            loop {
                std::thread::sleep(Duration::from_secs(10));
            }
        }
        Some("parent") => {
            let mut child = Command::new("/bin/stint-check")
                .arg("grandchild")
                .spawn()
                .unwrap();
            let _ = child.wait();
            return;
        }
        _ => {}
    }
    loop_once(true);
    loop_once(false);
    let transcript = fs::read_to_string("/session/transcript.jsonl").unwrap();
    assert!(transcript.contains("first") && transcript.contains("second"));
    assert!(
        transcript.contains("native_probe"),
        "the loop did not discover its supervisor's MCP tool"
    );
    let mut client = Client::connect();
    client.request(job(1, &[STINT, "--version"]));
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let status = client.request(json!({"id":42,"req":"status"}));
        if status["jobs"][0]["state"] == "exited" {
            assert_eq!(status["jobs"][0]["exit"], 0);
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    let log = fs::read_to_string("/session/jobs/1.log").unwrap();
    assert!(log.contains("stint 0.1.2"), "{log}");
    let shell = r#"printf '%s\n' Oscar shell | tail -1 >/shell-result && cat /shell-result && /bin/stint --version; exit 7"#;
    client.request(job(4, &["/bin/sh", "-c", shell]));
    let end = Instant::now() + Duration::from_secs(6);
    loop {
        let reply = client.request(json!({"id":43,"req":"status"}));
        let status = reply["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|job| job["job"] == 4)
            .unwrap();
        if status["state"] == "exited" {
            let log = fs::read_to_string("/session/jobs/4.log").unwrap();
            assert_eq!(status["exit"], 7, "{log}");
            assert!(
                log.contains("shell") && log.contains("stint 0.1.2"),
                "{log}"
            );
            assert_eq!(fs::read("/shell-result").unwrap(), b"shell\n");
            break;
        }
        assert!(Instant::now() < end, "shell job timed out: {status}");
        std::thread::sleep(Duration::from_millis(10));
    }
    println!(
        "stint-check: native shell pipeline, redirection, external command and exit status passed"
    );
    client.request(job(2, &["/bin/stint-check", "parent"]));
    let end = Instant::now() + Duration::from_secs(5);
    while !fs::exists("/started").unwrap() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    // A new client takes over a session whose job is still running.
    let mut next = Client::connect();
    let answer = next.request(json!({"id":3,"req":"stop","job":2,"by":"driver"}));
    assert_eq!(answer["job"]["state"], "stopped", "{answer}");
    let mut bytes = [0; 4096];
    let end = sys::after_ms(1000);
    loop {
        match sys::channel_read_bytes(client.endpoint.as_handle().as_raw(), &mut bytes, end) {
            Ok(_) => {}
            Err(dross_rt::Error::PeerClosed) => break,
            Err(e) => panic!("previous client did not disconnect: {e:?}"),
        }
    }
    let lock = fs::OpenOptions::new()
        .write(true)
        .open("/grandchild-lock")
        .unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    while let Err(error) = lock.try_lock() {
        assert!(
            matches!(error, fs::TryLockError::WouldBlock) && Instant::now() < end,
            "grandchild retained its lock: {error}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(next);
    let end = Instant::now() + Duration::from_secs(6);
    while fs::exists("/session/supervisor.sock").unwrap() {
        assert!(
            Instant::now() < end,
            "the idle supervisor did not release its registration"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    println!(
        "stint-check: loop receipts, session reopen, supervisor takeover, child output and account stop passed"
    );
}
