//! The block channel (user/fsd/README.md, "Block channel") and the one server every block provider runs on it.
//!
//! `Server` implements the protocol once: the shared window, INFO (with the window to a client that doesn't hold it),
//! READ, WRITE, FLUSH, GENERATION numbered with `Service::generation`, RESET, and ESTALE for a client that hasn't asked
//! INFO since this run made a new window. The provider implements `Device` (geometry, and blocks moved between the
//! window and the device). A new run makes a fresh window (`Window::new`, `Server::new`), or takes the last run's over
//! (`Window::adopt`, `Server::resumed`) with the state that run's `Server::handoff_state` wrote: whether its client held
//! that window. Only then is the client served at once. A provider never asserts it: a window the client never got (the
//! last run started after a crash and was stopped before the client's INFO) would otherwise serve a queued WRITE from
//! memory the client never wrote, and put that memory, zeros, on the disk. That happened twice, with apple-usbd and with
//! nvmed (results/five-phase3-20261115/).
//!
//! GENERATION, too, answers ESTALE until the client holds this run's window: a number from it means "this run, and the
//! window you hold", which is what fsd checks before it writes (fsd `Disk::confirmed`).
//!
//! RESET is what a client's new run sends first on a channel an earlier run of it used (DRIVER-RESTART.md, "Clients
//! reconnect"). An init-wired block channel (`@disk=block`) outlives its client: when fsd crashes, requests it sent may
//! still be queued, or answered with replies it never read, and the provider gave its window only once. A new run sends
//! RESET with a nonce before anything else. The provider answers, in order, everything queued before it (as a disk
//! finishes writes already issued), then answers RESET with `RESET_REPLY` and the nonce, and takes the client as new:
//! its next INFO carries the window again. The client discards every reply until that one, and touches the window only
//! after it.
//!
//! A provider's run that starts after a crash (a `service` run after the first, with no handoff) can't know whether
//! the dead run took a request and never answered it; the client, on a channel init holds open, would wait for that
//! answer for good. So such a run first writes one ESTALE unasked (`Server::announce`). An ESTALE nobody asked for
//! means a run of the provider has gone: a client blocked on a lost request takes it as that request's answer, and an
//! idle one finds it as the answer to its next request. Either way the client then resynchronises with RESET (its
//! answers up to RESET_REPLY are dropped, the dead run's late ones and the new run's ESTALEs among them) and asks INFO
//! for the new window (fsd `Disk::refresh`).
use crate::{Handle, service::Service, sys};
use dross_abi::{Error, FOREVER, rights, vm};

pub const INFO: u8 = 0;
pub const READ: u8 = 1;
pub const WRITE: u8 = 2;
pub const FLUSH: u8 = 3;
pub const GENERATION: u8 = 4;
/// RESET's op: `u8 5, u64 nonce`.
pub const RESET: u8 = 5;
/// The first word of RESET's reply, `i64 RESET_REPLY, u64 nonce`: no status a provider sends looks like it.
pub const RESET_REPLY: i64 = i64::from_le_bytes(*b"blkreset");
/// The window providers share with their client: at most this much moves in one READ or WRITE.
pub const WINDOW: usize = 1 << 20;
/// The answer to a request made with the window of a run of the provider that has gone.
pub const ESTALE: i64 = -116;
/// `Server::handoff_state`: the client holds the window handed over, or doesn't.
const HANDOFF_INFORMED: [u8; 8] = *b"blkheld1";
const HANDOFF_UNINFORMED: [u8; 8] = *b"blkheld0";
pub const EINVAL: i64 = -22;

pub fn reset_request(nonce: u64) -> [u8; 9] {
    let mut out = [0u8; 9];
    out[0] = RESET;
    out[1..].copy_from_slice(&nonce.to_le_bytes());
    out
}

/// The nonce of a RESET request, if `request` is one.
pub fn reset_nonce(request: &[u8]) -> Option<u64> {
    (request.len() == 9 && request[0] == RESET).then(|| u64::from_le_bytes(request[1..9].try_into().unwrap()))
}

pub fn reset_reply(nonce: u64) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..8].copy_from_slice(&RESET_REPLY.to_le_bytes());
    out[8..].copy_from_slice(&nonce.to_le_bytes());
    out
}

/// Whether `reply` answers this client's RESET with `nonce`; any other is owed to an earlier run, and dropped.
pub fn is_reset_reply(reply: &[u8], nonce: u64) -> bool {
    reply == reset_reply(nonce)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub block_size: u32,
    pub blocks: u64,
}

/// The device behind a `Server`. Requests reach it checked: a nonzero number of whole blocks, within the disk and the
/// window. A provider whose device reads and writes the window by DMA ignores the slice and uses its own address of it.
pub trait Device {
    /// The disk's block size and count, or a negative errno while there is none (-19 while a USB disk is found).
    fn geometry(&mut self) -> Result<Geometry, i64>;
    /// Blocks from `lba` into `window`, which is exactly their length. 0 or a negative errno.
    fn read(&mut self, lba: u64, window: &mut [u8]) -> i64;
    /// Blocks from `window` to `lba`.
    fn write(&mut self, lba: u64, window: &[u8]) -> i64;
    /// Everything written before reaches stable storage.
    fn flush(&mut self) -> i64;
}

/// The shared window: its memory (whose duplicate the client maps) and this program's mapping of it.
pub struct Window {
    pub memory: Handle,
    pub bytes: &'static mut [u8],
}

impl Window {
    /// New memory, which no client holds yet.
    pub fn new(size: usize) -> Result<Self, Error> {
        let memory = sys::mem_create(size as u64, 0)?;
        Self::adopt(memory).inspect_err(|_| {
            let _ = sys::close(memory);
        })
    }
    /// A window the last run handed over (or one a DMA provider made), mapped whole.
    pub fn adopt(memory: Handle) -> Result<Self, Error> {
        let size = sys::mem_size(memory)?;
        let at = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE)?;
        // SAFETY: a mapping kept for the life of the program. The client's mapping writes it only between its request
        // and the reply, while this program doesn't touch it.
        Ok(Self { memory, bytes: unsafe { core::slice::from_raw_parts_mut(at as *mut u8, size as usize) } })
    }
}

/// A reply to send: bytes, and whether the window goes with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    bytes: [u8; 20],
    length: usize,
    window: bool,
}

impl Answer {
    fn status(status: i64) -> Self {
        let mut bytes = [0u8; 20];
        bytes[..8].copy_from_slice(&status.to_le_bytes());
        Self { bytes, length: 8, window: false }
    }
    fn words(status: i64, value: u64) -> Self {
        let mut answer = Self::status(status);
        answer.bytes[8..16].copy_from_slice(&value.to_le_bytes());
        answer.length = 16;
        answer
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
    /// The window goes with this reply.
    pub fn window(&self) -> bool {
        self.window
    }
}

/// A device that moves blocks between the disk and the shared window itself (by DMA, at its own address of the window),
/// for `Handshake::answer_dma`. Requests reach it checked as for `Device`.
pub trait DmaDevice {
    fn geometry(&mut self) -> Result<Geometry, i64>;
    /// `count` blocks from `lba` into the window's start.
    fn read(&mut self, lba: u64, count: u32) -> i64;
    /// `count` blocks from the window's start to `lba`.
    fn write(&mut self, lba: u64, count: u32) -> i64;
    fn flush(&mut self) -> i64;
}

/// A `Device` and the window it copies through, as a `DmaDevice`.
struct Through<'a, D> {
    device: &'a mut D,
    window: &'a mut [u8],
    block_size: usize,
}

impl<D: Device> DmaDevice for Through<'_, D> {
    fn geometry(&mut self) -> Result<Geometry, i64> {
        let geometry = self.device.geometry()?;
        self.block_size = geometry.block_size as usize;
        Ok(geometry)
    }
    fn read(&mut self, lba: u64, count: u32) -> i64 {
        self.device.read(lba, &mut self.window[..count as usize * self.block_size])
    }
    fn write(&mut self, lba: u64, count: u32) -> i64 {
        self.device.write(lba, &self.window[..count as usize * self.block_size])
    }
    fn flush(&mut self) -> i64 {
        self.device.flush()
    }
}

/// The protocol's rules for one provider run, apart from the window's memory: whether the client holds this run's
/// window, the run's generation, and what each request is answered. `Server` is this with a window of its own; a
/// provider whose window is device memory (usbd's DMA buffer, ufsd's) keeps a `Handshake` and its own window, and
/// answers with `answer_dma` and `send_with`. Every block provider answers through one of the two.
#[derive(Clone, Copy, Debug)]
pub struct Handshake {
    /// The client holds this window: it got it from INFO, or from the last run, which handed it over.
    informed: bool,
    run: u64,
    disk: u32,
    /// This run started after a crash with a fresh window: `announce` owes the client one ESTALE.
    owed: bool,
}

impl Handshake {
    /// Run `run` (`Service::start`) with a window the client doesn't hold: READ, WRITE, FLUSH and GENERATION answer
    /// ESTALE until it asks INFO, which carries the window.
    pub fn of_run(run: u64) -> Self {
        Self { informed: false, run, disk: 1, owed: run > 1 }
    }
    /// Run `run`, which took the last run's window over with `state` (`handoff_state`): the client is served at once
    /// only if it held the window then.
    pub fn resumed_of_run(run: u64, state: &[u8]) -> Self {
        // A clean stop answered everything it read: nothing is owed, whatever the client held.
        Self { informed: state == HANDOFF_INFORMED, run, disk: 1, owed: false }
    }
    /// What the next run takes with this run's window: whether the client holds it. Written at the stop.
    pub fn handoff_state(&self) -> [u8; 8] {
        if self.informed { HANDOFF_INFORMED } else { HANDOFF_UNINFORMED }
    }
    /// Whether the client holds this run's window.
    pub fn holds_window(&self) -> bool {
        self.informed
    }
    /// The run started after a crash with a fresh window: `Server::announce`'s unasked ESTALE is owed.
    pub fn owed(&self) -> bool {
        self.owed
    }
    /// What GENERATION answers: this run's (`Service::generation`), so a client never mistakes it for the last run.
    pub fn generation(&self) -> u64 {
        crate::service::generation(self.run, self.disk)
    }
    /// The disk left and is back: the client must drop what it read.
    pub fn disk_changed(&mut self) {
        self.disk = self.disk.wrapping_add(1).max(1);
    }
    /// For a provider that counts its disks' returns itself (usbd, which hands the count to its next run): GENERATION's
    /// low half.
    pub fn set_disk(&mut self, disk: u32) {
        self.disk = disk;
    }
    /// Another client took the channel's place (a broker offer): its INFO gets the window.
    pub fn new_client(&mut self) {
        self.informed = false;
    }
    /// GENERATION's whole number, for a provider that has it from elsewhere (ufsd's owner, shared by its views).
    pub fn set_generation(&mut self, generation: u64) {
        (self.run, self.disk) = (generation >> 32, generation as u32);
    }
    /// A client may still wait on a request a run before this took and never answered, though this is the provider's
    /// first run or it was handed a window (apple-usbd's `Replaced`): `announce`'s ESTALE is owed.
    pub fn owe(&mut self) {
        self.owed = true;
    }
    /// The answer to one request, `window` being the shared window. Never touches the window or the device for a
    /// malformed or stale request.
    pub fn answer<D: Device>(&mut self, device: &mut D, request: &[u8], window: &mut [u8]) -> Answer {
        let bytes = window.len();
        self.answer_dma(&mut Through { device, window, block_size: 0 }, request, bytes)
    }
    /// As `answer`, for a device that moves blocks through a window of `window_bytes` itself.
    pub fn answer_dma<D: DmaDevice>(&mut self, device: &mut D, request: &[u8], window_bytes: usize) -> Answer {
        if let Some(nonce) = reset_nonce(request) {
            // Everything sent before this has been answered: the client starts again, and its INFO gets the window.
            self.informed = false;
            return Answer::words(RESET_REPLY, nonce);
        }
        match request {
            [INFO] => match device.geometry() {
                Ok(Geometry { block_size, blocks }) => {
                    let mut answer = Answer::status(0);
                    answer.bytes[8..12].copy_from_slice(&block_size.to_le_bytes());
                    answer.bytes[12..20].copy_from_slice(&blocks.to_le_bytes());
                    answer.length = 20;
                    answer.window = !self.informed;
                    self.informed = true;
                    answer
                }
                Err(status) => Answer::status(status),
            },
            _ if !self.informed => Answer::status(ESTALE),
            [GENERATION] => Answer::words(0, self.generation()),
            [FLUSH] => Answer::status(device.flush()),
            [op @ (READ | WRITE), rest @ ..] if rest.len() == 12 => {
                let geometry = match device.geometry() {
                    Ok(geometry) => geometry,
                    Err(status) => return Answer::status(status),
                };
                let lba = u64::from_le_bytes(rest[..8].try_into().unwrap());
                let count = u32::from_le_bytes(rest[8..].try_into().unwrap());
                let bytes = (count as u64).checked_mul(geometry.block_size as u64);
                if count == 0
                    || bytes.is_none_or(|bytes| bytes > window_bytes as u64)
                    || lba.checked_add(count as u64).is_none_or(|end| end > geometry.blocks)
                {
                    return Answer::status(EINVAL);
                }
                Answer::status(if *op == READ { device.read(lba, count) } else { device.write(lba, count) })
            }
            _ => Answer::status(EINVAL),
        }
    }
}

/// Sends `answer` on `channel`, with a duplicate of `memory`, the shared window, if it carries one.
pub fn send_with(channel: Handle, answer: &Answer, memory: Handle) -> Result<(), Error> {
    if !answer.window() {
        return sys::channel_write(channel, answer.bytes(), &[]);
    }
    let theirs = sys::dup(memory, rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER)?;
    sys::channel_write(channel, answer.bytes(), &[theirs]).inspect_err(|_| {
        let _ = sys::close(theirs);
    })
}

/// A handoff state (`Handshake::handoff_state`) for a provider whose own handoff records only whether the client held
/// the window (apple-usbd's), and back.
pub fn handoff_state_of(held: bool) -> [u8; 8] {
    if held { HANDOFF_INFORMED } else { HANDOFF_UNINFORMED }
}
pub fn handoff_held(state: &[u8]) -> bool {
    state == HANDOFF_INFORMED
}

/// Writes `announce`'s unasked ESTALE on `channel` if `handshake` owes it (`Server::announce`).
pub fn announce_with(handshake: &Handshake, channel: Handle) -> Result<(), Error> {
    if !handshake.owed() {
        return Ok(());
    }
    sys::channel_write(channel, &ESTALE.to_le_bytes(), &[])
}

/// One provider run's side of the block channel: a `Handshake` and a window of its own.
pub struct Server {
    window: Window,
    handshake: Handshake,
}

impl Server {
    /// A run with a window of its own, which the client doesn't hold: READ, WRITE, FLUSH and GENERATION answer ESTALE
    /// until it asks INFO, which carries the window.
    pub fn new(window: Window, run: &Service) -> Self {
        Self::of_run(window, run.start())
    }
    /// As `new`, for run `run` (`Service::start`) of a provider that holds the number rather than the `Service`.
    pub fn of_run(window: Window, run: u64) -> Self {
        Self { window, handshake: Handshake::of_run(run) }
    }
    /// A run that took the last run's window over, with `state`: what that run's `handoff_state` wrote. The client is
    /// served at once only if it held the window then; with no state, or another kind, it asks INFO first, and maps the
    /// same memory again.
    pub fn resumed(window: Window, run: &Service, state: &[u8]) -> Self {
        Self::resumed_of_run(window, run.start(), state)
    }
    /// As `resumed`, for run `run`.
    pub fn resumed_of_run(window: Window, run: u64, state: &[u8]) -> Self {
        Self { window, handshake: Handshake::resumed_of_run(run, state) }
    }
    /// What the next run takes with this run's window (`resumed`): whether the client holds it. Written at the stop, after
    /// the last answer.
    pub fn handoff_state(&self) -> [u8; 8] {
        self.handshake.handoff_state()
    }
    /// Call once, right after making the server and before the first read: on a run that started after a crash with
    /// a fresh window it writes one ESTALE unasked (see the module's doc), so a client waiting for an answer the dead
    /// run never sent goes on. Otherwise nothing.
    pub fn announce(&self, channel: Handle) -> Result<(), Error> {
        announce_with(&self.handshake, channel)
    }
    /// What GENERATION answers: this run's (`Service::generation`), so a client never mistakes it for the last run.
    pub fn generation(&self) -> u64 {
        self.handshake.generation()
    }
    /// The disk left and is back: the client must drop what it read.
    pub fn disk_changed(&mut self) {
        self.handshake.disk_changed();
    }
    pub fn window(&self) -> &Window {
        &self.window
    }
    /// Another client took the channel's place (a broker offer): its INFO gets the window.
    pub fn new_client(&mut self) {
        self.handshake.new_client();
    }
    /// The answer to one request. Never touches the window or the device for a malformed or stale request.
    pub fn answer<D: Device>(&mut self, device: &mut D, request: &[u8]) -> Answer {
        self.handshake.answer(device, request, self.window.bytes)
    }
    /// Sends `answer` on `channel`, with a duplicate of the window if it carries one.
    pub fn send(&self, channel: Handle, answer: Answer) -> Result<(), Error> {
        send_with(channel, &answer, self.window.memory)
    }
    /// Answers the next request waiting on `channel`. Ok(false) if none is waiting; an error if the channel failed. For
    /// a provider with a loop of its own: several clients, or idle work between requests.
    pub fn answer_next<D: Device>(&mut self, device: &mut D, channel: Handle) -> Result<bool, Error> {
        let mut request = [0u8; 16];
        let length = match sys::channel_read(channel, &mut request, &mut [], 0) {
            Ok((length, _)) => length,
            Err(Error::ShouldWait | Error::TimedOut) => return Ok(false),
            // Too long for any request, or with handles: read it whole and refuse it, so it can't block the channel.
            Err(Error::BufferTooSmall) => {
                let mut bytes = alloc::vec![0u8; dross_abi::MSG_BYTES];
                let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
                let (_, got) = sys::channel_read(channel, &mut bytes, &mut handles, 0)?;
                handles[..got].iter().for_each(|&h| { let _ = sys::close(h); });
                sys::channel_write(channel, Answer::status(EINVAL).bytes(), &[])?;
                return Ok(true);
            }
            Err(error) => return Err(error),
        };
        let answer = self.answer(device, &request[..length]);
        self.send(channel, answer)?;
        Ok(true)
    }
    /// Answers the client on `channel` until init asks this run to stop (Ok: the caller quiesces its device, hands over
    /// what it keeps, and exits) or the channel fails. A request left unread at the stop stays queued for the next run.
    pub fn serve<D: Device>(&mut self, device: &mut D, channel: Handle, run: &Service) -> Result<(), Error> {
        self.serve_until(device, channel, run.stop_channel())
    }
    /// As `serve`, stopping at a message on `stop` as `Service::stop_requested` does: for a provider whose run serves
    /// several disks from threads of their own, which it stops itself when init asks.
    pub fn serve_until<D: Device>(&mut self, device: &mut D, channel: Handle, stop: Option<Handle>) -> Result<(), Error> {
        let wake = sys::notify_create()?;
        let result = (|| {
            sys::channel_bind(channel, wake, 1)?;
            if let Some(stop) = stop {
                sys::channel_bind(stop, wake, 2)?;
            }
            loop {
                if stop.is_some_and(crate::service::stop_message) {
                    return Ok(());
                }
                if !self.answer_next(device, channel)? {
                    sys::notify_wait(wake, FOREVER)?;
                }
            }
        })();
        let _ = sys::close(wake);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{boxed::Box, vec, vec::Vec};

    struct Ram {
        disk: Vec<u8>,
        present: bool,
        flushes: u32,
    }
    impl Device for Ram {
        fn geometry(&mut self) -> Result<Geometry, i64> {
            if self.present { Ok(Geometry { block_size: 512, blocks: (self.disk.len() / 512) as u64 }) } else { Err(-19) }
        }
        fn read(&mut self, lba: u64, window: &mut [u8]) -> i64 {
            let at = lba as usize * 512;
            window.copy_from_slice(&self.disk[at..at + window.len()]);
            0
        }
        fn write(&mut self, lba: u64, window: &[u8]) -> i64 {
            let at = lba as usize * 512;
            self.disk[at..at + window.len()].copy_from_slice(window);
            0
        }
        fn flush(&mut self) -> i64 {
            self.flushes += 1;
            0
        }
    }
    fn ram(blocks: usize) -> Ram {
        Ram { disk: vec![0; blocks * 512], present: true, flushes: 0 }
    }
    fn window(size: usize) -> Window {
        Window { memory: Handle(0), bytes: Box::leak(vec![0u8; size].into_boxed_slice()) }
    }
    fn io(op: u8, lba: u64, count: u32) -> Vec<u8> {
        let mut bytes = vec![op];
        bytes.extend_from_slice(&lba.to_le_bytes());
        bytes.extend_from_slice(&count.to_le_bytes());
        bytes
    }
    fn status(answer: Answer) -> i64 {
        i64::from_le_bytes(answer.bytes()[..8].try_into().unwrap())
    }
    fn info(answer: Answer) -> (u32, u64, bool) {
        let b = answer.bytes();
        assert_eq!((b.len(), status(answer)), (20, 0));
        (u32::from_le_bytes(b[8..12].try_into().unwrap()), u64::from_le_bytes(b[12..20].try_into().unwrap()), answer.window())
    }

    #[test]
    fn reset_round_trips_and_no_ordinary_reply_passes_for_it() {
        assert_eq!(reset_nonce(&reset_request(0x1234_5678_9abc)), Some(0x1234_5678_9abc));
        assert_eq!(reset_nonce(&[5]), None);
        assert_eq!(reset_nonce(&[4, 0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert!(is_reset_reply(&reset_reply(7), 7));
        assert!(!is_reset_reply(&reset_reply(7), 8), "another run's RESET");
        // GENERATION's reply is 16 bytes too: status 0, then the count.
        let mut generation = [0u8; 16];
        generation[8..].copy_from_slice(&7u64.to_le_bytes());
        assert!(!is_reset_reply(&generation, 7));
        assert!(!is_reset_reply(&(-22i64).to_le_bytes(), 7));
    }

    #[test]
    fn the_window_goes_with_the_first_info_and_what_is_written_reads_back() {
        let mut disk = ram(64);
        let mut server = Server::of_run(window(WINDOW), 1);
        assert_eq!(info(server.answer(&mut disk, &[INFO])), (512, 64, true));
        assert_eq!(info(server.answer(&mut disk, &[INFO])), (512, 64, false), "sent once");
        for (i, byte) in server.window.bytes[..1024].iter_mut().enumerate() {
            *byte = i as u8 ^ 0x5a;
        }
        let written = server.window.bytes[..1024].to_vec();
        assert_eq!(status(server.answer(&mut disk, &io(WRITE, 3, 2))), 0);
        assert_eq!(disk.disk[3 * 512..5 * 512], written[..]);
        assert!(disk.disk[..3 * 512].iter().chain(&disk.disk[5 * 512..]).all(|b| *b == 0));
        server.window.bytes.fill(0xff);
        assert_eq!(status(server.answer(&mut disk, &io(READ, 3, 2))), 0);
        assert_eq!(server.window.bytes[..1024], written[..]);
        assert_eq!(server.window.bytes[1024], 0xff, "only what was asked for");
        assert_eq!(status(server.answer(&mut disk, &[FLUSH])), 0);
        assert_eq!(disk.flushes, 1);
    }

    #[test]
    fn bad_requests_are_refused_and_touch_nothing() {
        let mut disk = ram(64);
        disk.disk.fill(7);
        let mut server = Server::resumed_of_run(window(WINDOW), 1, &HANDOFF_INFORMED);
        server.window.bytes.fill(9);
        for bad in [
            io(READ, 64, 1),
            io(WRITE, 63, 2),
            io(READ, 0, 0),
            io(WRITE, u64::MAX, 2),
            io(READ, 0, (WINDOW / 512 + 1) as u32),
            io(READ, 0, u32::MAX),
            vec![READ],
            vec![FLUSH, 0],
            vec![INFO, 0],
            vec![RESET, 0],
            vec![9],
            vec![],
        ] {
            assert_eq!(status(server.answer(&mut disk, &bad)), EINVAL, "{bad:?}");
        }
        assert!(disk.disk.iter().all(|b| *b == 7) && server.window.bytes.iter().all(|b| *b == 9));
        assert_eq!(disk.flushes, 0);
        assert_eq!(status(server.answer(&mut disk, &io(WRITE, 63, 1))), 0, "the last block is reachable");
    }

    #[test]
    fn a_fresh_window_is_stale_until_info_and_a_handed_over_one_is_not() {
        let mut disk = ram(64);
        disk.disk[512..1024].fill(3);
        // A run that made a new window: the client's is the last run's, so nothing moves through it.
        let mut fresh = Server::of_run(window(WINDOW), 2);
        fresh.window.bytes.fill(1);
        for request in [io(READ, 1, 1), io(WRITE, 1, 1), vec![FLUSH]] {
            assert_eq!(status(fresh.answer(&mut disk, &request)), ESTALE);
        }
        assert!(disk.disk[512..1024].iter().all(|b| *b == 3) && disk.flushes == 0);
        // Until INFO, everything but INFO and RESET is stale, malformed or not, GENERATION too: its number means this
        // run's window, which the client doesn't hold yet.
        assert_eq!(status(fresh.answer(&mut disk, &[9])), ESTALE);
        assert_eq!(status(fresh.answer(&mut disk, &[GENERATION])), ESTALE);
        assert!(info(fresh.answer(&mut disk, &[INFO])).2, "INFO carries the new window");
        assert_eq!(status(fresh.answer(&mut disk, &io(READ, 1, 1))), 0);
        assert!(fresh.window.bytes[..512].iter().all(|b| *b == 3));
        // A run that took the last run's window over serves at once and sends no window.
        let mut kept = Server::resumed_of_run(window(WINDOW), 2, &HANDOFF_INFORMED);
        assert_eq!(status(kept.answer(&mut disk, &io(READ, 1, 1))), 0);
        assert!(!info(kept.answer(&mut disk, &[INFO])).2);
    }

    #[test]
    fn generation_is_the_runs_and_changes_with_the_disk() {
        let mut disk = ram(8);
        let generation = |server: &mut Server, disk: &mut Ram| {
            let answer = server.answer(disk, &[GENERATION]);
            assert_eq!(status(answer), 0);
            u64::from_le_bytes(answer.bytes()[8..16].try_into().unwrap())
        };
        let mut first = Server::of_run(window(4096), 1);
        assert!(info(first.answer(&mut disk, &[INFO])).2);
        let mut second = Server::resumed_of_run(window(4096), 2, &HANDOFF_INFORMED);
        let one = generation(&mut first, &mut disk);
        assert_eq!(one, crate::service::generation(1, 1));
        let two = generation(&mut second, &mut disk);
        assert_eq!(two, 2 << 32 | 1);
        assert_ne!(one, two);
        second.disk_changed();
        assert_eq!(generation(&mut second, &mut disk), 2 << 32 | 2);
        // Within a run, a provider's own count can never reach the next run's numbers.
        assert!(generation(&mut second, &mut disk) > two && generation(&mut second, &mut disk) < 3 << 32);
    }

    #[test]
    fn reset_answers_with_the_nonce_and_the_next_info_carries_the_window_again() {
        let mut disk = ram(8);
        let mut server = Server::of_run(window(4096), 1);
        assert!(info(server.answer(&mut disk, &[INFO])).2);
        let answer = server.answer(&mut disk, &reset_request(0xfeed));
        assert!(is_reset_reply(answer.bytes(), 0xfeed) && !answer.window());
        assert_eq!(status(server.answer(&mut disk, &io(READ, 0, 1))), ESTALE, "the new client run hasn't asked INFO");
        assert!(info(server.answer(&mut disk, &[INFO])).2);
        assert_eq!(status(server.answer(&mut disk, &io(READ, 0, 1))), 0);
    }

    #[test]
    fn without_a_disk_info_and_transfers_say_so_and_the_window_waits() {
        let mut disk = ram(8);
        disk.present = false;
        let mut server = Server::of_run(window(4096), 1);
        let answer = server.answer(&mut disk, &[INFO]);
        assert_eq!((status(answer), answer.bytes().len(), answer.window()), (-19, 8, false));
        disk.present = true;
        assert!(info(server.answer(&mut disk, &[INFO])).2, "the window goes with the first INFO that succeeds");
        disk.present = false;
        assert_eq!(status(server.answer(&mut disk, &io(READ, 0, 1))), -19);
    }

    #[test]
    fn a_handoff_says_whether_the_client_held_the_window_and_only_then_is_it_served() {
        let mut disk = ram(64);
        disk.disk.fill(5);
        // Run 2 started after a crash with a fresh window; the client hasn't asked INFO when run 2 is stopped.
        let crashed = Server::of_run(window(WINDOW), 2);
        let state = crashed.handoff_state();
        // Run 3 takes that window over. The client's queued WRITE was meant for the run-1 window it still holds: it must
        // not reach the disk from this one.
        let mut next = Server::resumed_of_run(window(WINDOW), 3, &state);
        assert_eq!(status(next.answer(&mut disk, &io(WRITE, 0, 1))), ESTALE);
        assert_eq!(status(next.answer(&mut disk, &[GENERATION])), ESTALE);
        assert!(disk.disk.iter().all(|b| *b == 5));
        assert!(info(next.answer(&mut disk, &[INFO])).2, "INFO sends the window, which the client maps again");
        assert_eq!(status(next.answer(&mut disk, &io(WRITE, 0, 1))), 0);
        // A run whose client held its window hands it over held, and the next serves at once.
        let held = next.handoff_state();
        let mut after = Server::resumed_of_run(window(WINDOW), 4, &held);
        assert_eq!(status(after.answer(&mut disk, &io(READ, 0, 1))), 0);
        assert!(!info(after.answer(&mut disk, &[INFO])).2);
        // No state, or another kind: not held.
        for state in [&[][..], b"blkheld", b"blkheld2", b"xxxxxxxx"] {
            let mut unknown = Server::resumed_of_run(window(WINDOW), 4, state);
            assert_eq!(status(unknown.answer(&mut disk, &io(READ, 0, 1))), ESTALE, "{state:?}");
        }
    }

    #[test]
    fn a_window_smaller_than_a_request_refuses_it() {
        let mut disk = ram(64);
        let mut server = Server::resumed_of_run(window(4096), 1, &HANDOFF_INFORMED);
        assert_eq!(status(server.answer(&mut disk, &io(READ, 0, 8))), 0);
        assert_eq!(status(server.answer(&mut disk, &io(READ, 0, 9))), EINVAL);
    }
}
