// From m2/mic 2ef04ea6 dross/kernel/src/platform/aarch64/aop.rs: the AOP capsule grant (no DUPLICATE).
fn grant(text: &mut String, handles: &mut Vec<Entry>, consumer: ChannelEnd) {
    text.push_str("@hardware/apple-aop\n");
    handles.push(Entry::with_rights(
        Object::Channel(consumer),
        rights::READ | rights::WAIT | rights::TRANSFER,
    ));
}
