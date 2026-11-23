// SPDX-License-Identifier: GPL-2.0-only
//! The same owner, simulated GLINK and APR peer, and the real guest syscall
//! dispatcher with no Qualcomm grants.
use crate::peer::*;
use dross_rt::{Error, Handle, abi::adsp_playback as op, println, sys};
use qcom_audio::{Error as AudioError, adsp_glink::Edge, playback::Playback, playback_fence, tone};

pub fn check() -> sys::Result<()> {
    let mem = sys::mem_create(4096, 0)?;
    let call = |op, a, b, c| sys::adsp_playback(mem, op, a, b, c);
    assert_eq!(call(op::BEGIN, 0, 0, 0), Err(Error::WrongType));
    assert_eq!(call(op::RETAINED, 0, 0, 0), Err(Error::WrongType));
    assert_eq!(
        call(op::TX, 1, op::FRAME_MAX + 8, 0),
        Err(Error::InvalidArgs)
    );
    assert_eq!(
        call(op::PCM, 1, op::PCM_CHUNK_MAX + 4, 0),
        Err(Error::InvalidArgs)
    );
    assert_eq!(call(op::FINISH, 1, 0, 0), Err(Error::InvalidArgs));
    assert_eq!(
        sys::adsp_playback(Handle(0), op::BEGIN, 0, 0, 0),
        Err(Error::BadHandle)
    );
    assert_eq!(
        sys::raw(155, [mem.0 as u64, 0, 0, 0, 0, 0]),
        Err(Error::NotSupported)
    );
    sys::close(mem)?;
    println!("qcom-audio-check: PASS denied ADSP grants and retired syscall");

    simulate(None, 1, Ok(()));
    simulate(Some(0x0001_0dab), 1, Err(AudioError::Timeout));
    simulate(None, 0, Err(AudioError::Active));
    println!(
        "qcom-audio-check: PASS muted APR order, teardown after timeout and not-ready refusal"
    );
    Ok(())
}

fn simulate(silent: Option<u32>, state: u32, expected: qcom_audio::Result<()>) {
    let script = Script {
        foreign: true,
        others: 5,
        reply: Reply::State(state, 0),
        ..Script::default()
    };
    let mut dsp = Peer::new(script);
    let mut audio = AudioDsp {
        write_us: 100_000,
        eos_us: 100_000,
        ..AudioDsp::default()
    };
    audio.silent.extend(silent);
    dsp.audio = Some(audio);
    let mut world = world(&script);
    let mut edge = Edge::new(DESC, TX).unwrap();
    edge.activate(&mut world).unwrap();
    edge.attach_rx(RX, script.rx_bytes).unwrap();
    let mut owner = Playback::new(edge, 0, 6_500_000).unwrap();
    let mut result = Err(AudioError::Timeout);
    for now in (0..6_500_000).step_by(STEP_US as usize) {
        for frame in pending_host_frames(&mut dsp, &mut world) {
            assert!(
                playback_fence::allows(&frame),
                "outbound fence rejected {frame:02x?}"
            );
        }
        dsp.run(&mut world, now);
        match owner.step(&mut world, now) {
            Ok(false) => {}
            Ok(true) => {
                result = Ok(());
                break;
            }
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    assert_eq!(result, expected);
    let requests = &dsp.audio.as_ref().unwrap().requests;
    if state == 0 {
        assert!(requests.is_empty());
        return;
    }
    let head = [
        0x100f3, 0x100ef, 0x100e5, 0x10d92, 0x10db3, 0x10326, 0x10325, 0x10d98, 0x10daa,
    ];
    let tail = [0x10bcd, 0x10d94, 0x10327, 0x100e6, 0x100f3];
    let mut order = alloc::vec::Vec::from(head);
    order.extend(core::iter::repeat_n(
        0x10dab,
        if silent.is_some() { 1 } else { tone::PERIODS },
    ));
    if silent.is_none() {
        order.push(0x10bdb);
    }
    order.extend(tail);
    assert!(requests.iter().map(|r| word(r, 16)).eq(order));
}

fn pending_host_frames(dsp: &mut Peer, world: &mut World) -> alloc::vec::Vec<alloc::vec::Vec<u8>> {
    let tail = world.words[DESC / 4];
    let frames = dsp.host_frames(world);
    world.words[DESC / 4] = tail;
    frames
}
