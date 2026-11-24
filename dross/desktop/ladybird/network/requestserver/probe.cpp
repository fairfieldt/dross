// SPDX-License-Identifier: BSD-2-Clause
#include <LibCore/EventLoop.h>
#include <LibCore/native.h>
#include <LibIPC/Transport.h>
#include <LibRequests/Request.h>
#include <LibRequests/RequestClient.h>
#include <LibRequests/RequestControlClient.h>
#include <LibURL/Parser.h>
#include <LibURL/Site.h>
#include <stdio.h>
#include <unistd.h>
struct Session {
    AK_ALLOC_WITH_KMALLOC;
    Core::EventLoop loop;
    bool persistent_cache { false };
    RefPtr<Requests::RequestControlClient> control;
    RefPtr<Requests::RequestClient> client;
};
extern "C" void* ladybird_request_probe_open(u32 handle, bool persistent_cache)
{
    auto session = make<Session>();
    session->persistent_cache = persistent_cache;
    auto transport = IPC::Transport::adopt_fd(static_cast<int>(handle));
    if (transport.is_error())
        return nullptr;
    session->control = adopt_ref(*new Requests::RequestControlClient(transport.release_value()));
    session->control->on_retrieve_http_cookie = [](auto, auto&, auto&, auto) {
        return String {};
    };
    session->control->on_store_response_cookies_and_hsts_policy =
        [](auto, auto&, auto&, auto, auto&, auto&) { };
    session->control->async_set_use_system_dns();
    auto created = session->control->try_connect_new_client(
        persistent_cache ? RequestServer::IsPrivate::No : RequestServer::IsPrivate::Yes, RequestServer::SiteBinding::Unrestricted);
    if (created.is_error())
        return nullptr;
    auto response = created.release_value();
    auto data = response.take_handle().create_transport();
    if (data.is_error())
        return nullptr;
    session->client = adopt_ref(
        *new Requests::RequestClient(data.release_value(), response.client_id()));
    return session.leak_ptr();
}
extern "C" int ladybird_request_probe_fetch(void* opaque, u16 port, bool tls,
    bool rejected,
    size_t expected_size)
{
    auto& session = *static_cast<Session*>(opaque);
    auto url = URL::Parser::basic_parse(MUST(String::formatted(
        "{}://fixture.test:{}/stream", tls ? "https" : "http", port)));
    if (!url.has_value())
        return 1;
    Optional<HTTP::NetworkIsolationKey> key;
    if (session.persistent_cache) {
        auto site = URL::Site::serialize_for_partitioning(url->origin());
        VERIFY(site.has_value());
        key = HTTP::NetworkIsolationKey { *site, *site };
    }
    auto request = session.client->start_request(
        "GET", *url, HTTP::Cookie::SameSiteContext::same_site(), {}, {},
        HTTP::CacheMode::Default, HTTP::Cookie::IncludeCredentials::Yes,
        Requests::RequestClient::TransferLease::No, {},
        Requests::RequestClient::CacheMissNotification::No, 0, move(key));
    if (!request)
        return 2;
    bool done = false;
    int status = -1;
    request->set_buffered_request_finished_callback(
        [&](u64 total, auto&, auto& error, auto, Optional<u32> code, auto, auto,
            Core::ImmutableBytes payload) {
            done = true;
            if (rejected) {
                status = error.has_value() ? 0 : 3;
                return;
            }
            if (error.has_value() || code != 200 || total != expected_size || payload.size() != expected_size) {
                status = 4;
                return;
            }
            if (tls) {
                status = memcmp(payload.bytes().data(), "native-curl", expected_size)
                    ? 5
                    : 0;
                return;
            }
            for (size_t i = 0; i < payload.size(); ++i)
                if (payload.bytes()[i] != (i % 251)) {
                    status = 6;
                    return;
                }
            status = 0;
        });
    auto deadline = ladybird_dross_clock() + 20ull * 1000000000;
    while (!done && ladybird_dross_clock() < deadline) {
        session.loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        usleep(1000);
    }
    if (!done) {
        request->stop();
        return 7;
    }
    return status;
}
extern "C" void ladybird_request_probe_close(void* opaque)
{
    auto* session = static_cast<Session*>(opaque);
    session->client->shutdown();
    session->client = nullptr;
    session->control->shutdown();
    session->control = nullptr;
    delete session;
}
