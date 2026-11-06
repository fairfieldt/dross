/* SPDX-License-Identifier: MIT */
/* The native display manager's pure logic: EDID fields and PWM duty. No kernel or Display Core dependencies: tested on
 * the host. */
#ifndef GPUD_EDID_H
#define GPUD_EDID_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

struct gpud_edid {
	uint16_t manufacturer, product;
	uint32_t serial;
	uint8_t week, year; /* year is since 1990 */
	uint8_t revision, extensions;
	bool digital;
	uint8_t bpc; /* 0: undefined */
	char name[14];
	/* The first detailed timing, which EDID 1.4 defines as the preferred mode. */
	uint32_t pixel_clock_10khz;
	uint32_t h_active, h_total, h_front, h_sync;
	uint32_t v_active, v_total, v_front, v_sync;
	bool h_positive, v_positive, interlaced;
};

/* 0, -1 (too short or wrong header), -2 (bad checksum) or -3 (no detailed timing). */
int gpud_edid_parse(const uint8_t *edid, size_t length, struct gpud_edid *out);
/* Whether this is the LCD Deck's panel; if not, *field names the first difference. */
bool gpud_edid_is_deck_lcd(const struct gpud_edid *edid, const char **field);
/* The backlight duty cycle in tenths of a percent, from BL_PWM_CNTL and BL_PWM_PERIOD_CNTL. */
unsigned gpud_pwm_duty_permille(uint32_t cntl, uint32_t period);
#endif
