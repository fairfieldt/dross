//! Chat with Oscar the Grouch: a trashcan server's Responses API (`POST /v1/responses`, streamed as server-sent
//! events), with Oscar's system prompt and the conversation so far. Shared by the `oscar-chat` command and the
//! desktop's chat window.
//!
//! The command's server comes from `--server HOST:PORT`, else `OSCAR_CHAT_SERVER`, else a `server HOST:PORT` line in
//! `/etc/oscar-chat.conf`, else 127.0.0.1:8000. Plain HTTP: the server has no TLS.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

use alloc::{format, string::{String, ToString}, vec::Vec};
use core::time::Duration;
use oscar_http::{Connector, Error, Request, Response, Timeouts, send};
use serde_json::{Value, json};

pub const SYSTEM_PROMPT: &str = "You are Oscar the Grouch from Sesame Street, chatting with someone through the \
operating system on this computer, which is named after you. You are a little grumpy and you love trash, but you \
are good-natured underneath and genuinely helpful: answer what is asked, with a grumble or two. Keep replies to two \
or three sentences, in plain text without Markdown.";

pub const DEFAULT_SERVER: &str = "127.0.0.1:8000";
const TIMEOUTS: Timeouts =
    Timeouts { connect: Duration::from_secs(30), read: Duration::from_secs(300), write: Duration::from_secs(30) };
const MAX_LIST: usize = 1 << 20;
const MAX_EVENT_LINE: usize = 1 << 20;
const MAX_ERROR: usize = 64 << 10;

/// Where the server is: the argument, the environment, the config file or the default.
#[cfg(feature = "std")]
pub fn server_address(arg: Option<String>) -> String {
    arg.or_else(|| std::env::var("OSCAR_CHAT_SERVER").ok().filter(|s| !s.is_empty()))
        .or_else(|| {
            std::fs::read_to_string("/etc/oscar-chat.conf").ok()?.lines().find_map(|l| {
                let (k, v) = l.trim().split_once(char::is_whitespace)?;
                (k == "server").then(|| v.trim().to_string())
            })
        })
        .unwrap_or_else(|| DEFAULT_SERVER.to_string())
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    You,
    Oscar,
}

pub struct Chat<C> {
    connector: C,
    server: String,
    model: Option<String>,
    history: Vec<(Role, String)>,
}

impl<C: Connector> Chat<C> {
    pub fn new(connector: C, server: String) -> Self {
        Chat { connector, server, model: None, history: Vec::new() }
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    /// Starts a new conversation.
    pub fn reset(&mut self) {
        self.history.clear();
    }

    /// Sends `text` and streams Oscar's reply to `on_text` as it arrives. The exchange joins the conversation
    /// only if the reply completes.
    pub fn ask(&mut self, text: &str, mut on_text: impl FnMut(&str)) -> Result<String, String> {
        if self.model.is_none() {
            self.model = Some(self.model_id()?);
        }
        let mut input: Vec<Value> = self
            .history
            .iter()
            .map(|(role, t)| json!({"role": if *role == Role::You { "user" } else { "assistant" }, "content": t}))
            .collect();
        input.push(json!({"role": "user", "content": text}));
        let body = json!({
            "model": self.model,
            "instructions": SYSTEM_PROMPT,
            "input": input,
            "reasoning": {"effort": "none"},
            "temperature": 0.7,
            "max_output_tokens": 400,
            "stream": true,
        });
        let mut reply = String::new();
        let body = body.to_string();
        let mut stream = self.request("POST", "/v1/responses", Some(body.as_bytes()))?;
        let mut data = String::new();
        let mut has_data = false;
        loop {
            let line = stream.read_line(MAX_EVENT_LINE).map_err(|e| format!("reading the reply: {e}"))?;
            let line = line.ok_or_else(|| String::from("the server ended the reply early"))?;
            let line = String::from_utf8_lossy(&line);
            if let Some(d) = line.strip_prefix("data:") {
                if has_data { data.push('\n'); }
                data.push_str(d.strip_prefix(' ').unwrap_or(d));
                has_data = true;
                continue;
            }
            if !line.is_empty() || !has_data {
                continue;
            }
            let event: Value = serde_json::from_str(&data).map_err(|e| format!("bad event from the server: {e}"))?;
            data.clear();
            has_data = false;
            match event["type"].as_str().unwrap_or("") {
                "response.output_text.delta" => {
                    if let Some(d) = event["delta"].as_str() {
                        reply.push_str(d);
                        on_text(d);
                    }
                }
                "response.completed" => break,
                "response.failed" | "response.incomplete" | "error" => {
                    let message = event["response"]["error"]["message"]
                        .as_str()
                        .or(event["message"].as_str())
                        .unwrap_or("the reply failed");
                    return Err(message.to_string());
                }
                _ => {}
            }
        }
        self.history.push((Role::You, text.to_string()));
        self.history.push((Role::Oscar, reply.clone()));
        Ok(reply)
    }

    /// The server's model (`GET /v1/models`).
    fn model_id(&mut self) -> Result<String, String> {
        let mut response = self.request("GET", "/v1/models", None)?;
        let body = response.read_to_end(MAX_LIST).map_err(|e| format!("reading the model list: {e}"))?;
        let v: Value = serde_json::from_slice(&body).map_err(|e| format!("bad model list: {e}"))?;
        v["data"][0]["id"].as_str().map(String::from).ok_or_else(|| String::from("the server has no model loaded"))
    }

    /// One request; the response's body follows a 200 status.
    fn request(&mut self, method: &str, path: &str, body: Option<&[u8]>) -> Result<Response<C::Stream>, String> {
        let headers: &[(&str, &str)] = if body.is_some() {
            &[("Content-Type", "application/json"), ("Accept", "text/event-stream")]
        } else {
            &[]
        };
        let request = Request { method, path, headers, body };
        let mut response = send(&mut self.connector, &self.server, &request, TIMEOUTS).map_err(|e| match e {
            Error::Connect(why) => format!("can't reach the server at {} ({method} {path}): {why}", self.server),
            e => format!("reading the server's answer: {e}"),
        })?;
        if response.status() != 200 {
            let text = response.read_to_end(MAX_ERROR).unwrap_or_default();
            let message = serde_json::from_slice::<Value>(&text)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(String::from))
                .unwrap_or_else(|| response.status_line().trim().to_string());
            return Err(format!("the server said: {message}"));
        }
        Ok(response)
    }
}

/// Text for a display that has only basic Latin glyphs: typographic quotes and dashes become ASCII, anything
/// else unprintable becomes `?`.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\u{2018}' | '\u{2019}' | '\u{201b}' | '\u{2032}' => out.push('\''),
            '\u{201c}' | '\u{201d}' | '\u{201f}' | '\u{2033}' => out.push('"'),
            '\u{2013}' | '\u{2014}' | '\u{2212}' => out.push('-'),
            '\u{2026}' => out.push_str("..."),
            '\u{00a0}' | '\t' => out.push(' '),
            '\n' => out.push('\n'),
            c if (' '..='~').contains(&c) => out.push(c),
            _ => out.push('?'),
        }
    }
    out
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use oscar_http::host::HostNetwork;
    use std::io::{Read, Write};

    #[test]
    fn plain_text() {
        assert_eq!(plain("Don\u{2019}t \u{201c}cheer\u{201d}\u{2026}"), "Don't \"cheer\"...");
        assert_eq!(plain("a\u{1f5d1}b"), "a?b");
    }

    #[test]
    fn chunked_body() {
        use std::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let events = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Scram\"}\n\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"!\"}\n\n\
data: {\"type\":\"response.completed\"}\n\n";
            let (a, b) = events.split_at(30);
            let reply = format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n",
                a.len(),
                b.len()
            );
            s.write_all(reply.as_bytes()).unwrap();
        });
        let mut chat = Chat::new(HostNetwork, addr.to_string());
        chat.model = Some(String::from("test"));
        let mut seen = String::new();
        assert_eq!(chat.ask("hi", |d| seen.push_str(d)).unwrap(), "Scram!");
        assert_eq!(seen, "Scram!");
        assert_eq!(chat.history.len(), 2);
    }

    #[test]
    fn multiline_sse_data() {
        use std::net::TcpListener;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut b = [0u8; 2048];
            let _ = s.read(&mut b);
            s.write_all(b"HTTP/1.1 200 OK\r\n\r\ndata: {\"type\":\ndata: \"response.completed\"}\n\n").unwrap();
        });
        let mut chat = Chat::new(HostNetwork, addr.to_string());
        chat.model = Some("test".into());
        assert_eq!(chat.ask("hi", |_| {}).unwrap(), "");
        server.join().unwrap();
    }
}
