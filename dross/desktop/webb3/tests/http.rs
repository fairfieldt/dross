use oscar_webb3::http::{Client, Error};
use serde_json::json;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::atomic::AtomicBool,
    thread,
    time::Duration,
};

/// A server that gives each connection one canned response, then holds it open or closes it.
fn serve(responses: Vec<&'static [u8]>) -> (Client, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let handle = thread::spawn(move || {
        let mut requests = Vec::new();
        for response in responses {
            let (mut socket, _) = listener.accept().unwrap();
            let mut bytes = [0; 4096];
            let n = socket.read(&mut bytes).unwrap();
            requests.push(String::from_utf8_lossy(&bytes[..n]).into_owned());
            socket.write_all(response).unwrap();
        }
        requests
    });
    (Client { address, key: "secret".into() }, handle)
}

#[test]
fn json_reads_chunked_and_sized_bodies_and_sends_the_key() {
    let (client, server) = serve(vec![
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n{\"a\":1\r\n1\r\n}\r\n0\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n{\"b\":2}",
    ]);
    assert_eq!(client.json("GET", "/one", None).unwrap(), json!({"a": 1}));
    assert_eq!(client.json("POST", "/two", Some(&json!({}))).unwrap(), json!({"b": 2}));
    let requests = server.join().unwrap();
    assert!(requests[0].starts_with("GET /one HTTP/1.1\r\n"));
    assert!(requests[0].contains("Cookie: webb3_session=secret\r\n"));
    assert!(requests[0].contains("Connection: close\r\n"));
    assert!(requests[1].ends_with("Content-Length: 2\r\n\r\n{}"));
}

#[test]
fn errors_carry_the_servers_words() {
    let (client, _server) = serve(vec![
        b"HTTP/1.1 409 Conflict\r\nContent-Length: 16\r\n\r\n{\"error\":\"busy\"}",
        b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
    ]);
    match client.json("GET", "/", None) {
        Err(Error::Status(409, words)) => assert_eq!(words, "busy"),
        other => panic!("{other:?}"),
    }
    assert!(client.json("GET", "/", None).unwrap_err().unauthorized());
}

#[test]
fn events_are_read_across_chunks_and_oversized_ones_dropped() {
    let huge = format!("data: {}\n\n", "x".repeat(oscar_webb3::http::MAX_EVENT + 1));
    let mut body = String::new();
    body.push_str("event: hello\ndata: {}\n\n: keep-alive\n\nevent: big\n");
    body.push_str(&huge);
    body.push_str("event: item\ndata: one\ndata: two\n\n");
    let (first, second) = body.split_at(10);
    let response = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{first}\r\n{:x}\r\n{second}\r\n0\r\n\r\n",
        first.len(),
        second.len()
    );
    let (client, _server) = serve(vec![Box::leak(response.into_boxed_str()).as_bytes()]);
    let mut seen = Vec::new();
    client
        .events("/api/events", &AtomicBool::new(false), |name, data| seen.push((name.to_string(), data.to_string())))
        .unwrap();
    assert_eq!(seen, [("hello".to_string(), "{}".to_string()), ("item".to_string(), "one\ntwo".to_string())]);
}

#[test]
fn stop_ends_a_stream_at_its_next_line() {
    // The stream's keep-alives let it see `stop`.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client { address: listener.local_addr().unwrap().to_string(), key: "k".into() };
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let _ = socket.read(&mut [0; 4096]).unwrap();
        socket.write_all(b"HTTP/1.1 200 OK\r\n\r\nevent: a\ndata: 1\n\n").unwrap();
        thread::sleep(Duration::from_millis(200));
        let _ = socket.write_all(b": keep-alive\n\n");
        thread::sleep(Duration::from_millis(200));
    });
    let stop = AtomicBool::new(false);
    let mut count = 0;
    client
        .events("/", &stop, |_, _| {
            count += 1;
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        })
        .unwrap();
    assert_eq!(count, 1);
    server.join().unwrap();
}
