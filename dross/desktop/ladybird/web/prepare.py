#!/usr/bin/env python3
"""Install native Web shared-memory ownership into an owned upstream copy."""
from pathlib import Path
import json
import importlib.util
HERE=Path(__file__).resolve().parent

def install(source):
    source=Path(source)
    # LibCompositing's Rust build generates the original KeyEvent codecs from
    # this schema. Keep it identical to the C++ copy patched by keyboard.patch.
    key_schema=source/'Libraries/LibWebCommon/Page/InputEvent.ipc'
    before='    bool native_editing_binding_resolved;\n'
    after=before+'    Optional<Utf16String> committed_text;\n'
    text=key_schema.read_text()
    if after not in text:
        if text.count(before)!=1:raise ValueError('native key text schema drifted')
        key_schema.write_text(text.replace(before,after))
    spec=importlib.util.spec_from_file_location('native_clipboard',HERE/'clipboard.py')
    clipboard=importlib.util.module_from_spec(spec);spec.loader.exec_module(clipboard)
    clipboard.install(source)
    content=source/'Libraries/LibWeb/ContentBlocker/Rust/Cargo.toml'
    content.write_text(content.read_text().replace('crate-type = ["staticlib"]','crate-type = ["staticlib", "rlib"]'))
    manifest=source/'Libraries/LibWeb/Rust/Cargo.toml'
    text=manifest.read_text()
    if 'ladybird-dross-platform' not in text:
        manifest.write_text(text+'\n[target.\'cfg(target_os = "dross")\'.dependencies]\nladybird-dross-platform = { path = '+json.dumps(str(HERE.parent/'runtime-js/platform'))+' }\n')
    manifest=source/'Libraries/LibWeb/Bindings/Rust/Cargo.toml'
    text=manifest.read_text()
    if 'ladybird-dross-platform' not in text:
        manifest.write_text(text+'\n[target.\'cfg(target_os = "dross")\'.dependencies]\nladybird-dross-platform = { path = '+json.dumps(str(HERE.parent/'runtime-js/platform'))+' }\n')
    conversions={
        'Libraries/LibWeb/Bindings/Rust/src/html/structured_serialize/transfer_record.rs': [
            ('    File(descriptor)', '    #[cfg(target_os = "dross")]\n    // SAFETY: The record transfers ownership of one native capability.\n    let descriptor = unsafe { ladybird_dross_platform::OwnedHandle::from_raw(raw) };\n    File(descriptor)'),
            ('let raw = descriptor.into_raw();', 'let raw = descriptor.into_raw();\n            #[cfg(target_os = "dross")]\n            let raw = descriptor.into_raw();'),
        ],
        'Libraries/LibWeb/Bindings/Rust/src/compositor_connection.rs': [
            ('    File(descriptor)', '    #[cfg(target_os = "dross")]\n    // SAFETY: C++ transfers ownership of one native memory capability.\n    let descriptor = unsafe { ladybird_dross_platform::OwnedHandle::from_raw(descriptor) };\n    File(descriptor)'),
        ],
    }
    for relative, replacements in conversions.items():
        path=source/relative;text=path.read_text()
        for before,after in replacements:
            if after not in text:
                if before not in text:raise ValueError('Web descriptor overlay drifted: '+relative)
                text=text.replace(before,after)
        path.write_text(text)
    paint=source/'Libraries/LibWeb/Rust/src/paint_stage.rs'
    text=paint.read_text()
    before='''        Some(Core_AnonymousBuffer {
            shared_memory: Some((size as u64, File(descriptor))),
        })'''
    after='''        #[cfg(target_os = "dross")]
        // SAFETY: C++ transfers one independently owned native memory capability.
        let descriptor = unsafe { ladybird_dross_platform::OwnedHandle::from_raw(buffer.descriptor) };
'''+before
    if after not in text:
        if text.count(before)!=1:raise ValueError('paint shared-buffer ownership overlay drifted')
        paint.write_text(text.replace(before,after))
if __name__=='__main__':
    import argparse
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('source',type=Path);a=p.parse_args();install(a.source)
