/* SPDX-License-Identifier: BSD-3-Clause */
struct deck_rfk_config { u8 cut, rfe, paths, channel; };
struct deck_rfk_diagnostics {
    u32 warnings, poll_failures, bt_timeout, gain_read, dpk_paths, band, channel, bandwidth;
};
size_t deck_rfk_workspace_size(void) { return sizeof(struct rtw_dev); }

int deck_rfk_calibrate(const struct deck_rfk_ops *ops, const u8 logical[768],
                      const struct deck_rfk_config *config, void *workspace, size_t bytes,
                      struct deck_rfk_diagnostics *out)
{
    if (!ops || !logical || !config || !workspace || !out || bytes != sizeof(struct rtw_dev)) return -22;
    if (config->cut != 3 || config->rfe != 5 || config->paths != 2 || config->channel != 48 ||
        logical[0xca] != config->rfe) return -22;
    struct rtw_dev *dev = workspace;
    static const struct rtw_chip_info chip = {.ltecoex_addr = &rtw8822c_ltecoex_addr};
    dev->ops = *ops;
    dev->chip = &chip;
    dev->hal.rf_path_num = config->paths;
    dev->efuse.power_track_type = (logical[0xc8] >> 4) & 15;
    dev->dm_info.dpk_info.is_dpk_pwr_on = true;
    active = dev;
    if (dev->ops.expired(dev->ops.context)) return -110;
    /* This helper owns no RF transmit queue. The caller must quiesce all
     * queues before calibration; the unchanged backup/restore retains FF. */
    if (rtw_read8(dev, REG_TXPAUSE) != 0xff) return -16;
    for (u8 path = 0; path < 2; path++) {
        u32 rf18 = rtw_read_rf(dev, path, RF_CFGCH, RFREG_MASK);
        if ((rf18 & 0x133ff) != 0x13130) return -22; /* 5GHz,20MHz,channel48 */
    }
    dev->ops.stage(dev->ops.context, 101);
    rtw8822c_phy_calibration(dev);
    u32 paths = (test_bit(0,dev->dm_info.dpk_info.dpk_path_ok) ? 1 : 0) |
                (test_bit(1,dev->dm_info.dpk_info.dpk_path_ok) ? 2 : 0);
    *out = (struct deck_rfk_diagnostics){dev->warnings, dev->poll_failures,
        dev->dm_info.is_bt_iqk_timeout, dev->dm_info.gapk.read_txgain, paths,
        dev->dm_info.dpk_info.dpk_band, dev->dm_info.dpk_info.dpk_ch, dev->dm_info.dpk_info.dpk_bw};
    if (dev->ops.expired(dev->ops.context)) return -110;
    if (dev->warnings || dev->poll_failures || out->bt_timeout || out->gain_read != 1 ||
        paths != 3 || out->band != RTW_BAND_5G || out->channel != 48 || out->bandwidth != 3 ||
        rtw_read8(dev, REG_TXPAUSE) != 0xff) return -5;
    dev->ops.stage(dev->ops.context, 102);
    return 0;
}
