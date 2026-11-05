/* SPDX-License-Identifier: BSD-3-Clause */
_Static_assert(sizeof(struct rtw_txpwr_idx) == 42, "upstream packed efuse power layout");
_Static_assert(sizeof(struct deck_txpower_plan) == 1740, "native plan ABI");
static const struct rtw_chip_info deck_power_chip = {
    .txgi_factor = 2, .is_pwr_by_rate_dec = false, .max_power_index = 0x7f,
    .en_dis_dpd = true, .dpd_ratemask = DIS_DPD_RATEALL,
};

size_t deck_txpower_workspace_size(void) { return sizeof(struct rtw_dev); }

/* Caller supplies zeroed, suitably aligned heap backing for all PHY tables. */
int deck_txpower_calculate(const u8 logical[768], const struct deck_txpower_config *config,
                          void *workspace, size_t bytes, struct deck_txpower_plan *plan)
{
    if (!logical || !config || !workspace || !plan || bytes != sizeof(struct rtw_dev)) return -22;
    if (config->country[0] != 'U' || config->country[1] != 'S' || config->rfe != 5 ||
        config->paths != 2 || config->channel != 48 || config->bandwidth != RTW_CHANNEL_WIDTH_20) return -22;
    if (logical[0xca] != config->rfe) return -22;
    if (!((logical[0xcb] == 0xff && logical[0xcc] == 0xff) ||
          (logical[0xcb] == 'U' && logical[0xcc] == 'S'))) return -22;
    struct rtw_dev *dev = workspace;
    dev->chip = &deck_power_chip;
    dev->hal.rf_path_num = config->paths;
    dev->plan = plan;
    plan->config = *config;
    u8 *calibration = (u8 *)dev->efuse.txpwr_idx_table;
    for (u32 i = 0; i < sizeof(dev->efuse.txpwr_idx_table); i++) calibration[i] = logical[0x10 + i];
    for (u8 path = 0; path < config->paths; path++) {
        /* Reject missing/out-of-range factory base for channel48's group. */
        if (dev->efuse.txpwr_idx_table[path].pwr_idx_5g.bw40_base[1] > 0x7f) return -34;
    }
    rtw_phy_init_tx_power(dev);
    const struct rtw_table pg = {rtw8822c_bb_pg_type0, ARRAY_SIZE(rtw8822c_bb_pg_type0)};
    const struct rtw_table limit = {rtw8822c_txpwr_lmt_type5, ARRAY_SIZE(rtw8822c_txpwr_lmt_type5)};
    rtw_parse_tbl_bb_pg(dev, &pg);
    rtw_parse_tbl_txpwr_lmt(dev, &limit);
    rtw_phy_tx_power_by_rate_config(&dev->hal);
    rtw_phy_tx_power_limit_config(&dev->hal);
    dev->hal.cch_by_bw[RTW_CHANNEL_WIDTH_20] = config->channel;
    for (u8 path = 0; path < config->paths; path++) {
        /* Linux skips CCK on5GHz; zeroed CCK references are retained. */
        for (u8 rs = RTW_RATE_SECTION_OFDM; rs <= __RTW_RATE_SECTION_2SS_MAX; rs++) {
            for (u8 i = 0; i < rtw_rate_size[rs]; i++) {
                u8 rate = rtw_rate_section[rs][i];
                struct rtw_power_params params = {0};
                rtw_get_tx_power_params(dev, path, rate, RTW_CHANNEL_WIDTH_20,
                                       config->channel, RTW_REGD_FCC, &params);
                if (params.pwr_base > dev->chip->max_power_index) return -34;
                s8 dpd = rtw_phy_get_dis_dpd_by_rate_diff(dev, rate);
                /* Upstream uses u8 addition; reject negative sums instead of wrapping high. */
                int index = (int)params.pwr_base + min3(params.pwr_offset, params.pwr_limit,
                                                      params.pwr_sar) + dpd + params.pwr_remnant;
                if (index < 0) return -34;
                u8 value = rtw_phy_get_tx_power_index(dev, path, rate, RTW_CHANNEL_WIDTH_20,
                                                     config->channel, RTW_REGD_FCC);
                if (value != min(index, dev->chip->max_power_index)) return -34;
                dev->hal.tx_pwr_tbl[path][rate] = value;
                plan->rates[path][rate] = (struct deck_txpower_rate){
                    params.pwr_base, params.pwr_offset, params.pwr_limit, params.pwr_remnant,
                    params.pwr_sar, dpd, value, 1,
                };
            }
        }
    }
    rtw8822c_set_tx_power_index(dev);
    if (dev->warnings || plan->write_count != DECK_TXPOWER_WRITES) return -5;
    return 0;
}
