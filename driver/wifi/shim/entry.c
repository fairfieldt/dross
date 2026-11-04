/* SPDX-License-Identifier: BSD-3-Clause
 * Copyright(c) 2026 Tom Fairfield
 * Bounded native glue around the unchanged upstream chip routines above.
 */
static int load_table(struct rtw_dev *d, const u32 *words, u32 count, u8 kind,
                      u8 path) {
  if (d->ops.expired(d->ops.context))
    return -110;
  void (*configure)(struct rtw_dev *, const struct rtw_table *, u32, u32) =
      kind == 0   ? rtw_phy_cfg_mac
      : kind == 2 ? rtw_phy_cfg_rf
      : kind == 3 ? rtw_phy_cfg_agc
                  : rtw_phy_cfg_bb;
  const struct rtw_table table = {.data = words,
                                  .size = count,
                                  .parse = rtw_parse_tbl_phy_cond,
                                  .do_cfg = configure,
                                  .rf_path = path};
  rtw_parse_tbl_phy_cond(d, &table);
  return d->ops.expired(d->ops.context) ? -110 : 0;
}
struct deck_radio_config {
  u8 cut, rfe, crystal, paths, channel;
};
int deck_radio_initialize(const struct deck_radio_ops *ops,
                          const struct deck_radio_config *config,
                          u32 *warnings) {
  const struct rtw_chip_info chip = {.id = RTW_CHIP_TYPE_8822C,
                                     .txff_size = 262144,
                                     .rxff_size = 24576,
                                     .rsvd_drv_pg_num = 16,
                                     .page_size = 128,
                                     .csi_buf_pg_num = 50,
                                     .page_table = page_table_8822c,
                                     .rqpn_table = rqpn_table_8822c};
  struct rtw_dev device = {
      .ops = *ops, .hal = {.rf_path_num = config->paths}, .chip = &chip};
  device.hal.phy_cond =
      (struct rtw_phy_cond){.cut = config->cut ? config->cut : 15,
                            .pkg = 15,
                            .plat = 4,
                            .intf = 1,
                            .rfe = config->rfe};
  struct rtw_dev *d = &device;
  active = d;
  if (config->paths < 1 || config->paths > 2 || config->rfe > 6)
    return -22;
  d->ops.stage(d->ops.context, 1);
  int status = rtw_init_trx_cfg(d);
  if (status)
    goto done;
  d->ops.stage(d->ops.context, 2);
  status = rtw8822c_mac_init(d);
  if (status)
    goto done;
  status = rtw_drv_info_cfg(d);
  if (status)
    goto done;
  // rtw_pci_interface_cfg(): cut D and newer need the EMAC AUX fast clock.
  if (config->cut >= 3)
    rtw_write32_set(d, REG_HCI_MIX_CFG, BIT_PCIE_EMAC_PDN_AUX_TO_FAST_CLK);
  // Keep Linux's MAC_TRX_ENABLE. MACTXEN=0 admitted valid PHY frames but no
  // host RX in results/deck-20261104/boot58; MACTXEN=1 received177 beacons in
  // boot59. Paused, empty TX queues keep this transport passive.
  rtw_write8(d, REG_TXPAUSE, 0xff);
  rtw_write16(d, REG_RXFLTMAP0, BIT(8) | BIT(5)); // beacons and probe responses
  rtw_write16(d, REG_RXFLTMAP1, 0);
  rtw_write16(d, REG_RXFLTMAP2, 0);
  rtw_write32(d, REG_RCR, BIT_APP_FCS | BIT_APP_PHYSTS | BIT_AB | BIT_AM);
  rtw_write8_set(d, REG_SYS_FUNC_EN, BIT_FEN_BB_GLB_RST | BIT_FEN_BB_RSTB);
  rtw_write8_set(d, REG_RF_CTRL, BIT_RF_EN | BIT_RF_RSTB | BIT_RF_SDM_RSTB);
  rtw_write32_set(d, REG_WLRF1, BIT_WLRF1_BBRF_EN);
  rtw_write32_mask(d, REG_DIS_DPD, DIS_DPD_MASK, DIS_DPD_RATEALL);
  d->ops.stage(d->ops.context, 3);
  rtw8822c_header_file_init(d, true);
#define LOAD(name, kind, path)                                                 \
  do {                                                                         \
    status = load_table(d, name, ARRAY_SIZE(name), kind, path);                \
    if (status)                                                                \
      goto done;                                                               \
  } while (0)
  LOAD(rtw8822c_mac, 0, 0);
  LOAD(rtw8822c_bb, 1, 0);
  d->ops.stage(d->ops.context, 4);
  LOAD(rtw8822c_agc, 3, 0);
  rtw_write32_set(d, 0x1e24, BIT(17));
  rtw_write32_set(d, 0x1cd0, BIT(28) | BIT(29) | BIT(30));
  rtw_write32_clr(d, 0x1cd0, BIT(31));
  d->ops.stage(d->ops.context, 5);
  LOAD(rtw8822c_array_mp_cal_init, 1, 0);
  d->ops.stage(d->ops.context, 6);
  LOAD(rtw8822c_rf_a, 2, 0);
  if (config->paths > 1) {
    d->ops.stage(d->ops.context, 7);
    LOAD(rtw8822c_rf_b, 2, 1);
  }
  rtw_write32_mask(d, REG_ANAPAR_XTAL_0, 0xfffc00,
                   (config->crystal & 0x7f) | ((config->crystal & 0x7f) << 7));
  rtw8822c_header_file_init(d, false);
  u8 paths = config->paths > 1 ? BB_PATH_AB : BB_PATH_A;
  rtw8822c_config_trx_mode(d, paths, paths, false);
  d->ops.stage(d->ops.context, 8);
  rtw8822c_rf_init(d); // upstream bounded DACK, X2, thermal, power and PA trims
  if (d->ops.expired(d->ops.context)) {
    status = -110;
    goto done;
  }
  d->ops.stage(d->ops.context, 9);
  rtw8822c_set_channel(d, config->channel, RTW_CHANNEL_WIDTH_20, 0);
  // Tables/calibration may touch protocol controls: reassert passive mode.
  rtw_write8(d, REG_TXPAUSE, 0xff);
  rtw_write8_set(d, REG_CR, BIT_MACTXEN | BIT_MACRXEN);
  rtw_write16(d, REG_RXFLTMAP0, BIT(8) | BIT(5));
  rtw_write16(d, REG_RXFLTMAP1, 0);
  rtw_write16(d, REG_RXFLTMAP2, 0);
  rtw_write32(d, REG_RCR, BIT_APP_FCS | BIT_APP_PHYSTS | BIT_AB | BIT_AM);
  status = d->ops.expired(d->ops.context) ? -110 : 0;
done:
  *warnings = d->warnings;
  active = NULL;
  return status;
}
