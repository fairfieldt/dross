/* SDL's video driver on the program's one Oscar window: the launcher opened it, and its size is the window server's. */
#include "SDL_internal.h"

#ifdef SDL_VIDEO_DRIVER_PRIVATE

#include "events/SDL_events_c.h"
#include "events/SDL_keyboard_c.h"
#include "events/SDL_mouse_c.h"
#include "video/SDL_sysvideo.h"
#include "dross.h"

struct SDL_WindowData {
	SDL_Surface *frame;
};

static SDL_Window *the_window;

static void DROSS_Resized (SDL_Window *window)
{
	int w, h;
	oscar_sdl_size (&w, &h);
	SDL_SendWindowEvent (window, SDL_EVENT_WINDOW_RESIZED, w, h);
}

static void DROSS_PumpEvents (SDL_VideoDevice *_this)
{
	struct oscar_event event;
	char text[5];

	while (oscar_sdl_poll (&event))
	{
		if (!the_window)
			continue;
		switch (event.kind)
		{
		case OSCAR_QUIT:
			SDL_SendWindowEvent (the_window, SDL_EVENT_WINDOW_CLOSE_REQUESTED, 0, 0);
			break;
		case OSCAR_FOCUS:
			SDL_SetKeyboardFocus (event.a ? the_window : NULL);
			break;
		case OSCAR_KEY:
			SDL_SendKeyboardKey (0, SDL_GLOBAL_KEYBOARD_ID, event.a, (SDL_Scancode)event.a, event.b != 0);
			break;
		case OSCAR_TEXT:
			*SDL_UCS4ToUTF8 ((Uint32)event.a, text) = 0;
			SDL_SendKeyboardText (text);
			break;
		case OSCAR_MOTION:
			SDL_SendMouseMotion (0, the_window, SDL_GLOBAL_MOUSE_ID, false, (float)event.a, (float)event.b);
			break;
		case OSCAR_BUTTON:
			SDL_SendMouseButton (0, the_window, SDL_GLOBAL_MOUSE_ID, (Uint8)event.a, event.b != 0);
			break;
		case OSCAR_WHEEL:
			SDL_SendMouseWheel (0, the_window, SDL_GLOBAL_MOUSE_ID, 0.0f, (float)event.a, SDL_MOUSEWHEEL_NORMAL);
			break;
		case OSCAR_RESIZED:
			DROSS_Resized (the_window);
			break;
		}
	}
}

static bool DROSS_CreateWindow (SDL_VideoDevice *_this, SDL_Window *window, SDL_PropertiesID props)
{
	if (the_window)
		return SDL_SetError ("A Dross program has one window");
	window->internal = SDL_calloc (1, sizeof (*window->internal));
	if (!window->internal)
		return false;
	the_window = window;
	window->x = 0;
	window->y = 0;
	DROSS_Resized (window);
	return true;
}

static void DROSS_DestroyWindowFramebuffer (SDL_VideoDevice *_this, SDL_Window *window)
{
	if (window->internal)
	{
		SDL_DestroySurface (window->internal->frame);
		window->internal->frame = NULL;
	}
}

static void DROSS_DestroyWindow (SDL_VideoDevice *_this, SDL_Window *window)
{
	DROSS_DestroyWindowFramebuffer (_this, window);
	SDL_free (window->internal);
	window->internal = NULL;
	if (the_window == window)
		the_window = NULL;
}

static void DROSS_ShowWindow (SDL_VideoDevice *_this, SDL_Window *window)
{
	/* The server says when focus goes; a program just started has it. */
	SDL_SetKeyboardFocus (window);
	SDL_SetMouseFocus (window);
}

static void DROSS_SetWindowTitle (SDL_VideoDevice *_this, SDL_Window *window)
{
	oscar_sdl_title (window->title ? window->title : "");
}

/* The window stays the size the user gives it: a program that asks for another hears what it has. */
static void DROSS_SetWindowSize (SDL_VideoDevice *_this, SDL_Window *window)
{
	DROSS_Resized (window);
}

static bool DROSS_SetWindowPosition (SDL_VideoDevice *_this, SDL_Window *window)
{
	SDL_SendWindowEvent (window, SDL_EVENT_WINDOW_MOVED, 0, 0);
	return true;
}

static bool DROSS_CreateWindowFramebuffer (SDL_VideoDevice *_this, SDL_Window *window, SDL_PixelFormat *format,
										   void **pixels, int *pitch)
{
	SDL_Surface *frame;
	DROSS_DestroyWindowFramebuffer (_this, window);
	frame = SDL_CreateSurface (window->w, window->h, SDL_PIXELFORMAT_XRGB8888);
	if (!frame)
		return false;
	window->internal->frame = frame;
	*format = frame->format;
	*pixels = frame->pixels;
	*pitch = frame->pitch;
	return true;
}

static bool DROSS_UpdateWindowFramebuffer (SDL_VideoDevice *_this, SDL_Window *window, const SDL_Rect *rects, int count)
{
	SDL_Surface *frame = window->internal->frame;
	if (!frame)
		return SDL_SetError ("The window has no frame");
	/* False for a frame dropped because the size has changed since: the program hears of that next. */
	(void)oscar_sdl_present (frame->pixels, frame->pitch / 4, frame->w, frame->h);
	return true;
}

/* The one cursor is the server's arrow, which a program shows or hides. */
static bool DROSS_ShowCursor (SDL_Cursor *cursor)
{
	static bool hidden;
	if (hidden == (cursor != NULL))
	{
		hidden = !hidden;
		oscar_sdl_show_pointer (!hidden);
	}
	return true;
}

/* The server keeps a held button's moves and release with the window it was pressed in. SDL has to be told, or it
   takes the pointer to have left, and throws a release outside the window away. */
static bool DROSS_CaptureMouse (SDL_Window *window) { return true; }

static void DROSS_FreeCursor (SDL_Cursor *cursor) { SDL_free (cursor); }

static bool DROSS_VideoInit (SDL_VideoDevice *_this)
{
	SDL_Mouse *mouse = SDL_GetMouse ();
	SDL_DisplayMode mode;
	SDL_zero (mode);
	mode.format = SDL_PIXELFORMAT_XRGB8888;
	mode.refresh_rate = 60.0f;
	oscar_sdl_size (&mode.w, &mode.h);
	if (SDL_AddBasicVideoDisplay (&mode) == 0)
		return false;
	SDL_AddKeyboard (SDL_DEFAULT_KEYBOARD_ID, NULL);
	SDL_AddMouse (SDL_DEFAULT_MOUSE_ID, NULL);
	mouse->ShowCursor = DROSS_ShowCursor;
	mouse->CaptureMouse = DROSS_CaptureMouse;
	mouse->FreeCursor = DROSS_FreeCursor;
	SDL_SetDefaultCursor (SDL_calloc (1, sizeof (SDL_Cursor)));
	return true;
}

static void DROSS_VideoQuit (SDL_VideoDevice *_this) {}
static void DROSS_DeleteDevice (SDL_VideoDevice *device) { SDL_free (device); }

static SDL_VideoDevice *DROSS_CreateDevice (void)
{
	SDL_VideoDevice *device = SDL_calloc (1, sizeof (*device));
	if (!device)
		return NULL;
	device->VideoInit = DROSS_VideoInit;
	device->VideoQuit = DROSS_VideoQuit;
	device->PumpEvents = DROSS_PumpEvents;
	device->CreateSDLWindow = DROSS_CreateWindow;
	device->DestroyWindow = DROSS_DestroyWindow;
	device->ShowWindow = DROSS_ShowWindow;
	device->SetWindowTitle = DROSS_SetWindowTitle;
	device->SetWindowSize = DROSS_SetWindowSize;
	device->SetWindowPosition = DROSS_SetWindowPosition;
	device->CreateWindowFramebuffer = DROSS_CreateWindowFramebuffer;
	device->UpdateWindowFramebuffer = DROSS_UpdateWindowFramebuffer;
	device->DestroyWindowFramebuffer = DROSS_DestroyWindowFramebuffer;
	device->free = DROSS_DeleteDevice;
	return device;
}

VideoBootStrap PRIVATE_bootstrap = {"dross", "Dross video driver", DROSS_CreateDevice, NULL, false};

#endif
