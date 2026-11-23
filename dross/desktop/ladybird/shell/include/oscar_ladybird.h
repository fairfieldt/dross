#ifndef OSCAR_LADYBIRD_H
#define OSCAR_LADYBIRD_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct OscarLadybird OscarLadybird;
typedef struct { const uint8_t *data; size_t len; } OscarLadybirdBytes;
typedef struct { uint32_t id; int32_t x, y; } OscarLadybirdTouch;
typedef struct { uint32_t bytes, emphasis; } OscarLadybirdSegment;
typedef struct {
    uint32_t kind, flags;
    uint64_t tab, generation, time;
    int32_t x, y;
    uint32_t width, height, code, modifiers, device, count;
    OscarLadybirdBytes text;
    OscarLadybirdTouch touches[16];
    OscarLadybirdSegment segments[32];
} OscarLadybirdEvent;
typedef struct {
    uint64_t id;
    OscarLadybirdBytes title, url;
    uint32_t flags; /* Back=1, Forward=2, loading=4. */
} OscarLadybirdTab;
enum {
    OSCAR_LADYBIRD_INVALID = -1, OSCAR_LADYBIRD_PLATFORM = -2,
    OSCAR_LADYBIRD_STALE = -3, OSCAR_LADYBIRD_OVERFLOW = -4,
    OSCAR_LADYBIRD_VIEWPORT = 1, /* generation, width, height; page coordinates */
    OSCAR_LADYBIRD_CLOSE = 2,
    OSCAR_LADYBIRD_PRESENTED = 3, /* actual FrameDone for this generation */
    OSCAR_LADYBIRD_NAVIGATE = 10, /* tab, text: address entered by user */
    OSCAR_LADYBIRD_BACK = 11, OSCAR_LADYBIRD_FORWARD = 12,
    OSCAR_LADYBIRD_RELOAD = 13, OSCAR_LADYBIRD_NEW_TAB = 14,
    OSCAR_LADYBIRD_ACTIVATE = 15, OSCAR_LADYBIRD_CLOSE_TAB = 16,
    OSCAR_LADYBIRD_POINTER = 20, /* page x/y; flags: primary held */
    OSCAR_LADYBIRD_WHEEL = 21, /* page x/y; code: signed delta notches */
    OSCAR_LADYBIRD_KEY = 22, /* device: HID usage; flags: press=0/repeat=1/release=2 */
    OSCAR_LADYBIRD_TEXT = 23, /* committed UTF-8, distinct from physical key */
    OSCAR_LADYBIRD_PREEDIT = 24, /* text, code: byte cursor or UINT32_MAX; count segments */
    OSCAR_LADYBIRD_FOCUS = 25, /* flags: focused */
    OSCAR_LADYBIRD_SECONDARY = 26, /* page x/y */
    OSCAR_LADYBIRD_TOUCH = 27, /* device, code:id, x/y, time; flags: down/move/up/cancel=0..3 */
    OSCAR_LADYBIRD_TOUCH_FRAME = 28 /* device, time, count touches; flags: cancel */
};
/* KEY code: Unicode scalar, or 0x110000 plus the enum below. F1..F24: 0x110100+n.
   Modifiers: Shift=1, Control=2, Alt=4, Super=8, Caps=16. */
enum {
    OSCAR_KEY_ENTER, OSCAR_KEY_BACKSPACE, OSCAR_KEY_DELETE, OSCAR_KEY_LEFT,
    OSCAR_KEY_RIGHT, OSCAR_KEY_UP, OSCAR_KEY_DOWN, OSCAR_KEY_HOME, OSCAR_KEY_END,
    OSCAR_KEY_TAB, OSCAR_KEY_ESCAPE, OSCAR_KEY_PAGE_UP, OSCAR_KEY_PAGE_DOWN,
    OSCAR_KEY_INSERT, OSCAR_KEY_PRINT_SCREEN, OSCAR_KEY_SCROLL_LOCK,
    OSCAR_KEY_PAUSE, OSCAR_KEY_MENU, OSCAR_KEY_BACK, OSCAR_KEY_FORWARD,
    OSCAR_KEY_VOLUME_UP, OSCAR_KEY_VOLUME_DOWN, OSCAR_KEY_POWER,
    OSCAR_KEY_CAPS_LOCK, OSCAR_KEY_NUM_LOCK, OSCAR_KEY_SHIFT, OSCAR_KEY_CONTROL,
    OSCAR_KEY_ALT, OSCAR_KEY_SUPER, OSCAR_KEY_DEAD, OSCAR_KEY_UNIDENTIFIED
};
/* All calls belong to one UI thread. Pointers must be live, aligned and valid for
   their declared lengths. The application supplies native Rust std/runtime once.
   No implicit filesystem/network/device/clipboard authority is acquired.
   open consumes the delegated channel on success AND failure and copies font.
   Font bytes must come from the application's verified delegated font asset.
   destroy releases its window; stop the engine and drain PRESENTED first. */
OscarLadybird *oscar_ladybird_open(uint32_t channel, uint32_t width, uint32_t height, OscarLadybirdBytes font);
void oscar_ladybird_destroy(OscarLadybird *);
/* poll pumps native events, controls, timers and FrameDone. Returns 1 for an
   event, 0 for timeout, negative for error; bounded to 1000 ms. text remains
   valid until the next poll. Initial and changed VIEWPORT events tell the
   engine the exact required frame dimensions and generation. */
int32_t oscar_ladybird_poll(OscarLadybird *, uint32_t timeout_ms, OscarLadybirdEvent *);
/* Engine snapshots, not fabricated UI history. IDs are nonzero and unique.
   Switching active tab invalidates cached pixels and emits a new VIEWPORT. */
int32_t oscar_ladybird_tabs(OscarLadybird *, const OscarLadybirdTab *, size_t count, uint64_t active);
/* Call on document replacement so an older asynchronous frame is rejected. */
int32_t oscar_ladybird_invalidate_page(OscarLadybird *);
/* Copies top-down tightly packed RGBA; 0 means accepted, not acknowledged.
   Latest unpresented frame replaces earlier pending frames. Shared window
   pixels are reused only after the compositor's matching FrameDone. Stale
   generation/geometry is rejected with STALE. Continue polling while rendering. */
int32_t oscar_ladybird_frame(OscarLadybird *, uint64_t generation, uint32_t width, uint32_t height, OscarLadybirdBytes rgba);
#ifdef __cplusplus
}
#endif
#endif
