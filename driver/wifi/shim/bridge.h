/* SPDX-License-Identifier: BSD-3-Clause */
#ifndef DECK_WIFI_BRIDGE_H
#define DECK_WIFI_BRIDGE_H
typedef unsigned char u8;
typedef signed char s8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef unsigned long size_t;
typedef _Bool bool;
#define true 1
#define false 0
#define NULL ((void *)0)
#define BIT(n) (1U << (n))
#define GENMASK(h, l) ((~0U << (l)) & (~0U >> (31 - (h))))
#define ARRAY_SIZE(a) (sizeof(a) / sizeof((a)[0]))
#define FIELD_GET(m, v) (((v) & (m)) >> __builtin_ctz((u32)(m)))
#define FIELD_PREP(m, v) (((v) << __builtin_ctz((u32)(m))) & (m))
#define WARN_ON(v) (v)
#define swap(a, b)                                                             \
  do {                                                                         \
    __typeof__(a) _tmp = (a);                                                  \
    (a) = (b);                                                                 \
    (b) = _tmp;                                                                \
  } while (0)
#define min(a, b) ((a) < (b) ? (a) : (b))
#define max(a, b) ((a) > (b) ? (a) : (b))
#define abs(a) ((a) < 0 ? -(a) : (a))
#define rtw_dbg(...) ((void)0)
#define rtw_warn(...) ((void)0)
#define rtw_err(d, ...) ((d)->warnings++)
#define RFREG_MASK 0xfffff
#define INV_RF_DATA (~0U)
#define RTW_RF_PATH_MAX 4
#define DACK_MSBK_BACKUP_NUM 15
#define DACK_DCK_BACKUP_NUM 2
#define EFUSE_READ_FAIL 0xff
#define MASKBYTE0 0xff
#define MASKLWORD 0xffff
#define MASKHWORD 0xffff0000
#define MASKDWORD 0xffffffff
#define MASK20BITS 0xfffff
#define RTW_CHANNEL_WIDTH_20 0
#define RTW_CHANNEL_WIDTH_40 1
#define RTW_CHANNEL_WIDTH_80 2
#define RTW_CHANNEL_WIDTH_5 5
#define RTW_CHANNEL_WIDTH_10 6
#define RTW_SC_20_UPPER 1
#define RTW_SC_20_UPMOST 3
#define RTW_SC_40_UPPER 9
#define RTW_SC_40_LOWER 10
#define IS_CH_2G_BAND(c) ((c) <= 14)
#define IS_CH_5G_BAND(c) ((c) > 14)
#define IS_CH_5G_BAND_1(c) ((c) >= 36 && (c) <= 48)
#define IS_CH_5G_BAND_2(c) ((c) >= 52 && (c) <= 64)
#define IS_CH_5G_BAND_3(c) ((c) >= 100 && (c) <= 144)
#define IS_CH_5G_BAND_4(c) ((c) >= 149 && (c) <= 177)
enum rtw_rf_path { RF_PATH_A, RF_PATH_B, RF_PATH_C, RF_PATH_D };
enum rtw_bb_path { BB_PATH_A = 1, BB_PATH_B = 2, BB_PATH_AB = 3 };
struct rtw_backup_info {
  u8 len;
  u32 reg;
  u32 val;
};
#define EINVAL 22
#define ENOMEM 12
#define EBUSY 16
#define TX_PAGE_SIZE_SHIFT 7
#define PHY_STATUS_SIZE 4
#define RTW_HCI_TYPE_PCIE 0
#define RTW_HCI_TYPE_USB 1
#define RTW_HCI_TYPE_SDIO 2
#define REG_SDIO_FREE_TXPG 0x10250020
#define REG_SDIO_TX_CTRL 0x10250000
struct rtw_rqpn {
  u8 dma_map_vo, dma_map_vi, dma_map_be, dma_map_bk, dma_map_mg, dma_map_hi;
};
struct rtw_page_table {
  u16 hq_num, lq_num, nq_num, exq_num, gapq_num;
};
#define RTW_DMA_MAPPING_EXTRA 0
#define RTW_DMA_MAPPING_LOW 1
#define RTW_DMA_MAPPING_NORMAL 2
#define RTW_DMA_MAPPING_HIGH 3
struct rtw_chip_info {
  u32 id;
  u32 txff_size, rxff_size;
  u16 rsvd_drv_pg_num, page_size;
  u8 csi_buf_pg_num, usb_tx_agg_desc_num;
  const struct rtw_page_table *page_table;
  const struct rtw_rqpn *rqpn_table;
};
struct rtw_fifo_conf {
  u16 rsvd_boundary, rsvd_pg_num, rsvd_drv_pg_num, txff_pg_num, acq_pg_num,
      rsvd_drv_addr, rsvd_h2c_info_addr, rsvd_h2c_sta_info_addr, rsvd_h2cq_addr,
      rsvd_cpu_instr_addr, rsvd_fw_txbuf_addr, rsvd_csibuf_addr;
  const struct rtw_rqpn *rqpn;
};
struct rtw_phy_cond {
  u32 rfe : 8, intf : 4, pkg : 4, plat : 4, intf_rsvd : 4, cut : 4, branch : 2,
      neg : 1, pos : 1;
};
struct rtw_phy_cond2 {
  u8 type_glna, type_gpa, type_alna, type_apa;
};
#define BRANCH_IF 0
#define BRANCH_ELIF 1
#define BRANCH_ELSE 2
#define BRANCH_ENDIF 3
#define RTW_CHIP_TYPE_8822C 1
#define RTW_CHIP_TYPE_8821A 5
#define RTW_CHIP_TYPE_8812A 6
#define BUILD_BUG_ON(value)                                                    \
  _Static_assert(!(value), "upstream structure layout")
struct rtw_dev;
struct rtw_table {
  const void *data;
  const u32 size;
  void (*parse)(struct rtw_dev *, const struct rtw_table *);
  void (*do_cfg)(struct rtw_dev *, const struct rtw_table *, u32, u32);
  enum rtw_rf_path rf_path;
};
struct phy_cfg_pair {
  u32 addr, data;
};
union phy_table_tile {
  struct {
    struct rtw_phy_cond cond;
    struct rtw_phy_cond2 cond2;
  } __attribute__((packed));
  struct phy_cfg_pair cfg;
};
struct rtw_hal {
  u8 rf_path_num;
  struct rtw_phy_cond phy_cond;
  struct rtw_phy_cond2 phy_cond2;
};

struct rtw_dm_info {
  bool dack_done;
  u32 dack_adck[4];
  u16 dack_msbk[4][2][15];
  u8 dack_dck[4][2][2];
};
struct deck_radio_ops {
  void *context;
  u32 (*read)(void *, u32, u32);
  void (*write)(void *, u32, u32, u32);
  void (*delay)(void *, u32);
  int (*expired)(void *);
  u32 (*efuse)(void *, u32);
  void (*stage)(void *, u32);
};
struct rtw_dev {
  struct deck_radio_ops ops;
  struct rtw_hal hal;
  struct rtw_dm_info dm_info;
  const struct rtw_chip_info *chip;
  struct rtw_fifo_conf fifo;
  struct {
    u8 type, bulkout_num;
  } hci;
  u32 warnings;
};
#endif
