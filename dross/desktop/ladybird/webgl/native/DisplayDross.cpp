// Native offscreen ANGLE display. Copyright 2026; SPDX-License-Identifier: BSD-3-Clause
#include "libANGLE/renderer/gl/dross/DisplayDross.h"
#include "libANGLE/Context.h"
#include "libANGLE/Display.h"
#include "libANGLE/renderer/gl/ContextGL.h"
#include "native_gl.h"

namespace rx
{
namespace
{
class FunctionsDross final : public FunctionsGL
{
  public:
    explicit FunctionsDross(uint64_t context) : mContext(context) {}
  private:
    void *loadProcAddress(const std::string &name) const override
    {
        return reinterpret_cast<void *>(ladybird_gl_get_proc_address(mContext, name.c_str()));
    }
    uint64_t mContext;
};
}

DisplayDross::DisplayDross(const egl::DisplayState &state) : DisplayGL(state) {}
DisplayDross::~DisplayDross() { terminate(); }

bool DisplayDross::onOwnerThread() const { return mOwner == std::this_thread::get_id(); }

egl::Error DisplayDross::initialize(egl::Display *display)
{
    mOwner = std::this_thread::get_id();
    // Backend selection was fixed by the compositor's native bootstrap. A failed
    // hardware context must never be replaced with a software context here.
    mNativeContext = ladybird_gl_create(0, 3, 3, 1, 1);
    if (!mNativeContext)
        return egl::Error(EGL_NOT_INITIALIZED, "Native GL context creation failed.");
    std::unique_ptr<FunctionsGL> functions(new FunctionsDross(mNativeContext));
    functions->initialize(display->getAttributeMap());
    mRenderer = std::make_shared<RendererGL>(std::move(functions), display->getAttributeMap(), this);
    if (mRenderer->getMaxSupportedESVersion() < gl::Version(2, 0))
    {
        terminate();
        return egl::Error(EGL_NOT_INITIALIZED, "Native GL cannot implement GLES 2.");
    }
    return DisplayGL::initialize(display);
}

void DisplayDross::terminate()
{
    if (!mNativeContext)
        return;
    // Renderer destruction deletes GL names. Check completion before allowing
    // that ownership to unwind; failed hardware drain keeps process custody.
    if (!onOwnerThread() || !ladybird_gl_make_current(mNativeContext)
        || !ladybird_gl_drain(mNativeContext))
        ladybird_gl_retain_custody();
    mRenderer.reset();
    if (!ladybird_gl_destroy(mNativeContext))
        ladybird_gl_retain_custody();
    mNativeContext = 0;
    DisplayGL::terminate();
}

egl::Error DisplayDross::prepareForCall()
{
    if (!mNativeContext)
        return egl::Error(EGL_NOT_INITIALIZED, "Native GL display is not initialized.");
    if (!onOwnerThread())
        return egl::Error(EGL_BAD_ACCESS, "Native GL contexts stay on their owner thread.");
    if (!ladybird_gl_make_current(mNativeContext))
        return egl::Error(EGL_CONTEXT_LOST, "Native GL context is unavailable.");
    return egl::NoError();
}

egl::Error DisplayDross::releaseThread()
{
    if (!mNativeContext)
        return egl::NoError();
    if (!onOwnerThread())
        return egl::Error(EGL_BAD_ACCESS, "Native GL contexts stay on their owner thread.");
    if (!ladybird_gl_release_current(mNativeContext))
        return egl::Error(EGL_CONTEXT_LOST, "Native GL release failed.");
    return egl::NoError();
}

egl::Error DisplayDross::makeCurrent(egl::Display *display, egl::Surface *draw,
                                    egl::Surface *read, gl::Context *context)
{
    ANGLE_TRY(prepareForCall());
    if (draw || read)
        return egl::Error(EGL_BAD_SURFACE, "Native WebGL uses offscreen framebuffer objects.");
    return DisplayGL::makeCurrent(display, draw, read, context);
}

egl::Error DisplayDross::makeCurrentSurfaceless(gl::Context *) { return prepareForCall(); }

SurfaceImpl *DisplayDross::createWindowSurface(const egl::SurfaceState &, EGLNativeWindowType,
                                              const egl::AttributeMap &) { return nullptr; }
SurfaceImpl *DisplayDross::createPbufferSurface(const egl::SurfaceState &,
                                               const egl::AttributeMap &) { return nullptr; }
SurfaceImpl *DisplayDross::createPixmapSurface(const egl::SurfaceState &, NativePixmapType,
                                              const egl::AttributeMap &) { return nullptr; }

ContextImpl *DisplayDross::createContext(const gl::State &state, gl::ErrorSet *errors,
                                        const egl::Config *, const gl::Context *,
                                        const egl::AttributeMap &)
{
    return new ContextGL(state, errors, mRenderer, RobustnessVideoMemoryPurgeStatus::NOT_REQUESTED);
}

egl::ConfigSet DisplayDross::generateConfigs()
{
    egl::Config config;
    config.redSize = config.greenSize = config.blueSize = config.alphaSize = 8;
    config.bufferSize = 32;
    config.depthSize = 24;
    config.stencilSize = 8;
    config.colorBufferType = EGL_RGB_BUFFER;
    config.configCaveat = EGL_NONE;
    config.nativeRenderable = EGL_FALSE;
    config.transparentType = EGL_NONE;
    config.renderTargetFormat = GL_RGBA8;
    config.depthStencilFormat = GL_DEPTH24_STENCIL8;
    config.surfaceType = 0;
    config.conformant = EGL_OPENGL_ES2_BIT;
    if (getMaxSupportedESVersion() >= gl::Version(3, 0))
        config.conformant |= EGL_OPENGL_ES3_BIT_KHR;
    config.renderableType = config.conformant;
    config.colorComponentType = EGL_COLOR_COMPONENT_TYPE_FIXED_EXT;
    egl::ConfigSet configs;
    configs.add(config);
    return configs;
}

bool DisplayDross::testDeviceLost()
{
    return !mNativeContext || !onOwnerThread() || ladybird_gl_lost(mNativeContext);
}

egl::Error DisplayDross::restoreLostDevice(const egl::Display *)
{
    // A new compositor must obtain a fresh admitted owner; recreating a display
    // does not prove that the old device's submissions have been retired.
    return egl::Error(EGL_CONTEXT_LOST, "Native GPU admission must be renewed after device loss.");
}

bool DisplayDross::isValidNativeWindow(EGLNativeWindowType) const { return false; }

egl::Error DisplayDross::waitClient(const gl::Context *)
{
    ANGLE_TRY(prepareForCall());
    if (!ladybird_gl_drain(mNativeContext))
        return egl::Error(EGL_CONTEXT_LOST, "Native GL completion failed.");
    return egl::NoError();
}

egl::Error DisplayDross::waitNative(const gl::Context *context, EGLint engine)
{
    if (engine != EGL_CORE_NATIVE_ENGINE)
        return egl::Error(EGL_BAD_PARAMETER, "Invalid native engine.");
    return waitClient(context);
}

gl::Version DisplayDross::getMaxSupportedESVersion() const
{
    return mRenderer ? mRenderer->getMaxSupportedESVersion() : gl::Version(0, 0);
}
void DisplayDross::initializeFrontendFeatures(angle::FrontendFeatures *features) const
{
    mRenderer->initializeFrontendFeatures(features);
}
void DisplayDross::populateFeatureList(angle::FeatureList *features)
{
    mRenderer->getFeatures().populateFeatureList(features);
}
RendererGL *DisplayDross::getRenderer() const { return mRenderer.get(); }
void DisplayDross::generateExtensions(egl::DisplayExtensions *extensions) const
{
    DisplayGL::generateExtensions(extensions);
    extensions->surfacelessContext = true;
}
void DisplayDross::generateCaps(egl::Caps *caps) const { caps->textureNPOT = true; }
}
