// SPDX-License-Identifier: GPL-2.0-only
//! `hoki-chatd`: restartable Dross network probe, OpenAI official Device-Code
//! OAuth client, and OpenAI Realtime Voice WebSocket service for Fossil Gen 6.
//!
//! Capabilities (no raw hardware MMIO):
//! - `native/connect`: TCP client factory from `unix-netd`
//! - `native/resolver`: DNS resolver factory from `unix-netd`
//! - `ready`: `unix-netd` readiness channel
//! - `chat`: `ChatRequest` / `ChatStatus` (`"HCH1"`) IPC with `oscar-watch`
//! - `audio-pcm`: optional 16 kHz s16le PCM streaming channel with `hoki-audiod`
//! - `wifi-probe`: optional channel reporting live HTTP/HTTPS `example.com` proof
#![no_std]
#![no_main]

extern crate alloc;

use alloc::{collections::VecDeque, format, string::String, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use core::time::Duration as CoreDuration;
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::Duration,
    println,
    service::Service,
    sys, thread,
};
use hoki_hw::{
    chatgpt_voice::{
        self, AudioRoute, CHAT_REQ_BYTES, ChatRequest, ChatState, ChatStatus, DeviceCode, HttpReq,
        OPENAI_API_HOST, OPENAI_CLIENT_ID, PollResult, REALTIME_MODEL_DEFAULT, RealtimeEvent,
    },
    config_store::ChatPersistedConfig,
    protocol::{
        PCM_HEADER_BYTES, PCM_MAGIC, PCM_OP_CFG_LOAD, PCM_OP_CFG_SAVE, PCM_OP_FLUSH_SPK,
        PCM_OP_MIC_FRAME, PCM_OP_SET_ROUTE, PCM_OP_SET_STREAMING, PCM_OP_SPK_FRAME,
    },
    ws_client::{WsClient, WsError, WsFrame, WsStream},
};
use oscar_http::{Connector, Error as HttpError, Request, Timeouts, Transport, native::NativeNetwork};
use oscar_tls::{TlsConnector, TlsStream};

dross_rt::main!(main, stack = 512 << 10);

static ROOTS_PEM: &[u8] = include_bytes!("../../../resources/ca/roots.pem");
// Fallback wall-clock epoch (Dec 2026) if `%boot-epoch` is unavailable.
static BOOT_EPOCH_SECS: AtomicU64 = AtomicU64::new(1_797_229_106);

fn wall_clock_secs() -> Option<u64> {
    let base = BOOT_EPOCH_SECS.load(Ordering::Relaxed);
    let up = sys::clock() / 1_000_000_000;
    Some(base.saturating_add(up))
}

fn now_ms() -> u64 {
    sys::clock() / 1_000_000
}

fn timeouts() -> Timeouts {
    Timeouts {
        connect: CoreDuration::from_secs(12),
        read: CoreDuration::from_secs(12),
        write: CoreDuration::from_secs(10),
    }
}

fn extract_html_title(body: &str) -> &str {
    if let Some(a) = body.find("<title>") {
        let rest = &body[a + 7..];
        if let Some(b) = rest.find("</title>") {
            return rest[..b].trim();
        }
    }
    ""
}

fn read_body_all<T: Transport>(rsp: &mut oscar_http::Response<T>, limit: usize) -> Result<Vec<u8>, HttpError> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while out.len() < limit {
        let n = rsp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let take = n.min(limit - out.len());
        out.extend_from_slice(&buf[..take]);
    }
    Ok(out)
}

fn probe_example_http(net: &mut NativeNetwork) -> Result<(u16, String), HttpError> {
    let req = Request {
        method: "GET",
        path: "/",
        headers: &[("User-Agent", "DrossWatch/1.0"), ("Accept", "text/html")],
        body: None,
    };
    let mut rsp = oscar_http::send(net, "example.com:80", &req, timeouts())?;
    let status = rsp.status();
    let body = read_body_all(&mut rsp, 64 * 1024)?;
    let text = core::str::from_utf8(&body).unwrap_or("");
    let title = String::from(extract_html_title(text));
    println!(
        "hoki-chatd: HTTP http://example.com/ -> status={} bytes={} title={:?}",
        status,
        body.len(),
        title
    );
    Ok((status, title))
}

fn probe_example_https(tls: &mut TlsConnector<NativeNetwork>) -> Result<(u16, String), HttpError> {
    let req = Request {
        method: "GET",
        path: "/",
        headers: &[("User-Agent", "DrossWatch/1.0"), ("Accept", "text/html")],
        body: None,
    };
    let mut rsp = oscar_http::send(tls, "example.com:443", &req, timeouts())?;
    let status = rsp.status();
    let body = read_body_all(&mut rsp, 64 * 1024)?;
    let text = core::str::from_utf8(&body).unwrap_or("");
    let title = String::from(extract_html_title(text));
    println!(
        "hoki-chatd: HTTPS(TLS1.3) https://example.com/ -> status={} bytes={} title={:?}",
        status,
        body.len(),
        title
    );
    Ok((status, title))
}

fn send_https_req(
    tls: &mut TlsConnector<NativeNetwork>,
    req: &HttpReq,
) -> Result<(u16, String), String> {
    let addr = format!("{}:443", req.host);
    let headers = [
        ("Content-Type", req.content_type),
        ("Accept", "application/json"),
        ("User-Agent", "DrossWatch/1.0"),
    ];
    let http_req = Request {
        method: req.method,
        path: &req.path,
        headers: &headers,
        body: Some(req.body.as_bytes()),
    };
    let mut rsp = oscar_http::send(tls, &addr, &http_req, timeouts()).map_err(|e| format!("{e}"))?;
    let status = rsp.status();
    let body = read_body_all(&mut rsp, 64 * 1024).map_err(|e| format!("{e}"))?;
    let text = String::from_utf8_lossy(&body).into_owned();
    Ok((status, text))
}

struct TlsWsStream {
    inner: TlsStream<oscar_http::native::NativeStream>,
    nonblocking: bool,
    rx_bytes: u64,
    tx_bytes: u64,
}

impl WsStream for TlsWsStream {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, WsError> {
        let t = if self.nonblocking {
            CoreDuration::ZERO
        } else {
            CoreDuration::from_secs(12)
        };
        match self.inner.read(buf, t) {
            Ok(n) => {
                self.rx_bytes = self.rx_bytes.saturating_add(n as u64);
                Ok(n)
            }
            Err(HttpError::WouldBlock) => Err(WsError::WouldBlock),
            Err(HttpError::Closed) => Err(WsError::Closed),
            Err(e) => {
                println!("hoki-chatd: TLS WS read error: {e}");
                Err(WsError::Io("tls read failed"))
            }
        }
    }

    fn write_all(&mut self, buf: &[u8]) -> Result<(), WsError> {
        self.inner
            .write_all(buf, CoreDuration::from_secs(8))
            .map(|()| {
                self.tx_bytes = self.tx_bytes.saturating_add(buf.len() as u64);
            })
            .map_err(|e| {
                println!("hoki-chatd: TLS WS write error: {e}");
                match e {
                    HttpError::WouldBlock => WsError::WouldBlock,
                    HttpError::Closed => WsError::Closed,
                    _ => WsError::Io("tls write failed"),
                }
            })
    }
}

fn send_pcm_ctrl(ch: Option<Handle>, op: u8, arg: u8) {
    let Some(h) = ch else { return };
    let mut pkt = [0u8; PCM_HEADER_BYTES];
    pkt[0..4].copy_from_slice(&PCM_MAGIC.to_le_bytes());
    pkt[4] = op;
    pkt[5] = arg;
    let _ = sys::channel_write(h, &pkt, &[]);
}

fn send_pcm_cfg_save(ch: Option<Handle>, cfg: &ChatPersistedConfig) {
    let Some(h) = ch else { return };
    let tlv = cfg.encode_tlv();
    let mut pkt = Vec::with_capacity(PCM_HEADER_BYTES + tlv.len());
    pkt.extend_from_slice(&PCM_MAGIC.to_le_bytes());
    pkt.push(PCM_OP_CFG_SAVE);
    pkt.push(0);
    pkt.extend_from_slice(&(tlv.len() as u16).to_le_bytes());
    pkt.extend_from_slice(&tlv);
    let _ = sys::channel_write(h, &pkt, &[]);
}

const SPK_OUT_Q_MAX: usize = 240;

fn push_spk_chunk(q: &mut VecDeque<Vec<u8>>, chunk: &[i16], rate_8k: bool) {
    if chunk.is_empty() {
        return;
    }
    if q.len() >= SPK_OUT_Q_MAX {
        q.pop_front();
    }
    let mut pkt = Vec::with_capacity(PCM_HEADER_BYTES + chunk.len() * 2);
    pkt.extend_from_slice(&PCM_MAGIC.to_le_bytes());
    pkt.push(PCM_OP_SPK_FRAME);
    pkt.push(u8::from(rate_8k));
    pkt.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
    for &s in chunk {
        pkt.extend_from_slice(&s.to_le_bytes());
    }
    q.push_back(pkt);
}

fn enqueue_pcm_spk(acc: &mut Vec<i16>, q: &mut VecDeque<Vec<u8>>, samples: &[i16], rate_8k: bool) {
    let frame_samples = if rate_8k { 800 } else { 1600 }; // exact 100 ms frames
    acc.extend_from_slice(samples);
    while acc.len() >= frame_samples {
        push_spk_chunk(q, &acc[..frame_samples], rate_8k);
        acc.drain(..frame_samples);
    }
}

fn flush_pcm_spk(acc: &mut Vec<i16>, q: &mut VecDeque<Vec<u8>>, rate_8k: bool) {
    if !acc.is_empty() {
        push_spk_chunk(q, acc, rate_8k);
        acc.clear();
    }
}

fn drain_pcm_spk(ch: Option<Handle>, q: &mut VecDeque<Vec<u8>>) {
    let Some(h) = ch else {
        q.clear();
        return;
    };
    while let Some(pkt) = q.front() {
        match sys::channel_write(h, pkt, &[]) {
            Ok(()) => {
                q.pop_front();
            }
            Err(Error::ShouldWait) => break,
            Err(_) => {
                q.clear();
                break;
            }
        }
    }
}

fn send_probe_report(ch: Option<Handle>, http_st: u16, https_st: u16, title: &str) {
    let Some(h) = ch else { return };
    let mut pkt = [0u8; 40];
    pkt[0..4].copy_from_slice(b"HPR1");
    pkt[4..6].copy_from_slice(&http_st.to_le_bytes());
    pkt[6..8].copy_from_slice(&https_st.to_le_bytes());
    let n = title.len().min(31);
    pkt[8] = n as u8;
    pkt[9..9 + n].copy_from_slice(&title.as_bytes()[..n]);
    let _ = sys::channel_write(h, &pkt, &[]);
}

fn main(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            println!("hoki-chatd: bootstrap {e:?}");
            return 1;
        }
    };
    let service = Service::from(&boot);
    if let Some(ep) = boot.value_u64("boot-epoch")
        && ep > 1_700_000_000
    {
        BOOT_EPOCH_SECS.store(ep, Ordering::Relaxed);
    }

    let chat_ch = boot.handle("chat");
    let pcm_ch = boot.handle("audio-pcm");
    let probe_ch = boot.handle("wifi-probe");
    let ready_ch = boot.handle("ready");
    let net_connect = boot.handle("native/connect");
    let net_resolver = boot.handle("native/resolver");

    if let Some(r) = ready_ch {
        // Wait briefly for unix-netd's startup ready message without blocking forever.
        let mut rbuf = [0u8; 32];
        let mut hs = [Handle(0); 2];
        for _ in 0..50 {
            if sys::channel_read(r, &mut rbuf, &mut hs, 0).is_ok() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    let mut net = if net_connect.is_some() {
        Some(NativeNetwork::new(net_connect, net_resolver))
    } else {
        None
    };
    let mut tls = net.as_ref().and_then(|n| {
        match oscar_tls::config(ROOTS_PEM, wall_clock_secs) {
            Ok(cfg) => Some(TlsConnector {
                inner: n.clone(),
                config: cfg,
                peer: None,
            }),
            Err(e) => {
                println!("hoki-chatd: TLS config error: {e}");
                None
            }
        }
    });

    println!(
        "hoki-chatd: run {} started (net={} tls={} roots={}B)",
        service.start(),
        net.is_some(),
        tls.is_some(),
        ROOTS_PEM.len()
    );

    let mut status = ChatStatus::default();
    status.set_preview("Sign in to start ChatGPT Voice");

    let dev_api_key = boot
        .value("openai-api-key")
        .filter(|s| !s.is_empty())
        .map(String::from);
    let mut pending_device: Option<DeviceCode> = None;
    let mut next_poll_ms: u64 = 0;
    let mut api_key: Option<String> = dev_api_key.clone();
    let mut refresh_token: Option<String> = None;
    if let Some(ref k) = api_key {
        let pfx = &k[..k.len().min(3)];
        status.logged_in = true;
        status.set_preview("Signed in! Tap START VOICE");
        println!("hoki-chatd: loaded OpenAI key from dev config (prefix={pfx:?})");
    }
    let mut cfg_loaded = false;
    let mut next_cfg_req_ms: u64 = now_ms() + 1_500;
    let mut ws: Option<WsClient<TlsWsStream>> = None;
    let mut session_update_sent = false;
    let mut session_updated = false;
    let mut pcm_stream_started = false;
    let mut session_created_ms: u64 = 0;
    let mut watch_spk_end_ms: u64 = 0;
    let mut speech_stopped_ms: u64 = 0;
    let mut turn_deltas: u32 = 0;
    let mut transcript_buf = String::new();
    let mut mic_16k_batch: Vec<i16> = Vec::with_capacity(4096);
    let mut spk_16k: Vec<i16> = Vec::with_capacity(4096);
    let mut spk_16k_acc: Vec<i16> = Vec::with_capacity(4096);
    let mut spk_out_q: VecDeque<Vec<u8>> = VecDeque::with_capacity(32);
    let mut tx_mic_chunks: u32 = 0;
    let mut window_max_peak: u16 = 0;
    let mut ws_rx_frames: u32 = 0;
    let mut rx_spk_deltas: u32 = 0;
    let mut last_mic_is_watch = true;
    let mut example_done = false;
    let mut next_probe_ms: u64 = now_ms() + 3_000;
    let mut probe_attempts: u32 = 0;

    loop {
        if service.stop_requested() {
            send_pcm_ctrl(pcm_ch, PCM_OP_SET_STREAMING, 0);
            if let Some(mut c) = ws.take() {
                let _ = c.send_close();
            }
            println!("hoki-chatd: stopped cleanly");
            return 0;
        }

        let now = now_ms();

        // 0. Load persisted OpenAI credentials + audio route from on-watch eMMC (`hoki-audiod`).
        if !cfg_loaded && pcm_ch.is_some() && now >= next_cfg_req_ms {
            next_cfg_req_ms = now + 1_000;
            send_pcm_ctrl(pcm_ch, PCM_OP_CFG_LOAD, 0);
        }
        // Drain control replies (`PCM_OP_CFG_LOAD`) even when no voice session is active.
        if ws.is_none()
            && let Some(pch) = pcm_ch
        {
            let mut pbuf = [0u8; 4096];
            let mut hs = [Handle(0); 2];
            while let Ok((n, nh)) = sys::channel_read(pch, &mut pbuf, &mut hs, 0) {
                for h in &hs[..nh] {
                    let _ = sys::close(*h);
                }
                if n >= PCM_HEADER_BYTES
                    && u32::from_le_bytes(pbuf[0..4].try_into().unwrap()) == PCM_MAGIC
                    && pbuf[4] == PCM_OP_CFG_LOAD
                    && let Some(persisted) = ChatPersistedConfig::decode_tlv(&pbuf[PCM_HEADER_BYTES..n])
                {
                    cfg_loaded = true;
                    status.audio_route = if persisted.audio_route == 1 {
                        AudioRoute::BtHeadset
                    } else {
                        AudioRoute::Watch
                    };
                    if !persisted.openai_api_key.is_empty() && api_key.is_none() {
                        let pfx = &persisted.openai_api_key[..persisted.openai_api_key.len().min(3)];
                        println!(
                            "hoki-chatd: restored OpenAI session from on-watch eMMC (prefix={pfx:?}, route={:?})",
                            status.audio_route
                        );
                        api_key = Some(persisted.openai_api_key);
                        if !persisted.openai_refresh_token.is_empty() {
                            refresh_token = Some(persisted.openai_refresh_token);
                        }
                        status.logged_in = true;
                        status.set_preview("Signed in! Tap START VOICE");
                    } else if let Some(ref dk) = dev_api_key
                        && persisted.openai_api_key != *dk
                    {
                        // Persist dev-provided key onto on-watch eMMC so future boots stay signed in.
                        send_pcm_cfg_save(
                            pcm_ch,
                            &ChatPersistedConfig {
                                openai_api_key: dk.clone(),
                                openai_refresh_token: refresh_token.clone().unwrap_or_default(),
                                audio_route: status.audio_route as u8,
                            },
                        );
                    }
                }
            }
        }

        // 1. Live Wi-Fi connectivity proof: GET http://example.com + https://example.com.
        if !example_done && net.is_some() && now >= next_probe_ms {
            probe_attempts = probe_attempts.saturating_add(1);
            next_probe_ms = now + 5_000;
            if let Some(n) = net.as_mut() {
                match probe_example_http(n) {
                    Ok((http_st, title)) => {
                        let https_st = match tls.as_mut() {
                            Some(t) => match probe_example_https(t) {
                                Ok((st, _)) => st,
                                Err(e) => {
                                    println!("hoki-chatd: probe #{probe_attempts} HTTPS example.com error: {e}");
                                    0
                                }
                            },
                            None => 0,
                        };
                        send_probe_report(probe_ch, http_st, https_st, &title);
                        if http_st == 200 && (https_st == 200 || tls.is_none()) {
                            example_done = true;
                            println!(
                                "hoki-chatd: LIVE INTERNET VERIFIED! example.com HTTP={http_st} HTTPS={https_st} title={title:?}"
                            );
                        }
                    }
                    Err(e) => {
                        if probe_attempts <= 8 || probe_attempts % 6 == 0 {
                            println!("hoki-chatd: probe #{probe_attempts} HTTP example.com error: {e}");
                        }
                    }
                }
            }
        }

        // 2. Service IPC requests from `oscar-watch`.
        if let Some(ch) = chat_ch {
            let mut buf = [0u8; 64];
            let mut hs = [Handle(0); 4];
            while let Ok((n, nh)) = sys::channel_read(ch, &mut buf, &mut hs, 0) {
                for h in &hs[..nh] {
                    let _ = sys::close(*h);
                }
                if n >= CHAT_REQ_BYTES
                    && let Some(req) = ChatRequest::decode(&buf[..n])
                {
                    match req {
                        ChatRequest::GetStatus => {}
                        ChatRequest::StartLogin => {
                            if let Some(t) = tls.as_mut() {
                                status.state = ChatState::RequestingCode;
                                status.set_preview("Requesting device code...");
                                let _ = sys::channel_write(ch, &status.encode(), &[]);
                                let req_uc = chatgpt_voice::build_usercode_request(OPENAI_CLIENT_ID);
                                let resp = match send_https_req(t, &req_uc) {
                                    Ok(r) => Ok(r),
                                    Err(first_err) => {
                                        println!("hoki-chatd: StartLogin attempt #1 failed ({first_err}); retrying...");
                                        thread::sleep(Duration::from_millis(1_500));
                                        send_https_req(t, &req_uc)
                                    }
                                };
                                match resp {
                                    Ok((st, body)) => {
                                        match chatgpt_voice::parse_device_code_response(st, &body) {
                                            Ok(dc) => {
                                                println!(
                                                    "hoki-chatd: OpenAI Device Code ready! Go to {} and enter {}",
                                                    dc.verification_url, dc.user_code
                                                );
                                                status.state = ChatState::WaitingForUser;
                                                status.set_user_code(&dc.user_code);
                                                status.set_preview("auth.openai.com/codex/device");
                                                next_poll_ms = now_ms() + dc.interval_secs * 1000;
                                                pending_device = Some(dc);
                                            }
                                            Err(e) => {
                                                println!("hoki-chatd: StartLogin parse error (status={st}): {e}");
                                                status.state = ChatState::Error;
                                                status.set_preview(&format!("Login err: {e}"));
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        println!("hoki-chatd: StartLogin net error: {e}");
                                        status.state = ChatState::Error;
                                        status.set_preview(&format!("Net err: {e}"));
                                    }
                                }
                            } else {
                                status.state = ChatState::Error;
                                status.set_preview("Connect Wi-Fi first");
                            }
                        }
                        ChatRequest::CancelLogin => {
                            pending_device = None;
                            status.state = ChatState::Idle;
                            status.set_user_code("");
                            status.set_preview("Login cancelled");
                        }
                        ChatRequest::StartVoice => {
                            if let (Some(key), Some(t)) = (api_key.as_deref(), tls.as_mut()) {
                                status.state = ChatState::Connecting;
                                status.set_preview("Connecting Realtime Voice...");
                                let _ = sys::channel_write(ch, &status.encode(), &[]);
                                let addr = format!("{OPENAI_API_HOST}:443");
                                match t.connect(&addr, CoreDuration::from_secs(12)) {
                                    Ok(stream) => {
                                        let mut nonce = [0u8; 16];
                                        let _ = sys::random(&mut nonce);
                                        let auth = chatgpt_voice::realtime_auth_header(key);
                                        let path = chatgpt_voice::realtime_ws_path(REALTIME_MODEL_DEFAULT);
                                        // OpenAI Realtime API GA (gpt-realtime): omit legacy OpenAI-Beta header.
                                        let extra = [("Authorization", auth.as_str())];
                                        let ws_stream = TlsWsStream { inner: stream, nonblocking: false, rx_bytes: 0, tx_bytes: 0 };
                                        match WsClient::connect(ws_stream, OPENAI_API_HOST, &path, &extra, nonce) {
                                            Ok(mut client) => {
                                                client.stream_mut().nonblocking = true;
                                                ws = Some(client);
                                                session_update_sent = false;
                                                session_updated = false;
                                                pcm_stream_started = false;
                                                session_created_ms = now_ms();
                                                watch_spk_end_ms = 0;
                                                transcript_buf.clear();
                                                mic_16k_batch.clear();
                                                spk_16k_acc.clear();
                                                spk_out_q.clear();
                                                tx_mic_chunks = 0;
                                                window_max_peak = 0;
                                                ws_rx_frames = 0;
                                                rx_spk_deltas = 0;
                                                // Defer starting BT paging until `session.updated` completes (~300 ms)
                                                // so 2.4 GHz BT ACL/eSCO paging never collides with OpenAI session setup.
                                                if status.audio_route == AudioRoute::Watch {
                                                    send_pcm_ctrl(pcm_ch, PCM_OP_SET_ROUTE, status.audio_route as u8);
                                                }
                                                status.state = ChatState::Listening;
                                                status.set_preview("Configuring session...");
                                                println!(
                                                    "hoki-chatd: OpenAI Realtime Voice LIVE! model={REALTIME_MODEL_DEFAULT} route={:?}",
                                                    status.audio_route
                                                );
                                            }
                                            Err(e) => {
                                                println!("hoki-chatd: StartVoice WS error: {e}");
                                                status.state = ChatState::Error;
                                                status.set_preview(&format!("WS err: {e}"));
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        println!("hoki-chatd: StartVoice TLS error: {e}");
                                        status.state = ChatState::Error;
                                        status.set_preview(&format!("TLS err: {e}"));
                                    }
                                }
                            } else {
                                status.state = ChatState::Error;
                                status.set_preview("Sign in with device code first");
                            }
                        }
                        ChatRequest::StopVoice => {
                            send_pcm_ctrl(pcm_ch, PCM_OP_SET_STREAMING, 0);
                            if let Some(mut c) = ws.take() {
                                let _ = c.send_close();
                            }
                            pcm_stream_started = false;
                            watch_spk_end_ms = 0;
                            mic_16k_batch.clear();
                            spk_16k_acc.clear();
                            spk_out_q.clear();
                            status.state = ChatState::Idle;
                            status.set_preview("Voice chat ended");
                        }
                        ChatRequest::SetAudioRoute(route) => {
                            status.audio_route = route;
                            watch_spk_end_ms = 0;
                            mic_16k_batch.clear();
                            spk_16k_acc.clear();
                            spk_out_q.clear();
                            send_pcm_ctrl(pcm_ch, PCM_OP_SET_ROUTE, route as u8);
                            if ws.is_some() && pcm_stream_started {
                                send_pcm_ctrl(pcm_ch, PCM_OP_SET_STREAMING, 1);
                            }
                            if cfg_loaded {
                                send_pcm_cfg_save(
                                    pcm_ch,
                                    &ChatPersistedConfig {
                                        openai_api_key: api_key.clone().unwrap_or_default(),
                                        openai_refresh_token: refresh_token.clone().unwrap_or_default(),
                                        audio_route: route as u8,
                                    },
                                );
                            }
                        }
                        ChatRequest::SignOut => {
                            send_pcm_ctrl(pcm_ch, PCM_OP_SET_STREAMING, 0);
                            if let Some(mut c) = ws.take() {
                                let _ = c.send_close();
                            }
                            pcm_stream_started = false;
                            watch_spk_end_ms = 0;
                            mic_16k_batch.clear();
                            spk_16k_acc.clear();
                            spk_out_q.clear();
                            pending_device = None;
                            api_key = None;
                            refresh_token = None;
                            status.logged_in = false;
                            status.state = ChatState::Idle;
                            status.set_user_code("");
                            status.set_preview("Signed out");
                            send_pcm_cfg_save(
                                pcm_ch,
                                &ChatPersistedConfig {
                                    openai_api_key: String::new(),
                                    openai_refresh_token: String::new(),
                                    audio_route: status.audio_route as u8,
                                },
                            );
                        }
                    }
                    let _ = sys::channel_write(ch, &status.encode(), &[]);
                }
            }
        }

        // 3. Poll OpenAI device-code authorization when waiting for user approval.
        if let Some(dc) = pending_device.clone()
            && now >= next_poll_ms
            && let Some(t) = tls.as_mut()
        {
            next_poll_ms = now + dc.interval_secs * 1000;
            let poll_req = chatgpt_voice::build_poll_token_request(&dc.device_auth_id, &dc.user_code);
            match send_https_req(t, &poll_req) {
                Ok((st, body)) => match chatgpt_voice::parse_poll_token_response(st, &body) {
                    Ok(PollResult::Pending) => {}
                    Ok(PollResult::Authorized { authorization_code, code_verifier }) => {
                        pending_device = None;
                        status.state = ChatState::Connecting;
                        status.set_preview("Exchanging OAuth token...");
                        let tok_req = chatgpt_voice::build_device_oauth_token_request(
                            &authorization_code,
                            &code_verifier,
                        );
                        match send_https_req(t, &tok_req)
                            .and_then(|(s, b)| chatgpt_voice::parse_oauth_tokens_response(s, &b).map_err(|e| format!("{e}")))
                        {
                            Ok(tokens) => {
                                // Exchange id_token for OpenAI API key, falling back to access_token.
                                let key_req = chatgpt_voice::build_api_key_exchange_request(
                                    OPENAI_CLIENT_ID,
                                    &tokens.id_token,
                                );
                                let resolved = match send_https_req(t, &key_req) {
                                    Ok((s, b)) => match chatgpt_voice::parse_api_key_exchange_response(s, &b) {
                                        Ok(k) => {
                                            let pfx = &k[..k.len().min(3)];
                                            println!("hoki-chatd: API key exchange OK (status={s} prefix={pfx:?})");
                                            k
                                        }
                                        Err(e) => {
                                            let snip = &b[..b.len().min(120)];
                                            println!("hoki-chatd: API key exchange failed (status={s} err={e} body={snip:?}); falling back to access_token");
                                            tokens.access_token
                                        }
                                    },
                                    Err(e) => {
                                        println!("hoki-chatd: API key exchange net err ({e}); falling back to access_token");
                                        tokens.access_token
                                    }
                                };
                                let rt = if tokens.refresh_token.is_empty() {
                                    None
                                } else {
                                    Some(tokens.refresh_token)
                                };
                                send_pcm_cfg_save(
                                    pcm_ch,
                                    &ChatPersistedConfig {
                                        openai_api_key: resolved.clone(),
                                        openai_refresh_token: rt.clone().unwrap_or_default(),
                                        audio_route: status.audio_route as u8,
                                    },
                                );
                                api_key = Some(resolved);
                                refresh_token = rt;
                                status.logged_in = true;
                                status.state = ChatState::Idle;
                                status.set_user_code("");
                                status.set_preview("Signed in! Tap START VOICE");
                                println!("hoki-chatd: OpenAI Device Code OAuth COMPLETE (saved to eMMC)!");
                            }
                            Err(e) => {
                                println!("hoki-chatd: OAuth token exchange error: {e}");
                                status.state = ChatState::Error;
                                status.set_preview(&format!("OAuth err: {e}"));
                            }
                        }
                    }
                    Err(e) => {
                        println!("hoki-chatd: poll_token parse error (status={st}): {e}");
                        pending_device = None;
                        status.state = ChatState::Error;
                        status.set_preview(&format!("Poll err: {e}"));
                    }
                },
                Err(e) => {
                    println!("hoki-chatd: poll_token net error (will retry): {e}");
                }
            }
        }

        // 4. Pump active Realtime Voice WebSocket <-> 16 kHz PCM stream (8 kHz G.711 u-law on wire).
        drain_pcm_spk(pcm_ch, &mut spk_out_q);
        if let Some(client) = ws.as_mut() {
            let mut drop_ws = false;

            if !pcm_stream_started && now.saturating_sub(session_created_ms) >= 2_500 {
                pcm_stream_started = true;
                send_pcm_ctrl(pcm_ch, PCM_OP_SET_ROUTE, status.audio_route as u8);
                send_pcm_ctrl(pcm_ch, PCM_OP_SET_STREAMING, 1);
                println!("hoki-chatd: PCM streaming fallback start (route={:?})", status.audio_route);
            }

            // Helper pass: ALWAYS drain incoming Realtime RX frames FIRST (before mic TX!) and
            // AGAIN after mic TX so slow Wi-Fi writes can NEVER starve incoming speaker audio!
            for pass in 0..2 {
                // 4a. Drain Realtime server events -> decode 8 kHz G.711 u-law -> upsample 8k->16k -> speaker/BT PCM.
                let mut rx_budget = 32u32;
                while !drop_ws && rx_budget > 0 {
                    rx_budget -= 1;
                    match client.recv_frame() {
                        Ok(Some(WsFrame::Text(txt))) => {
                            ws_rx_frames = ws_rx_frames.saturating_add(1);
                            match chatgpt_voice::parse_realtime_event_with_format(&txt, true) {
                                Ok(ev) => match ev {
                                    RealtimeEvent::SessionCreated => {
                                        println!("hoki-chatd: WS session.created");
                                        session_created_ms = now_ms();
                                        if !session_update_sent {
                                            session_update_sent = true;
                                            let su = chatgpt_voice::session_update_pcmu_json_with_instructions(
                                                "alloy",
                                                Some("You are a concise, helpful assistant running on a Fossil Gen 6 smartwatch with Dross OS."),
                                            );
                                            match client.send_text(&su) {
                                                Ok(()) => println!("hoki-chatd: sent session.update (pcmu, {}B)", su.len()),
                                                Err(e) => println!("hoki-chatd: session.update TX error: {e}"),
                                            }
                                        }
                                        status.state = ChatState::Listening;
                                        status.set_preview("Configuring voice...");
                                    }
                                    RealtimeEvent::SessionUpdated => {
                                        session_updated = true;
                                        println!("hoki-chatd: WS session.updated (pcmu)");
                                        if !pcm_stream_started {
                                            pcm_stream_started = true;
                                            send_pcm_ctrl(pcm_ch, PCM_OP_SET_ROUTE, status.audio_route as u8);
                                            send_pcm_ctrl(pcm_ch, PCM_OP_SET_STREAMING, 1);
                                        }
                                        status.state = ChatState::Listening;
                                        status.set_preview(if status.audio_route == AudioRoute::BtHeadset {
                                            "Connecting AirPods..."
                                        } else {
                                            "Ready - speak now"
                                        });
                                    }
                                    RealtimeEvent::SpeechStarted => {
                                        println!("hoki-chatd: WS speech_started");
                                        status.state = ChatState::Listening;
                                        transcript_buf.clear();
                                        spk_16k_acc.clear();
                                        spk_out_q.clear();
                                        watch_spk_end_ms = 0;
                                        send_pcm_ctrl(pcm_ch, PCM_OP_FLUSH_SPK, 0);
                                    }
                                    RealtimeEvent::SpeechStopped => {
                                        speech_stopped_ms = now_ms();
                                        turn_deltas = 0;
                                        println!("hoki-chatd: WS speech_stopped");
                                        status.state = ChatState::Thinking;
                                        status.set_preview("Thinking...");
                                    }
                                    RealtimeEvent::AudioDelta(pcm8) => {
                                        rx_spk_deltas = rx_spk_deltas.saturating_add(1);
                                        turn_deltas = turn_deltas.saturating_add(1);
                                        let is_bt = status.audio_route == AudioRoute::BtHeadset;
                                        if !is_bt {
                                            let dur_ms = (pcm8.len() as u64).saturating_add(7) / 8;
                                            let cur = now_ms();
                                            watch_spk_end_ms = watch_spk_end_ms.max(cur).saturating_add(dur_ms);
                                        }
                                        if turn_deltas == 1 || rx_spk_deltas % 15 == 0 {
                                            let ttfa = if speech_stopped_ms != 0 {
                                                now_ms().saturating_sub(speech_stopped_ms)
                                            } else {
                                                0
                                            };
                                            println!(
                                                "hoki-chatd: RX spk audio delta #{rx_spk_deltas} (turn#{turn_deltas} ttfa={ttfa}ms samples8k={} spkQ={})",
                                                pcm8.len(),
                                                spk_out_q.len()
                                            );
                                        }
                                        status.state = ChatState::Speaking;
                                        if is_bt {
                                            // Native 8 kHz straight to BT CVSD (zero redundant 8k->16k->8k resampling).
                                            enqueue_pcm_spk(&mut spk_16k_acc, &mut spk_out_q, &pcm8, true);
                                        } else {
                                            spk_16k.clear();
                                            chatgpt_voice::upsample_8k_to_16k(&pcm8, &mut spk_16k);
                                            enqueue_pcm_spk(&mut spk_16k_acc, &mut spk_out_q, &spk_16k, false);
                                        }
                                        drain_pcm_spk(pcm_ch, &mut spk_out_q);
                                    }
                                    RealtimeEvent::TranscriptDelta(delta) => {
                                        transcript_buf.push_str(&delta);
                                        let tail_start = transcript_buf.len().saturating_sub(90);
                                        let mut start = tail_start;
                                        while start < transcript_buf.len() && !transcript_buf.is_char_boundary(start) {
                                            start += 1;
                                        }
                                        status.set_preview(&transcript_buf[start..]);
                                    }
                                    RealtimeEvent::UserTranscript(u) => {
                                        println!("hoki-chatd: user said: {u:?}");
                                    }
                                    RealtimeEvent::ResponseDone => {
                                        let is_bt = status.audio_route == AudioRoute::BtHeadset;
                                        flush_pcm_spk(&mut spk_16k_acc, &mut spk_out_q, is_bt);
                                        drain_pcm_spk(pcm_ch, &mut spk_out_q);
                                        println!(
                                            "hoki-chatd: WS response.done (rx_spk_deltas={rx_spk_deltas} spkQ={})",
                                            spk_out_q.len()
                                        );
                                        status.state = ChatState::Listening;
                                    }
                                    RealtimeEvent::Error(e) => {
                                        println!("hoki-chatd: WS API ERROR: {e}");
                                        status.state = ChatState::Error;
                                        status.set_preview(&format!("API: {e}"));
                                    }
                                    RealtimeEvent::Other(ty) => {
                                        if ws_rx_frames <= 12 {
                                            println!("hoki-chatd: WS other event: {ty}");
                                        }
                                    }
                                },
                                Err(e) => {
                                    let snip = &txt[..txt.len().min(120)];
                                    println!("hoki-chatd: WS parse err ({e}): {snip:?}");
                                }
                            }
                        }
                        Ok(Some(WsFrame::Close { code, reason })) => {
                            println!("hoki-chatd: WS CLOSED by server code={code} reason={reason:?}");
                            if status.state != ChatState::Error {
                                status.state = ChatState::Error;
                                if reason.is_empty() {
                                    status.set_preview(&format!("WS closed ({code})"));
                                } else {
                                    status.set_preview(&format!("Closed({code}): {reason}"));
                                }
                            }
                            drop_ws = true;
                            break;
                        }
                        Ok(Some(WsFrame::Ping(p))) => {
                            println!("hoki-chatd: WS Ping ({}B) -> Pong sent", p.len());
                        }
                        Ok(Some(WsFrame::Pong(_))) => {}
                        Ok(Some(WsFrame::Binary(b))) => {
                            println!("hoki-chatd: WS unexpected Binary ({}B)", b.len());
                        }
                        Ok(None) | Err(WsError::WouldBlock) => break,
                        Err(e) => {
                            println!("hoki-chatd: WS RX error: {e}");
                            status.state = ChatState::Error;
                            status.set_preview(&format!("WS closed: {e}"));
                            drop_ws = true;
                            break;
                        }
                    }
                }

                if drop_ws || pass == 1 {
                    break;
                }

                // 4b. Drain waiting mic PCM frames from `hoki-audiod` into `mic_16k_batch` (bounded to 600 ms
                //     so Wi-Fi jitter never builds stale latency), then transmit AT MOST ONE 200 ms u-law chunk
                //     (3200 samples @ 16 kHz -> 1600 B u-law -> 2136 B Base64) before looping back to RX!
                if let Some(pch) = pcm_ch {
                    let mut pbuf = [0u8; 4096];
                    let mut hs = [Handle(0); 2];
                    while let Ok((n, nh)) = sys::channel_read(pch, &mut pbuf, &mut hs, 0) {
                        for h in &hs[..nh] {
                            let _ = sys::close(*h);
                        }
                        if n > PCM_HEADER_BYTES
                            && u32::from_le_bytes(pbuf[0..4].try_into().unwrap()) == PCM_MAGIC
                            && pbuf[4] == PCM_OP_MIC_FRAME
                        {
                            let is_watch_dmic = pbuf[5] == 0;
                            let want_watch = status.audio_route == AudioRoute::Watch;
                            if is_watch_dmic != want_watch {
                                continue;
                            }
                            last_mic_is_watch = is_watch_dmic;
                            let ready_for_audio = session_updated
                                || (session_update_sent && now_ms().saturating_sub(session_created_ms) >= 3_000);
                            if !ready_for_audio {
                                continue;
                            }
                            // Half-duplex acoustic echo suppression on Watch route: the TFA9897 speaker is 2 cm
                            // from DMIC0 with no hardware AEC, so mute watch mic while speaker playback + 650 ms tail
                            // is active to prevent OpenAI server_vad from self-interrupting its own reply.
                            if is_watch_dmic && now_ms() < watch_spk_end_ms.saturating_add(650) {
                                mic_16k_batch.clear();
                                continue;
                            }
                            let raw = &pbuf[PCM_HEADER_BYTES..n];
                            // Apply gentle 4x (+12 dB) saturating gain on both watch DMIC0 (-60 dBFS floor)
                            // and BT HFP CVSD mic (-78 dBFS floor) so normal speech triggers server VAD cleanly.
                            let gain: i32 = 4;
                            for pair in raw.chunks_exact(2) {
                                let s = i16::from_le_bytes([pair[0], pair[1]]);
                                let boosted = (s as i32 * gain).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
                                mic_16k_batch.push(boosted);
                            }
                            if mic_16k_batch.len() > 9600 {
                                let drop_n = mic_16k_batch.len() - 6400;
                                mic_16k_batch.drain(..drop_n);
                            }
                        }
                    }
                }

                // Send at most ONE 100 ms u-law chunk per main-loop tick (1600 samples @ 16 kHz ->
                // 800 B u-law -> 1068 B Base64, fitting inside a single Ethernet/Wi-Fi packet while
                // cutting voice input batching latency in half from 200 ms to 100 ms).
                if mic_16k_batch.len() >= 1600 {
                    let peak = mic_16k_batch[..1600]
                        .iter()
                        .map(|&x| x.unsigned_abs())
                        .max()
                        .unwrap_or(0);
                    if peak > window_max_peak {
                        window_max_peak = peak;
                    }
                    let enc_t0 = sys::clock();
                    let msg = chatgpt_voice::input_audio_append_ulaw_from_16k(&mic_16k_batch[..1600]);
                    let enc_us = sys::clock().saturating_sub(enc_t0) / 1_000;
                    mic_16k_batch.drain(..1600);
                    let tx_t0 = now_ms();
                    match client.send_text(&msg) {
                        Ok(()) => {
                            let tx_dt = now_ms().saturating_sub(tx_t0);
                            tx_mic_chunks = tx_mic_chunks.saturating_add(1);
                            if tx_mic_chunks == 1 && !last_mic_is_watch && status.state == ChatState::Listening {
                                status.set_preview("AirPods live - speak now");
                            }
                            if tx_mic_chunks == 1 || tx_mic_chunks % 30 == 0 || tx_dt >= 400 {
                                println!(
                                    "hoki-chatd: TX mic chunk #{tx_mic_chunks} (src={} enc={enc_us}us tx={tx_dt}ms peak={peak} max={window_max_peak} rxF={ws_rx_frames} rxB={} rxBuf={} spkQ={})",
                                    if last_mic_is_watch { "watch" } else { "bt" },
                                    client.stream().rx_bytes,
                                    client.rx_buffered(),
                                    spk_out_q.len()
                                );
                                window_max_peak = 0;
                            }
                        }
                        Err(e) => {
                            println!("hoki-chatd: WS mic TX error: {e}");
                            status.state = ChatState::Error;
                            status.set_preview(&format!("TX err: {e}"));
                            drop_ws = true;
                        }
                    }
                }
            }
            if drop_ws {
                send_pcm_ctrl(pcm_ch, PCM_OP_SET_STREAMING, 0);
                pcm_stream_started = false;
                watch_spk_end_ms = 0;
                mic_16k_batch.clear();
                spk_16k_acc.clear();
                spk_out_q.clear();
                ws = None;
            }
        }

        let sleep_ms = if ws.is_some() || !spk_out_q.is_empty() { 4 } else { 10 };
        thread::sleep(Duration::from_millis(sleep_ms));
    }
}
