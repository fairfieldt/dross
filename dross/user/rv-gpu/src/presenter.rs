//! GPU owner worker. Only staging memory and page-range requests cross the
//! process boundary; device mappings, DMA pins and PCI authority stay here.
use super::*;
use oscar_desktop_native::present::{self, Request};

pub struct Presenter {
    channel: Handle,
    worker: Option<dross_rt::thread::JoinHandle>,
    cursor_channel: Option<Handle>,
    cursor_worker: Option<dross_rt::thread::JoinHandle>,
}
impl Presenter {
    /// A duplicate goes to the compositor; retain this endpoint so a client
    /// exit cannot trigger PCI teardown concurrently with USB configuration.
    pub fn client(&self) -> Handle {
        sys::dup(
            self.channel,
            dross_abi::rights::READ
                | dross_abi::rights::WRITE
                | dross_abi::rights::WAIT
                | dross_abi::rights::TRANSFER,
        )
        .unwrap()
    }
    /// The compositor's end of the cursor channel, when there is a cursor.
    pub fn cursor_client(&self) -> Option<Handle> {
        self.cursor_channel.map(|channel| {
            sys::dup(channel, dross_abi::rights::READ | dross_abi::rights::WRITE | dross_abi::rights::WAIT | dross_abi::rights::TRANSFER).unwrap()
        })
    }
    /// Call only after the compositor and USB controller have both stopped.
    pub fn stop(mut self) {
        // With the compositor gone this is the last sender, so the worker sees closure.
        if let Some(channel) = self.cursor_channel.take() {
            sys::close(channel).unwrap();
        }
        if let Some(worker) = self.cursor_worker.take() {
            worker.join().expect("cursor worker quiescence");
        }
        let mut bytes = [0; 8];
        present::encode(&Request::Stop, &mut bytes).unwrap();
        sys::channel_write(self.channel, &bytes, &[]).expect("present worker stop");
        self.worker
            .take()
            .unwrap()
            .join()
            .expect("present worker quiescence");
        sys::close(self.channel).unwrap();
    }
}
/// Moves the pointer on its own thread: rings and frames never hold it up. Only
/// the newest position queued matters, and a message out of range is ignored.
fn serve_cursor(mut owner: acceleration::CursorOwner, channel: Handle) {
    let mut bytes = [0; present::CURSOR_MESSAGE];
    let mut latest = None;
    loop {
        let deadline = if latest.is_some() { 0 } else { dross_rt::FOREVER };
        match sys::channel_read(channel, &mut bytes, &mut [], deadline) {
            Ok((n, 0)) => {
                if let Some(position) = present::decode_cursor(&bytes[..n]) {
                    latest = Some(position);
                }
            }
            Ok(_) => {}
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => {
                if let Some((shape, x, y)) = latest.take() {
                    if shape < oscar_desktop::server::CURSOR_SHAPES && x >= 0 && y >= 0 {
                        owner.cursor.set(shape, x, y);
                    }
                }
            }
            Err(_) => break,
        }
    }
    owner.cursor.stop();
    sys::close(channel).unwrap();
}
impl Framebuffer {
    /// Move this GPU's exclusive ownership to a worker after staging setup.
    pub fn serve_present(mut self) -> Presenter {
        assert!(self.staging.is_some());
        let (channel, server) = sys::channel_create().unwrap();
        let (cursor_channel, cursor_worker) = match self.acceleration.take_cursor() {
            Some(owner) => {
                let (client, reader) = sys::channel_create().unwrap();
                let worker = dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || serve_cursor(owner, reader))
                    .expect("cursor worker");
                (Some(client), Some(worker))
            }
            None => (None, None),
        };
        let worker = dross_rt::thread::spawn_joinable(dross_rt::thread::ANY_CPU, move || {
            let mut bytes = [0; present::MAX_REQUEST];
            let mut handles = [Handle(0); dross_abi::MSG_HANDLES];
            loop {
                let (n, nh) =
                    sys::channel_read(server, &mut bytes, &mut handles, dross_rt::FOREVER)
                        .expect("present owner request");
                for &handle in &handles[..nh] {
                    sys::close(handle).unwrap();
                }
                let request = if nh == 0 {
                    present::decode(&bytes[..n])
                } else {
                    Err(dross_rt::Error::InvalidArgs)
                };
                let status = match request {
                    Ok(Request::Stop) => break,
                    // This owner has one surface; flips belong to gpud.
                    Ok(Request::Flip { .. }) => -22,
                    Ok(Request::Present(ranges)) => {
                        // Validate the entire transaction before emitting any
                        // command; a client can address only its staging view.
                        if ranges
                            .iter()
                            .any(|r| (r.page as u64 + r.pages as u64) * 4096 > self.bytes())
                        {
                            -22
                        } else {
                            let mut status = 0;
                            for r in ranges {
                                let mut page = r.page;
                                let mut left = r.pages;
                                while left != 0 {
                                    let pages = left.min(256);
                                    if let Err(error) = self.acceleration.upload(
                                        page,
                                        pages,
                                        (32 << 20) + page as u64 * 4096,
                                    ) {
                                        status = error.0;
                                        self.dma_failed();
                                        break;
                                    }
                                    page += pages;
                                    left -= pages;
                                }
                                if status != 0 {
                                    break;
                                }
                            }
                            status
                        }
                    }
                    Err(_) => -22,
                };
                let mut response = [0; 8];
                response[..4].copy_from_slice(&present::MAGIC.to_le_bytes());
                response[4..].copy_from_slice(&status.to_le_bytes());
                sys::channel_write(server, &response, &[]).expect("present owner completion");
            }
            // Framebuffer's Drop drains the engine, disables BME and reclaims
            // pins. The supervisor joins us before closing bootstrap grants.
            drop(self);
            sys::close(server).unwrap();
        })
        .expect("GPU presentation worker");
        Presenter {
            channel,
            worker: Some(worker),
            cursor_channel,
            cursor_worker,
        }
    }
}
