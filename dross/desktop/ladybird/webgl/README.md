# Native WebGL

The pinned ANGLE compiler, GLES frontend and OpenGL backend run inside Ladybird's
original Compositor process. `DisplayDross` obtains an offscreen context through
`graphics/include/native_gl.h`. The graphics provider selects software Mesa when
no GPU is delegated, or admitted native Vulkan with Mesa Zink when both device and
driver grants exist. A failed hardware context never falls back to software.

The original WebGL compatibility, robust resource initialization and disabled
client-array attributes remain enabled. ANGLE validates the original generated
WebGL command stream. WebContent receives no GPU grant. Native context activation
and completion are checked before readback or retirement; failed completion keeps
device custody. WebGL pixels currently pass through the original CPU painting
surface into Skia, including when the rendering itself uses a GPU.

`build.py --arch ARCH` builds the authenticated ANGLE source and native display
archive. The full browser builder invokes it before compiling the compositor.
Archives, generated source and objects stay in `../target/webgl/ARCH`.

The `ladybird-webgl-check` catalog test is an ordinary native app. Deploy it with
`desktop/tools/ship.py --test ladybird-webgl-check` using the running target's
normal connection options, then launch `open ladybird-webgl-check`. Its recipe
builds the provider, Skia's shared zlib, ANGLE and the probe from this checkout.
The test requests no GPU authority and therefore checks the software provider.
It checks original WebGL 1/2 context attributes, shader rejection, exact rendered
pixels, zero initialization, bounded reads and vertex-buffer access, independent
context objects, native context switching, resize, context loss and retirement.
Hardware rendering is verified separately through the browser's normal GPU
delegation; compiling this test alone is not evidence of a rendering pass.
