/* The part of the SDL 2 interface vkQuake calls, implemented for Oscar by ../sdl.c and src/bin/oscar-quake.
 * This isn't SDL. Values that vkQuake passes through unchanged match SDL 2's, and scancodes are USB usages. */
#ifndef OSCAR_QUAKE_SDL_H
#define OSCAR_QUAKE_SDL_H

#include <inttypes.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define SDLCALL
#define SDL_PRIu32 PRIu32
#define SDL_PRIu64 PRIu64
#define SDL_LIL_ENDIAN 1234
#define SDL_BYTEORDER SDL_LIL_ENDIAN
#define SDL_VERSION_ATLEAST(X, Y, Z) ((X) < 2 || ((X) == 2 && ((Y) < 0 || ((Y) == 0 && (Z) <= 22))))

typedef uint8_t Uint8;
typedef int16_t Sint16;
typedef uint16_t Uint16;
typedef int32_t Sint32;
typedef uint32_t Uint32;
typedef int64_t Sint64;
typedef uint64_t Uint64;
typedef enum { SDL_FALSE = 0, SDL_TRUE = 1 } SDL_bool;

/* Start-up */
#define SDL_INIT_VIDEO 0x20u
#define SDL_INIT_AUDIO 0x10u
#define SDL_INIT_GAMECONTROLLER 0x2000u
typedef struct { Uint8 major, minor, patch; } SDL_version;
int SDL_Init(Uint32 flags);
int SDL_InitSubSystem(Uint32 flags);
void SDL_QuitSubSystem(Uint32 flags);
void SDL_Quit(void);
void SDL_GetVersion(SDL_version *version);
const char *SDL_GetError(void);
int SDL_GetCPUCount(void);
SDL_bool SDL_HasSSE(void);
SDL_bool SDL_HasSSE2(void);
void SDL_Delay(Uint32 ms);
Uint64 SDL_GetPerformanceCounter(void);
Uint64 SDL_GetPerformanceFrequency(void);
char *SDL_GetPrefPath(const char *org, const char *app);
int SDL_OpenURL(const char *url);
#define SDL_malloc malloc
#define SDL_calloc calloc
#define SDL_realloc realloc
#define SDL_free free
typedef struct { const char *language, *country; } SDL_Locale;
SDL_Locale *SDL_GetPreferredLocales(void);
void *SDL_LoadObject(const char *file);
void *SDL_LoadFunction(void *handle, const char *name);
void SDL_UnloadObject(void *handle);
char *SDL_GetClipboardText(void);
int SDL_SetClipboardText(const char *text);

/* Threads */
typedef struct SDL_mutex SDL_mutex;
typedef struct SDL_cond SDL_cond;
typedef struct SDL_semaphore SDL_sem;
typedef struct SDL_Thread SDL_Thread;
typedef int (*SDL_ThreadFunction)(void *data);
#define SDL_MUTEX_TIMEDOUT 1
#define SDL_MUTEX_MAXWAIT (~(Uint32)0)
SDL_mutex *SDL_CreateMutex(void);
void SDL_DestroyMutex(SDL_mutex *mutex);
int SDL_LockMutex(SDL_mutex *mutex);
int SDL_UnlockMutex(SDL_mutex *mutex);
SDL_cond *SDL_CreateCond(void);
void SDL_DestroyCond(SDL_cond *cond);
int SDL_CondSignal(SDL_cond *cond);
int SDL_CondBroadcast(SDL_cond *cond);
int SDL_CondWait(SDL_cond *cond, SDL_mutex *mutex);
int SDL_CondWaitTimeout(SDL_cond *cond, SDL_mutex *mutex, Uint32 ms);
SDL_sem *SDL_CreateSemaphore(Uint32 value);
void SDL_DestroySemaphore(SDL_sem *sem);
int SDL_SemWait(SDL_sem *sem);
int SDL_SemTryWait(SDL_sem *sem);
int SDL_SemPost(SDL_sem *sem);
SDL_Thread *SDL_CreateThread(SDL_ThreadFunction function, const char *name, void *data);
void SDL_WaitThread(SDL_Thread *thread, int *status);
void SDL_DetachThread(SDL_Thread *thread);

/* Files */
typedef struct SDL_RWops SDL_RWops;
#define RW_SEEK_SET 0
SDL_RWops *SDL_RWFromFile(const char *file, const char *mode);
SDL_RWops *SDL_RWFromConstMem(const void *memory, int size);
Sint64 SDL_RWsize(SDL_RWops *context);
Sint64 SDL_RWseek(SDL_RWops *context, Sint64 offset, int whence);
size_t SDL_RWread(SDL_RWops *context, void *pointer, size_t size, size_t count);
int SDL_RWclose(SDL_RWops *context);

/* Audio: 48 kHz S16 stereo on the shared audio service when the launcher gives a stream; otherwise opening fails. */
#define AUDIO_U8 0x0008
#define AUDIO_S8 0x8008
#define AUDIO_S16SYS 0x8010
typedef void (*SDL_AudioCallback)(void *userdata, Uint8 *stream, int len);
typedef struct {
	int freq;
	Uint16 format;
	Uint8 channels, silence;
	Uint16 samples;
	Uint32 size;
	SDL_AudioCallback callback;
	void *userdata;
} SDL_AudioSpec;
int SDL_OpenAudio(SDL_AudioSpec *desired, SDL_AudioSpec *obtained);
void SDL_CloseAudio(void);
void SDL_PauseAudio(int pause);
void SDL_LockAudio(void);
void SDL_UnlockAudio(void);
const char *SDL_GetCurrentAudioDriver(void);
const char *SDL_GetAudioDeviceName(int index, int capture);

/* Video */
typedef struct SDL_Window SDL_Window;
typedef struct SDL_Cursor SDL_Cursor;
typedef struct { Uint32 format; int w, h, refresh_rate; void *driverdata; } SDL_DisplayMode;
typedef enum {
	SDL_WINDOW_FULLSCREEN = 0x1,
	SDL_WINDOW_SHOWN = 0x4,
	SDL_WINDOW_HIDDEN = 0x8,
	SDL_WINDOW_BORDERLESS = 0x10,
	SDL_WINDOW_RESIZABLE = 0x20,
	SDL_WINDOW_INPUT_FOCUS = 0x200,
	SDL_WINDOW_MOUSE_FOCUS = 0x400,
	SDL_WINDOW_FULLSCREEN_DESKTOP = 0x1001,
	SDL_WINDOW_VULKAN = 0x10000000
} SDL_WindowFlags;
#define SDL_WINDOWPOS_UNDEFINED 0x1FFF0000
#define SDL_WINDOWPOS_CENTERED 0x2FFF0000
#define SDL_WINDOWPOS_CENTERED_DISPLAY(X) (SDL_WINDOWPOS_CENTERED | (X))
#define SDL_BITSPERPIXEL(X) (((X) >> 8) & 0xFF)
typedef enum { SDL_SYSTEM_CURSOR_ARROW, SDL_SYSTEM_CURSOR_IBEAM, SDL_SYSTEM_CURSOR_HAND = 11 } SDL_SystemCursor;
SDL_Window *SDL_CreateWindow(const char *title, int x, int y, int w, int h, Uint32 flags);
void SDL_DestroyWindow(SDL_Window *window);
void SDL_GetWindowSize(SDL_Window *window, int *w, int *h);
void SDL_SetWindowSize(SDL_Window *window, int w, int h);
void SDL_SetWindowPosition(SDL_Window *window, int x, int y);
void SDL_SetWindowBordered(SDL_Window *window, SDL_bool bordered);
void SDL_ShowWindow(SDL_Window *window);
void SDL_RaiseWindow(SDL_Window *window);
int SDL_SetWindowDisplayMode(SDL_Window *window, const SDL_DisplayMode *mode);
int SDL_SetWindowFullscreen(SDL_Window *window, Uint32 flags);
Uint32 SDL_GetWindowFlags(SDL_Window *window);
Uint32 SDL_GetWindowPixelFormat(SDL_Window *window);
int SDL_GetWindowDisplayIndex(SDL_Window *window);
int SDL_GetDesktopDisplayMode(int display, SDL_DisplayMode *mode);
int SDL_GetCurrentDisplayMode(int display, SDL_DisplayMode *mode);
int SDL_GetNumDisplayModes(int display);
int SDL_GetDisplayMode(int display, int index, SDL_DisplayMode *mode);
const char *SDL_GetCurrentVideoDriver(void);
SDL_Cursor *SDL_CreateSystemCursor(SDL_SystemCursor id);
void SDL_FreeCursor(SDL_Cursor *cursor);
void SDL_SetCursor(SDL_Cursor *cursor);

/* Window icons have nowhere to go; the engine stops when loading one fails. */
typedef struct { void *format; } SDL_Surface;
SDL_Surface *SDL_LoadBMP_RW(SDL_RWops *source, int free_source);
Uint32 SDL_MapRGB(const void *format, Uint8 r, Uint8 g, Uint8 b);
int SDL_SetColorKey(SDL_Surface *surface, int flag, Uint32 key);
void SDL_SetWindowIcon(SDL_Window *window, SDL_Surface *icon);
void SDL_FreeSurface(SDL_Surface *surface);

/* Messages */
#define SDL_MESSAGEBOX_ERROR 0x10u
#define SDL_MESSAGEBOX_WARNING 0x20u
#define SDL_MESSAGEBOX_INFORMATION 0x40u
#define SDL_MESSAGEBOX_BUTTONS_LEFT_TO_RIGHT 0x80u
#define SDL_MESSAGEBOX_BUTTON_RETURNKEY_DEFAULT 1u
#define SDL_MESSAGEBOX_BUTTON_ESCAPEKEY_DEFAULT 2u
typedef struct { Uint32 flags; int buttonid; const char *text; } SDL_MessageBoxButtonData;
typedef struct {
	Uint32 flags;
	SDL_Window *window;
	const char *title, *message;
	int numbuttons;
	const SDL_MessageBoxButtonData *buttons;
	const void *colorScheme;
} SDL_MessageBoxData;
int SDL_ShowSimpleMessageBox(Uint32 flags, const char *title, const char *message, SDL_Window *window);
int SDL_ShowMessageBox(const SDL_MessageBoxData *data, int *button);

/* Keys: a scancode is the USB usage */
typedef Sint32 SDL_Keycode;
typedef enum {
	SDL_SCANCODE_UNKNOWN = 0,
	SDL_SCANCODE_A = 4, SDL_SCANCODE_B, SDL_SCANCODE_C, SDL_SCANCODE_D, SDL_SCANCODE_E, SDL_SCANCODE_F, SDL_SCANCODE_G,
	SDL_SCANCODE_H, SDL_SCANCODE_I, SDL_SCANCODE_J, SDL_SCANCODE_K, SDL_SCANCODE_L, SDL_SCANCODE_M, SDL_SCANCODE_N,
	SDL_SCANCODE_O, SDL_SCANCODE_P, SDL_SCANCODE_Q, SDL_SCANCODE_R, SDL_SCANCODE_S, SDL_SCANCODE_T, SDL_SCANCODE_U,
	SDL_SCANCODE_V, SDL_SCANCODE_W, SDL_SCANCODE_X, SDL_SCANCODE_Y, SDL_SCANCODE_Z,
	SDL_SCANCODE_1, SDL_SCANCODE_2, SDL_SCANCODE_3, SDL_SCANCODE_4, SDL_SCANCODE_5,
	SDL_SCANCODE_6, SDL_SCANCODE_7, SDL_SCANCODE_8, SDL_SCANCODE_9, SDL_SCANCODE_0,
	SDL_SCANCODE_RETURN, SDL_SCANCODE_ESCAPE, SDL_SCANCODE_BACKSPACE, SDL_SCANCODE_TAB, SDL_SCANCODE_SPACE,
	SDL_SCANCODE_MINUS, SDL_SCANCODE_EQUALS, SDL_SCANCODE_LEFTBRACKET, SDL_SCANCODE_RIGHTBRACKET, SDL_SCANCODE_BACKSLASH,
	SDL_SCANCODE_NONUSHASH, SDL_SCANCODE_SEMICOLON, SDL_SCANCODE_APOSTROPHE, SDL_SCANCODE_GRAVE,
	SDL_SCANCODE_COMMA, SDL_SCANCODE_PERIOD, SDL_SCANCODE_SLASH, SDL_SCANCODE_CAPSLOCK,
	SDL_SCANCODE_F1, SDL_SCANCODE_F2, SDL_SCANCODE_F3, SDL_SCANCODE_F4, SDL_SCANCODE_F5, SDL_SCANCODE_F6,
	SDL_SCANCODE_F7, SDL_SCANCODE_F8, SDL_SCANCODE_F9, SDL_SCANCODE_F10, SDL_SCANCODE_F11, SDL_SCANCODE_F12,
	SDL_SCANCODE_PRINTSCREEN, SDL_SCANCODE_SCROLLLOCK, SDL_SCANCODE_PAUSE, SDL_SCANCODE_INSERT, SDL_SCANCODE_HOME,
	SDL_SCANCODE_PAGEUP, SDL_SCANCODE_DELETE, SDL_SCANCODE_END, SDL_SCANCODE_PAGEDOWN,
	SDL_SCANCODE_RIGHT, SDL_SCANCODE_LEFT, SDL_SCANCODE_DOWN, SDL_SCANCODE_UP,
	SDL_SCANCODE_NUMLOCKCLEAR, SDL_SCANCODE_KP_DIVIDE, SDL_SCANCODE_KP_MULTIPLY, SDL_SCANCODE_KP_MINUS, SDL_SCANCODE_KP_PLUS,
	SDL_SCANCODE_KP_ENTER, SDL_SCANCODE_KP_1, SDL_SCANCODE_KP_2, SDL_SCANCODE_KP_3, SDL_SCANCODE_KP_4, SDL_SCANCODE_KP_5,
	SDL_SCANCODE_KP_6, SDL_SCANCODE_KP_7, SDL_SCANCODE_KP_8, SDL_SCANCODE_KP_9, SDL_SCANCODE_KP_0, SDL_SCANCODE_KP_PERIOD,
	SDL_SCANCODE_NONUSBACKSLASH,
	SDL_SCANCODE_RETURN2 = 158,
	SDL_SCANCODE_LCTRL = 224, SDL_SCANCODE_LSHIFT, SDL_SCANCODE_LALT, SDL_SCANCODE_LGUI,
	SDL_SCANCODE_RCTRL, SDL_SCANCODE_RSHIFT, SDL_SCANCODE_RALT, SDL_SCANCODE_RGUI
} SDL_Scancode;
const char *SDL_GetScancodeName(SDL_Scancode scancode);
const char *SDL_GetKeyName(SDL_Keycode key);
void SDL_StartTextInput(void);
void SDL_StopTextInput(void);

/* Gamepad */
typedef struct SDL_GameController SDL_GameController;
typedef struct SDL_Joystick SDL_Joystick;
typedef Sint32 SDL_JoystickID;
typedef enum {
	SDL_CONTROLLER_BUTTON_A, SDL_CONTROLLER_BUTTON_B, SDL_CONTROLLER_BUTTON_X, SDL_CONTROLLER_BUTTON_Y,
	SDL_CONTROLLER_BUTTON_BACK, SDL_CONTROLLER_BUTTON_GUIDE, SDL_CONTROLLER_BUTTON_START,
	SDL_CONTROLLER_BUTTON_LEFTSTICK, SDL_CONTROLLER_BUTTON_RIGHTSTICK,
	SDL_CONTROLLER_BUTTON_LEFTSHOULDER, SDL_CONTROLLER_BUTTON_RIGHTSHOULDER,
	SDL_CONTROLLER_BUTTON_DPAD_UP, SDL_CONTROLLER_BUTTON_DPAD_DOWN, SDL_CONTROLLER_BUTTON_DPAD_LEFT, SDL_CONTROLLER_BUTTON_DPAD_RIGHT,
	SDL_CONTROLLER_BUTTON_MISC1, SDL_CONTROLLER_BUTTON_PADDLE1, SDL_CONTROLLER_BUTTON_PADDLE2, SDL_CONTROLLER_BUTTON_PADDLE3,
	SDL_CONTROLLER_BUTTON_PADDLE4, SDL_CONTROLLER_BUTTON_TOUCHPAD, SDL_CONTROLLER_BUTTON_MAX
} SDL_GameControllerButton;
typedef enum {
	SDL_CONTROLLER_AXIS_LEFTX, SDL_CONTROLLER_AXIS_LEFTY, SDL_CONTROLLER_AXIS_RIGHTX, SDL_CONTROLLER_AXIS_RIGHTY,
	SDL_CONTROLLER_AXIS_TRIGGERLEFT, SDL_CONTROLLER_AXIS_TRIGGERRIGHT, SDL_CONTROLLER_AXIS_MAX
} SDL_GameControllerAxis;
typedef enum { SDL_SENSOR_GYRO = 2 } SDL_SensorType;
int SDL_NumJoysticks(void);
const char *SDL_JoystickNameForIndex(int index);
SDL_bool SDL_IsGameController(int index);
const char *SDL_GameControllerNameForIndex(int index);
SDL_GameController *SDL_GameControllerOpen(int index);
void SDL_GameControllerClose(SDL_GameController *controller);
SDL_Joystick *SDL_GameControllerGetJoystick(SDL_GameController *controller);
SDL_JoystickID SDL_JoystickInstanceID(SDL_Joystick *joystick);
int SDL_GameControllerAddMappingsFromFile(const char *file);
Uint8 SDL_GameControllerGetButton(SDL_GameController *controller, SDL_GameControllerButton button);
Sint16 SDL_GameControllerGetAxis(SDL_GameController *controller, SDL_GameControllerAxis axis);
SDL_bool SDL_GameControllerHasSensor(SDL_GameController *controller, SDL_SensorType type);
int SDL_GameControllerSetSensorEnabled(SDL_GameController *controller, SDL_SensorType type, SDL_bool enabled);
SDL_bool SDL_GameControllerHasRumble(SDL_GameController *controller);
int SDL_GameControllerRumble(SDL_GameController *controller, Uint16 low, Uint16 high, Uint32 ms);

/* Events */
#define SDL_PRESSED 1
#define SDL_RELEASED 0
typedef enum {
	SDL_QUIT = 0x100,
	SDL_LOCALECHANGED = 0x107,
	SDL_WINDOWEVENT = 0x200,
	SDL_KEYDOWN = 0x300, SDL_KEYUP, SDL_TEXTINPUT = 0x303,
	SDL_MOUSEMOTION = 0x400, SDL_MOUSEBUTTONDOWN, SDL_MOUSEBUTTONUP, SDL_MOUSEWHEEL,
	SDL_CONTROLLERDEVICEADDED = 0x653, SDL_CONTROLLERDEVICEREMOVED, SDL_CONTROLLERDEVICEREMAPPED,
	SDL_CONTROLLERSENSORUPDATE = 0x659
} SDL_EventType;
typedef enum { SDL_WINDOWEVENT_SIZE_CHANGED = 6, SDL_WINDOWEVENT_FOCUS_GAINED = 12, SDL_WINDOWEVENT_FOCUS_LOST = 13 } SDL_WindowEventID;
typedef struct { Uint32 type; Uint8 event; Sint32 data1, data2; } SDL_WindowEvent;
typedef struct { SDL_Scancode scancode; SDL_Keycode sym; } SDL_Keysym;
typedef struct { Uint32 type; Uint8 state, repeat; SDL_Keysym keysym; } SDL_KeyboardEvent;
typedef struct { Uint32 type; char text[32]; } SDL_TextInputEvent;
typedef struct { Uint32 type; Sint32 x, y, xrel, yrel; } SDL_MouseMotionEvent;
typedef struct { Uint32 type; Uint8 button, state; Sint32 x, y; } SDL_MouseButtonEvent;
typedef struct { Uint32 type; Sint32 x, y; } SDL_MouseWheelEvent;
typedef struct { Uint32 type; Sint32 which; } SDL_ControllerDeviceEvent;
typedef struct { Uint32 type; SDL_JoystickID which; Sint32 sensor; float data[3]; } SDL_ControllerSensorEvent;
typedef union {
	Uint32 type;
	SDL_WindowEvent window;
	SDL_KeyboardEvent key;
	SDL_TextInputEvent text;
	SDL_MouseMotionEvent motion;
	SDL_MouseButtonEvent button;
	SDL_MouseWheelEvent wheel;
	SDL_ControllerDeviceEvent cdevice;
	SDL_ControllerSensorEvent csensor;
} SDL_Event;
typedef int (*SDL_EventFilter)(void *userdata, SDL_Event *event);
int SDL_PollEvent(SDL_Event *event);
void SDL_PumpEvents(void);
void SDL_SetEventFilter(SDL_EventFilter filter, void *userdata);
SDL_bool SDL_GetEventFilter(SDL_EventFilter *filter, void **userdata);
int SDL_SetRelativeMouseMode(SDL_bool enabled);
Uint32 SDL_GetMouseState(int *x, int *y);
void SDL_WarpMouseInWindow(SDL_Window *window, int x, int y);

#endif
