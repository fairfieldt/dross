use std::collections::BTreeMap;

#[test]
fn native_syscall_numbers_are_unique() {
    // Read every declaration, including additions before the older ordered block.
    // The test must not maintain a second syscall list that can omit a new call.
    let source = include_str!("../src/lib.rs");
    let body = source.split_once("pub mod sys {").unwrap().1.split_once("\n}").unwrap().0;
    let mut numbers = BTreeMap::new();
    for line in body.lines() {
        let normalized: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        let Some(declaration) = normalized.strip_prefix("pubconst") else { continue };
        let (name, value) = declaration.split_once(":u64=").expect("numeric syscall declaration");
        let number = value.strip_suffix(';').unwrap().parse::<u64>().expect("literal syscall number");
        assert_eq!(numbers.insert(number, name.to_owned()), None, "duplicate syscall {number}: {name}");
    }
    assert_eq!(numbers.get(&dross_abi::sys::VM_CONTROL), Some(&"VM_CONTROL".to_owned()));
    assert_eq!(numbers.get(&dross_abi::sys::THREAD_STACK_BOUNDS), Some(&"THREAD_STACK_BOUNDS".to_owned()));
    // Old phone binaries must never reach a different operation with a retired number.
    for retired in [145, 146, 155] {
        assert!(!numbers.contains_key(&retired), "retired syscall {retired} was reassigned");
    }
}

#[test]
fn boundary_syscall_numbers_stay_fixed() {
    use dross_abi::sys;
    assert_eq!([sys::ADSP_PLAYBACK, sys::LOG_READ_RECORD, sys::BT_UART_CONTROL, sys::QCOM_KEY_WAIT],
               [164, 165, 166, 167]);
    assert_eq!([sys::UART_ATTACH, sys::UART_LINE, sys::UART_SEND, sys::UART_RECV], [137, 138, 139, 140]);
    assert_eq!(sys::SUPERVISOR_BORROW, 168);
    // The toolkit's launch (shared toolkit, port/vaio-shared-toolkit).
    assert_eq!(sys::SPAWN_NATIVE, 171);
    assert_eq!(sys::LOG_READ, 90);
}

#[test]
fn m2_existing_and_native_runtime_numbers_stay_fixed() {
    use dross_abi::sys;
    assert_eq!([sys::DEVICE_TRANSLATION_INVALIDATE, sys::DEVICE_TIMESTAMP,
                sys::AUDIO_CUTOFF, sys::SIO_ADMAC_DENY], [115, 116, 117, 118]);
    assert_eq!([sys::VM_CONTROL, sys::THREAD_STACK_BOUNDS,
                sys::SPAWN_NATIVE_SUPERVISED], [119, 120, 121]);
    // Bluetooth's crash release on the Wi-Fi link: 156 collided with PROCESS_ACCOUNT, which the kernel matched first.
    assert_eq!([sys::PROCESS_ACCOUNT, sys::PCIE_DEPENDENT], [156, 159]);
    // The phone's remote-processor primitives (5.3) took 160 and 161 on phone/kernel-drivers; integration's
    // SYSTEM_THREADS landed on 160 first, so they are 162 and 163 from the merge into phone/wifi-wlfw.
    assert_eq!([sys::SECURE_FIRMWARE, sys::QCOM_IPC], [162, 163]);
    assert_eq!(sys::SYSTEM_THREADS, 160);
}
