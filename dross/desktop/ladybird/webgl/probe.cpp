// Native integration test: original ANGLE validation runs above real Mesa GL.
#define GL_GLEXT_PROTOTYPES 1
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <GLES2/gl2ext.h>
#include <GLES2/gl2ext_angle.h>
#include <native_gl.h>
#include "native/DisplayLease.h"
#include <cstdio>
#include <cstring>
#include <initializer_list>

#define CHECK(condition) do { if (!(condition)) { std::printf("ladybird-angle: line %d: %s (egl=%x gl=%x)\n", __LINE__, #condition, eglGetError(), glGetError()); return __LINE__; } } while (0)

static int pixels(EGLDisplay display, int version)
{
    GLuint texture, framebuffer;
    glGenTextures(1, &texture);
    glBindTexture(GL_TEXTURE_2D, texture);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, 16, 16, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
    glGenFramebuffers(1, &framebuffer);
    glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
    CHECK(glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE);
    unsigned char zero[16 * 16 * 4];
    std::memset(zero, 0xa5, sizeof(zero));
    glReadPixels(0, 0, 16, 16, GL_RGBA, GL_UNSIGNED_BYTE, zero);
    CHECK(glGetError() == GL_NO_ERROR);
    for (auto byte : zero) CHECK(byte == 0);

    const char* vertex = "attribute vec2 p; void main(){gl_Position=vec4(p,0.0,1.0);}";
    const char* fragment = "precision mediump float; void main(){gl_FragColor=vec4(0.25,0.5,0.75,1.0);}";
    GLuint vs = glCreateShader(GL_VERTEX_SHADER), fs = glCreateShader(GL_FRAGMENT_SHADER);
    glShaderSource(vs, 1, &vertex, nullptr); glCompileShader(vs);
    glShaderSource(fs, 1, &fragment, nullptr); glCompileShader(fs);
    GLint compiled = 0;
    glGetShaderiv(vs, GL_COMPILE_STATUS, &compiled); CHECK(compiled);
    glGetShaderiv(fs, GL_COMPILE_STATUS, &compiled); CHECK(compiled);
    GLuint bad = glCreateShader(GL_FRAGMENT_SHADER);
    const char* invalid = "precision mediump float; void main(){gl_FragColor=missing;}";
    glShaderSource(bad, 1, &invalid, nullptr); glCompileShader(bad);
    glGetShaderiv(bad, GL_COMPILE_STATUS, &compiled); CHECK(!compiled);
    glDeleteShader(bad);
    GLuint program = glCreateProgram();
    glAttachShader(program, vs); glAttachShader(program, fs);
    glBindAttribLocation(program, 0, "p"); glLinkProgram(program);
    glGetProgramiv(program, GL_LINK_STATUS, &compiled); CHECK(compiled);
    glUseProgram(program);
    float vertices[] = {-1,-1, 3,-1, -1,3};
    GLuint buffer;
    glGenBuffers(1, &buffer); glBindBuffer(GL_ARRAY_BUFFER, buffer);
    glBufferData(GL_ARRAY_BUFFER, sizeof(vertices), vertices, GL_STATIC_DRAW);
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, nullptr);
    glEnableVertexAttribArray(0);
    glViewport(0, 0, 16, 16);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    CHECK(glGetError() == GL_NO_ERROR);
    CHECK(eglWaitClient());
    unsigned char pixel[4] {};
    glReadPixels(8, 8, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
    CHECK(pixel[0] >= 63 && pixel[0] <= 64 && pixel[1] >= 127 && pixel[1] <= 128 && pixel[2] >= 191 && pixel[2] <= 192 && pixel[3] == 255);
    glDrawArrays(GL_TRIANGLES, 0, 6); // WebGL must reject reads past the vertex buffer.
    CHECK(glGetError() == GL_INVALID_OPERATION);
    auto robust = reinterpret_cast<PFNGLREADPIXELSROBUSTANGLEPROC>(eglGetProcAddress("glReadPixelsRobustANGLE"));
    CHECK(robust);
    unsigned char guard[8]; std::memset(guard, 0x5a, sizeof(guard));
    GLsizei length=-1, columns=-1, rows=-1;
    robust(0, 0, 16, 16, GL_RGBA, GL_UNSIGNED_BYTE, 4, &length, &columns, &rows, guard);
    CHECK(glGetError() == GL_INVALID_OPERATION);
    for (auto byte : guard) CHECK(byte == 0x5a);

    // Ganesh has an independent native GL context. Switching back through EGL
    // must restore ANGLE's context even when its logical EGL context is unchanged.
    uint64_t other = ladybird_gl_create(0, 3, 3, 2, 2); CHECK(other);
    CHECK(ladybird_gl_drain(other));
    CHECK(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, eglGetCurrentContext()));
    std::memset(pixel, 0, sizeof(pixel));
    glReadPixels(8, 8, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
    CHECK(pixel[0] >= 63 && pixel[0] <= 64 && pixel[3] == 255);
    CHECK(ladybird_gl_destroy(other));
    CHECK(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, eglGetCurrentContext()));

    // Reallocate the drawing buffer, preserving original robust zero-fill.
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, 7, 9, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
    CHECK(glCheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE);
    std::memset(pixel, 0xa5, sizeof(pixel));
    glReadPixels(6, 8, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, pixel);
    CHECK(pixel[0] == 0 && pixel[1] == 0 && pixel[2] == 0 && pixel[3] == 0);
    glDeleteBuffers(1, &buffer); glDeleteProgram(program);
    glDeleteShader(vs); glDeleteShader(fs);
    glDeleteFramebuffers(1, &framebuffer); glDeleteTextures(1, &texture);
    CHECK(glGetError() == GL_NO_ERROR);
    CHECK(eglWaitClient());
    std::printf("ladybird-angle: WebGL%d pixels and validation passed\n", version - 1);
    return 0;
}

extern "C" int ladybird_angle_probe()
{
    EGLAttrib platform[] = {EGL_PLATFORM_ANGLE_TYPE_ANGLE, EGL_PLATFORM_ANGLE_TYPE_OPENGL_ANGLE, EGL_NONE};
    auto display = eglGetPlatformDisplay(EGL_PLATFORM_ANGLE_ANGLE, EGL_DEFAULT_DISPLAY, platform);
    CHECK(display != EGL_NO_DISPLAY);
    EGLint major, minor;
    CHECK(ladybird_egl_acquire_display(display, &major, &minor));
    CHECK(ladybird_egl_acquire_display(display, &major, &minor));
    CHECK(eglBindAPI(EGL_OPENGL_ES_API));
    std::printf("ladybird-angle: EGL %d.%d %s\n", major, minor, eglQueryString(display, EGL_VENDOR));
    for (int version : {2, 3}) {
        EGLint config_attributes[] = {EGL_SURFACE_TYPE, 0, EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8,
            EGL_ALPHA_SIZE, 8, EGL_RENDERABLE_TYPE, version == 2 ? EGL_OPENGL_ES2_BIT : EGL_OPENGL_ES3_BIT, EGL_NONE};
        EGLConfig config; EGLint count=0;
        CHECK(eglChooseConfig(display, config_attributes, &config, 1, &count) && count == 1);
        EGLint attributes[] = {EGL_CONTEXT_CLIENT_VERSION, version,
            EGL_CONTEXT_WEBGL_COMPATIBILITY_ANGLE, EGL_TRUE, EGL_ROBUST_RESOURCE_INITIALIZATION_ANGLE, EGL_TRUE,
            EGL_CONTEXT_OPENGL_BACKWARDS_COMPATIBLE_ANGLE, EGL_FALSE, EGL_CONTEXT_CLIENT_ARRAYS_ENABLED_ANGLE, EGL_FALSE, EGL_NONE};
        auto context = eglCreateContext(display, config, EGL_NO_CONTEXT, attributes);
        CHECK(context != EGL_NO_CONTEXT);
        CHECK(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context));
        std::printf("ladybird-angle: WebGL%d GL_RENDERER=%s\n", version - 1, glGetString(GL_RENDERER));
        int result = pixels(display, version); if (result) return result;
        if (version == 2) {
            // Closing one canvas must not terminate the display of another.
            ladybird_egl_release_display(display);
            CHECK(eglQueryString(display, EGL_VERSION));
            CHECK(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context));
        }
        GLuint private_texture;
        glGenTextures(1, &private_texture); glBindTexture(GL_TEXTURE_2D, private_texture);
        CHECK(glIsTexture(private_texture));
        auto isolated = eglCreateContext(display, config, EGL_NO_CONTEXT, attributes);
        CHECK(isolated != EGL_NO_CONTEXT);
        CHECK(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, isolated));
        CHECK(!glIsTexture(private_texture));
        CHECK(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context));
        CHECK(glIsTexture(private_texture));
        glDeleteTextures(1, &private_texture);
        CHECK(eglDestroyContext(display, isolated));
        // The web-visible lose-context path remains ANGLE's implementation.
        // It must stop dispatch while retaining the separate native owner.
        glRequestExtensionANGLE("GL_CHROMIUM_lose_context");
        CHECK(glGetError() == GL_NO_ERROR);
        glLoseContextCHROMIUM(GL_GUILTY_CONTEXT_RESET_EXT, GL_INNOCENT_CONTEXT_RESET_EXT);
        glClear(GL_COLOR_BUFFER_BIT);
        CHECK(glGetError() == GL_CONTEXT_LOST_KHR);
        CHECK(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT));
        CHECK(eglDestroyContext(display, context));
    }
    ladybird_egl_release_display(display);
    // A failed creation attempt also releases the final display owner.
    CHECK(ladybird_egl_acquire_display(display, &major, &minor));
    EGLint invalid_attributes[] = {EGL_CONTEXT_CLIENT_VERSION, 99, EGL_NONE};
    CHECK(eglCreateContext(display, EGL_NO_CONFIG_KHR, EGL_NO_CONTEXT, invalid_attributes) == EGL_NO_CONTEXT);
    CHECK(eglGetError() != EGL_SUCCESS);
    ladybird_egl_release_display(display);
    CHECK(eglReleaseThread());
    return 0;
}
