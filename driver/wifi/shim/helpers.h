/* SPDX-License-Identifier: BSD-3-Clause */
static struct rtw_dev *active;
static inline u8 rtw_read8(struct rtw_dev *d, u32 r) {
  return d->ops.read(d->ops.context, r, 1);
}
static inline u16 rtw_read16(struct rtw_dev *d, u32 r) {
  return d->ops.read(d->ops.context, r, 2);
}
static inline u32 rtw_read32(struct rtw_dev *d, u32 r) {
  return d->ops.read(d->ops.context, r, 4);
}
static inline void rtw_write8(struct rtw_dev *d, u32 r, u8 v) {
  d->ops.write(d->ops.context, r, v, 1);
}
static inline void rtw_write16(struct rtw_dev *d, u32 r, u16 v) {
  d->ops.write(d->ops.context, r, v, 2);
}
static inline void rtw_write32(struct rtw_dev *d, u32 r, u32 v) {
  d->ops.write(d->ops.context, r, v, 4);
}
static inline void rtw_write8_set(struct rtw_dev *d, u32 r, u8 m) {
  rtw_write8(d, r, rtw_read8(d, r) | m);
}
static inline void rtw_write8_clr(struct rtw_dev *d, u32 r, u8 m) {
  rtw_write8(d, r, rtw_read8(d, r) & ~m);
}
static inline void rtw_write16_set(struct rtw_dev *d, u32 r, u16 m) {
  rtw_write16(d, r, rtw_read16(d, r) | m);
}
static inline void rtw_write16_clr(struct rtw_dev *d, u32 r, u16 m) {
  rtw_write16(d, r, rtw_read16(d, r) & ~m);
}
static inline void rtw_write32_set(struct rtw_dev *d, u32 r, u32 m) {
  rtw_write32(d, r, rtw_read32(d, r) | m);
}
static inline void rtw_write32_clr(struct rtw_dev *d, u32 r, u32 m) {
  rtw_write32(d, r, rtw_read32(d, r) & ~m);
}
static inline u32 rtw_read32_mask(struct rtw_dev *d, u32 r, u32 m) {
  return FIELD_GET(m, rtw_read32(d, r));
}
static inline void rtw_write32_mask(struct rtw_dev *d, u32 r, u32 m, u32 v) {
  rtw_write32(d, r, (rtw_read32(d, r) & ~m) | FIELD_PREP(m, v));
}
static inline void udelay(u32 us) {
  active->ops.delay(active->ops.context, us);
}
static inline void mdelay(u32 ms) { udelay(ms * 1000); }
static inline void msleep(u32 ms) { mdelay(ms); }
static inline void usleep_range(u32 lo, u32 hi) {
  (void)hi;
  udelay(lo);
}
static u32 rtw_read_rf(struct rtw_dev *d, u8 path, u32 r, u32 m) {
  return rtw_read32_mask(d, (path ? 0x4c00 : 0x3c00) + ((r & 255) << 2),
                         m & RFREG_MASK);
}
static bool rtw_write_rf(struct rtw_dev *d, u8 path, u32 r, u32 m, u32 v) {
  if (r & 255) {
    rtw_write32_mask(d, (path ? 0x4c00 : 0x3c00) + ((r & 255) << 2),
                     m & RFREG_MASK, v);
    udelay(1);
  } else {
    u32 old = rtw_read_rf(d, path, r, RFREG_MASK);
    u32 data = (old & ~m) | FIELD_PREP(m, v);
    rtw_write32(d, path ? 0x4108 : 0x1808,
                ((r & 255) << 20) | (data & RFREG_MASK));
    udelay(13);
  }
  return true;
}
static bool check_hw_ready(struct rtw_dev *d, u32 r, u32 m, u32 v) {
  for (u32 i = 0; i < 1000; i++) {
    if (d->ops.expired(d->ops.context))
      return false;
    if (rtw_read32_mask(d, r, m) == v)
      return true;
    udelay(10);
  }
  return false;
}
static int rtw_read8_physical_efuse(struct rtw_dev *d, u16 address, u8 *out) {
  // The native owner already captured all 512 immutable physical bytes with
  // the programming LDO off, before enabling BB/RF. Reuse that exact map.
  *out = d->ops.efuse(d->ops.context, address);
  return *out == 0xff ? -1 : 0;
}
static void rtw_restore_reg(struct rtw_dev *d, struct rtw_backup_info *b,
                            u32 n) {
  for (u32 i = 0; i < n; i++)
    d->ops.write(d->ops.context, b[i].reg, b[i].val, b[i].len);
}

static inline u8 rtw_hci_type(struct rtw_dev *d) {
  (void)d;
  return RTW_HCI_TYPE_PCIE;
}
static inline bool rtw_chip_wcpu_3081(struct rtw_dev *d) {
  (void)d;
  return true;
}
static inline bool rtw_chip_wcpu_8051(struct rtw_dev *d) {
  (void)d;
  return false;
}
static inline void rtw_write8_mask(struct rtw_dev *d, u32 r, u8 m, u8 v) {
  rtw_write8(d, r, (rtw_read8(d, r) & ~m) | FIELD_PREP(m, v));
}
