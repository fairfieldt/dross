//! In-process trusted Mesa adapter. GPU admission requires actual PAS/SQE/CP
//! initialization plus a fresh owned write/fence/readback, every boot.
use crate::native;
use adreno630::{core as gpu, firmware, gmu, power};
use dross_abi::vm;
use dross_rt::{bootstrap::Bootstrap, println, sys};
use qcom_platform::{cmd_db::Database, native::CommandDbMapping};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

// Finite first-frame budget inside the actual 2MiB NC pool, which also retains
// HFI/ring/SQE/PAS control memory. No WB memory is advertised as coherent.
pub const CLIENT_BYTES: u64 = native::CLIENT_IOVA_BYTES;
pub const CLIENT_IOVA: u64 = native::CLIENT_IOVA_START;
struct Session {
    owner: gmu::Owner<native::Native>,
    ready: gpu::Ready,
    receipt: u32,
    chip_id: u64,
}
static SESSION: Mutex<Option<Session>> = Mutex::new(None);
static INITIALIZING: AtomicBool = AtomicBool::new(false);
/// Run once when the owner parks, before it holds: the window server hands its window back to the session there.
static ON_PARK: Mutex<Option<fn()>> = Mutex::new(None);
/// What to do, once, if the GPU owner has to hold its custody: the caller is told it failed while the GPU stays held.
pub fn on_park(f: fn()) {
    if let Ok(mut slot) = ON_PARK.lock() {
        *slot = Some(f);
    }
}
fn park(phase: &str, error: impl core::fmt::Debug) -> ! {
    println!(
        "adreno630: native Turnip {phase} uncertain {error:?}; custody held until finite recovery"
    );
    if let Some(f) = ON_PARK.lock().ok().and_then(|mut slot| slot.take()) {
        f();
    }
    loop {
        sys::yield_now();
    }
}
fn module(b: &Bootstrap, name: &str, size_name: &str, exact: u64) -> Result<&'static [u8], String> {
    let h = b.handle(name).ok_or_else(|| format!("missing {name}"))?;
    let bytes = b
        .value_u64(size_name)
        .ok_or_else(|| format!("missing {size_name}"))?;
    let extent = sys::mem_size(h).map_err(|e| format!("{name} extent {e:?}"))?;
    if bytes != exact || bytes > extent {
        return Err(format!("incorrect {name} extent"));
    }
    let at =
        sys::vm_map(h, 0, extent, 0, vm::READ).map_err(|e| format!("{name} read mapping {e:?}"))?;
    // Process mapping owns/pins the immutable module backing through reset.
    Ok(unsafe { core::slice::from_raw_parts(at as *const u8, bytes as usize) })
}
pub fn initialize(b: &Bootstrap) -> Result<(), String> {
    if INITIALIZING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("native GPU owner already initialized or retained".into());
    }
    dross_c_runtime::link();
    let image = module(b, "gmu", "gmu-bytes", 32768)?;
    firmware::gmu(image).map_err(|e| format!("GMU input {e:?}"))?;
    let sqe = module(b, "sqe", "sqe-bytes", 32136)?;
    let sqe = firmware::sqe(sqe).map_err(|e| format!("SQE input {e:?}"))?;
    let snapshot = CommandDbMapping::map(b).map_err(|e| format!("cmd-db {e:?}"))?;
    let db = Database::parse(snapshot.bytes()).map_err(|e| format!("cmd-db {e:?}"))?;
    let plan = power::Plan::prepare(&db).map_err(|e| format!("GPU power dependencies {e:?}"))?;
    let settings = plan.settings();
    let chip_id = b
        .value_u64("qcom-adreno-chip-id")
        .ok_or("missing kernel GPU chip-id")?;
    let config = power::config(
        &settings,
        u32::try_from(chip_id).map_err(|_| "chip-id width")?,
    )
    .map_err(|e| format!("GPU revision {e:?}"))?;
    let mut adapter = native::Native::map(b).map_err(|e| format!("GPU grants {e:?}"))?;
    adapter
        .enable_cp(b)
        .map_err(|e| format!("GPU DMA/ZAP authority {e:?}"))?;
    let mut owner = gmu::Owner::new(adapter);
    if let Err(error) = owner.start(image, &config) {
        park("GMU start", error);
    }
    let mut ready = match gpu::bootstrap(&mut owner, &sqe) {
        Ok(r) => r,
        Err(e) => park("CP bootstrap", e),
    };
    let destination = match owner.with_gpu_hold(|io| io.cp_destination()) {
        Ok(d) => d,
        Err(e) => park("CP destination", e),
    };
    if let Err(error) = gpu::memory_write(
        &mut owner,
        &mut ready,
        destination,
        &[0xa630cafe, 0x12345678, 0xfacebeef, 0x06030001],
    ) {
        park("CP write/fence/readback", error);
    }
    let mut slot = SESSION.lock().unwrap();
    if slot.is_some() {
        park("owner publication", "duplicate native owner publication");
    }
    *slot = Some(Session {
        owner,
        ready,
        receipt: 0,
        chip_id,
    });
    println!("adreno630: actual CP write/fence/readback passed; native Turnip owner admitted");
    Ok(())
}
/// Drain/halt CP after Mesa destroys its objects, then use the physically
/// qualified GMU slumber/reset sequence. Uncertainty retains the live session.
pub fn shutdown() {
    let mut slot = SESSION.lock().unwrap();
    let Some(s) = slot.as_mut() else {
        return;
    };
    if let Err(error) = gpu::halt(&mut s.owner, &mut s.ready) {
        park("CP halt", error);
    }
    if let Err(error) = s.owner.stop() {
        park("GMU stop", error);
    }
    println!("adreno630: native Turnip CP halted and GMU slumber/reset proven");
}
fn session<T>(f: impl FnOnce(&mut Session) -> Result<T, i32>) -> Result<T, i32> {
    let mut slot = SESSION.lock().map_err(|_| -19)?;
    let s = slot.as_mut().ok_or(-19)?;
    if s.owner.state() != gmu::State::Ready {
        return Err(-19);
    }
    f(s)
}
#[repr(C)]
pub struct Info {
    chip_id: u64,
    gmem_base: u64,
    heap_bytes: u64,
    va_start: u64,
    va_bytes: u64,
    gpu_id: u32,
    gmem_bytes: u32,
}
#[repr(C)]
pub struct Bo {
    bytes: u64,
    iova: u64,
    cpu: u64,
    id: u32,
    reserved: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Ib {
    bo: u32,
    offset: u32,
    words: u32,
    reserved: u32,
}
const _: () = {
    assert!(core::mem::size_of::<Info>() == 48);
    assert!(core::mem::size_of::<Bo>() == 32);
    assert!(core::mem::size_of::<Ib>() == 16);
};
#[unsafe(no_mangle)]
pub extern "C" fn dross_adreno_status() -> i32 {
    session(|_| Ok(())).map_or_else(|e| e, |_| 0)
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_adreno_now_ns() -> u64 {
    sys::clock()
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_adreno_query(out: *mut Info) -> i32 {
    if out.is_null() {
        return -14;
    }
    session(|s| {
        unsafe {
            out.write(Info {
                chip_id: s.chip_id,
                gmem_base: 0x100000,
                heap_bytes: CLIENT_BYTES,
                va_start: CLIENT_IOVA,
                va_bytes: CLIENT_BYTES,
                gpu_id: 630,
                gmem_bytes: 0x100000,
            })
        };
        Ok(())
    })
    .map_or_else(|e| e, |_| 0)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_adreno_bo_alloc(bytes: u64, readonly: u32, out: *mut Bo) -> i32 {
    if out.is_null() || readonly > 1 || bytes == 0 || bytes > CLIENT_BYTES {
        return -22;
    }
    session(|s| {
        let b = s
            .owner
            .with_gpu_hold(|io| io.client_allocate(bytes, readonly != 0))
            .map_err(|e| {
                println!(
                    "adreno630: native BO allocation bytes={bytes} readonly={readonly} failed {e:?}"
                );
                -19
            })?;
        unsafe {
            out.write(Bo {
                bytes: b.bytes,
                iova: b.iova,
                cpu: b.cpu,
                id: b.id,
                reserved: 0,
            })
        };
        Ok(())
    })
    .map_or_else(|e| e, |_| 0)
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_adreno_bo_retire(id: u32) -> i32 {
    session(|s| {
        let result = s.owner.with_gpu_hold(|io| io.client_retire(id));
        println!(
            "ADRENO BO retire id={id} result={result:?} owner={:?}",
            s.owner.state()
        );
        result.map_err(|_| -19)
    })
    .map_or_else(|e| e, |_| 0)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_adreno_submit(input: *const Ib, count: u32, out: *mut u32) -> i32 {
    if input.is_null() || out.is_null() || count == 0 || count > 32 {
        return -22;
    }
    let input = unsafe { core::slice::from_raw_parts(input, count as usize) };
    if input.iter().any(|ib| ib.reserved != 0) {
        return -22;
    }
    session(|s| {
        let next = s.receipt.checked_add(1).ok_or(-75)?;
        let mut entries = Vec::new();
        entries.try_reserve_exact(count as usize).map_err(|_| -12)?;
        s.owner
            .with_gpu_hold(|io| {
                for ib in input {
                    entries.push(gpu::Indirect {
                        source: io.client_source(ib.bo)?,
                        offset: u64::from(ib.offset),
                        words: ib.words,
                    });
                }
                Ok::<_, gpu::Error>(())
            })
            .map_err(|error| {
                println!(
                    "adreno630: native IB source admission failed {error:?}; owner={:?}",
                    s.owner.state()
                );
                -19
            })?;
        // Caller is the trusted TU generator; the session retains every live
        // mapped BO and serializes submission/retirement through SESSION.
        unsafe { gpu::submit_indirect(&mut s.owner, &mut s.ready, &entries) }.map_err(|error| {
            println!("adreno630: native IB/fence failed {error:?}; owner quarantined");
            -19
        })?;
        s.receipt = next;
        unsafe { out.write(next) };
        Ok(())
    })
    .map_or_else(|e| e, |_| 0)
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_adreno_wait(receipt: u32, _timeout: u64) -> i32 {
    // Receipts are published only after synchronous real fence completion;
    // earlier receipts denote actual completed jobs, not queued work.
    session(|s| {
        if receipt != 0 && receipt <= s.receipt {
            Ok(())
        } else {
            Err(-22)
        }
    })
    .map_or_else(|e| e, |_| 0)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_adreno_timestamp(out: *mut u64) -> i32 {
    if out.is_null() {
        return -14;
    }
    session(|s| {
        let value = gpu::timestamp(&mut s.owner, &s.ready).map_err(|error| {
            println!(
                "adreno630: native timestamp failed {error:?}; owner={:?}",
                s.owner.state()
            );
            -19
        })?;
        unsafe { out.write(value) };
        Ok(())
    })
    .map_or_else(|e| e, |_| 0)
}
