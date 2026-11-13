//! Connections that are kept, so that a second request to the same server is a request
//! and not a connection as well.
//!
//! A fresh HTTPS request costs a TCP handshake and a TLS handshake before a byte of the
//! thing asked for is sent: on a LAN that is invisible, and on a phone's connection or a
//! tailnet one that is losing packets it is several times the request itself. Keeping the
//! connection pays both once — measured on the AArch64 guest, five requests to one server
//! went from 28 ms to 21 ms and every request after the first stopped paying for a
//! connection at all (`results/http-keepalive-20261113`; the saving there is small because
//! the peer is a process on the same machine, so what it removes is the round trips, which
//! is what a real link is made of). `crate::send` stays as it was — one request, one
//! connection, no assumptions — for anything that wants that.

use crate::{Connector, Error, Phases, Request, Response, Timeouts, Transport};
use alloc::{string::String, vec::Vec};

/// How many connections to one server are kept at a time. A few, so that requests asked
/// at once go at once instead of queueing behind one connection, and not so many that a
/// program holds a server's file descriptors for it.
pub const MOST: usize = 4;

/// One answer, and what it cost to get to.
pub struct Exchange<T> {
    pub response: Response<T>,
    pub phases: Phases,
}

/// Requests to one server over connections that are kept.
///
/// The clock is passed in because whether a wait ran out is a fact about time and not
/// about what the peer's words say, and because a test has to be able to say what time
/// it is.
pub struct Pool<C: Connector> {
    connector: C,
    address: String,
    /// Connections that ended a request cleanly and are ready for another.
    idle: Vec<C::Stream>,
    /// Nanoseconds on a clock that only goes forward, the same one the caller times
    /// its own half of the exchange with.
    now: fn() -> u64,
}

impl<C: Connector> Pool<C> {
    pub fn new(connector: C, address: String, now: fn() -> u64) -> Self {
        Self {
            connector,
            address,
            idle: Vec::new(),
            now,
        }
    }

    /// Where to ask from now on. What was kept to the old address is dropped: that is a
    /// connection to somewhere else, and asking it the new question would be wrong.
    pub fn set_address(&mut self, address: String) {
        if self.address != address {
            self.idle.clear();
            self.address = address;
        }
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    /// How many connections are kept, which is what a test checks and a log may say.
    pub fn kept(&self) -> usize {
        self.idle.len()
    }

    /// Another way of asking the same place, with connections of its own. A program that
    /// asks several things at once gives each of its threads one of these.
    ///
    /// What is kept is what that thread finished cleanly; nothing is handed between them.
    /// Handing them over would mean a lock held across the wait for an answer, which is
    /// the one thing that would put the requests back in each other's way — and a
    /// server that closes every answer, as qoi does today, has nothing to hand over
    /// anyway.
    pub fn share(&self) -> Self
    where
        C: Clone,
    {
        Self {
            connector: self.connector.clone(),
            address: self.address.clone(),
            idle: Vec::new(),
            now: self.now,
        }
    }

    /// One request, on a kept connection if there is one and on a new one if there
    /// isn't. The body is the caller's to read; `return_response` is what hands the
    /// connection back afterwards, and one that isn't handed back is closed when the
    /// answer is dropped.
    pub fn send(
        &mut self,
        request: &Request<'_>,
        timeouts: Timeouts,
    ) -> Result<Exchange<C::Stream>, Error> {
        let bytes = crate::head(&self.address, request, true);
        // Asking twice is only the same as asking once for a request that asks for
        // something and changes nothing.
        let repeatable = repeatable(request);
        let mut retried = false;
        let mut connect = 0;
        loop {
            let (mut stream, reused) = match self.idle.pop() {
                Some(stream) => (stream, true),
                None => {
                    let made = (self.now)();
                    let stream = self.connector.connect(&self.address, timeouts.connect)?;
                    connect = (self.now)().saturating_sub(made);
                    (stream, false)
                }
            };
            let sent = (self.now)();
            let head = match stream.write_all(&bytes, timeouts.write) {
                Ok(()) => Response::read_head(stream, timeouts.read),
                Err(why) => Err(why),
            };
            match head {
                Ok(response) => {
                    let phases = Phases {
                        // A connection that was already open wasn't made for this
                        // request, and saying otherwise would hide the one place where
                        // reuse shows up.
                        connect: if reused { 0 } else { connect },
                        waiting: (self.now)().saturating_sub(sent),
                        reused,
                    };
                    return Ok(Exchange { response, phases });
                }
                Err(why) => {
                    // A server that closed a connection it had kept is normal — it gets
                    // tired of us — and a request nobody has seen yet can be asked again
                    // on a fresh connection. Nothing that failed on what the server
                    // *said* is worth asking twice: it would only say it again, and a
                    // request that is not safe to send twice is not sent twice at all.
                    let ask_again = reused
                        && !retried
                        && repeatable
                        && matches!(why, Error::Closed | Error::Io(_));
                    if !ask_again {
                        return Err(why);
                    }
                    retried = true;
                }
            }
        }
    }

    /// The connection after its answer. It is kept only if it is clean and there is
    /// room; anything else is dropped, which closes it.
    pub fn give_back(&mut self, stream: C::Stream, reusable: bool) {
        if reusable && self.idle.len() < MOST {
            self.idle.push(stream);
        }
    }

    /// The same, asked of the answer itself: the response says whether its own
    /// connection may be kept, and the caller keeps nothing.
    pub fn return_response(&mut self, response: Response<C::Stream>) {
        let reusable = response.reusable();
        self.give_back(response.into_stream(), reusable);
    }
}

/// Whether asking this twice does the same as asking it once.
fn repeatable(request: &Request<'_>) -> bool {
    request.body.is_none() && (request.method == "GET" || request.method == "HEAD")
}
