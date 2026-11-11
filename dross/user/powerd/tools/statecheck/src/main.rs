//! Native status-only client. No SMC, control, hardware or suspend capability.
#![no_std]
#![no_main]
extern crate alloc;
use dross_abi::{rights, sys as number};
use dross_rt::{
    Handle,
    bootstrap::Bootstrap,
    deadline::{Deadline, Duration},
    owned::{self, Message, OwnedHandle, Untyped},
    println, sys,
};
use power_statecheck::{Generations, OBSERVATION_NS, Operation, Reply};
use powerd::{
    battery::{self, Snapshot},
    wire,
};
dross_rt::main!(main);

fn rpc(channel: &OwnedHandle<Untyped>, op: Operation, id: u64) -> Result<Reply, ()> {
    let deadline = sys::after_ms(1500);
    let bytes = wire::request(op.ordinal(), id, deadline).ok_or(())?;
    owned::try_send(
        channel.as_handle(),
        Message::try_from_bytes(&bytes).map_err(|_| ())?,
    )
    .map_err(|e| {
        println!("power-statecheck: send failed {:?}", e.error);
    })?;
    let reply =
        owned::receive(channel.as_handle(), Deadline::at_monotonic_ns(deadline)).map_err(|e| {
            println!("power-statecheck: receive failed {e:?}");
        })?;
    // Message owns/closes every unexpected attachment on every return path.
    power_statecheck::parse(reply.bytes(), reply.handle_count(), op, id, sys::clock()).map_err(
        |e| {
            println!("power-statecheck: rejected reply {e:?}");
        },
    )
}
fn snapshot(s: Snapshot, now: u64) {
    println!(
        "power-statecheck: generation={} valid={:#x} flags={:#x} started_ns={} finished_ns={} observed_ns={} oldest_age_ns={} window_ns={}",
        s.generation,
        s.valid,
        s.flags,
        s.started_ns,
        s.finished_ns,
        now,
        now - s.started_ns,
        s.finished_ns - s.started_ns
    );
    println!(
        "power-statecheck: capacity_percent={:?} voltage_mv={:?} current_ma={:?} temperature_mc={:?}",
        (s.valid & battery::CAPACITY != 0).then_some(s.capacity_percent),
        (s.valid & battery::VOLTAGE != 0).then_some(s.voltage_mv),
        (s.valid & battery::CURRENT != 0).then_some(s.current_ma),
        (s.valid & battery::TEMPERATURE != 0).then_some(s.temperature_mc)
    );
    println!(
        "power-statecheck: full_charge_mah={:?} design_charge_mah={:?} charger_present={:?} charger_capable={:?} system_charging={:?} system_full={:?} adapter_online={:?}",
        (s.valid & battery::FULL_CHARGE != 0).then_some(s.full_charge_mah),
        (s.valid & battery::DESIGN_CHARGE != 0).then_some(s.design_charge_mah),
        (s.valid & battery::CHARGER_PRESENT != 0)
            .then_some(s.flags & battery::CHARGER_PRESENT != 0),
        (s.valid & battery::CHARGER_CAPABLE != 0)
            .then_some(s.flags & battery::CHARGER_CAPABLE != 0),
        (s.valid & battery::SYSTEM_CHARGING != 0)
            .then_some(s.flags & battery::SYSTEM_CHARGING != 0),
        (s.valid & battery::SYSTEM_FULL != 0).then_some(s.flags & battery::SYSTEM_FULL != 0),
        (s.valid & battery::ADAPTER_ONLINE != 0).then_some(s.flags & battery::ADAPTER_ONLINE != 0)
    );
}
fn main(boot: Handle) -> i32 {
    // SAFETY: runtime passes unique ownership; the received endpoint remains
    // untyped and every operation is checked by the kernel.
    let boot: OwnedHandle = unsafe { OwnedHandle::from_raw(boot) };
    let mut seed =
        match owned::receive(boot.as_handle(), Deadline::from_now(Duration::from_secs(2))) {
            Ok(v) => v,
            Err(e) => {
                println!("power-statecheck: bootstrap failed {e:?}");
                return 3;
            }
        };
    if seed.handle_count() != 1 {
        println!("power-statecheck: expected status capability only");
        return 3;
    }
    let parsed = Bootstrap::parse(seed.bytes(), &[Handle(0)]);
    if parsed.handles.len() != 1 || parsed.handles[0].0 != "status" {
        println!("power-statecheck: unexpected bootstrap capability");
        return 3;
    }
    let status = seed.take_handle(0).unwrap();
    drop(seed);
    drop(boot);
    let mut info = [0u64; 6];
    if sys::raw(
        number::OBJECT_INFO,
        [
            status.as_handle().as_raw().0 as u64,
            info.as_mut_ptr() as u64,
            0,
            0,
            0,
            0,
        ],
    )
    .is_err()
        || info[0] != 2
        || info[1] & ((rights::READ | rights::WRITE | rights::WAIT) as u64)
            != (rights::READ | rights::WRITE | rights::WAIT) as u64
    {
        println!("power-statecheck: invalid status channel type/rights");
        return 3;
    }
    println!("power-statecheck: status-only channel type=2; Describe/State only");
    let start = sys::clock();
    let Some(limit) = start.checked_add(OBSERVATION_NS) else {
        return 3;
    };
    match rpc(&status, Operation::Describe, 1) {
        Ok(Reply::Description {
            potential_fields,
            operations,
            platform,
        }) => println!(
            "power-statecheck: describe fields={potential_fields:#x} operations={operations:#x} platform={platform}"
        ),
        _ => return 3,
    }
    let mut seen = Generations::default();
    let mut id = 2;
    let mut unavailable = 0;
    while sys::clock() < limit {
        match rpc(&status, Operation::State, id) {
            Ok(Reply::State(value)) => {
                let now = sys::clock();
                match seen.observe(value, now) {
                    Ok(true) => snapshot(value, now),
                    Ok(false) => (),
                    Err(e) => {
                        println!("power-statecheck: sample rejected {e:?}");
                        return 3;
                    }
                }
                if seen.count() >= 2 {
                    println!(
                        "power-statecheck: PASS actual status replies, two fresh generations; no accuracy or sleep claim"
                    );
                    return 0;
                }
            }
            Ok(Reply::Unavailable(code)) => {
                unavailable += 1;
                if unavailable == 1 {
                    println!("power-statecheck: state unavailable status={code}");
                }
            }
            _ => return 3,
        }
        id += 1;
        dross_rt::thread::sleep(Duration::from_millis(500));
    }
    println!(
        "power-statecheck: UNAVAILABLE deadline generations={} unavailable_replies={unavailable}; no fallback measurement",
        seen.count()
    );
    2
}
