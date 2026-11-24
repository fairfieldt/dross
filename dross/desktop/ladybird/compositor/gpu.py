"""Apply native GL ownership and completion boundaries to pinned compositor sources."""
from pathlib import Path

HERE = Path(__file__).resolve().parent


def replace(text, before, after):
    if text.count(before) != 1:
        raise RuntimeError('upstream native compositor context changed: ' + before[:100])
    return text.replace(before, after)


def transform(name, text):
    if name == 'SkiaBackendContext.h':
        text = replace(text, '    static RefPtr<SkiaBackendContext> the_main_thread_context();',
                       '    static RefPtr<SkiaBackendContext> the_main_thread_context();\n'
                       '    static void shutdown_gpu_backend();')
        text = replace(text, '    virtual GrDirectContext* sk_context() const = 0;',
                       '    virtual GrDirectContext* sk_context() const = 0;\n'
                       '    virtual void make_current() const { }\n'
                       '    virtual void drain() const { }')
    elif name == 'SkiaBackendContext.cpp':
        text = replace(text, '#include <Compositor/SkiaBackendContext.h>',
                       '#include <Compositor/SkiaBackendContext.h>\n'
                       '#include <Compositor/SkiaNativeGLBackendContext.h>\n'
                       '#include <LibCore/EventLoop.h>\n#include <native_gl.h>')
        text = replace(text, '    context.submit(GrSyncCpu::kYes);',
                       '    if (!context.submit(GrSyncCpu::kYes))\n        ladybird_gl_retain_custody();\n    drain();')
        start = text.index('void SkiaBackendContext::flush_and_submit_async(PaintingSurface&')
        end = text.index('void SkiaBackendContext::perform_post_flush_cleanup()', start)
        text = text[:start] + '''void SkiaBackendContext::flush_and_submit_async(PaintingSurface& surface, Function<void()>&& callback)
{
    // A Skia fence alone cannot prove native driver retirement after device loss.
    // Preserve deferred callback ordering, but publish only after checked drain.
    flush_and_submit(surface);
    Core::deferred_invoke(move(callback));
}

void SkiaBackendContext::flush_and_submit_async(Function<void()>&& callback)
{
    auto& context = *sk_context();
    context.flush();
    if (!context.submit(GrSyncCpu::kYes))
        ladybird_gl_retain_custody();
    drain();
    perform_post_flush_cleanup();
    Core::deferred_invoke(move(callback));
}

''' + text[end:]
        text = replace(text, '#ifdef AK_OS_MACOS\n    auto metal_context = get_metal_context();',
                       '#if defined(__dross__)\n    return create_native_gl_backend();\n'
                       '#elif defined(AK_OS_MACOS)\n    auto metal_context = get_metal_context();')
        text = replace(text, 'RefPtr<SkiaBackendContext> SkiaBackendContext::the_main_thread_context()',
                       'void SkiaBackendContext::shutdown_gpu_backend()\n{\n    main_thread_context() = nullptr;\n}\n\n'
                       'RefPtr<SkiaBackendContext> SkiaBackendContext::the_main_thread_context()')
    elif name == 'PaintingSurface.cpp':
        text = replace(text, '#include <Compositor/CompositorCoreRustFFI.h>',
                       '#include <AK/ScopeGuard.h>\n#include <Compositor/CompositorCoreRustFFI.h>')
        text = replace(text, '    // NB: The surface may draw into the pixels of the bitmap, so it goes first.',
                       '    if (surface_impl->context)\n        surface_impl->context->make_current();\n'
                       '    // NB: The surface may draw into the pixels of the bitmap, so it goes first.')
        text = replace(text, '    return *static_cast<Impl*>(Compositor::RustFFI::compositor_painting_surface_skia_surface(this));',
                       '    auto& surface = *static_cast<Impl*>(Compositor::RustFFI::compositor_painting_surface_skia_surface(this));\n'
                       '    if (surface.context)\n        surface.context->make_current();\n    return surface;')
        text = replace(text,
                       'void PaintingSurface::read_into_bitmap(Bitmap& bitmap, IntPoint source_position, ColorSpace const& color_space) const\n{',
                       'void PaintingSurface::read_into_bitmap(Bitmap& bitmap, IntPoint source_position, ColorSpace const& color_space) const\n{\n'
                       '    // The destination may be shared with another process immediately on return.\n'
                       '    auto context = impl().context;\n'
                       '    ScopeGuard completion = [&] { if (context) context->drain(); };')
        start = text.index('void PaintingSurface::read_into_bitmap(')
        end = text.index('\nvoid PaintingSurface::write_from_bitmap(', start)
        body = text[start:end].replace('void PaintingSurface::read_into_bitmap(', 'bool PaintingSurface::read_into_bitmap(', 1)
        body = replace(body,
                       '        impl().surface->readPixels(pixmap, source_position.x(), source_position.y());\n        return;',
                       '        return impl().surface->readPixels(pixmap, source_position.x(), source_position.y());')
        body = body.replace('        return;', '        return false;')
        body = replace(body, '        unpremultiplied_pixmap.readPixels(destination_rows);',
                       '        if (!unpremultiplied_pixmap.readPixels(destination_rows))\n            return false;')
        body = body.rstrip()[:-1] + '    return true;\n}\n'
        text = text[:start] + body + text[end:]
    elif name == 'PaintingSurface.h':
        text = replace(text, '    void read_into_bitmap(', '    [[nodiscard]] bool read_into_bitmap(')
    elif name == 'BackingStoreFactory.cpp':
        # Ganesh renders to a texture, then the existing bitmap publication
        # path copies completed pixels to the frontend's shared buffer.
        condition = '#if defined(USE_DIRECTX) || defined(USE_VULKAN)'
        text = replace(text, condition, condition + ' || defined(__dross__)')
        condition = '#    if defined(USE_DIRECTX) || defined(USE_VULKAN)'
        text = replace(text, condition, condition + ' || defined(__dross__)')
        text = replace(text, '        surface.read_into_bitmap(*bitmap);',
                       '        // A failed readback must never publish stale shared pixels.\n'
                       '        // read_into_bitmap drains the native context before returning.\n'
                       '        VERIFY(surface.read_into_bitmap(*bitmap));')
    elif name == 'CanvasHost.cpp':
        for bitmap in ['*bitmap', '*bitmap.value()']:
            text = replace(text, f'    surface.read_into_bitmap({bitmap}, clipped_rect.location(), color_space);',
                           f'    if (!surface.read_into_bitmap({bitmap}, clipped_rect.location(), color_space))\n        return {{}};')
    elif name == 'VideoFrameSkia.cpp':
        text = replace(text, '    surface->read_into_bitmap(*bitmap);',
                       '    if (!surface->read_into_bitmap(*bitmap))\n'
                       '        return Error::from_string_literal("Could not read the video surface pixels");')
    elif name == 'CompositorState.cpp':
        text = replace(text, 'CompositorState::~CompositorState()\n{',
                       'CompositorState::~CompositorState()\n{\n'
                       '    if (m_skia_backend_context)\n        m_skia_backend_context->make_current();')
        text = replace(text, '    presented_frame->surface->read_into_bitmap(*bitmap);',
                       '    if (!presented_frame->surface->read_into_bitmap(*bitmap))\n        return {};')
    elif name == 'DisplayListRasterCache.h':
        text = replace(text, '    LayerImageFilterCache& ensure_layer_image_filter_cache();',
                       '    LayerImageFilterCache& ensure_layer_image_filter_cache(RefPtr<Gfx::SkiaBackendContext> const&);')
        for method in ['layer_image_filter', 'backdrop_image_filter']:
            text = replace(text, f'    sk_sp<SkImageFilter> {method}(Compositing::ReplayLayer const&',
                           f'    sk_sp<SkImageFilter> {method}(RefPtr<Gfx::SkiaBackendContext> const&, Compositing::ReplayLayer const&')
    elif name == 'DisplayListPlayerSkia.cpp':
        for method in ['layer_image_filter', 'backdrop_image_filter']:
            text = replace(text, f'raster_cache().{method}(layer,',
                           f'raster_cache().{method}(m_skia_backend_context, layer,')
    elif name == 'DisplayListRasterCache.cpp':
        marker = 'struct DisplayListRasterCache::LayerImageFilterCache {\n    AK_ALLOC_WITH_KMALLOC;'
        text = replace(text, marker, marker + '''

    explicit LayerImageFilterCache(RefPtr<Gfx::SkiaBackendContext> context)
        : skia_backend_context(move(context))
    {
    }

    ~LayerImageFilterCache()
    {
        if (skia_backend_context)
            skia_backend_context->make_current();
    }

    // Filters can own the last reference to a texture image. Keep its context
    // alive until both generations have released their filters.
    RefPtr<Gfx::SkiaBackendContext> skia_backend_context;
''')
        text = replace(text,
                       'DisplayListRasterCache::LayerImageFilterCache& DisplayListRasterCache::ensure_layer_image_filter_cache()\n{\n'
                       '    if (!m_layer_image_filter_cache)\n        m_layer_image_filter_cache = make<LayerImageFilterCache>();',
                       'DisplayListRasterCache::LayerImageFilterCache& DisplayListRasterCache::ensure_layer_image_filter_cache(RefPtr<Gfx::SkiaBackendContext> const& context)\n{\n'
                       '    if (m_layer_image_filter_cache && m_layer_image_filter_cache->skia_backend_context.ptr() != context.ptr())\n'
                       '        m_layer_image_filter_cache = nullptr;\n'
                       '    if (context)\n        context->make_current();\n'
                       '    if (!m_layer_image_filter_cache)\n        m_layer_image_filter_cache = make<LayerImageFilterCache>(context);')
        for method in ['layer_image_filter', 'backdrop_image_filter']:
            text = replace(text, f'DisplayListRasterCache::{method}(ReplayLayer const&',
                           f'DisplayListRasterCache::{method}(RefPtr<Gfx::SkiaBackendContext> const& skia_backend_context, ReplayLayer const&')
        before = 'ensure_layer_image_filter_cache().'
        if text.count(before) != 2:
            raise RuntimeError('upstream layer filter entry points changed')
        text = text.replace(before, 'ensure_layer_image_filter_cache(skia_backend_context).')
        text = replace(text, '    if (m_layer_image_filter_cache) {\n        m_layer_image_filter_cache->entries.begin_frame();',
                       '    if (m_layer_image_filter_cache) {\n'
                       '        if (m_layer_image_filter_cache->skia_backend_context)\n'
                       '            m_layer_image_filter_cache->skia_backend_context->make_current();\n'
                       '        m_layer_image_filter_cache->entries.begin_frame();')
        # Cache eviction can happen after an ANGLE call, outside a surface's
        # drawing entry point. Keep the image's owning GL context current while
        # its destructor returns resources to Ganesh's cache.
        for kind in ['ImageFrameImage', 'VideoSinkImage', 'RepeatedTileRaster', 'VectorImageRasters']:
            marker = f'struct DisplayListRasterCache::{kind} {{\n    AK_ALLOC_WITH_KMALLOC;'
            text = replace(text, marker, marker + f'''\n
    ~{kind}()
    {{
        if (skia_backend_context)
            skia_backend_context->make_current();
    }}''')
        text = replace(text, '    cached_image.frame_id = frame.id();',
                       '    if (cached_image.skia_backend_context)\n'
                       '        cached_image.skia_backend_context->make_current();\n'
                       '    cached_image.image = nullptr;\n'
                       '    if (skia_backend_context)\n        skia_backend_context->make_current();\n'
                       '    cached_image.frame_id = frame.id();')
        before = '    if (rasters.skia_backend_context.ptr() != skia_backend_context.ptr()) {\n        rasters.rasters.clear();'
        if text.count(before) != 2:
            raise RuntimeError('upstream vector image cache replacement changed')
        text = text.replace(before,
                       '    if (rasters.skia_backend_context.ptr() != skia_backend_context.ptr()) {\n'
                       '        if (rasters.skia_backend_context)\n            rasters.skia_backend_context->make_current();\n'
                       '        rasters.rasters.clear();')
        before = '        rasters.skia_backend_context = skia_backend_context;\n    }'
        if text.count(before) != 2:
            raise RuntimeError('upstream vector image cache activation changed')
        text = text.replace(before, before + '\n    if (skia_backend_context)\n        skia_backend_context->make_current();')
        text = replace(text, '        for (auto& it : m_vector_image_rasters) {\n            it.value->rasters.remove_all_matching',
                       '        for (auto& it : m_vector_image_rasters) {\n'
                       '            if (it.value->skia_backend_context)\n                it.value->skia_backend_context->make_current();\n'
                       '            it.value->rasters.remove_all_matching')
    elif name == 'ConnectionFromClient.cpp':
        text = replace(text, '#include <LibCore/Process.h>', '#include <LibCore/EventLoop.h>')
        text = replace(text, '    Core::Process::terminate_immediately(0);',
                       '    // Unwind GPU contexts on their owning thread before provider retirement.\n'
                       '    Core::EventLoop::current().quit(0);')
    return text


def install(destination):
    for name in ['SkiaNativeGLBackendContext.cpp', 'SkiaNativeGLBackendContext.h']:
        text = (HERE/name).read_text()
        target = destination/name
        if not target.exists() or target.read_text() != text:
            target.write_text(text)
