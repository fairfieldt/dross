/* SPDX-License-Identifier: MIT */
/* Host test, from driver/: cc -Ishim/include shim/tests/dc-edid.c shim/core/dc_edid.c -o /tmp/dc-edid && /tmp/dc-edid */
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include "gpud_edid.h"

/* The LCD Deck's panel, from sysfs under Linux. */
static const uint8_t deck[128] = {
	0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x59, 0x96, 0x01, 0x30, 0x01, 0x00, 0x00, 0x00,
	0x1e, 0x1c, 0x01, 0x04, 0xa5, 0x0a, 0x0f, 0x78, 0x16, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
	0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00,
	0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x0f, 0x1b, 0x20, 0x48, 0x30, 0x00, 0x2c, 0x50, 0x20, 0x14,
	0x02, 0x04, 0x3c, 0x3c, 0x00, 0x00, 0x00, 0x1e, 0x00, 0x00, 0x00, 0xfc, 0x00, 0x41, 0x4e, 0x58,
	0x37, 0x35, 0x33, 0x30, 0x20, 0x55, 0x0a, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00,
	0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00,
	0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x93,
};

static void resum(uint8_t *e)
{
	uint8_t sum = 0;
	for (unsigned i = 0; i < 127; i++) sum += e[i];
	e[127] = -sum;
}

int main(void)
{
	struct gpud_edid e;
	const char *field = "unset";
	uint8_t copy[128];

	assert(gpud_edid_parse(deck, 128, &e) == 0);
	assert(e.manufacturer == 0x9659 && e.product == 0x3001 && e.serial == 1);
	assert(e.week == 30 && e.year == 28 && e.revision == 4 && !e.extensions);
	assert(e.digital && e.bpc == 8);
	assert(!strcmp(e.name, "ANX7530 U"));
	assert(e.pixel_clock_10khz == 6927);
	assert(e.h_active == 800 && e.h_total == 872 && e.h_front == 32 && e.h_sync == 20);
	assert(e.v_active == 1280 && e.v_total == 1324 && e.v_front == 16 && e.v_sync == 2);
	assert(e.h_positive && e.v_positive && !e.interlaced);
	assert(gpud_edid_is_deck_lcd(&e, &field) && !field);

	assert(gpud_edid_parse(deck, 127, &e) == -1);
	memcpy(copy, deck, 128);
	copy[0] = 1;
	assert(gpud_edid_parse(copy, 128, &e) == -1);
	memcpy(copy, deck, 128);
	copy[20] ^= 1;
	assert(gpud_edid_parse(copy, 128, &e) == -2);

	/* A valid EDID with other values must not pass as this panel. */
	memcpy(copy, deck, 128);
	copy[56] = 0x21;
	resum(copy);
	assert(gpud_edid_parse(copy, 128, &e) == 0 && e.h_active == 801);
	assert(!gpud_edid_is_deck_lcd(&e, &field) && !strcmp(field, "active size"));
	memcpy(copy, deck, 128);
	copy[54] = 0x10;
	resum(copy);
	assert(gpud_edid_parse(copy, 128, &e) == 0);
	assert(!gpud_edid_is_deck_lcd(&e, &field) && !strcmp(field, "pixel clock"));
	memcpy(copy, deck, 128);
	copy[77] = 'B';
	resum(copy);
	assert(gpud_edid_parse(copy, 128, &e) == 0);
	assert(!gpud_edid_is_deck_lcd(&e, &field) && !strcmp(field, "name"));

	memcpy(copy, deck, 128);
	copy[54] = copy[55] = 0;
	resum(copy);
	assert(gpud_edid_parse(copy, 128, &e) == -3);

	/* The sync type bits decide whether polarity bits mean anything. */
	memcpy(copy, deck, 128);
	copy[71] = 0x06;
	resum(copy);
	assert(gpud_edid_parse(copy, 128, &e) == 0 && !e.h_positive && !e.v_positive);

	/* What the GOP leaves on this panel: results/deck-20261104/boot61/after-cycle-log.txt */
	assert(gpud_pwm_duty_permille(0xc0003b5b, 0x000c0c41) == 302);
	assert(gpud_pwm_duty_permille(0xc000c410, 0x000c0c41) == 1000);
	assert(gpud_pwm_duty_permille(0xc0000000, 0x000c0c41) == 0);
	/* Without the fractional bit, only the integer part of the active count counts. */
	assert(gpud_pwm_duty_permille(0x8000c41f, 0x000c0c41) == 1000);
	/* BITCNT 0 means 16 bits, and a zero period reads as full scale, as in Linux. */
	assert(gpud_pwm_duty_permille(0xc0008000, 0x0000ffff) == 500);
	assert(gpud_pwm_duty_permille(0xc0008000, 0x00000000) == 500);

	puts("ok");
	return 0;
}
