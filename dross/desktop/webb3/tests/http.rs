use oscar_http::host::HostNetwork;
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
fn serve(responses: Vec<&'static [u8]>) -> (Client<HostNetwork>, thread::JoinHandle<Vec<String>>) {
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
    (Client { connector: HostNetwork, address, key: "secret".into() }, handle)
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
    let client = Client { connector: HostNetwork, address: listener.local_addr().unwrap().to_string(), key: "k".into() };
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

#[test]
fn a_file_comes_whole_or_not_at_all() {
    let (client, server) = serve(vec![
        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nabcd",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nContent-Length: 999999\r\n\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nabcde\r\n0\r\n\r\n",
        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n",
    ]);
    assert_eq!(client.bytes("/a", 4).unwrap(), b"abcd");
    assert_eq!(client.bytes("/b", 4).unwrap(), b"abc");
    assert!(client.bytes("/c", 4).is_err());
    assert!(client.bytes("/d", 4).is_err());
    assert!(matches!(client.bytes("/e", 4), Err(Error::Status(403, _))));
    let requests = server.join().unwrap();
    assert!(requests[0].starts_with("GET /a HTTP/1.1\r\n"));
    assert!(requests[0].contains("Cookie: webb3_session=secret\r\n"));
}

/// A picture is fetched from the path the window server's rules must allow, and a refusal from
/// that path doesn't sign the client out.
#[test]
fn net_fetches_pictures_on_their_own_thread_and_a_refusal_is_only_a_name() {
    use oscar_webb3::{Net, News, Request, net::image_path};
    use std::sync::mpsc;
    const BLOB: &str = "aa00000000000000000000000000000000000000000000000000000000000000";
    assert_eq!(image_path(BLOB), format!("/api/blobs/{BLOB}"));
    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, 1, 1);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0, 0, 255]).unwrap();
        writer.finish().unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    thread::spawn(move || {
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let png_bytes = png_bytes.clone();
            thread::spawn(move || {
                let mut bytes = [0; 4096];
                let n = socket.read(&mut bytes).unwrap_or(0);
                let request = String::from_utf8_lossy(&bytes[..n]).into_owned();
                if request.starts_with(&format!("GET /api/blobs/{BLOB} ")) {
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", png_bytes.len());
                    let _ = socket.write_all(head.as_bytes());
                    let _ = socket.write_all(&png_bytes);
                } else if request.starts_with("GET /api/blobs/") {
                    let _ = socket.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
                } else if request.starts_with("GET /api/events") {
                    // Held open: the streams aren't what this is about.
                    thread::sleep(Duration::from_secs(60));
                }
            });
        }
    });
    let (tell, news) = mpsc::channel();
    let mut net = Net::start(Client { connector: HostNetwork, address, key: "k".into() }, move |n| {
        let _ = tell.send(n);
    });
    let refused = "bb00000000000000000000000000000000000000000000000000000000000000";
    net.request(Request::Image(BLOB.into()));
    let wait_for = |want: &str| loop {
        match news.recv_timeout(Duration::from_secs(10)).expect("news") {
            News::Image { blob, picture } if blob == want => return picture,
            News::SignedOut => panic!("a picture refused isn't a bad key"),
            _ => {}
        }
    };
    assert_eq!(wait_for(BLOB).unwrap().pixels(), [0x0000ff]);
    net.request(Request::Image(refused.into()));
    assert!(wait_for(refused).is_none());
}
