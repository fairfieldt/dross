// SPDX-License-Identifier: BSD-2-Clause
#include <Compositor/SkiaNativeGLBackendContext.h>
#include <native_gl.h>
#include <gpu/ganesh/GrDirectContext.h>
#include <gpu/ganesh/gl/GrGLAssembleInterface.h>
#include <gpu/ganesh/gl/GrGLDirectContext.h>

namespace Gfx {

// Each Ganesh context owns a separate Mesa context on the compositor thread.
// ANGLE switches its own context between WebGL requests; GL names are never shared.
class SkiaNativeGLBackendContext final : public SkiaBackendContext {
public:
    SkiaNativeGLBackendContext(uint64_t native_context, sk_sp<GrDirectContext> context)
        : m_native_context(native_context)
        , m_context(move(context))
    {
    }

    ~SkiaNativeGLBackendContext() override
    {
        make_current();
        m_context->flushAndSubmit(GrSyncCpu::kYes);
        drain();
        m_context.reset();
        // Deleting Ganesh resources can issue additional driver operations.
        drain();
        if (!ladybird_gl_destroy(m_native_context))
            ladybird_gl_retain_custody();
    }

    void make_current() const override
    {
        if (!ladybird_gl_make_current(m_native_context))
            ladybird_gl_retain_custody();
    }

    void drain() const override
    {
        make_current();
        if (!ladybird_gl_drain(m_native_context))
            ladybird_gl_retain_custody();
    }

    GrDirectContext* sk_context() const override
    {
        make_current();
        return m_context.get();
    }

    VulkanContext const& vulkan_context() override { VERIFY_NOT_REACHED(); }
    MetalContext& metal_context() override { VERIFY_NOT_REACHED(); }

private:
    uint64_t m_native_context;
    sk_sp<GrDirectContext> m_context;
};

RefPtr<SkiaBackendContext> create_native_gl_backend()
{
    if (!ladybird_gl_hardware() && !ladybird_gl_test_ganesh())
        return {};
    // The provider is fixed by bootstrap: software for CPU VMs, or the explicitly
    // delegated hardware driver. Failure never changes that selection.
    auto native_context = ladybird_gl_create(0, 3, 3, 1, 1);
    if (!native_context)
        return {};
    auto interface = GrGLMakeAssembledInterface(&native_context, [](void* context, char const* name) {
        return ladybird_gl_get_proc_address(*static_cast<uint64_t*>(context), name);
    });
    auto context = interface ? GrDirectContexts::MakeGL(move(interface)) : nullptr;
    if (!context) {
        if (!ladybird_gl_destroy(native_context))
            ladybird_gl_retain_custody();
        return {};
    }
    context->setResourceCacheLimit(256 * MiB);
    return adopt_ref(*new SkiaNativeGLBackendContext(native_context, move(context)));
}

}
