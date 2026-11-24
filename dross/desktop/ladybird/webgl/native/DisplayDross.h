// Native offscreen ANGLE display. All GLES validation remains in upstream ANGLE.
#pragma once

#include "libANGLE/renderer/gl/DisplayGL.h"
#include "libANGLE/renderer/gl/RendererGL.h"
#include <cstdint>
#include <thread>

namespace rx
{
class DisplayDross final : public DisplayGL
{
  public:
    explicit DisplayDross(const egl::DisplayState &state);
    ~DisplayDross() override;
    egl::Error initialize(egl::Display *) override;
    void terminate() override;
    egl::Error prepareForCall() override;
    egl::Error releaseThread() override;
    egl::Error makeCurrent(egl::Display *, egl::Surface *, egl::Surface *, gl::Context *) override;
    SurfaceImpl *createWindowSurface(const egl::SurfaceState &, EGLNativeWindowType,
                                     const egl::AttributeMap &) override;
    SurfaceImpl *createPbufferSurface(const egl::SurfaceState &, const egl::AttributeMap &) override;
    SurfaceImpl *createPixmapSurface(const egl::SurfaceState &, NativePixmapType,
                                     const egl::AttributeMap &) override;
    ContextImpl *createContext(const gl::State &, gl::ErrorSet *, const egl::Config *,
                               const gl::Context *, const egl::AttributeMap &) override;
    egl::ConfigSet generateConfigs() override;
    bool testDeviceLost() override;
    egl::Error restoreLostDevice(const egl::Display *) override;
    bool isValidNativeWindow(EGLNativeWindowType) const override;
    egl::Error waitClient(const gl::Context *) override;
    egl::Error waitNative(const gl::Context *, EGLint) override;
    gl::Version getMaxSupportedESVersion() const override;
    void initializeFrontendFeatures(angle::FrontendFeatures *) const override;
    void populateFeatureList(angle::FeatureList *) override;
    RendererGL *getRenderer() const override;

  private:
    egl::Error makeCurrentSurfaceless(gl::Context *) override;
    void generateExtensions(egl::DisplayExtensions *) const override;
    void generateCaps(egl::Caps *) const override;
    bool onOwnerThread() const;
    uint64_t mNativeContext = 0;
    std::thread::id mOwner;
    std::shared_ptr<RendererGL> mRenderer;
};
}
