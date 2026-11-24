// SPDX-License-Identifier: BSD-2-Clause
#include "compositor.h"
#include <LibIPC/Transport.h>
#include <LibIPC/TransportHandle.h>

extern "C" i64 ladybird_child_start(u32 kind, u64* child_id);
extern "C" i32 ladybird_child_stop(u64 child_id);

ErrorOr<NonnullOwnPtr<NativeCompositor>> NativeCompositor::create()
{
    auto compositor = make<NativeCompositor>();
    auto handle = ladybird_child_start(1, &compositor->m_child);
    if (handle < 0)
        return Error::from_errno(-handle);
    auto transport = TRY(IPC::Transport::adopt_fd(static_cast<int>(handle)));
    compositor->m_control = adopt_ref(*new WebView::CompositorClient(move(transport)));
    auto connection = compositor->m_control->try_connect_web_content();
    if (connection.is_error())
        return Error::from_string_literal("Compositor disconnected while connecting WebContent");
    auto response = connection.release_value();
    compositor->m_connection_id = response.web_content_connection_id();
    compositor->m_connection = adopt_ref(*new Web::Compositor::CompositorConnection(TRY(response.take_handle().create_transport())));
    // The browser creates this pair and delegates each end to its owner.
    auto clock = TRY(IPC::TransportHandle::create_pair());
    compositor->m_control->async_connect_render_clock(compositor->m_connection_id, move(clock.first));
    compositor->m_connection->attach_render_clock(move(clock.second));
    compositor->m_connection->hand_poster_to_paint_thread();
    return compositor;
}

NativeCompositor::~NativeCompositor()
{
    m_connection = nullptr;
    m_control = nullptr;
    if (m_child)
        ladybird_child_stop(m_child);
}

bool NativeCompositor::is_open() const
{
    return m_control && m_control->is_open() && m_connection && m_connection->is_open();
}

Web::Compositor::CompositorConnection* NativeCompositor::compositor_connection() const
{
    return is_open() ? m_connection.ptr() : nullptr;
}

ErrorOr<Web::CompositorContextId> NativeCompositor::register_context(Optional<Web::PageId> page)
{
    if (!is_open())
        return Error::from_string_literal("Compositor disconnected");
    auto id = Web::CompositorContextId { m_next_context++ };
    if (m_control->try_create_context(id, page.has_value() ? Optional<u64> { page->value() } : Optional<u64> {}, m_connection_id).is_error())
        return Error::from_string_literal("Compositor disconnected while creating context");
    m_control->async_set_context_visibility(id, Compositing::ContextVisibility::Visible);
    m_control->async_set_context_presents_from_cpu_memory(id, true);
    return id;
}
