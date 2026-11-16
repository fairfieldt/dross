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

## The window server's side (design, 2026-11-15)

windowd-gpu's step runs inside windowd's loop and sees only the Server and the Display; the surfaces and the
FrameDones are windowd's. So the Display carries what read-in-place needs, switched on by windowd-gpu:

- `Display::read_in_place()`: from then on, a present on a window whose surface is contiguous skips `read_frame`
  (`Server::present_direct`, which only takes the damage) and records the surface as the window's current one:
  key (connection, window, generation, index), pointer, bytes, width, height.
- The present's FrameDone, and a `PresentSurface`'s SurfaceReleased for the surface it replaces, are held with the
  number of the next frame to be submitted, and go out once windowd-gpu reports that frame done
  (`Display::frame_done(number)`), so a client never writes a surface the GPU may still read.
- windowd-gpu, before `server.paint`: imports each current surface (`Renderer::import_surface`); one that fails is
  given back (`Display::not_in_place(window)`), which reads it whole into `front` and clears the mark. The frame is
  told which windows draw from which key (`Frame::surface` through `Painter::window`).
- A surface windowd drops (its window closed, a newer generation taken) is listed as retired; windowd-gpu forgets it
  (`Renderer::forget_surface`) after the next completed frame. The renderer's alias keeps the memory until then.
- Everything else that reads `front` (CPU composition after a lost GPU, a window replacing another) first reads every
  direct window's surface whole into `front` (`Server::materialize`).

## Status

- Renderer: `import_surface`, `forget_surface`, `Frame::surface` (draws bind the surface's own descriptor set; the
  shader is unchanged). Host test `a_surface_draw_reads_the_surface_in_place`. Branch m2/windowd-zero-copy-impl.
- Painter: `window(id, front, x, y)`, `blit(front)` by default; the server draws window contents through it.
  windowd-gpu's `Frame` draws an imported surface for a window `set_direct` names (when its size is the window's).
- Server: `present_direct` (damage only; not for popups or the text panel), `direct_windows`, `materialize`. Test
  `a_direct_present_reads_nothing_until_the_window_is_materialized`.
- windowd: `Display::read_in_place`, `in_place_surfaces`, `frame_submitted`/`frame_done`, `not_in_place`,
  `materialize_all`. Only `PresentSurface` from a window with two surfaces or more is read in place (oscar-quake's
  WSI): a single surface would never be released. Its FrameDone waits for the next frame; the surface it replaces
  goes back once the last frame submitted is done. `PresentShared`/`PresentConfigured` read a direct window back
  first. Surfaces are mapped writable in windowd for the import. Test
  `answers_for_a_surface_read_in_place_wait_for_the_frames_that_may_read_it`.
- windowd-gpu: imports current surfaces before painting, hands back those that fail, numbers frames, forgets
  surfaces no longer current after a completed frame, materializes all before composing on the CPU.
- On hallow (#316, 2026-11-15; results/apple-m2/m2-gpu/zero-copy/slot-B-zerocopy-20261115-1810 against
  slot-A-baseline-20261115-1807): it failed. vkcheck found imported buffers recorded no size (fixed). Quake's
  surfaces never imported: the kernel pins a Memory for one import at a time (physical_dma::import_private refuses
  one already pinned with Busy), and Quake had imported them itself to copy its frames in. Each retry stalled
  windowd about 0.5 s: 38 of about 1,000 frames shown per 10 s. A surface that fails to import is now refused for
  good (`InPlace::refused`) and copied as before.
- Blocker: one Memory imported by two realms (the GPU app's and windowd's). Either the kernel pins a Memory once per
  import and counts them, or agxd imports a Memory once and shares its pinned buffer between the realms' backings
  (which needs a way to know two handles name the same Memory; OBJECT_INFO gives none).

## Open questions

- Which surface a present names when a client has more than one (`AddSurface`); `PresentShared` reads the oldest.
- A client can write its surface while the GPU reads it if it ignores FrameDone; that tears only its own window.
- Surface memory mapped READ-only in windowd: the import may need a writable alias, as the scanout's has.

## Measurements

Before and after, on hallow with Quake (timedemo) and the browser: windowd's CPU time per composed frame,
frames per second, and that kmsg shows no import error while the direct-draw counter moves.
