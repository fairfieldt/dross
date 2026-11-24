// SPDX-License-Identifier: BSD-2-Clause
#include <LibCore/EventLoop.h>
#include <LibHTTP/Cache/DiskCache.h>
#include <LibIPC/Transport.h>
#include <RequestServer/CURL.h>
#include <RequestServer/ConnectionFromClient.h>
#include <RequestServer/ControlConnectionFromClient.h>
#include <RequestServer/Resolver.h>
#include <RequestServer/ResourceSubstitutionMap.h>
#include <string.h>
namespace RequestServer {
OwnPtr<ResourceSubstitutionMap> g_resource_substitution_map;
}
extern "C" int ladybird_requestserver_main(uint32_t control, char const* certificate_path,
    char const* cache_path, char const* top_level_site, char const* resource_map, int cache_mode, bool test_mode)
{
    Core::EventLoop event_loop;
    // The launching UI resolves names through its scoped native resolver.
    RequestServer::Resolver::resolve_system_names_remotely();
    if (certificate_path)
        RequestServer::set_default_certificate_path(certificate_path);
    if (top_level_site)
        RequestServer::set_process_top_level_site(Utf16String::from_utf8(StringView { top_level_site, strlen(top_level_site) }));
    if (test_mode)
        RequestServer::DNSInfo::the().loopback_domains.append("test"sv);
    if (resource_map) {
        auto map = RequestServer::ResourceSubstitutionMap::load_from_file(StringView { resource_map, strlen(resource_map) });
        if (map.is_error()) {
            warnln("RequestServer resource map: {}", map.error());
            return 1;
        }
        RequestServer::g_resource_substitution_map = map.release_value();
    }
    if (RequestServer::initialize_libcurl().is_error())
        return 1;
    Optional<HTTP::DiskCache> cache;
    if (cache_mode != 0) {
        if (!cache_path || (cache_mode != 1 && cache_mode != 2))
            return 1;
        auto mode = cache_mode == 1 ? HTTP::DiskCache::Mode::Normal : HTTP::DiskCache::Mode::Testing;
        auto opened = HTTP::DiskCache::create(mode, LexicalPath { cache_path });
        if (opened.is_error()) {
            warnln("RequestServer cache: {}", opened.error());
            return 1;
        }
        cache = opened.release_value();
    }
    RequestServer::ConnectionFromClient::ConnectionMap connections;
    RequestServer::ConnectionFromClient::RequestTransferLeaseMap leases;
    auto transport = IPC::Transport::adopt_fd(static_cast<int>(control));
    if (transport.is_error())
        return 1;
    auto client = RequestServer::ControlConnectionFromClient::construct(transport.release_value(), connections, leases, cache);
    return event_loop.exec();
}
