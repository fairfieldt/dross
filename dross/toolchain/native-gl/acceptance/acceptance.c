/* Functional acceptance of the public context API and Mesa's real GL pipeline.
 * Not linked into applications unless the checker entrypoint is referenced. */
#include "dross_gl.h"
#include <GL/glcorearb.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

_Static_assert(DROSS_GL_ZINK_HONEYKRISP == 2, "qualified Honeykrisp driver ABI");
_Static_assert(sizeof(struct dross_gl_create_error) == 12, "creation error ABI");
_Static_assert(sizeof(struct dross_gl_drain_error) == 12, "drain error ABI");

int dross_gl_acceptance(int es);

#define FUNCTIONS(X) \
    X(GETSTRING, GetString) X(GETSTRINGI, GetStringi) X(GETINTEGERV, GetIntegerv) X(GETERROR, GetError) \
    X(VIEWPORT, Viewport) X(CLEARCOLOR, ClearColor) X(CLEAR, Clear) X(READPIXELS, ReadPixels) \
    X(CREATESHADER, CreateShader) X(SHADERSOURCE, ShaderSource) X(COMPILESHADER, CompileShader) \
    X(GETSHADERIV, GetShaderiv) X(GETSHADERINFOLOG, GetShaderInfoLog) \
    X(CREATEPROGRAM, CreateProgram) X(ATTACHSHADER, AttachShader) X(BINDATTRIBLOCATION, BindAttribLocation) \
    X(LINKPROGRAM, LinkProgram) X(GETPROGRAMIV, GetProgramiv) X(GETPROGRAMINFOLOG, GetProgramInfoLog) \
    X(USEPROGRAM, UseProgram) X(GENVERTEXARRAYS, GenVertexArrays) X(BINDVERTEXARRAY, BindVertexArray) \
    X(GENBUFFERS, GenBuffers) X(BINDBUFFER, BindBuffer) X(BUFFERDATA, BufferData) \
    X(ENABLEVERTEXATTRIBARRAY, EnableVertexAttribArray) X(VERTEXATTRIBPOINTER, VertexAttribPointer) \
    X(DRAWARRAYS, DrawArrays) X(GETUNIFORMLOCATION, GetUniformLocation) X(UNIFORM1F, Uniform1f) \
    X(FINISH, Finish) X(DELETEBUFFERS, DeleteBuffers) X(DELETEVERTEXARRAYS, DeleteVertexArrays) \
    X(DELETEPROGRAM, DeleteProgram) X(DELETESHADER, DeleteShader) \
    X(GENTEXTURES, GenTextures) X(BINDTEXTURE, BindTexture) X(TEXIMAGE2D, TexImage2D) \
    X(TEXPARAMETERI, TexParameteri) X(GENFRAMEBUFFERS, GenFramebuffers) X(BINDFRAMEBUFFER, BindFramebuffer) \
    X(FRAMEBUFFERTEXTURE2D, FramebufferTexture2D) X(CHECKFRAMEBUFFERSTATUS, CheckFramebufferStatus) \
    X(DELETETEXTURES, DeleteTextures) X(DELETEFRAMEBUFFERS, DeleteFramebuffers) X(DISABLE, Disable)

struct gl {
#define FIELD(type, name) PFNGL##type##PROC name;
    FUNCTIONS(FIELD)
#undef FIELD
};

static int load(struct gl *gl)
{
#define LOAD(type, name) \
    gl->name = (PFNGL##type##PROC)dross_gl_get_proc_address("gl" #name); \
    if (!gl->name) { printf("native-gl: missing gl%s\n", #name); return 0; }
    FUNCTIONS(LOAD)
#undef LOAD
    return 1;
}

static int native_fd_interop_rejected(struct gl *gl)
{
    GLint count = 0;
    gl->GetIntegerv(GL_NUM_EXTENSIONS, &count);
    for (GLint i = 0; i < count; i++) {
        const char *name = (const char *)gl->GetStringi(GL_EXTENSIONS, i);
        if (!name || !strcmp(name, "GL_EXT_memory_object_fd") ||
            !strcmp(name, "GL_EXT_semaphore_fd")) {
            printf("native-gl: unavailable native fd extension advertised\n");
            return 0;
        }
    }
    if (gl->GetError() != GL_NO_ERROR)
        return 0;
    /* Signatures and opaque-fd enum are from Mesa's include/GL/glext.h. Core
     * headers omit these extension typedefs; lookup is deliberately optional. */
    typedef void (*import_memory_fd)(GLuint, GLuint64, GLenum, GLint);
    typedef void (*import_semaphore_fd)(GLuint, GLenum, GLint);
    enum { HANDLE_TYPE_OPAQUE_FD = 0x9586 };
    import_memory_fd memory = (import_memory_fd)dross_gl_get_proc_address("glImportMemoryFdEXT");
    import_semaphore_fd semaphore = (import_semaphore_fd)dross_gl_get_proc_address("glImportSemaphoreFdEXT");
    if (memory) {
        memory(0, 0, HANDLE_TYPE_OPAQUE_FD, -1);
        if (gl->GetError() != GL_INVALID_OPERATION) {
            printf("native-gl: native memory-fd import was not rejected\n");
            return 0;
        }
    }
    if (semaphore) {
        semaphore(0, HANDLE_TYPE_OPAQUE_FD, -1);
        if (gl->GetError() != GL_INVALID_OPERATION) {
            printf("native-gl: native semaphore-fd import was not rejected\n");
            return 0;
        }
    }
    return 1;
}

static GLuint shader(struct gl *gl, GLenum stage, const char *source)
{
    GLuint id = gl->CreateShader(stage);
    gl->ShaderSource(id, 1, &source, NULL);
    gl->CompileShader(id);
    GLint compiled = 0;
    gl->GetShaderiv(id, GL_COMPILE_STATUS, &compiled);
    if (!compiled) {
        char message[2048] = "";
        gl->GetShaderInfoLog(id, sizeof(message), NULL, message);
        printf("native-gl: shader compilation failed: %s\n", message);
        gl->DeleteShader(id);
        return 0;
    }
    return id;
}

static int read_clear(struct gl *gl, unsigned width, unsigned height)
{
    size_t bytes = (size_t)width * height * 4;
    unsigned char *storage = malloc(bytes + 32);
    if (!storage)
        return 0;
    memset(storage, 0xa5, bytes + 32);
    gl->ReadPixels(0, 0, width, height, GL_RGBA, GL_UNSIGNED_BYTE, storage + 16);
    static const unsigned char color[4] = {10, 20, 30, 255};
    int good = gl->GetError() == GL_NO_ERROR;
    for (size_t i = 0; i < bytes; i += 4)
        good &= memcmp(storage + 16 + i, color, 4) == 0;
    for (unsigned i = 0; i < 16; i++)
        good &= storage[i] == 0xa5 && storage[16 + bytes + i] == 0xa5;
    free(storage);
    return good;
}

static int draw_pattern(struct gl *gl, int es)
{
    const char *vertex = es ?
        "#version 300 es\nin vec2 position; void main() { gl_Position = vec4(position, 0., 1.); }\n" :
        "#version 150\nin vec2 position; void main() { gl_Position = vec4(position, 0., 1.); }\n";
    const char *fragment = es ?
        "#version 300 es\nprecision highp float; uniform float blue; out vec4 color;\n"
        "void main() { vec2 p = floor(gl_FragCoord.xy); if (p.x >= 16. && p.x < 48. && p.y >= 16. && p.y < 48.) discard; color = vec4(p * 4. / 255., blue, 1.); }\n" :
        "#version 150\nuniform float blue; out vec4 color;\n"
        "void main() { vec2 p = floor(gl_FragCoord.xy); if (p.x >= 16. && p.x < 48. && p.y >= 16. && p.y < 48.) discard; color = vec4(p * 4. / 255., blue, 1.); }\n";
    GLuint vs = shader(gl, GL_VERTEX_SHADER, vertex);
    GLuint fs = shader(gl, GL_FRAGMENT_SHADER, fragment);
    if (!vs || !fs)
        return 0;
    GLuint program = gl->CreateProgram();
    gl->AttachShader(program, vs);
    gl->AttachShader(program, fs);
    gl->BindAttribLocation(program, 0, "position");
    gl->LinkProgram(program);
    GLint linked = 0;
    gl->GetProgramiv(program, GL_LINK_STATUS, &linked);
    if (!linked) {
        char message[2048] = "";
        gl->GetProgramInfoLog(program, sizeof(message), NULL, message);
        printf("native-gl: program link failed: %s\n", message);
        return 0;
    }
    GLuint vao, buffer;
    gl->GenVertexArrays(1, &vao);
    gl->BindVertexArray(vao);
    gl->GenBuffers(1, &buffer);
    gl->BindBuffer(GL_ARRAY_BUFFER, buffer);
    static const float triangle[] = {-1, -1, 3, -1, -1, 3};
    gl->BufferData(GL_ARRAY_BUFFER, sizeof(triangle), triangle, GL_STATIC_DRAW);
    gl->VertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, NULL);
    gl->EnableVertexAttribArray(0);
    gl->Viewport(0, 0, 64, 64);
    gl->ClearColor(10. / 255., 20. / 255., 30. / 255., 1.);
    gl->Clear(GL_COLOR_BUFFER_BIT);
    gl->UseProgram(program);
    gl->Uniform1f(gl->GetUniformLocation(program, "blue"), 64. / 255.);
    gl->DrawArrays(GL_TRIANGLES, 0, 3);
    gl->Finish();
    unsigned char pixels[64 * 64 * 4];
    gl->ReadPixels(0, 0, 64, 64, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
    unsigned wrong = 0;
    for (unsigned y = 0; y < 64; y++) {
        for (unsigned x = 0; x < 64; x++) {
            unsigned char shaded[4] = {x * 4, y * 4, 64, 255};
            static const unsigned char cleared[4] = {10, 20, 30, 255};
            const unsigned char *expected = x >= 16 && x < 48 && y >= 16 && y < 48 ? cleared : shaded;
            wrong += memcmp(pixels + (y * 64 + x) * 4, expected, 4) != 0;
        }
    }
    gl->UseProgram(0);
    gl->DeleteBuffers(1, &buffer);
    gl->DeleteVertexArrays(1, &vao);
    gl->DeleteProgram(program);
    gl->DeleteShader(vs);
    gl->DeleteShader(fs);
    if (wrong)
        printf("native-gl: shader pattern has %u wrong pixels\n", wrong);
    return !wrong && gl->GetError() == GL_NO_ERROR;
}

static int acceptance(enum dross_gl_driver driver, int es)
{
    struct dross_gl_create_error error;
    struct dross_gl_context *context = driver ? dross_gl_create_hardware(
        driver, es ? DROSS_GL_ES : DROSS_GL_CORE, 3, es ? 0 : 2, 64, 64, &error) :
        dross_gl_create_software(es ? DROSS_GL_ES : DROSS_GL_CORE, 3, es ? 0 : 2, 64, 64, &error);
    if (!context) {
        printf("native-gl: failed to create %s context stage=%d errno=%d mesa=%d\n",
               es ? "GLES 3.0" : "GL 3.2", error.stage, error.error_number, error.mesa_error);
        return 1;
    }
    struct gl gl;
    int good = load(&gl);
    if (good) {
        printf("native-gl: %s / %s\n", gl.GetString(GL_RENDERER), gl.GetString(GL_VERSION));
        if (driver)
            good &= strstr((const char *)gl.GetString(GL_RENDERER), "zink") != NULL;
        GLint major = 0;
        gl.GetIntegerv(GL_MAJOR_VERSION, &major);
        good &= major >= 3;
        good &= dross_gl_get_proc_address("glDrossFunctionThatDoesNotExist") == NULL;
        good &= native_fd_interop_rejected(&gl);
        gl.Disable(GL_DITHER);
        good &= draw_pattern(&gl, es);

        GLuint texture, framebuffer;
        gl.GenTextures(1, &texture);
        gl.BindTexture(GL_TEXTURE_2D, texture);
        gl.TexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, 64, 64, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
        gl.TexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        gl.TexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        gl.GenFramebuffers(1, &framebuffer);
        gl.BindFramebuffer(GL_FRAMEBUFFER, framebuffer);
        gl.FramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
        good &= gl.CheckFramebufferStatus(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
        good &= draw_pattern(&gl, es);
        gl.BindFramebuffer(GL_FRAMEBUFFER, 0);
        gl.DeleteFramebuffers(1, &framebuffer);
        gl.DeleteTextures(1, &texture);

        good &= !dross_gl_resize(context, 0, 48);
        good &= dross_gl_resize(context, 80, 48) == 1;
        gl.Viewport(0, 0, 80, 48);
        gl.ClearColor(10. / 255., 20. / 255., 30. / 255., 1.);
        gl.Clear(GL_COLOR_BUFFER_BIT);
        gl.Finish();
        good &= read_clear(&gl, 80, 48);
        good &= dross_gl_release_current(context) == 1;
        good &= !dross_gl_release_current(context);
        good &= dross_gl_make_current(context) == 1;
        good &= read_clear(&gl, 80, 48);
    }
    int destroyed = dross_gl_destroy(context);
    if (destroyed != 1) {
        struct dross_gl_drain_error failure;
        dross_gl_drain(context, &failure);
        printf("native-gl: drain failed stage=%d errno=%d driver=%d; context retained\n",
               failure.stage, failure.error_number, failure.driver_status);
        good = 0;
    }
    if (good)
        printf("native-gl: %s default framebuffer, shader/uniform/discard, FBO and resize passed\n", es ? "GLES" : "GL");
    return good ? 0 : 1;
}

int dross_gl_acceptance(int es)
{
    return acceptance(0, es);
}

int dross_gl_hardware_acceptance(int driver, int es);
int dross_gl_hardware_acceptance(int driver, int es)
{
    return acceptance(driver, es);
}
