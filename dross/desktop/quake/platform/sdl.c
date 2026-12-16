/* The SDL 2 calls vkQuake makes, on Oscar. Threads are pthreads; the window, input and Vulkan are in Rust. */
#include <errno.h>
#include <pthread.h>
#include <semaphore.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#include "SDL.h"

/* The Rust side, src/bin/oscar-quake/platform.rs. */
struct oscar_event {
	int kind, a, b, c, d;
};
extern int oscar_poll_event (struct oscar_event *event);
extern void oscar_window_size (int *w, int *h);
extern int oscar_focused (void);
extern void oscar_pointer (int *x, int *y, int *down);
extern void oscar_show_pointer (int shown);
extern int oscar_gamepad_present (void);
extern int oscar_gamepad_button (int button);
extern int oscar_gamepad_axis (int axis);
extern void oscar_message (const char *text);

const char *SDL_GetError (void) { return ""; }

int SDL_Init (Uint32 flags)
{
	/* What the engine prints goes to the kernel log, and is no use there sitting in a buffer. */
	setvbuf (stdout, NULL, _IOLBF, 0);
	return 0;
}

int SDL_InitSubSystem (Uint32 flags) { return 0; }
void SDL_QuitSubSystem (Uint32 flags) {}
void SDL_Quit (void) {}
void SDL_GetVersion (SDL_version *version) { *version = (SDL_version){2, 0, 22}; }
SDL_bool SDL_HasSSE (void) { return SDL_TRUE; }
SDL_bool SDL_HasSSE2 (void) { return SDL_TRUE; }
char *SDL_GetPrefPath (const char *org, const char *app) { return NULL; }
int SDL_OpenURL (const char *url) { return -1; }
SDL_Locale *SDL_GetPreferredLocales (void) { return NULL; }
void *SDL_LoadObject (const char *file) { return NULL; }
void *SDL_LoadFunction (void *handle, const char *name) { return NULL; }
void SDL_UnloadObject (void *handle) {}
char *SDL_GetClipboardText (void) { return NULL; }
int SDL_SetClipboardText (const char *text) { return -1; }

int SDL_GetCPUCount (void)
{
	long count = sysconf (_SC_NPROCESSORS_ONLN);
	return count < 1 ? 1 : (int)count;
}

void SDL_Delay (Uint32 ms)
{
	struct timespec wait = {ms / 1000, (long)(ms % 1000) * 1000000};
	nanosleep (&wait, NULL);
}

Uint64 SDL_GetPerformanceCounter (void)
{
	struct timespec now;
	clock_gettime (CLOCK_MONOTONIC, &now);
	return (Uint64)now.tv_sec * 1000000000u + (Uint64)now.tv_nsec;
}

Uint64 SDL_GetPerformanceFrequency (void) { return 1000000000u; }

/* Threads. SDL's mutexes are recursive. */
struct SDL_mutex {
	pthread_mutex_t mutex;
};
struct SDL_cond {
	pthread_cond_t cond;
};
struct SDL_semaphore {
	sem_t sem;
};
struct SDL_Thread {
	pthread_t thread;
	SDL_ThreadFunction function;
	void *data;
	int status;
};

SDL_mutex *SDL_CreateMutex (void)
{
	SDL_mutex *mutex = malloc (sizeof (*mutex));
	pthread_mutexattr_t attributes;
	if (!mutex)
		return NULL;
	pthread_mutexattr_init (&attributes);
	pthread_mutexattr_settype (&attributes, PTHREAD_MUTEX_RECURSIVE);
	pthread_mutex_init (&mutex->mutex, &attributes);
	pthread_mutexattr_destroy (&attributes);
	return mutex;
}

void SDL_DestroyMutex (SDL_mutex *mutex)
{
	if (mutex)
	{
		pthread_mutex_destroy (&mutex->mutex);
		free (mutex);
	}
}

/* SDL takes a mutex that's null as one that needn't be locked, and the engine locks some before it creates them. */
int SDL_LockMutex (SDL_mutex *mutex) { return mutex ? pthread_mutex_lock (&mutex->mutex) : 0; }
int SDL_UnlockMutex (SDL_mutex *mutex) { return mutex ? pthread_mutex_unlock (&mutex->mutex) : 0; }

SDL_cond *SDL_CreateCond (void)
{
	SDL_cond *cond = malloc (sizeof (*cond));
	if (cond)
		pthread_cond_init (&cond->cond, NULL);
	return cond;
}

void SDL_DestroyCond (SDL_cond *cond)
{
	if (cond)
	{
		pthread_cond_destroy (&cond->cond);
		free (cond);
	}
}

int SDL_CondSignal (SDL_cond *cond) { return pthread_cond_signal (&cond->cond); }
int SDL_CondBroadcast (SDL_cond *cond) { return pthread_cond_broadcast (&cond->cond); }
int SDL_CondWait (SDL_cond *cond, SDL_mutex *mutex) { return pthread_cond_wait (&cond->cond, &mutex->mutex); }

int SDL_CondWaitTimeout (SDL_cond *cond, SDL_mutex *mutex, Uint32 ms)
{
	struct timespec until;
	if (ms == SDL_MUTEX_MAXWAIT)
		return SDL_CondWait (cond, mutex);
	clock_gettime (CLOCK_REALTIME, &until);
	until.tv_sec += ms / 1000;
	until.tv_nsec += (long)(ms % 1000) * 1000000;
	if (until.tv_nsec >= 1000000000)
	{
		until.tv_sec += 1;
		until.tv_nsec -= 1000000000;
	}
	return pthread_cond_timedwait (&cond->cond, &mutex->mutex, &until) == ETIMEDOUT ? SDL_MUTEX_TIMEDOUT : 0;
}

SDL_sem *SDL_CreateSemaphore (Uint32 value)
{
	SDL_sem *sem = malloc (sizeof (*sem));
	if (sem)
		sem_init (&sem->sem, 0, value);
	return sem;
}

void SDL_DestroySemaphore (SDL_sem *sem)
{
	if (sem)
	{
		sem_destroy (&sem->sem);
		free (sem);
	}
}

int SDL_SemWait (SDL_sem *sem)
{
	int result;
	while ((result = sem_wait (&sem->sem)) != 0 && errno == EINTR)
		;
	return result;
}

int SDL_SemTryWait (SDL_sem *sem) { return sem_trywait (&sem->sem) == 0 ? 0 : SDL_MUTEX_TIMEDOUT; }
int SDL_SemPost (SDL_sem *sem) { return sem_post (&sem->sem); }

static void *thread_start (void *argument)
{
	SDL_Thread *thread = argument;
	thread->status = thread->function (thread->data);
	return NULL;
}

SDL_Thread *SDL_CreateThread (SDL_ThreadFunction function, const char *name, void *data)
{
	SDL_Thread *thread = malloc (sizeof (*thread));
	if (!thread)
		return NULL;
	thread->function = function;
	thread->data = data;
	thread->status = 0;
	if (pthread_create (&thread->thread, NULL, thread_start, thread) != 0)
	{
		free (thread);
		return NULL;
	}
	return thread;
}

void SDL_WaitThread (SDL_Thread *thread, int *status)
{
	if (!thread)
		return;
	pthread_join (thread->thread, NULL);
	if (status)
		*status = thread->status;
	free (thread);
}

/* A detached thread's record stays, as the thread could still be starting. */
void SDL_DetachThread (SDL_Thread *thread)
{
	if (thread)
		pthread_detach (thread->thread);
}

/* Files */
struct SDL_RWops {
	FILE *file;
};

SDL_RWops *SDL_RWFromFile (const char *path, const char *mode)
{
	SDL_RWops *context;
	FILE *file = fopen (path, mode);
	if (!file)
		return NULL;
	context = malloc (sizeof (*context));
	if (!context)
	{
		fclose (file);
		return NULL;
	}
	context->file = file;
	return context;
}

SDL_RWops *SDL_RWFromConstMem (const void *memory, int size) { return NULL; }

Sint64 SDL_RWsize (SDL_RWops *context)
{
	long at = ftell (context->file), size;
	fseek (context->file, 0, SEEK_END);
	size = ftell (context->file);
	fseek (context->file, at, SEEK_SET);
	return size;
}

Sint64 SDL_RWseek (SDL_RWops *context, Sint64 offset, int whence)
{
	if (fseek (context->file, (long)offset, whence) != 0)
		return -1;
	return ftell (context->file);
}

size_t SDL_RWread (SDL_RWops *context, void *pointer, size_t size, size_t count) { return fread (pointer, size, count, context->file); }

int SDL_RWclose (SDL_RWops *context)
{
	int result = fclose (context->file);
	free (context);
	return result;
}

/* Audio */
extern int oscar_audio_open (int samples, SDL_AudioCallback callback, void *userdata);
extern void oscar_audio_pause (int pause);
extern void oscar_audio_close (void);
extern void oscar_audio_lock (void);
extern void oscar_audio_unlock (void);
/* 48 kHz signed 16-bit stereo on the shared audio service, when the launcher gave a stream; otherwise -1 and
   the engine runs silent. The engine mixes to whatever rate it obtains. */
int SDL_OpenAudio (SDL_AudioSpec *desired, SDL_AudioSpec *obtained)
{
	if (!desired || !desired->callback || oscar_audio_open (desired->samples, desired->callback, desired->userdata) != 0)
		return -1;
	if (obtained)
	{
		*obtained = *desired;
		obtained->freq = 48000;
		obtained->format = AUDIO_S16SYS;
		obtained->channels = 2;
		obtained->silence = 0;
		obtained->size = (Uint32) desired->samples * 4;
	}
	else
	{
		/* No obtained spec asks SDL to convert to the device; there is no converter here, so the device's format
		   becomes the desired one. vkQuake reads desired back after this call and mixes at 48 kHz (asking for
		   44.1 kHz otherwise plays about 9% fast). */
		desired->freq = 48000;
		desired->format = AUDIO_S16SYS;
		desired->channels = 2;
	}
	return 0;
}
void SDL_CloseAudio (void) { oscar_audio_close (); }
void SDL_PauseAudio (int pause) { oscar_audio_pause (pause); }
void SDL_LockAudio (void) { oscar_audio_lock (); }
void SDL_UnlockAudio (void) { oscar_audio_unlock (); }
const char *SDL_GetCurrentAudioDriver (void) { return "dross"; }
const char *SDL_GetAudioDeviceName (int index, int capture) { return NULL; }

/* Video: the one window exists before the engine starts, and keeps its size. */
static int window_token;
#define WINDOW ((SDL_Window *)&window_token)

SDL_Window *SDL_CreateWindow (const char *title, int x, int y, int w, int h, Uint32 flags) { return WINDOW; }
void SDL_DestroyWindow (SDL_Window *window) {}
void SDL_GetWindowSize (SDL_Window *window, int *w, int *h) { oscar_window_size (w, h); }
void SDL_SetWindowSize (SDL_Window *window, int w, int h) {}
void SDL_SetWindowPosition (SDL_Window *window, int x, int y) {}
void SDL_SetWindowBordered (SDL_Window *window, SDL_bool bordered) {}
void SDL_ShowWindow (SDL_Window *window) {}
void SDL_RaiseWindow (SDL_Window *window) {}
int SDL_SetWindowDisplayMode (SDL_Window *window, const SDL_DisplayMode *mode) { return 0; }
int SDL_SetWindowFullscreen (SDL_Window *window, Uint32 flags) { return 0; }
Uint32 SDL_GetWindowFlags (SDL_Window *window) { return SDL_WINDOW_SHOWN | (oscar_focused () ? SDL_WINDOW_INPUT_FOCUS | SDL_WINDOW_MOUSE_FOCUS : 0); }
Uint32 SDL_GetWindowPixelFormat (SDL_Window *window) { return 32u << 8; }
int SDL_GetWindowDisplayIndex (SDL_Window *window) { return 0; }

static void window_mode (SDL_DisplayMode *mode)
{
	memset (mode, 0, sizeof (*mode));
	mode->format = SDL_GetWindowPixelFormat (WINDOW);
	mode->refresh_rate = 60;
	oscar_window_size (&mode->w, &mode->h);
}

int SDL_GetDesktopDisplayMode (int display, SDL_DisplayMode *mode)
{
	window_mode (mode);
	return 0;
}

int SDL_GetCurrentDisplayMode (int display, SDL_DisplayMode *mode)
{
	window_mode (mode);
	return 0;
}

int SDL_GetNumDisplayModes (int display) { return 1; }

int SDL_GetDisplayMode (int display, int index, SDL_DisplayMode *mode)
{
	window_mode (mode);
	return 0;
}

const char *SDL_GetCurrentVideoDriver (void) { return "oscar"; }
SDL_Cursor *SDL_CreateSystemCursor (SDL_SystemCursor id) { return NULL; }
void SDL_FreeCursor (SDL_Cursor *cursor) {}
void SDL_SetCursor (SDL_Cursor *cursor) {}
SDL_Surface *SDL_LoadBMP_RW (SDL_RWops *source, int free_source) { return NULL; }
Uint32 SDL_MapRGB (const void *format, Uint8 r, Uint8 g, Uint8 b) { return 0; }
int SDL_SetColorKey (SDL_Surface *surface, int flag, Uint32 key) { return 0; }
void SDL_SetWindowIcon (SDL_Window *window, SDL_Surface *icon) {}
void SDL_FreeSurface (SDL_Surface *surface) {}

/* The rest of SDL_vulkan.h is in wsi.rs. */
int SDL_Vulkan_LoadLibrary (const char *path) { return 0; }
void SDL_Vulkan_GetDrawableSize (SDL_Window *window, int *w, int *h) { oscar_window_size (w, h); }

SDL_bool SDL_Vulkan_GetInstanceExtensions (SDL_Window *window, unsigned int *count, const char **names)
{
	/* The driver modules have no window system, so no VK_KHR_surface: wsi.rs is the whole surface. */
	*count = 0;
	return SDL_TRUE;
}

int SDL_ShowSimpleMessageBox (Uint32 flags, const char *title, const char *message, SDL_Window *window)
{
	oscar_message (message);
	return 0;
}

/* The engine only asks questions this way on behalf of Steam, which isn't here. */
int SDL_ShowMessageBox (const SDL_MessageBoxData *data, int *button)
{
	return -1;
}

/* Keys */
const char *SDL_GetScancodeName (SDL_Scancode scancode) { return ""; }
const char *SDL_GetKeyName (SDL_Keycode key) { return ""; }
void SDL_StartTextInput (void) {}
void SDL_StopTextInput (void) {}

/* Gamepad */
static int controller_token;
#define CONTROLLER ((SDL_GameController *)&controller_token)

int SDL_NumJoysticks (void) { return oscar_gamepad_present () ? 1 : 0; }
const char *SDL_JoystickNameForIndex (int index) { return "Gamepad"; }
SDL_bool SDL_IsGameController (int index) { return SDL_TRUE; }
const char *SDL_GameControllerNameForIndex (int index) { return "Gamepad"; }
SDL_GameController *SDL_GameControllerOpen (int index) { return CONTROLLER; }
void SDL_GameControllerClose (SDL_GameController *controller) {}
SDL_Joystick *SDL_GameControllerGetJoystick (SDL_GameController *controller) { return (SDL_Joystick *)controller; }
SDL_JoystickID SDL_JoystickInstanceID (SDL_Joystick *joystick) { return 0; }
int SDL_GameControllerAddMappingsFromFile (const char *file) { return 0; }
Uint8 SDL_GameControllerGetButton (SDL_GameController *controller, SDL_GameControllerButton button) { return (Uint8)oscar_gamepad_button (button); }
Sint16 SDL_GameControllerGetAxis (SDL_GameController *controller, SDL_GameControllerAxis axis) { return (Sint16)oscar_gamepad_axis (axis); }
SDL_bool SDL_GameControllerHasSensor (SDL_GameController *controller, SDL_SensorType type) { return SDL_FALSE; }
int SDL_GameControllerSetSensorEnabled (SDL_GameController *controller, SDL_SensorType type, SDL_bool enabled) { return -1; }
SDL_bool SDL_GameControllerHasRumble (SDL_GameController *controller) { return SDL_FALSE; }
int SDL_GameControllerRumble (SDL_GameController *controller, Uint16 low, Uint16 high, Uint32 ms) { return -1; }

/* Events. The kinds are the ones oscar_quake::input::Event turns into. */
static SDL_EventFilter event_filter;
static void *event_filter_data;

enum { EVENT_QUIT, EVENT_FOCUS, EVENT_KEY, EVENT_TEXT, EVENT_MOTION, EVENT_BUTTON, EVENT_WHEEL, EVENT_GAMEPAD };

static void translate (const struct oscar_event *from, SDL_Event *event)
{
	memset (event, 0, sizeof (*event));
	switch (from->kind)
	{
	case EVENT_QUIT:
		event->type = SDL_QUIT;
		break;
	case EVENT_FOCUS:
		event->type = SDL_WINDOWEVENT;
		event->window.event = from->a ? SDL_WINDOWEVENT_FOCUS_GAINED : SDL_WINDOWEVENT_FOCUS_LOST;
		break;
	case EVENT_KEY:
		event->type = from->b ? SDL_KEYDOWN : SDL_KEYUP;
		event->key.state = from->b ? SDL_PRESSED : SDL_RELEASED;
		event->key.keysym.scancode = (SDL_Scancode)from->a;
		event->key.keysym.sym = from->c;
		break;
	case EVENT_TEXT:
		event->type = SDL_TEXTINPUT;
		event->text.text[0] = (char)from->a;
		break;
	case EVENT_MOTION:
		event->type = SDL_MOUSEMOTION;
		event->motion.x = from->a;
		event->motion.y = from->b;
		event->motion.xrel = from->c;
		event->motion.yrel = from->d;
		break;
	case EVENT_BUTTON:
		event->type = from->b ? SDL_MOUSEBUTTONDOWN : SDL_MOUSEBUTTONUP;
		event->button.button = (Uint8)from->a;
		event->button.state = from->b ? SDL_PRESSED : SDL_RELEASED;
		event->button.x = from->c;
		event->button.y = from->d;
		break;
	case EVENT_WHEEL:
		event->type = SDL_MOUSEWHEEL;
		event->wheel.y = from->a;
		break;
	case EVENT_GAMEPAD:
		event->type = SDL_CONTROLLERDEVICEADDED;
		break;
	}
}

int SDL_PollEvent (SDL_Event *event)
{
	struct oscar_event next;
	while (oscar_poll_event (&next))
	{
		translate (&next, event);
		if (!event_filter || event_filter (event_filter_data, event))
			return 1;
	}
	return 0;
}

void SDL_PumpEvents (void) {}

void SDL_SetEventFilter (SDL_EventFilter filter, void *userdata)
{
	event_filter = filter;
	event_filter_data = userdata;
}

SDL_bool SDL_GetEventFilter (SDL_EventFilter *filter, void **userdata)
{
	*filter = event_filter;
	*userdata = event_filter_data;
	return event_filter ? SDL_TRUE : SDL_FALSE;
}

/* The engine has the mouse while it's played, and gives it back for menus. Its moves are the pointer's either way. */
int SDL_SetRelativeMouseMode (SDL_bool enabled)
{
	oscar_show_pointer (!enabled);
	return 0;
}

Uint32 SDL_GetMouseState (int *x, int *y)
{
	int down = 0;
	oscar_pointer (x, y, &down);
	return down ? 1u : 0u;
}

void SDL_WarpMouseInWindow (SDL_Window *window, int x, int y) {}
