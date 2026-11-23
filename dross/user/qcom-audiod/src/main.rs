// SPDX-License-Identifier: GPL-2.0-only
//! Muted SDM845 owner. A qualification client supplies PCM and has no device
//! handles. The existing boot guard owns recovery if an ADSP session is retained.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use dross_rt::{
    Error, Handle,
    abi::{adsp_playback as op, rights},
    bootstrap::Bootstrap,
    println, sys,
};
use qcom_audio::{adsp_apr::Fifo, playback::Playback};

mod broker;
#[cfg(feature = "vm-fixture")]
#[path = "../../../../driver/qcom-audio/tests/support/adsp_peer.rs"]
mod peer;
#[cfg(feature = "vm-fixture")]
mod vm;

dross_rt::main!(run);

fn run(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle);
    #[cfg(feature = "vm-fixture")]
    if let Ok(boot) = &boot {
        if boot.value_u64("vm") == Some(1) {
            return match vm::run(boot) {
                Ok(()) => 0,
                Err(error) => {
                    println!("qcom-audiod: simulated owner stopped ({error:?})");
                    1
                }
            };
        }
    }
    let result = boot.and_then(|boot| {
        let start = boot
            .handle("resource/qcom-adsp-start")
            .ok_or(Error::BadHandle)?;
        if call(start, op::RETAINED, 0, 0, 0)? != 0 {
            println!("qcom-audiod: retained ADSP session; reset required");
            return Ok(false);
        }
        play(&boot, start).map(|()| true)
    });
    match result {
        Ok(true) => {
            println!("qcom-audiod: PASS muted PCM rendered and APR closed; PAS/SMEM/DMA retained");
            0
        }
        Ok(false) => 2,
        Err(error) => {
            println!("qcom-audiod: stopped ({error:?})");
            1
        }
    }
}

fn play(boot: &Bootstrap, start: Handle) -> sys::Result<()> {
    let get = |name| boot.handle(name).ok_or(Error::BadHandle);
    let power = get("resource/qcom-adsp-power")?;
    let prepare = get("resource/qcom-adsp-prepare")?;
    let metadata = get("mdt")?;
    let loads = get("loads")?;
    let ufs_power = get("resource/qcom-ufs-power")?;
    let ufs_dma = get("resource/qcom-ufs-dma")?;
    let group = boot
        .value_u64("qcom-ufs-dma-group")
        .ok_or(Error::InvalidArgs)?;
    let admin = get("audio-admin")?;
    let (_provider, pcm) = broker::collect(admin, false)?;
    start_playback(
        ufs_power,
        ufs_dma,
        group,
        power,
        prepare,
        start,
        metadata,
        loads,
        &pcm,
        boot.value_u64("owner-loss") == Some(1),
    )
}

fn start_playback(
    ufs_power: Handle,
    ufs_dma: Handle,
    group: u64,
    power: Handle,
    prepare: Handle,
    start: Handle,
    metadata: Handle,
    loads: Handle,
    pcm: &[u8],
    owner_loss: bool,
) -> sys::Result<()> {
    // The same cold-boot qualification dependency as the historical tone
    // check. The owner installs the Apps/UFS domain with UFS otherwise idle.
    let _ufs_lease = sys::platform_power_acquire(ufs_power)?;
    let _ufs_domain = sys::raw(
        dross_rt::abi::sys::DMA_DOMAIN_CREATE,
        [ufs_dma.0 as u64, group, 0, 0, 0, 0],
    )?;
    let lease = sys::platform_power_acquire(power)?;
    let initialized = sys::adsp_prepare(prepare, lease, metadata)?;
    let running = sys::adsp_start(start, initialized, loads)?;
    let (sender, receiver) = sys::channel_create()?;
    let transfer = sys::channel_write(sender, &[], &[running]);
    sys::close(receiver)?;
    sys::close(sender)?;
    if transfer != Err(Error::AccessDenied) {
        return Err(Error::InvalidArgs);
    }
    let read_only = sys::dup(running, rights::READ)?;
    let denied = call(read_only, op::BEGIN, 0, 0, 0);
    sys::close(read_only)?;
    if denied != Err(Error::AccessDenied) {
        return Err(Error::InvalidArgs);
    }
    println!("qcom-audiod: read-only and transferable Running capabilities refused");
    let deadline = call(running, op::BEGIN, 0, 0, 0)?;
    let result = render(running, deadline, pcm, owner_loss);
    let finish = call(running, op::FINISH, 0, 0, 0);
    result.and(finish.map(|_| ()))
}

fn render(running: Handle, deadline: u64, pcm: &[u8], owner_loss: bool) -> sys::Result<()> {
    for (index, piece) in pcm.chunks(op::PCM_CHUNK_MAX as usize).enumerate() {
        call(
            running,
            op::PCM,
            piece.as_ptr() as u64,
            piece.len() as u64,
            index as u64 * op::PCM_CHUNK_MAX,
        )?;
    }
    let fifo = Lpass {
        running,
        capacity: None,
    };
    let mut playback =
        Playback::new(fifo, sys::clock() / 1000, deadline / 1000).map_err(native_error)?;
    let mut next_lookup = 0;
    for _ in 0..70_000 {
        let now = sys::clock();
        let fifo = playback.fifo_mut();
        if fifo.capacity.is_none() && now >= next_lookup {
            next_lookup = now.saturating_add(5_000_000);
            match call(running, op::RX_CAPACITY, 0, 0, 0) {
                Ok(n) => fifo.capacity = (n != 0).then_some(n as usize),
                Err(Error::Busy) => {}
                Err(e) => return Err(e),
            }
        }
        if playback.step(&mut (), now / 1000).map_err(native_error)? {
            println!(
                "qcom-audiod: {} WRITE_DONE, RENDERED_EOS and APR teardown",
                playback.writes_done()
            );
            return Ok(());
        }
        if owner_loss && playback.writes_done() == 1 {
            println!("qcom-audiod: owner exits after first WRITE_DONE, with DSP stream still open");
            sys::log_written();
            sys::exit(23);
        }
        let pause = now.saturating_add(200_000);
        for _ in 0..1024 {
            if sys::clock() >= pause {
                break;
            }
            sys::yield_now();
        }
    }
    Err(Error::TimedOut)
}

fn call(handle: Handle, op: u64, a: u64, b: u64, c: u64) -> sys::Result<u64> {
    sys::adsp_playback(handle, op, a, b, c)
}

struct Lpass {
    running: Handle,
    capacity: Option<usize>,
}

impl Lpass {
    fn call(&self, op: u64, a: u64, b: u64) -> qcom_audio::Result<u64> {
        call(self.running, op, a, b, 0).map_err(|err| match err {
            Error::Busy | Error::ShouldWait => qcom_audio::Error::Busy,
            Error::TimedOut => qcom_audio::Error::Timeout,
            _ => qcom_audio::Error::Poisoned,
        })
    }
}

impl Fifo<()> for Lpass {
    fn rx_capacity(&self) -> Option<usize> {
        self.capacity
    }

    fn available(&mut self, _: &mut ()) -> qcom_audio::Result<usize> {
        self.call(op::RX_AVAILABLE, 0, 0).map(|n| n as usize)
    }

    fn peek(&mut self, _: &mut (), count: usize) -> qcom_audio::Result<Vec<u8>> {
        if count as u64 > op::FRAME_MAX {
            return Err(qcom_audio::Error::Malformed);
        }
        let mut bytes = alloc::vec![0; count];
        self.call(op::RX_PEEK, bytes.as_mut_ptr() as u64, count as u64)?;
        Ok(bytes)
    }

    fn consume(&mut self, _: &mut (), count: usize) -> qcom_audio::Result<()> {
        self.call(op::RX_CONSUME, count as u64, 0).map(|_| ())
    }

    fn send(&mut self, _: &mut (), frame: &[u8]) -> qcom_audio::Result<()> {
        self.call(op::TX, frame.as_ptr() as u64, frame.len() as u64)
            .map(|_| ())
    }

    fn notify(&mut self, _: &mut ()) -> qcom_audio::Result<()> {
        self.call(op::TX_NOTIFY, 0, 0).map(|_| ())
    }

    fn kick(&mut self, _: &mut ()) -> qcom_audio::Result<()> {
        self.call(op::RX_KICK, 0, 0).map(|_| ())
    }
}

fn native_error(error: qcom_audio::Error) -> Error {
    match error {
        qcom_audio::Error::Busy => Error::Busy,
        qcom_audio::Error::Timeout => Error::TimedOut,
        qcom_audio::Error::Poisoned => Error::PeerClosed,
        _ => Error::InvalidArgs,
    }
}
