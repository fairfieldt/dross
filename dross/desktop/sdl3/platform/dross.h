/* What SDL's Dross drivers ask of the Rust side (src/window.rs, src/audio.rs). */
#ifndef OSCAR_SDL_DROSS_H
#define OSCAR_SDL_DROSS_H
#include <stdbool.h>
#include <stdint.h>

/* src/input.rs, Event::fields. */
enum {
	OSCAR_QUIT,
	OSCAR_FOCUS,	/* a: focused */
	OSCAR_KEY,		/* a: scancode, b: down */
	OSCAR_TEXT,		/* a: the character */
	OSCAR_MOTION,	/* a, b: where */
	OSCAR_BUTTON,	/* a: button, b: down */
	OSCAR_WHEEL,	/* a: notches, up is positive */
	OSCAR_RESIZED	/* a, b: size */
};
struct oscar_event {
	int kind, a, b;
};

extern bool oscar_sdl_poll (struct oscar_event *event);
extern void oscar_sdl_size (int *width, int *height);
extern bool oscar_sdl_present (const uint32_t *pixels, int stride, int width, int height);
extern void oscar_sdl_title (const char *title);
extern void oscar_sdl_show_pointer (bool shown);

extern bool oscar_sdl_audio_available (void);
extern bool oscar_sdl_audio_open (void);
extern bool oscar_sdl_audio_write (const uint8_t *pcm, int bytes);
extern void oscar_sdl_audio_wait (void);
extern void oscar_sdl_audio_close (void);
#endif
