/* SPDX-License-Identifier: BSD-3-Clause */
#ifndef DECK_RFK_BRIDGE_H
#define DECK_RFK_BRIDGE_H
struct rtw_dev;
struct rtw_table { const void *data; u32 size; void (*parse)(struct rtw_dev *, const struct rtw_table *); };
void rtw8822c_parse_tbl_dpk(struct rtw_dev *, const struct rtw_table *);
struct rtw_ltecoex_addr { u32 ctrl, wdata, rdata; };
struct rtw_chip_info { const struct rtw_ltecoex_addr *ltecoex_addr; };
struct rtw_backup_info { u8 len; u32 reg, val; };
struct deck_rfk_ops {
    void *context;
    u32 (*read)(void *, u32, u32);
    void (*write)(void *, u32, u32, u32);
    void (*delay)(void *, u32);
    int (*expired)(void *);
    u32 (*efuse)(void *, u32);
    void (*stage)(void *, u32);
    int (*packet)(void *, const u8 *);
    int (*mailbox)(void *, u8, const u8 *, u32);
    void (*fault)(void *);
};
struct rtw_dm_info {
    u32 dm_flags;
    bool is_bt_iqk_timeout;
    struct rtw_gapk_info gapk;
    struct rtw_dpk_info dpk_info;
};
struct rtw_dev {
    struct deck_rfk_ops ops;
    const struct rtw_chip_info *chip;
    struct { u8 rf_path_num; } hal;
    struct { u8 power_track_type; } efuse;
    struct rtw_dm_info dm_info;
    u32 warnings, poll_failures;
};
#endif
