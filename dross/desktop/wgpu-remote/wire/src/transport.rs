//! Bounded chunked RPC over native channels; large messages never use shared
//! writable descriptor memory. Attachments are permitted only on the last chunk.
use super::MAX_BODY;
use anyhow::{Result, anyhow, ensure};
use dross_rt::{
    Error,
    deadline::{Deadline, Duration},
    owned::{self, BorrowedHandle, Message, OwnedHandle},
};
const CHUNK: usize = 48 << 10;
const HEADER: usize = 24;
pub const REQUEST: u16 = 1;
pub const RESPONSE: u16 = 2;
pub fn deadline() -> Deadline {
    Deadline::from_now(Duration::from_secs(30))
}
fn native(e: Error) -> anyhow::Error {
    anyhow!("native graphics channel: {e:?}")
}
fn send_one(channel: BorrowedHandle<'_>, mut message: Message, end: Deadline) -> Result<()> {
    loop {
        match owned::try_send(channel, message) {
            Ok(()) => return Ok(()),
            Err(failure) if failure.error == Error::ShouldWait => message = failure.message,
            Err(failure) => return Err(native(failure.error)),
        }
        ensure!(!end.has_elapsed(), "graphics channel send timed out");
        dross_rt::thread::sleep(Duration::from_millis(1));
    }
}
pub fn send(
    channel: BorrowedHandle<'_>,
    kind: u16,
    id: u64,
    body: &[u8],
    mut attachment: Option<OwnedHandle>,
    end: Deadline,
) -> Result<()> {
    ensure!(
        !body.is_empty() && body.len() <= MAX_BODY && id != 0,
        "invalid graphics message length/id"
    );
    for (index, bytes) in body.chunks(CHUNK).enumerate() {
        let offset = index * CHUNK;
        let mut header = [0; HEADER];
        header[..4].copy_from_slice(b"OGFX");
        header[4..6].copy_from_slice(&2u16.to_le_bytes());
        header[6..8].copy_from_slice(&kind.to_le_bytes());
        header[8..16].copy_from_slice(&id.to_le_bytes());
        header[16..20].copy_from_slice(&(body.len() as u32).to_le_bytes());
        header[20..24].copy_from_slice(&(offset as u32).to_le_bytes());
        let mut message = Message::try_from_bytes(&header).map_err(native)?;
        message.try_extend_bytes(bytes).map_err(native)?;
        if offset + bytes.len() == body.len() {
            if let Some(cap) = attachment.take() {
                message.try_push_handle(cap).map_err(|e| native(e.error))?;
            }
        }
        send_one(channel, message, end)?;
    }
    Ok(())
}
struct Header {
    kind: u16,
    id: u64,
    total: usize,
    offset: usize,
}
impl Header {
    fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() > HEADER
                && bytes.len() <= HEADER + CHUNK
                && &bytes[..4] == b"OGFX"
                && bytes[4..6] == [2, 0],
            "invalid graphics chunk header"
        );
        let h = Self {
            kind: u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
            id: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
            total: u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize,
            offset: u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize,
        };
        ensure!(
            h.id != 0
                && h.total > 0
                && h.total <= MAX_BODY
                && h.offset < h.total
                && bytes.len() - HEADER == CHUNK.min(h.total - h.offset),
            "invalid graphics chunk bounds"
        );
        Ok(h)
    }
}
pub fn receive(
    channel: BorrowedHandle<'_>,
    kind: u16,
    expected_id: u64,
    first_end: Deadline,
) -> Result<(Vec<u8>, Option<OwnedHandle>)> {
    let mut message = owned::receive(channel, first_end).map_err(native)?;
    let first = Header::parse(message.bytes())?;
    ensure!(
        first.kind == kind && first.id == expected_id && first.offset == 0,
        "unexpected graphics message"
    );
    let end = deadline();
    let mut body = Vec::new();
    body.try_reserve_exact(first.total)?;
    loop {
        let h = Header::parse(message.bytes())?;
        ensure!(
            h.kind == kind
                && h.id == expected_id
                && h.total == first.total
                && h.offset == body.len(),
            "out-of-order graphics chunk"
        );
        body.extend_from_slice(&message.bytes()[HEADER..]);
        if body.len() == first.total {
            ensure!(message.handle_count() <= 1, "extra graphics attachments");
            return Ok((body, message.take_handle(0)));
        }
        ensure!(message.handle_count() == 0, "early graphics attachment");
        message = owned::receive(channel, end).map_err(native)?;
    }
}
#[derive(Debug)]
pub struct Connection {
    endpoint: Option<OwnedHandle>,
    next: u64,
}
// SAFETY: like the network SDK's Rpc, the endpoint has one serial owner and is
// used only for kernel-checked channel operations. No received handle or mapping
// is shared through this field. The client holds Connection under a Mutex.
unsafe impl Send for Connection {}
impl Connection {
    pub fn new(endpoint: OwnedHandle) -> Self {
        Self {
            endpoint: Some(endpoint),
            next: 1,
        }
    }
    pub fn call(
        &mut self,
        request: &super::Request,
        attachment: Option<OwnedHandle>,
    ) -> Result<super::Response> {
        let id = self.next;
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| anyhow!("graphics request IDs exhausted"))?;
        let result = (|| {
            let endpoint = self
                .endpoint
                .as_ref()
                .ok_or_else(|| anyhow!("graphics connection retired"))?
                .as_handle();
            let bytes = super::codec::encode_request(request)?;
            let end = deadline();
            send(endpoint, REQUEST, id, &bytes, attachment, end)?;
            let (bytes, attachment) = receive(endpoint, RESPONSE, id, end)?;
            ensure!(
                attachment.is_none(),
                "unexpected graphics response attachment"
            );
            let response = super::codec::decode_response(&bytes)?;
            match response {
                super::Response::Error(e) => Err(anyhow!("graphics service: {e}")),
                other => Ok(other),
            }
        })();
        // A transport failure can follow GPU work admission. Never reconnect or replay.
        if result.is_err() {
            self.endpoint.take();
        }
        result
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn header(total: u32, offset: u32, n: usize) -> Vec<u8> {
        let mut bytes = vec![0; HEADER + n];
        bytes[..4].copy_from_slice(b"OGFX");
        bytes[4] = 2;
        bytes[6] = 1;
        bytes[8] = 1;
        bytes[16..20].copy_from_slice(&total.to_le_bytes());
        bytes[20..24].copy_from_slice(&offset.to_le_bytes());
        bytes
    }
    #[test]
    fn rejects_truncated_oversized_and_inconsistent_chunks() {
        assert!(Header::parse(&header(10, 0, 10)).is_ok());
        assert!(Header::parse(&header((CHUNK + 3) as u32, 0, CHUNK)).is_ok());
        for bad in [
            header(0, 0, 1),
            header(MAX_BODY as u32 + 1, 0, CHUNK),
            header(10, 10, 1),
            header(10, 0, 9),
            header(10, u32::MAX, 1),
        ] {
            assert!(Header::parse(&bad).is_err());
        }
        let mut bad = header(10, 0, 10);
        bad[4] = 1;
        assert!(Header::parse(&bad).is_err());
        for n in 0..HEADER + 10 {
            assert!(Header::parse(&header(10, 0, 10)[..n]).is_err());
        }
    }
}
