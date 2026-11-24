#include <AK/ScopeGuard.h>
#include <LibCore/Socket.h>
#include <LibCore/TCPServer.h>
#include <LibCore/native-network.h>

namespace Core {
static ErrorOr<LadybirdDrossAddress> native_address(SocketAddress const& address)
{
    LadybirdDrossAddress result {};
    result.port = address.port();
    if (address.type() == SocketAddress::Type::IPv4) {
        result.family = 4;
        for (size_t i = 0; i < 4; ++i)
            result.bytes[i] = address.ipv4_address()[i];
    } else if (address.type() == SocketAddress::Type::IPv6) {
        result.family = 6;
        auto ip = address.ipv6_address();
        memcpy(result.bytes, ip.to_in6_addr_t(), 16);
    } else
        return Error::from_errno(EAFNOSUPPORT);
    return result;
}
ErrorOr<Vector<Variant<IPv4Address, IPv6Address>>> Socket::resolve_host(ByteString const& host, SocketType, AddressFamily family)
{
    Vector<Variant<IPv4Address, IPv6Address>> result;
    auto code = ladybird_dross_resolve(reinterpret_cast<u8 const*>(host.characters()), host.length(), family == AddressFamily::Unspecified ? 0 : family == AddressFamily::IPv4Only ? 4
                                                                                                                                                                                   : 6,
        &result, [](void* context, LadybirdDrossAddress const* address) {
            auto& addresses = *static_cast<Vector<Variant<IPv4Address, IPv6Address>>*>(context);
            if (address->family == 4)
                addresses.append(IPv4Address(address->bytes));
            else
                addresses.append(IPv6Address(address->bytes));
        });
    if (code < 0)
        return Error::from_errno(-code);
    return result;
}
bool Socket::is_ipv6_globally_reachable() { return ladybird_dross_ipv6_reachable(); }
ErrorOr<Bytes> PosixSocketHelper::read(Bytes bytes, int flags)
{
    if (!is_open())
        return Error::from_errno(ENOTCONN);
    auto count = ladybird_dross_socket_read(m_fd, bytes.data(), bytes.size(), flags & MSG_PEEK);
    if (count < 0)
        return Error::from_errno(-count);
    if (!count && !bytes.is_empty() && ladybird_dross_socket_type(m_fd) == 1)
        did_reach_eof_on_read();
    return bytes.trim(count);
}
void PosixSocketHelper::did_reach_eof_on_read()
{
    m_last_read_was_eof = true;
    if (m_notifier)
        m_notifier->set_enabled(false);
}
ErrorOr<size_t> PosixSocketHelper::write(ReadonlyBytes bytes, int)
{
    if (!is_open())
        return Error::from_errno(ENOTCONN);
    auto count = ladybird_dross_socket_write(m_fd, bytes.data(), bytes.size());
    if (count < 0)
        return Error::from_errno(-count);
    return count;
}
void PosixSocketHelper::close()
{
    if (!is_open())
        return;
    if (m_notifier)
        m_notifier->set_enabled(false);
    VERIFY(ladybird_dross_socket_close(m_fd) == 0);
    m_fd = -1;
}
ErrorOr<size_t> PosixSocketHelper::pending_bytes() const
{
    if (!is_open())
        return Error::from_errno(ENOTCONN);
    auto count = ladybird_dross_socket_pending(m_fd);
    if (count < 0)
        return Error::from_errno(-count);
    return count;
}
ErrorOr<bool> PosixSocketHelper::can_read_without_blocking(int timeout) const
{
    auto ready = ladybird_dross_socket_wait(m_fd, false, timeout);
    if (ready < 0)
        return Error::from_errno(-ready);
    return ready != 0;
}
ErrorOr<void> PosixSocketHelper::set_blocking(bool blocking)
{
    auto result = ladybird_dross_socket_blocking(m_fd, blocking);
    if (result < 0)
        return Error::from_errno(-result);
    return {};
}
ErrorOr<void> PosixSocketHelper::set_close_on_exec(bool enabled)
{
    if (!enabled)
        return Error::from_errno(ENOTSUP);
    return {};
}
ErrorOr<void> PosixSocketHelper::set_receive_timeout(AK::Duration timeout)
{
    auto ns = timeout.to_nanoseconds();
    if (ns < 0)
        return Error::from_errno(EINVAL);
    auto result = ladybird_dross_socket_timeout(m_fd, ns, false);
    if (result < 0)
        return Error::from_errno(-result);
    return {};
}
void PosixSocketHelper::setup_notifier()
{
    if (!m_notifier)
        m_notifier = Notifier::construct(m_fd, Notifier::Type::Read, Notifier::Backend::NativeSocket);
}
ErrorOr<NonnullOwnPtr<TCPSocket>> TCPSocket::connect(ByteString const& host, u16 port)
{
    auto addresses = TRY(resolve_host(host, SocketType::Stream));
    Optional<Error> last;
    for (auto const& address : addresses) {
        auto result = address.visit([port](auto ip) { return connect(SocketAddress { ip, port }); });
        if (!result.is_error())
            return result.release_value();
        last = result.release_error();
    }
    return last.release_value();
}
ErrorOr<NonnullOwnPtr<TCPSocket>> TCPSocket::connect(SocketAddress const& address)
{
    auto native = TRY(native_address(address));
    auto fd = ladybird_dross_socket_connect(&native, false, false);
    if (fd < 0)
        return Error::from_errno(-fd);
    return adopt_fd(fd);
}
ErrorOr<NonnullOwnPtr<TCPSocket>> TCPSocket::adopt_fd(int fd)
{
    if (ladybird_dross_socket_type(fd) != 1)
        return Error::from_errno(EBADF);
    ArmedScopeGuard close = [fd] { ladybird_dross_socket_close(fd); };
    auto socket = TRY(adopt_nonnull_own_or_enomem(new (nothrow) TCPSocket()));
    socket->m_helper.set_fd(fd);
    socket->setup_notifier();
    close.disarm();
    return socket;
}
ErrorOr<NonnullOwnPtr<UDPSocket>> UDPSocket::connect(ByteString const& host, u16 port, Optional<AK::Duration> timeout)
{
    auto addresses = TRY(resolve_host(host, SocketType::Datagram));
    Optional<Error> last;
    for (auto const& address : addresses) {
        auto result = address.visit([port, timeout](auto ip) { return connect(SocketAddress { ip, port }, timeout); });
        if (!result.is_error())
            return result.release_value();
        last = result.release_error();
    }
    return last.release_value();
}
ErrorOr<NonnullOwnPtr<UDPSocket>> UDPSocket::connect(SocketAddress const& address, Optional<AK::Duration> timeout)
{
    auto native = TRY(native_address(address));
    auto fd = ladybird_dross_socket_connect(&native, true, false);
    if (fd < 0)
        return Error::from_errno(-fd);
    ArmedScopeGuard close = [fd] { ladybird_dross_socket_close(fd); };
    auto socket = TRY(adopt_nonnull_own_or_enomem(new (nothrow) UDPSocket()));
    socket->m_helper.set_fd(fd);
    close.disarm();
    if (timeout.has_value())
        TRY(socket->m_helper.set_receive_timeout(*timeout));
    socket->setup_notifier();
    return socket;
}
ErrorOr<Bytes> UDPSocket::read_some(Bytes bytes)
{
    if (TRY(pending_bytes()) > bytes.size())
        return Error::from_errno(EMSGSIZE);
    return m_helper.read(bytes, default_flags());
}
}

namespace Core {
ErrorOr<NonnullRefPtr<TCPServer>> TCPServer::try_create()
{
    auto id = ladybird_dross_socket_create(4, false);
    if (id < 0)
        return Error::from_errno(-id);
    ArmedScopeGuard close = [id] { ladybird_dross_socket_close(id); };
    auto server = TRY(adopt_nonnull_ref_or_enomem(new (nothrow) TCPServer(id)));
    close.disarm();
    return server;
}
TCPServer::TCPServer(int fd)
    : m_fd(fd)
{
    VERIFY(fd >= 0);
}
TCPServer::~TCPServer()
{
    if (m_notifier)
        m_notifier->set_enabled(false);
    VERIFY(ladybird_dross_socket_close(m_fd) == 0);
}
ErrorOr<void> TCPServer::listen(IPv4Address const& address, u16 port, AllowAddressReuse reuse)
{
    if (m_listening)
        return Error::from_errno(EADDRINUSE);
    auto configured = ladybird_dross_socket_option(m_fd, 8, reuse == AllowAddressReuse::Yes);
    if (configured < 0)
        return Error::from_errno(-configured);
    auto endpoint = TRY(native_address(SocketAddress { address, port }));
    auto result = ladybird_dross_socket_bind(m_fd, &endpoint);
    if (result < 0)
        return Error::from_errno(-result);
    result = ladybird_dross_socket_listen(m_fd);
    if (result < 0)
        return Error::from_errno(-result);
    m_listening = true;
    m_notifier = Notifier::construct(m_fd, Notifier::Type::Read, Notifier::Backend::NativeSocket);
    m_notifier->on_activation = [this] { if (on_ready_to_accept) on_ready_to_accept(); };
    return {};
}
ErrorOr<void> TCPServer::set_blocking(bool value)
{
    auto result = ladybird_dross_socket_blocking(m_fd, value);
    if (result < 0)
        return Error::from_errno(-result);
    return {};
}
ErrorOr<NonnullOwnPtr<TCPSocket>> TCPServer::accept()
{
    if (!m_listening)
        return Error::from_errno(EINVAL);
    auto id = ladybird_dross_socket_accept(m_fd, nullptr);
    if (id < 0)
        return Error::from_errno(-id);
    return TCPSocket::adopt_fd(id);
}
Optional<IPv4Address> TCPServer::local_address() const
{
    LadybirdDrossAddress address {};
    if (ladybird_dross_socket_address(m_fd, false, &address) < 0 || address.family != 4)
        return {};
    return IPv4Address(address.bytes);
}
Optional<u16> TCPServer::local_port() const
{
    LadybirdDrossAddress address {};
    if (ladybird_dross_socket_address(m_fd, false, &address) < 0)
        return {};
    return address.port;
}
}
