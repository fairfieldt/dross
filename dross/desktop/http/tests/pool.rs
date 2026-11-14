//! Connections that are kept: that a second request pays for one connection and not
//! two, that a connection the server closed is asked again once and only where asking
//! twice is safe, and that a connection is not kept when it can't be (see `pool.rs`).

use oscar_http::{Connector, Transport};
use oscar_http::{Error, Request, Timeouts, pool::Pool};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

/// What time it is: a millisecond on every reading, so that a cost is a number a test
/// can point at and nothing depends on the wall clock.
fn now() -> u64 {
    static NOW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NOW.fetch_add(1_000_000, std::sync::atomic::Ordering::SeqCst)
}

/// A connection that answers what it is asked, as many times as it is kept, and
/// remembers what it was asked.
struct Wire {
    /// What is being said now, and what is left of it.
    out: VecDeque<u8>,
    /// What this server says to the next request that comes along the connection.
    script: Rc<RefCell<VecDeque<Vec<u8>>>>,
    asked: Rc<RefCell<Vec<Vec<u8>>>>,
    /// Which connection this is, and which have been closed since.
    index: usize,
    closed: Rc<Cell<usize>>,
}

impl Transport for Wire {
    fn read(&mut self, buffer: &mut [u8], _: Duration) -> Result<usize, Error> {
        // A connection the other side has closed reads nothing at all. `closed` says how
        // many have been: a test says the one it kept is among them.
        if self.index < self.closed.get() {
            return Ok(0);
        }
        // A kept connection answers again. Nothing left to say is the end of it.
        if self.out.is_empty() {
            match self.script.borrow_mut().pop_front() {
                Some(next) => self.out = next.into(),
                None => return Ok(0),
            }
        }
        let mut count = 0;
        while count < buffer.len() {
            match self.out.pop_front() {
                Some(byte) => {
                    buffer[count] = byte;
                    count += 1;
                }
                None => break,
            }
        }
        Ok(count)
    }
    fn write(&mut self, bytes: &[u8], _: Duration) -> Result<usize, Error> {
        self.asked
            .borrow_mut()
            .last_mut()
            .expect("a connection to write to")
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }
}

/// Makes connections out of a script.
struct Scripted {
    script: Rc<RefCell<VecDeque<Vec<u8>>>>,
    /// How many of them the server has closed, counting from the first.
    closed: Rc<Cell<usize>>,
    /// One entry per connection made, holding what it was asked.
    asked: Rc<RefCell<Vec<Vec<u8>>>>,
    connects: Rc<Cell<usize>>,
}

impl Connector for Scripted {
    type Stream = Wire;
    fn connect(&mut self, _: &str, _: Duration) -> Result<Wire, Error> {
        let index = self.connects.get();
        self.connects.set(index + 1);
        self.asked.borrow_mut().push(Vec::new());
        Ok(Wire {
            out: VecDeque::new(),
            script: self.script.clone(),
            asked: self.asked.clone(),
            index,
            closed: self.closed.clone(),
        })
    }
}

const NEVER: Duration = Duration::from_secs(5);

fn timeouts() -> Timeouts {
    Timeouts {
        connect: NEVER,
        read: NEVER,
        write: NEVER,
    }
}

/// What a test watches: how many connections the server has closed, what each was asked,
/// and how many were made.
type Wires = (Rc<Cell<usize>>, Rc<RefCell<Vec<Vec<u8>>>>, Rc<Cell<usize>>);

fn wires() -> Wires {
    (
        Rc::new(Cell::new(0)),
        Rc::new(RefCell::new(Vec::new())),
        Rc::new(Cell::new(0)),
    )
}

fn get<'a>(path: &'a str, headers: &'a [(&'a str, &'a str)]) -> Request<'a> {
    Request {
        method: "GET",
        path,
        headers,
        body: None,
    }
}

/// An answer with a length, which is what lets a connection be kept: both sides know
/// where the answer ends.
fn ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// Reads what a pool handed out and gives the connection back, as a program that wants
/// the whole body does.
fn read_all(
    pool: &mut Pool<Scripted>,
    exchange: oscar_http::pool::Exchange<Wire>,
) -> (Vec<u8>, u16) {
    let mut response = exchange.response;
    let status = response.status();
    let bytes = response.read_to_end(1 << 20).expect("the body");
    pool.return_response(response);
    (bytes, status)
}

#[test]
fn a_second_request_uses_the_connection_it_already_has() {
    let (dead, asked, connects) = wires();
    let mut pool = Pool::new(
        Scripted {
            script: Rc::new(RefCell::new(VecDeque::from(vec![
                ok("one").into_bytes(),
                ok("two").into_bytes(),
            ]))),
            closed: dead.clone(),
            asked: asked.clone(),
            connects: connects.clone(),
        },
        "h:1".to_string(),
        now,
    );
    let one = pool.send(&get("/a", &[]), timeouts()).expect("the first");
    assert!(!one.phases.reused, "nothing was kept yet");
    assert!(
        one.phases.connect > 0,
        "it made a connection and says what it cost"
    );
    let (body, _) = read_all(&mut pool, one);
    assert_eq!(body, b"one");
    assert_eq!(
        pool.kept(),
        1,
        "an answer with a length ends where the next request starts"
    );

    let two = pool.send(&get("/b", &[]), timeouts()).expect("the second");
    assert!(
        two.phases.reused,
        "the second request is on the connection that was kept"
    );
    assert_eq!(two.phases.connect, 0, "it made no connection to pay for");
    let (body, _) = read_all(&mut pool, two);
    assert_eq!(body, b"two");
    assert_eq!(connects.get(), 1, "one connection for two requests");
    // Both asked for the connection to stay, which is what makes this possible.
    let asked = asked.borrow();
    assert_eq!(asked.len(), 1);
    assert!(
        String::from_utf8_lossy(&asked[0]).contains("Connection: keep-alive"),
        "it says so on the wire"
    );
    assert!(String::from_utf8_lossy(&asked[0]).contains("GET /b"));
}

#[test]
fn a_connection_the_server_closed_is_asked_again_once() {
    let answers: Vec<Vec<u8>> = vec![ok("first").into_bytes(), ok("again").into_bytes()];
    let (dead, asked, connects) = wires();
    let mut pool = Pool::new(
        Scripted {
            script: Rc::new(RefCell::new(answers.into())),
            closed: dead.clone(),
            asked: asked.clone(),
            connects: connects.clone(),
        },
        "h:1".to_string(),
        now,
    );
    let one = pool.send(&get("/a", &[]), timeouts()).expect("the first");
    read_all(&mut pool, one);
    assert_eq!(pool.kept(), 1);
    // The server has since closed the one it had kept: the first is now among the closed.
    dead.set(1);
    let two = pool
        .send(&get("/b", &[]), timeouts())
        .expect("asked again on a fresh one");
    assert!(!two.phases.reused, "the second try was a new connection");
    let (body, _) = read_all(&mut pool, two);
    assert_eq!(body, b"again");
    assert_eq!(connects.get(), 2, "the dead one and the one that answered");
}

#[test]
fn a_write_that_found_a_dead_connection_is_not_asked_twice() {
    // A POST twice is a comment written twice, so it is never asked again: the program
    // is told, and it says so, rather than a second one appearing somewhere.
    let answers: Vec<Vec<u8>> = vec![ok("first").into_bytes()];
    let (dead, asked, connects) = wires();
    let mut pool = Pool::new(
        Scripted {
            script: Rc::new(RefCell::new(answers.into())),
            closed: dead.clone(),
            asked: asked.clone(),
            connects: connects.clone(),
        },
        "h:1".to_string(),
        now,
    );
    let one = pool.send(&get("/a", &[]), timeouts()).expect("the first");
    read_all(&mut pool, one);
    // The kept connection is closed now.
    dead.set(1);
    let body = b"{\"t\":\"x\"}";
    let wire = Request {
        method: "POST",
        path: "/c",
        headers: &[],
        body: Some(body),
    };
    let failed = match pool.send(&wire, timeouts()) {
        Ok(_) => panic!("a POST is not asked twice"),
        Err(why) => why,
    };
    assert!(matches!(failed, Error::Closed), "{failed}");
    assert_eq!(
        connects.get(),
        1,
        "and no new connection was made to ask it on"
    );
}

#[test]
fn a_connection_is_not_kept_when_the_server_is_closing() {
    let closing = "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\none";
    let answers: Vec<Vec<u8>> = vec![closing.as_bytes().to_vec()];
    let (_, asked, connects) = wires();
    let mut pool = Pool::new(
        Scripted {
            script: Rc::new(RefCell::new(answers.into())),
            closed: Rc::new(Cell::new(0)),
            asked: asked.clone(),
            connects: connects.clone(),
        },
        "h:1".to_string(),
        now,
    );
    let one = pool.send(&get("/a", &[]), timeouts()).expect("the first");
    let mut response = one.response;
    let _ = response.read_to_end(1 << 20).unwrap();
    assert!(!response.reusable(), "it said this was the last one");
    pool.return_response(response);
    assert_eq!(pool.kept(), 0, "so there is nothing to keep");
}

#[test]
fn a_body_left_on_the_connection_is_not_kept() {
    // A program that stops reading a body partway — a picture over its limit — leaves
    // the rest of it on the connection. That is not a place to start a new request from.
    // Longer than one read pulls off the wire, so that stopping early really does leave
    // bytes on the connection.
    let long = ok(&"x".repeat(40_000));
    let answers: Vec<Vec<u8>> = vec![long.as_bytes().to_vec()];
    let (_, asked, connects) = wires();
    let mut pool = Pool::new(
        Scripted {
            script: Rc::new(RefCell::new(answers.into())),
            closed: Rc::new(Cell::new(0)),
            asked: asked.clone(),
            connects: connects.clone(),
        },
        "h:1".to_string(),
        now,
    );
    let one = pool.send(&get("/a", &[]), timeouts()).expect("the first");
    let mut response = one.response;
    let mut piece = [0u8; 16];
    response.read(&mut piece).expect("the start of it");
    assert!(
        !response.body_done(),
        "most of that body is still on the connection"
    );
    assert!(!response.reusable());
    pool.return_response(response);
    assert_eq!(pool.kept(), 0);
}

#[test]
fn changing_the_address_closes_what_was_kept() {
    let answers: Vec<Vec<u8>> = vec![ok("one").into_bytes()];
    let (_, asked, connects) = wires();
    let mut pool = Pool::new(
        Scripted {
            script: Rc::new(RefCell::new(answers.into())),
            closed: Rc::new(Cell::new(0)),
            asked: asked.clone(),
            connects: connects.clone(),
        },
        "h:1".to_string(),
        now,
    );
    let one = pool.send(&get("/a", &[]), timeouts()).expect("the first");
    read_all(&mut pool, one);
    assert_eq!(pool.kept(), 1);
    // The person named another server (1.11). What was kept belongs to the old one.
    pool.set_address("other:2".to_string());
    assert_eq!(
        pool.kept(),
        0,
        "a connection to somewhere else is not kept for here"
    );
    assert_eq!(pool.address(), "other:2");
}

#[test]
fn only_a_few_are_kept() {
    // A program that asked for more than `MOST` at once doesn't hold a server's file
    // descriptors for it.
    use oscar_http::pool::MOST;
    let answers: Vec<Vec<u8>> = (0..MOST + 3)
        .map(|i| ok(&format!("{i}")).into_bytes())
        .collect();
    let (_, asked, connects) = wires();
    let mut pool = Pool::new(
        Scripted {
            script: Rc::new(RefCell::new(answers.into())),
            closed: Rc::new(Cell::new(0)),
            asked: asked.clone(),
            connects: connects.clone(),
        },
        "h:1".to_string(),
        now,
    );
    for at in 0..MOST + 3 {
        let one = pool
            .send(&get(&format!("/{at}"), &[]), timeouts())
            .expect("asked");
        read_all(&mut pool, one);
        assert!(pool.kept() <= MOST, "never more than {MOST}");
    }
}
