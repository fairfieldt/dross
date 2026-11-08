# Quake wgpu prototype provenance

The client and renderer in `vendor/richter` derive from
[Richter](https://github.com/cormac-obrien/richter), revision
`506504d5f9f93dab807e61ba3cad1a27d6d5a707`, Copyright Cormac O'Brien,
under the MIT license retained in `vendor/richter/LICENSE.txt`.
Source and GLSL shaders are retained; no compiled upstream executable is used.

Oscar changes migrate wgpu 0.8 to 30.0.1, precompile GLSL with host `glslc`,
replace texture arrays and push constants with ordinary texture bindings,
atlases and per-draw dynamic uniform buffers, use a single-sample deferred
pipeline, and integrate native windows, keyboard/pointer/gamepad input,
resize and close. The client retains Richter's actual BSP/alias/sprite/particle
GPU renderer, HUD, protocol15 client, console, menus and demo playback.
Reliable protocol messages now retain partial fragments across event-loop
polls and separate interleaved unreliable messages.

`platform/audio` is a small, explicitly silent compatibility layer. It decodes
PCM WAV data but supplies no sound device. Audio playback is not implemented.
Missing optional external CD music is nonfatal.

The original engine server is a separate process; its GPL source and provenance
are in `server/PROVENANCE.md`. The MIT client does not link the GPL server.
No Quake PAK or other proprietary game data is included. Supply your own lawful
`id1/pak0.pak` (and `pak1.pak` for the registered game).

The newer [Seismon](https://github.com/eira-fransham/seismon) project was also
reviewed at `fce4b4850608fbbb4afe871c70be4b2be0ffa7f2`; it is not vendored or
used in this port.
