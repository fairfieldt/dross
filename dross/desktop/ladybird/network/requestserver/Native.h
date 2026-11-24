#pragma once
#include <AK/Error.h>
#include <AK/Span.h>
#include <LibCore/native.h>
#include <LibTLS/native-network.h>
#include <curl/curl.h>
namespace RequestServer {
inline CURLcode native_configure_ca(CURL* curl)
{
    uint8_t const* bytes = nullptr;
    auto size = ladybird_dross_ca_roots(&bytes);
    if (!size)
        return CURLE_OK;
    curl_blob blob { const_cast<uint8_t*>(bytes), size, CURL_BLOB_NOCOPY };
    return curl_easy_setopt(curl, CURLOPT_CAINFO_BLOB, &blob);
}

inline ErrorOr<void> native_close(int handle)
{
    auto result = ladybird_dross_handle_close(static_cast<u32>(handle));
    if (result < 0)
        return Error::from_errno(-result);
    return {};
}
inline ErrorOr<int> native_duplicate(int handle)
{
    auto result = ladybird_dross_handle_duplicate(static_cast<u32>(handle));
    if (result < 0)
        return Error::from_errno(-result);
    return static_cast<int>(result);
}
inline ErrorOr<void> native_channel_pair(int pair[2])
{
    u32 read, write;
    auto result = ladybird_dross_channel_pair(&read, &write);
    if (result < 0)
        return Error::from_errno(-result);
    pair[0] = static_cast<int>(read);
    pair[1] = static_cast<int>(write);
    return {};
}
inline ErrorOr<size_t> native_send(int handle, ReadonlyBytes bytes, int)
{
    auto result = ladybird_dross_stream_write(static_cast<u32>(handle),
        bytes.data(), bytes.size());
    if (result < 0)
        return Error::from_errno(-result);
    return static_cast<size_t>(result);
}
inline ErrorOr<size_t> native_receive(int handle, Bytes bytes, int)
{
    auto result = ladybird_dross_stream_read(static_cast<u32>(handle),
        bytes.data(), bytes.size());
    if (result == -EPIPE)
        return 0;
    if (result < 0)
        return Error::from_errno(-result);
    return static_cast<size_t>(result);
}
} // namespace RequestServer
