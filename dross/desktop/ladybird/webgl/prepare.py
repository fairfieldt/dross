#!/usr/bin/env python3
"""Keep upstream ANGLE validation and enable the native offscreen WebGL surface."""
from pathlib import Path


def replace(text, before, after):
    if after in text:
        return text
    if text.count(before) != 1:
        raise ValueError('Native WebGL overlay drifted: '+before[:100])
    return text.replace(before, after)


def install(destination):
    destination=Path(destination)
    lease_header=destination/'DisplayLease.h'
    contents=(Path(__file__).resolve().parent/'native/DisplayLease.h').read_text()
    if not lease_header.exists() or lease_header.read_text()!=contents:lease_header.write_text(contents)
    header=destination/'OpenGLContext.h'
    text=header.read_text()
    text=replace(text, '#if defined(AK_OS_MACOS) || (defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)) || defined(AK_OS_WINDOWS)',
                 '#if defined(AK_OS_DROSS) || defined(AK_OS_MACOS) || (defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)) || defined(AK_OS_WINDOWS)')
    if text!=header.read_text():header.write_text(text)
    path=destination/'OpenGLContext.cpp';text=path.read_text()
    text=replace(text, '#include <AK/OwnPtr.h>', '#include <AK/OwnPtr.h>\n#include <AK/ScopeGuard.h>')
    text=replace(text, '#include <Compositor/OpenGLContext.h>', '#include <Compositor/OpenGLContext.h>\n#ifdef AK_OS_DROSS\n#    include <Compositor/DisplayLease.h>\n#endif')
    text=replace(text, '#include <core/SkCanvas.h>', '#ifdef AK_OS_DROSS\n#    include <native_gl.h>\n#endif\n\n#include <core/SkCanvas.h>')
    text=replace(text, '        EGL_SURFACE_TYPE, EGL_PBUFFER_BIT,', '#ifdef AK_OS_DROSS\n        EGL_SURFACE_TYPE, 0, // Native ANGLE owns surfaceless FBOs, not window or pbuffer surfaces.\n#else\n        EGL_SURFACE_TYPE, EGL_PBUFFER_BIT,\n#endif')
    text=replace(text, '    EGLint number_of_configs;\n    eglChooseConfig(display, config_attribs, NULL, 0, &number_of_configs);', '''    EGLint number_of_configs = 0;
    if (!eglChooseConfig(display, config_attribs, nullptr, 0, &number_of_configs))
        return EGL_NO_CONFIG_KHR;''')
    text=replace(text, '    eglChooseConfig(display, config_attribs, configs.data(), number_of_configs, &number_of_configs);', '''    if (!eglChooseConfig(display, config_attribs, configs.data(), number_of_configs, &number_of_configs))
        return EGL_NO_CONFIG_KHR;''')
    text=replace(text, '    bool use_cpu_painting_surface = !skia_backend_context;', '''#        if defined(AK_OS_DROSS)
    // Mesa still executes the WebGL rendering; this is the completed transfer
    // into Skia until the native drivers expose shared image interop.
    bool use_cpu_painting_surface = true;
#        else
    bool use_cpu_painting_surface = !skia_backend_context;
#        endif''')
    text=replace(text, '#    if defined(AK_OS_MACOS)\n        EGL_PLATFORM_ANGLE_TYPE_METAL_ANGLE,', '#    if defined(AK_OS_DROSS)\n        EGL_PLATFORM_ANGLE_TYPE_OPENGL_ANGLE,\n#    elif defined(AK_OS_MACOS)\n        EGL_PLATFORM_ANGLE_TYPE_METAL_ANGLE,')
    # Every existing activation is retained. Check failures before any following
    # GL command can accidentally operate on Ganesh's independent current context.
    call='    eglMakeCurrent(m_impl->display, EGL_NO_SURFACE, EGL_NO_SURFACE, m_impl->context);'
    checked='''#ifdef AK_OS_DROSS
    if (!eglMakeCurrent(m_impl->display, EGL_NO_SURFACE, EGL_NO_SURFACE, m_impl->context))
        ladybird_gl_retain_custody();
#else
'''+call+'\n#endif'
    if checked not in text:
        if text.count(call)!=6:raise ValueError('Native WebGL activation count changed')
        text=text.replace(call,checked)
    text=replace(text, '    free_surface_resources();\n    eglMakeCurrent', '''#ifdef AK_OS_DROSS
    if (!eglMakeCurrent(m_impl->display, EGL_NO_SURFACE, EGL_NO_SURFACE, m_impl->context) || !eglWaitClient())
        ladybird_gl_retain_custody();
#endif
    free_surface_resources();
    eglMakeCurrent''')
    text=replace(text, '    eglDestroyContext(m_impl->display, m_impl->context);', '''#ifdef AK_OS_DROSS
    if (!eglDestroyContext(m_impl->display, m_impl->context))
        ladybird_gl_retain_custody();
    ladybird_egl_release_display(m_impl->display);
#else
    eglDestroyContext(m_impl->display, m_impl->context);
#endif''')
    text=replace(text, '    if (!eglInitialize(display, &major, &minor)) {', '''#ifdef AK_OS_DROSS
    if (!ladybird_egl_acquire_display(display, &major, &minor)) {
#else
    if (!eglInitialize(display, &major, &minor)) {
#endif''')
    text=replace(text, '    auto* config = get_egl_config(display);', '''#ifdef AK_OS_DROSS
    ArmedScopeGuard display_lease_on_error { [&] { ladybird_egl_release_display(display); } };
#endif
    auto* config = get_egl_config(display);''')
    text=replace(text, '    return make<OpenGLContext>(skia_backend_context, Impl {', '''#ifdef AK_OS_DROSS
    display_lease_on_error.disarm(); // The new OpenGLContext owns this lease.
#endif
    return make<OpenGLContext>(skia_backend_context, Impl {''')
    text=replace(text, '    painting_surface->write_from_bitmap(*bitmap);', '''#ifdef AK_OS_DROSS
    // Readback is published only after the native queue proves completion.
    if (!eglWaitClient())
        ladybird_gl_retain_custody();
#endif
    painting_surface->write_from_bitmap(*bitmap);''')
    text=replace(text, '    glFinish();\n#    endif', '''    glFinish();
#        ifdef AK_OS_DROSS
    if (!eglWaitClient())
        ladybird_gl_retain_custody();
#        endif
#    endif''')
    if text!=path.read_text():path.write_text(text)


if __name__=='__main__':
    import argparse
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('destination',type=Path);a=p.parse_args();install(a.destination)
