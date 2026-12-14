//! SECURE_FIRMWARE and QCOM_IPC (abi 160, 161): operand checks and handle outputs. The operations are
//! `board::qcom_secure_firmware`'s.
use super::{IncomingHandles, copy_in};
use crate::{
    board::qcom_secure_firmware as backend,
    object::{Entry, Object, get_obj},
    process::Process,
};
use alloc::sync::Arc;
use dross_abi::{Error, rights, secure_firmware as sf};

fn handle(value: u64) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::BadHandle)
}

/// How many handles an operation hands out, for the dispatcher's output reservation.
pub(super) fn outputs(n: u64, operation: u64) -> usize {
    match (n, operation) {
        (dross_abi::sys::SECURE_FIRMWARE, sf::OPEN | sf::SHARE | sf::REGISTERS | sf::INTERRUPT) => 1,
        (dross_abi::sys::QCOM_IPC, sf::ipc::WINDOW | sf::ipc::INTERRUPT) => 1,
        _ => 0,
    }
}

const GRANTED: u32 = rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER | rights::DUPLICATE;

pub(super) fn secure_firmware(p: &Arc<Process>, incoming: &mut IncomingHandles, a: [u64; 6]) -> Result<u64, Error> {
    let operation = a[1];
    // Fossil Gen 6 (hoki) scoped PAS operations (ADSP=1, Modem=4, WCNSS=6) on fixed no-map regions.
    if a[4..].iter().all(|&n| n == 0) {
        let is_hoki_pas = {
            let table = p.handles.lock();
            table.get(handle(a[0])?).ok().is_some_and(|e| {
                e.rights & rights::WRITE != 0
                    && matches!(
                        &e.object,
                        Object::Resource(r)
                            if r.kind == crate::resource::Kind::SecureFirmware
                                && r.base == crate::board::qcom_hoki::HOKI_ADSP_PAS_SCOPE
                    )
            })
        };
        if is_hoki_pas {
            let pas_id = if a[2] == 0 { 1 } else { a[2] };
            return crate::board::qcom_hoki::pas_op(pas_id, operation, a[3]);
        }
    }
    // WLAN's two operations, on its resource rather than a session (dross_abi::secure_firmware::WLAN).
    if matches!(operation, sf::WLAN_POWER | sf::WLAN_ASSIGN) {
        if a[5] != 0 {
            return Err(Error::InvalidArgs);
        }
        let authority = get_obj!(p.handles.lock(), handle(a[0])?, Resource, rights::WRITE)?;
        authority.check(crate::resource::Kind::SecureFirmware, sf::WLAN, 1)?;
        return crate::board::qcom_wlan::operation(operation, [a[2], a[3], a[4]]);
    }
    if operation == sf::OPEN {
        if a[3..].iter().any(|&n| n != 0) {
            return Err(Error::InvalidArgs);
        }
        let authority = get_obj!(p.handles.lock(), handle(a[0])?, Resource, rights::WRITE)?;
        let session = backend::open(p, &authority, a[2])?;
        return incoming.one(Entry::new(Object::SecureFirmware(session)));
    }
    let need = if matches!(operation, sf::ADDRESS | sf::STATE) { rights::READ } else { rights::WRITE };
    let session = get_obj!(p.handles.lock(), handle(a[0])?, SecureFirmware, need)?;
    let unused = |from: usize| if a[from..].iter().any(|&n| n != 0) { Err(Error::InvalidArgs) } else { Ok(()) };
    match operation {
        sf::POWER => unused(3).and_then(|_| session.power(p, a[2])),
        sf::RESET => unused(3).and_then(|_| session.reset(p, a[2])),
        sf::CONFIRM => unused(2).and_then(|_| session.confirm()),
        sf::ASSIGN => unused(4).and_then(|_| session.assign(a[2], a[3])),
        sf::STAGE => {
            if a[4] == 0 || a[4] > 1 << 20 {
                return Err(Error::InvalidArgs);
            }
            let bytes = copy_in(p, a[3], a[4])?;
            session.stage(a[2], a[5], &bytes)
        }
        sf::ZERO => unused(5).and_then(|_| session.zero(a[2], a[3], a[4])),
        sf::ADDRESS => unused(3).and_then(|_| session.address(a[2])),
        sf::STATE => unused(2).map(|_| session.state()),
        sf::SHARE => {
            unused(2)?;
            let memory = session.share()?;
            incoming.one(Entry::with_rights(Object::Memory(memory), GRANTED))
        }
        sf::REGISTERS => {
            unused(3)?;
            let memory = session.registers(a[2])?;
            incoming.one(Entry::with_rights(Object::Memory(Arc::new(memory)), GRANTED))
        }
        sf::INTERRUPT => {
            unused(2)?;
            let irq = session.interrupt();
            incoming.one(Entry::with_rights(Object::Resource(Arc::new(irq)), rights::WRITE | rights::TRANSFER | rights::DUPLICATE))
        }
        _ => Err(Error::InvalidArgs),
    }
}

pub(super) fn qcom_ipc(p: &Arc<Process>, incoming: &mut IncomingHandles, a: [u64; 6]) -> Result<u64, Error> {
    if a[3..].iter().any(|&n| n != 0) {
        return Err(Error::InvalidArgs);
    }
    let authority = get_obj!(p.handles.lock(), handle(a[0])?, Resource, rights::WRITE)?;
    backend::ipc_check(&authority)?;
    match a[1] {
        sf::ipc::RING => backend::ring(a[2]),
        sf::ipc::ALLOCATE => backend::allocate(a[2]),
        sf::ipc::WINDOW => {
            let (memory, writable) = backend::window(a[2])?;
            let r = rights::READ | rights::MAP | rights::TRANSFER | rights::DUPLICATE | if writable { rights::WRITE } else { 0 };
            incoming.one(Entry::with_rights(Object::Memory(Arc::new(memory)), r))
        }
        sf::ipc::INTERRUPT => {
            if a[2] != 0 {
                return Err(Error::InvalidArgs);
            }
            let irq = backend::ipc_interrupt();
            incoming.one(Entry::with_rights(Object::Resource(Arc::new(irq)), rights::WRITE | rights::TRANSFER | rights::DUPLICATE))
        }
        _ => Err(Error::InvalidArgs),
    }
}
