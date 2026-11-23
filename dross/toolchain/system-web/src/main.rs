use axum::{Json, Router, extract::State, response::Html, routing::get};
use serde::Serialize;
#[cfg(target_os = "dross")]
use std::io;
use tokio::net::TcpListener;

#[cfg(target_os = "dross")]
extern crate dross_host;

#[derive(Serialize)]
struct SystemInfo {
    architecture: &'static str,
    cpu_count: u32,
    memory_bytes: u64,
    uptime_seconds: u64,
}

#[cfg(target_os = "dross")]
fn system_info() -> SystemInfo {
    use dross_rt::sys;
    SystemInfo {
        architecture: std::env::consts::ARCH,
        cpu_count: sys::cpu_count(),
        memory_bytes: sys::memory_total(),
        uptime_seconds: sys::clock() / 1_000_000_000,
    }
}

type Sample = fn() -> SystemInfo;

async fn page(State(sample): State<Sample>) -> Html<String> {
    let info = sample();
    let uptime = info.uptime_seconds;
    Html(format!(
        include_str!("system.html"),
        arch = info.architecture,
        cpus = info.cpu_count,
        memory = info.memory_bytes / (1024 * 1024),
        hours = uptime / 3600,
        minutes = uptime / 60 % 60,
        seconds = uptime % 60,
    ))
}

async fn api(State(sample): State<Sample>) -> Json<SystemInfo> {
    Json(sample())
}

fn routes(sample: Sample) -> Router {
    Router::new()
        .route("/", get(page))
        .route("/api/system", get(api))
        .with_state(sample)
}

#[cfg(target_os = "dross")]
fn main() -> io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = TcpListener::bind(("0.0.0.0", 8080)).await?;
            println!("oscar-system-web listening on {}", listener.local_addr()?);
            axum::serve(listener, routes(system_info)).await
        })
}

#[cfg(all(not(target_os = "dross"), not(test)))]
compile_error!("Build oscar-system-web with dross/toolchain/system-web/build.py");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_system_routes_over_http() {
        fn sample() -> SystemInfo {
            SystemInfo {
                architecture: "aarch64",
                cpu_count: 4,
                memory_bytes: 32 << 20,
                uptime_seconds: 3723,
            }
        }
        use std::io::{Read, Write};
        let (ready, addr) = std::sync::mpsc::channel();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let worker = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                    ready.send(listener.local_addr().unwrap()).unwrap();
                    axum::serve(listener, routes(sample))
                        .with_graceful_shutdown(async { stopped.await.unwrap() })
                        .await
                        .unwrap();
                });
        });
        let addr = addr.recv().unwrap();
        for (path, expected) in [
            ("/", "1h 2m 3s"),
            ("/api/system", "\"memory_bytes\":33554432"),
            ("/missing", "404 Not Found"),
        ] {
            let mut client = std::net::TcpStream::connect(addr).unwrap();
            client
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            write!(
                client,
                "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut response = String::new();
            client.read_to_string(&mut response).unwrap();
            assert!(response.contains(expected), "{response}");
        }
        stop.send(()).unwrap();
        worker.join().unwrap();
    }
}
