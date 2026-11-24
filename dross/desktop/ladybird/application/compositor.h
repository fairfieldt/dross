// SPDX-License-Identifier: BSD-2-Clause
#pragma once
#include <AK/OwnPtr.h>
#include <LibWeb/Compositor/CompositorConnection.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWebView/CompositorClient.h>

class NativeCompositor final : public Web::Compositor::CompositorHost {
public:
    static ErrorOr<NonnullOwnPtr<NativeCompositor>> create();
    NativeCompositor() = default;
    virtual ~NativeCompositor() override;
    ErrorOr<Web::CompositorContextId> register_context(Optional<Web::PageId>);
    bool is_open() const;
private:
    virtual Web::Compositor::CompositorConnection* compositor_connection() const override;
    RefPtr<WebView::CompositorClient> m_control;
    RefPtr<Web::Compositor::CompositorConnection> m_connection;
    u64 m_child { 0 };
    i32 m_connection_id { 0 };
    u64 m_next_context { 1 };
};
