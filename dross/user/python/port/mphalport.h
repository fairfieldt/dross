// Time for MicroPython; the rest of its HAL is in main.c.
#include <stdint.h>

uint64_t oscar_clock_ns(void);

static inline mp_uint_t mp_hal_ticks_ms(void) {
    return oscar_clock_ns() / 1000000;
}
static inline mp_uint_t mp_hal_ticks_us(void) {
    return oscar_clock_ns() / 1000;
}
static inline mp_uint_t mp_hal_ticks_cpu(void) {
    return 0;
}
void mp_hal_delay_ms(mp_uint_t ms);
void mp_hal_delay_us(mp_uint_t us);
void mp_hal_set_interrupt_char(char c);
