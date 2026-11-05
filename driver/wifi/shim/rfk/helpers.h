/* SPDX-License-Identifier: BSD-3-Clause */
#include "../helpers.h"
static u8 rtw_read8_mask(struct rtw_dev *dev, u32 reg, u32 mask)
{ return FIELD_GET(mask, rtw_read8(dev, reg)); }
static void fsleep(u32 us) { udelay(us); }
static void rtw_load_table(struct rtw_dev *dev, const struct rtw_table *table)
{
    if (!dev->ops.expired(dev->ops.context)) table->parse(dev, table);
}
static void rtw_fw_send_h2c_packet(struct rtw_dev *dev, const u8 *packet)
{
    if (dev->ops.packet(dev->ops.context, packet)) dev->warnings++;
}
static void rtw_fw_send_h2c_command(struct rtw_dev *dev, const u8 *packet)
{
    if (dev->ops.mailbox(dev->ops.context, packet[0], packet+1, 7)) dev->warnings++;
}
#define read_poll_timeout(op, val, cond, sleep, timeout, before, ...) ({ \
    int result = -110; u32 elapsed = 0; \
    if (before) udelay(sleep); \
    do { \
        if (active->ops.expired(active->ops.context)) break; \
        (val) = op(__VA_ARGS__); \
        if (cond) { result = 0; break; } \
        if (elapsed >= (timeout)) break; \
        udelay(sleep); elapsed += (sleep); \
    } while (1); \
    if (result) { active->poll_failures++; active->ops.fault(active->ops.context); } \
    result; \
})
#define read_poll_timeout_atomic read_poll_timeout
