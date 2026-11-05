/* SPDX-License-Identifier: BSD-3-Clause */
#ifndef DECK_TXPOWER_BRIDGE_H
#define DECK_TXPOWER_BRIDGE_H
#define DECK_TXPOWER_WRITES 32
struct deck_txpower_config { u8 country[2], rfe, paths, channel, bandwidth; };
struct deck_txpower_rate { u8 base; s8 offset, limit, remnant, sar, dpd; u8 index, valid; };
struct deck_txpower_write { u32 register_address, mask, value; };
struct deck_txpower_plan {
    struct deck_txpower_config config;
    u8 reserved[2];
    struct deck_txpower_rate rates[2][DESC_RATE_MAX];
    u32 write_count;
    struct deck_txpower_write writes[DECK_TXPOWER_WRITES];
};
struct rtw_chip_info {
    u8 txgi_factor;
    bool is_pwr_by_rate_dec;
    u8 max_power_index;
    bool en_dis_dpd;
    u32 dpd_ratemask;
};
struct rtw_hal {
    u8 cch_by_bw[RTW_MAX_CHANNEL_WIDTH + 1];
    u8 rf_path_num;
    s8 tx_pwr_by_rate_offset_2g[RTW_RF_PATH_MAX][DESC_RATE_MAX];
    s8 tx_pwr_by_rate_offset_5g[RTW_RF_PATH_MAX][DESC_RATE_MAX];
    s8 tx_pwr_by_rate_base_2g[RTW_RF_PATH_MAX][RTW_RATE_SECTION_NUM];
    s8 tx_pwr_by_rate_base_5g[RTW_RF_PATH_MAX][RTW_RATE_SECTION_NUM];
    s8 tx_pwr_limit_2g[RTW_REGD_MAX][RTW_CHANNEL_WIDTH_MAX][RTW_RATE_SECTION_NUM][RTW_MAX_CHANNEL_NUM_2G];
    s8 tx_pwr_limit_5g[RTW_REGD_MAX][RTW_CHANNEL_WIDTH_MAX][RTW_RATE_SECTION_NUM][RTW_MAX_CHANNEL_NUM_5G];
    s8 tx_pwr_tbl[RTW_RF_PATH_MAX][DESC_RATE_MAX];
    enum rtw_sar_bands sar_band;
    struct rtw_sar sar;
};
struct rtw_dm_info { s8 txagc_remnant_cck, txagc_remnant_ofdm[4]; };
struct rtw_dev {
    const struct rtw_chip_info *chip;
    struct rtw_hal hal;
    struct { struct rtw_txpwr_idx txpwr_idx_table[4]; } efuse;
    struct rtw_dm_info dm_info;
    struct deck_txpower_plan *plan;
    u32 warnings;
};
struct rtw_table { const void *data; u32 size; };
static void msleep(u32 ms) { (void)ms; }
/* The unchanged chip writer records a masked-write plan without touching I/O. */
static void rtw_write32_mask(struct rtw_dev *dev, u32 reg, u32 mask, u32 value)
{
    struct deck_txpower_plan *plan = dev->plan;
    if (plan->write_count >= DECK_TXPOWER_WRITES) { dev->warnings++; return; }
    plan->writes[plan->write_count++] = (struct deck_txpower_write){reg, mask, value};
}
#endif
