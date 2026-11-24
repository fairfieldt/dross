// SPDX-License-Identifier: BSD-2-Clause
#pragma once
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/LexicalPath.h>

namespace WebView::NativeDownloads {
bool is_destination(LexicalPath const&);
bool has_destination(LexicalPath const&);
ErrorOr<LexicalPath> temporary_destination(LexicalPath const&);
void cancel(LexicalPath const&);
void finish(LexicalPath const& destination, LexicalPath const& temporary,
    Function<bool()> still_active, Function<void(ErrorOr<void>)> completion);
}

// Consumes the chosen File capability on success and on failure.
extern "C" i64 ladybird_download_register(u32 owned_file_handle);
extern "C" void ladybird_download_cancel(u64 token);
