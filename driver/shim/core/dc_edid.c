/* SPDX-License-Identifier: MIT */
/* EDID 1.4 base block, as far as the native display manager needs it. */
#include <string.h>
#include "gpud_edid.h"

static const uint8_t header[8] = { 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0 };

static void parse_name(const uint8_t *descriptor, char *name)
{
	size_t length = 0;
	while (length < 13 && descriptor[5 + length] != '\n') {
		name[length] = descriptor[5 + length];
		length++;
	}
	while (length && name[length - 1] == ' ') length--;
	name[length] = 0;
}

int gpud_edid_parse(const uint8_t *e, size_t length, struct gpud_edid *out)
{
	uint8_t sum = 0;
	if (length < 128 || memcmp(e, header, sizeof(header))) return -1;
	for (size_t i = 0; i < 128; i++) sum += e[i];
	if (sum) return -2;
	memset(out, 0, sizeof(*out));
	out->manufacturer = e[8] | e[9] << 8;
	out->product = e[10] | e[11] << 8;
	out->serial = e[12] | e[13] << 8 | e[14] << 16 | (uint32_t)e[15] << 24;
	out->week = e[16];
	out->year = e[17];
	out->revision = e[19];
	out->digital = e[20] >> 7;
	if (out->digital && out->revision >= 4) {
		unsigned depth = e[20] >> 4 & 7;
		if (depth >= 1 && depth <= 6) out->bpc = 4 + depth * 2;
	}
	out->extensions = e[126];
	for (unsigned i = 0; i < 4; i++) {
		const uint8_t *d = e + 54 + i * 18;
		if (!d[0] && !d[1] && d[3] == 0xfc) parse_name(d, out->name);
	}
	const uint8_t *d = e + 54;
	if (!d[0] && !d[1]) return -3;
	out->pixel_clock_10khz = d[0] | d[1] << 8;
	out->h_active = d[2] | (d[4] & 0xf0) << 4;
	out->h_total = out->h_active + (d[3] | (d[4] & 0x0f) << 8);
	out->v_active = d[5] | (d[7] & 0xf0) << 4;
	out->v_total = out->v_active + (d[6] | (d[7] & 0x0f) << 8);
	out->h_front = d[8] | (d[11] & 0xc0) << 2;
	out->h_sync = d[9] | (d[11] & 0x30) << 4;
	out->v_front = d[10] >> 4 | (d[11] & 0x0c) << 2;
	out->v_sync = (d[10] & 0x0f) | (d[11] & 0x03) << 4;
	out->interlaced = d[17] >> 7;
	/* Digital separate sync carries both polarities. Anything else has no polarity to program. */
	if ((d[17] & 0x18) == 0x18) {
		out->v_positive = d[17] & 4;
		out->h_positive = d[17] & 2;
	}
	return 0;
}

bool gpud_edid_is_deck_lcd(const struct gpud_edid *e, const char **field)
{
	const char *bad = NULL;
	/* results/deck-20261104/display-linux-oracle/display-oracle.json */
	if (strcmp(e->name, "ANX7530 U")) bad = "name";
	else if (e->h_active != 800 || e->v_active != 1280) bad = "active size";
	else if (e->h_total != 872 || e->v_total != 1324) bad = "totals";
	else if (e->pixel_clock_10khz != 6927) bad = "pixel clock";
	else if (e->bpc != 8) bad = "colour depth";
	else if (e->interlaced) bad = "interlaced";
	if (field) *field = bad;
	return !bad;
}

/* dcn301_get_16_bit_backlight_from_pwm's fields: the period has BITCNT integer bits, the active count 16 with fraction. */
unsigned gpud_pwm_duty_permille(uint32_t cntl, uint32_t period)
{
	unsigned bits = period >> 16 & 0xf;
	uint64_t active = cntl & 0xffff, count, full;
	if (!bits) bits = 16;
	count = period & ((1u << bits) - 1);
	if (!count) count = 0xffff;
	if (!(cntl >> 30 & 1)) active &= ~((1u << (16 - bits)) - 1);
	full = count << (16 - bits);
	return active * 1000 / full;
}
