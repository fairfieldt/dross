#!/usr/bin/env python3
"""Reflect the native window protocol's UTF-8 clipboard capability in LibWeb."""
from pathlib import Path


def replace(path, before, after):
    text = path.read_text()
    if after in text:
        return
    if text.count(before) != 1:
        raise ValueError(f'Clipboard overlay drifted: {path}')
    path.write_text(text.replace(before, after))


def install(source):
    clipboard = Path(source) / 'Libraries/LibWeb/Bindings/Rust/src/clipboard'
    replace(clipboard / 'clipboard.rs', '''fn not_allowed_error(message: &str) -> Exception {
    Exception::Dom("NotAllowedError", Utf16String::from_utf8(message))
}''', '''fn not_allowed_error(message: &str) -> Exception {
    Exception::Dom("NotAllowedError", Utf16String::from_utf8(message))
}

#[cfg(target_os = "dross")]
fn native_clipboard_size_error(bytes: usize) -> Option<Exception> {
    // Keep this in bytes: Oscar's window protocol carries at most 1 MiB UTF-8.
    (bytes > 1024 * 1024).then(|| {
        Exception::Dom(
            "QuotaExceededError",
            Utf16String::from_utf8("Clipboard text exceeds the 1 MiB limit"),
        )
    })
}''')
    replace(clipboard / 'clipboard_item.rs', '''        ["text/plain", "text/html", "image/png"]
            .iter()''', '''        // Oscar's ClipboardOffer is UTF-8 text, with no MIME attachments.
        #[cfg(target_os = "dross")]
        let supported_types = ["text/plain"];
        #[cfg(not(target_os = "dross"))]
        let supported_types = ["text/plain", "text/html", "image/png"];
        supported_types
            .iter()''')
    replace(clipboard / 'clipboard.rs', '''    let data_list = data;

    // 4. For each clipboardItem in dataList:''', '''    let data_list = data;

    // Validate the complete request before any platform write. Rejecting a
    // later item must not replace the native clipboard with an earlier item.
    #[cfg(target_os = "dross")]
    if data_list.data.len() > 1 {
        reject_promise_with_exception(
            vm,
            promise,
            Exception::Dom(
                "NotSupportedError",
                Utf16String::from_utf8("The native clipboard supports one text/plain item"),
            ),
        );
        return;
    }
    #[cfg(target_os = "dross")]
    for clipboard_item in &data_list.data {
        for representation in clipboard_item.representations(vm).values().iter() {
            if representation.is_custom || !ClipboardItem::supports_type(&representation.mime_type) {
                reject_promise_with_exception(
                    vm,
                    promise,
                    Exception::Dom(
                        "NotSupportedError",
                        Utf16String::from_utf8("The native clipboard supports only text/plain"),
                    ),
                );
                return;
            }
        }
    }

    // 4. For each clipboardItem in dataList:''')
    replace(clipboard / 'clipboard.rs', '''                    Exception::Dom(
                        "NotAllowedError",
                        Utf16String::from_utf8(&format!(
                            "Clipboard item type {} is not allowed",''', '''                    Exception::Dom(
                        if cfg!(target_os = "dross") { "NotSupportedError" } else { "NotAllowedError" },
                        Utf16String::from_utf8(&format!(
                            "Clipboard item type {} is not allowed",''')
    replace(clipboard / 'clipboard.rs', '''            // 3. Let cleanItem be an optionally sanitized copy of blob.
            let clean_item = blob.clone();''', '''            #[cfg(target_os = "dross")]
            {
                if let Some(error) = native_clipboard_size_error(blob.raw_bytes().len()) {
                    reject_promise_with_exception(vm, promise, error);
                    return;
                }
                // The upstream clipboard conversion forwards Blob bytes without
                // decoding them. Oscar accepts only well-formed UTF-8 text.
                if core::str::from_utf8(&blob.raw_bytes()).is_err() {
                    reject_promise_with_exception(
                        vm,
                        promise,
                        Exception::Dom("DataError", Utf16String::from_utf8("Clipboard text is not valid UTF-8")),
                    );
                    return;
                }
            }

            // 3. Let cleanItem be an optionally sanitized copy of blob.
            let clean_item = blob.clone();''')
    replace(clipboard / 'clipboard.rs', '''                    let data_as_bytes = String::from_utf16_lossy(&data.to_utf16()).into_bytes();
                    let text_blob = allocate(vm, |_| {''', '''                    let data_as_bytes = String::from_utf16_lossy(&data.to_utf16()).into_bytes();
                    #[cfg(target_os = "dross")]
                    if let Some(error) = native_clipboard_size_error(data_as_bytes.len()) {
                        with_temporary_execution_context(realm, || {
                            reject_promise_with_exception(vm, promise, error);
                        });
                        return;
                    }
                    let text_blob = allocate(vm, |_| {''')


if __name__ == '__main__':
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    install(parser.parse_args().source)
