# Composing client surfaces without copies (oscar-windowd-gpu)

Plan for the window server's side; the app side (GPU apps drawing into their surface) is #2056's.

## Today

A shared window's pixels are copied three times on the CPU before the GPU reads them, each time only where damaged:

1. `Server::present_damage` → `Window::read_frame`: the client's surface into the window's `front` canvas
   (desktop/core/src/server.rs).
2. `Frame::window_words`: `front` into the frame's recording words (desktop/gpu/src/lib.rs).
3. `Renderer::submit`: the words into the host-visible upload buffer, which the fragment shader reads (mode 1).

FrameDone goes to the client once its frame is copied (paced: once the renderer takes the scene,
desktop/native/src/windowd.rs `HeldFrames`), and the client may draw into its surface again.

## Change

Surfaces are whole 16 KiB granules of contiguous memory (290998784), which the AGX imports as host memory, as
windowd-gpu already imports the scanout (`import_output`, `NativeMapping::alias`).

- Renderer: `import_surface` imports a surface's memory as a storage buffer with its own descriptor set, cached by
  surface (connection, window, generation, index) and kept until a frame that no longer draws it has completed.
  A new draw mode samples it: the draw binds that set; the shader is unchanged apart from the mode.
- Painter: a `window(id, front, x, y)` call beside `blit`, defaulting to `blit(front)`. windowd-gpu's `Frame` draws
  an imported surface for it, else copies `front` as now.
- Server: a window marked direct skips `read_frame` and only takes damage. Its FrameDone is held until the GPU frame
  that read the surface has completed, not when the scene is taken, so the client never draws into a surface the
  GPU is reading.
- Fallback: before composing on the CPU, every direct window's surface is read whole into `front` and the mark
  cleared; `read_frame` then runs as today. `front` stays the CPU path's only source, and is also what a window
  that replaces another shows until its first frame.

## Open questions

- Which surface a present names when a client has more than one (`AddSurface`); `PresentShared` reads the oldest.
- A client can write its surface while the GPU reads it if it ignores FrameDone; that tears only its own window.
- Surface memory mapped READ-only in windowd: the import may need a writable alias, as the scanout's has.

## Measurements

Before and after, on hallow with Quake (timedemo) and the browser: windowd's CPU time per composed frame,
frames per second, and that kmsg shows no import error while the direct-draw counter moves.
