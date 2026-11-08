/* Renders a shader-computed pattern to an FBO through EGL surfaceless and
 * checks every pixel. A gradient, a uniform and a discard region mean correct
 * output needs both shader stages to run. Prints GL_RENDERER and PASS or FAIL. */
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

enum { SIZE = 64, BLUE = 64 };
static const unsigned char CLEARED[4] = {10, 20, 30, 255};

#ifdef OSCAR_WINDOW
/* From oscar-glwindow. */
unsigned *oscar_window_open(unsigned width, unsigned height, const char *title);
int oscar_window_present(unsigned long long ms);
enum { SCALE = 8 };
static unsigned *window;

/* The window, if this process was given one. Before Mesa: its bootstrap message also names gpud's channel. */
static void open_window(void) { window = oscar_window_open(SIZE * SCALE, SIZE * SCALE, "OpenGL"); }

/* Show the checked pixels in the window. */
static int show(const unsigned char *pixels) {
    if (!window) return 0;
    for (int y = 0; y < SIZE * SCALE; y++) {
        for (int x = 0; x < SIZE * SCALE; x++) {
            const unsigned char *p = pixels + (y / SCALE * SIZE + x / SCALE) * 4;
            window[y * SIZE * SCALE + x] = (unsigned)p[0] << 16 | (unsigned)p[1] << 8 | p[2];
        }
    }
    int status = oscar_window_present(5000);
    printf("oscar-glcheck: window present %d\n", status);
    /* Long enough for the display owner to read it back, or a camera to see it. */
    if (!status) sleep(10);
    return status;
}
#else
static void open_window(void) {}
static int show(const unsigned char *pixels) { (void)pixels; return 0; }
#endif

static const char *VERTEX =
    "attribute vec2 position;\n"
    "void main() { gl_Position = vec4(position, 0.0, 1.0); }\n";
static const char *FRAGMENT =
    "precision highp float;\n"
    "uniform float blue;\n"
    "void main() {\n"
    "    vec2 cell = floor(gl_FragCoord.xy);\n"
    "    if (cell.x >= 16.0 && cell.x < 48.0 && cell.y >= 16.0 && cell.y < 48.0) discard;\n"
    "    gl_FragColor = vec4(cell * 4.0 / 255.0, blue, 1.0);\n"
    "}\n";

static GLuint compile(GLenum type, const char *source) {
    GLuint shader = glCreateShader(type);
    glShaderSource(shader, 1, &source, NULL);
    glCompileShader(shader);
    GLint ok = 0;
    glGetShaderiv(shader, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        char log[1024] = "";
        glGetShaderInfoLog(shader, sizeof log, NULL, log);
        printf("oscar-glcheck: shader compile: %s\n", log);
        return 0;
    }
    return shader;
}

static int fail(const char *what) {
    printf("oscar-glcheck: %s (EGL %#x, GL %#x)\nFAIL\n", what, eglGetError(), glGetError());
    return 1;
}

int main(void) {
    open_window();
    PFNEGLGETPLATFORMDISPLAYEXTPROC get_display =
        (PFNEGLGETPLATFORMDISPLAYEXTPROC)eglGetProcAddress("eglGetPlatformDisplayEXT");
    if (!get_display) return fail("no eglGetPlatformDisplayEXT");
    EGLDisplay display = get_display(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, NULL);
    EGLint major, minor;
    if (display == EGL_NO_DISPLAY || !eglInitialize(display, &major, &minor)) return fail("eglInitialize");
    if (!eglBindAPI(EGL_OPENGL_ES_API)) return fail("eglBindAPI");
    static const EGLint config_attributes[] = {EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_NONE};
    static const EGLint context_attributes[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
    EGLConfig config;
    EGLint configs = 0;
    if (!eglChooseConfig(display, config_attributes, &config, 1, &configs) || !configs) return fail("eglChooseConfig");
    EGLContext context = eglCreateContext(display, config, EGL_NO_CONTEXT, context_attributes);
    if (context == EGL_NO_CONTEXT) return fail("eglCreateContext");
    if (!eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context)) return fail("eglMakeCurrent");
    printf("oscar-glcheck: GL_RENDERER %s\n", glGetString(GL_RENDERER));
    printf("oscar-glcheck: GL_VERSION %s\n", glGetString(GL_VERSION));

    GLuint texture, framebuffer, buffer;
    glGenTextures(1, &texture);
    glBindTexture(GL_TEXTURE_2D, texture);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, SIZE, SIZE, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
    glGenFramebuffers(1, &framebuffer);
    glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
    if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) return fail("framebuffer");

    GLuint vertex = compile(GL_VERTEX_SHADER, VERTEX), fragment = compile(GL_FRAGMENT_SHADER, FRAGMENT);
    if (!vertex || !fragment) return fail("shader");
    GLuint program = glCreateProgram();
    glAttachShader(program, vertex);
    glAttachShader(program, fragment);
    glBindAttribLocation(program, 0, "position");
    glLinkProgram(program);
    GLint linked = 0;
    glGetProgramiv(program, GL_LINK_STATUS, &linked);
    if (!linked) return fail("link");

    static const GLfloat triangle[] = {-1, -1, 3, -1, -1, 3};
    glGenBuffers(1, &buffer);
    glBindBuffer(GL_ARRAY_BUFFER, buffer);
    glBufferData(GL_ARRAY_BUFFER, sizeof triangle, triangle, GL_STATIC_DRAW);
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, 0);
    glEnableVertexAttribArray(0);
    glViewport(0, 0, SIZE, SIZE);
    glClearColor(CLEARED[0] / 255.0f, CLEARED[1] / 255.0f, CLEARED[2] / 255.0f, 1);
    glClear(GL_COLOR_BUFFER_BIT);
    glUseProgram(program);
    glUniform1f(glGetUniformLocation(program, "blue"), BLUE / 255.0f);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    glFinish();

    static unsigned char pixels[SIZE * SIZE * 4];
    glReadPixels(0, 0, SIZE, SIZE, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
    if (glGetError() != GL_NO_ERROR) return fail("glReadPixels");
    unsigned wrong = 0;
    for (int y = 0; y < SIZE; y++) {
        for (int x = 0; x < SIZE; x++) {
            const unsigned char *got = pixels + (y * SIZE + x) * 4;
            unsigned char shaded[4] = {(unsigned char)(x * 4), (unsigned char)(y * 4), BLUE, 255};
            const unsigned char *want = x >= 16 && x < 48 && y >= 16 && y < 48 ? CLEARED : shaded;
            if (memcmp(got, want, 4)) {
                if (!wrong++) {
                    printf("oscar-glcheck: pixel %d,%d is %u %u %u %u, expected %u %u %u %u\n", x, y, got[0], got[1],
                           got[2], got[3], want[0], want[1], want[2], want[3]);
                }
            }
        }
    }
    printf("oscar-glcheck: %d pixels, %u wrong\n", SIZE * SIZE, wrong);
    if (wrong || show(pixels)) {
        puts("FAIL");
        return 1;
    }
    puts("PASS");
    return 0;
}
