/* SPDX-License-Identifier: BSD-3-Clause */
#ifndef DECK_TXPOWER_TYPES_H
#define DECK_TXPOWER_TYPES_H
typedef unsigned char u8;
typedef signed char s8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef unsigned long size_t;
typedef _Bool bool;
#define true 1
#define false 0
#define __LITTLE_ENDIAN 1
#define __packed __attribute__((packed))
#define BIT(n) (1U << (n))
#define GENMASK(h, l) ((~0U << (l)) & (~0U >> (31 - (h))))
#define ARRAY_SIZE(a) (sizeof(a) / sizeof((a)[0]))
#define EXPORT_SYMBOL(x)
#define RTW_RF_PATH_MAX 4
#define RTW_CHANNEL_WIDTH_MAX 3
#define RTW_MAX_CHANNEL_NUM_2G 14
#define RTW_MAX_CHANNEL_NUM_5G 49
#define RTW_MAX_CHANNEL_WIDTH 4
#define RTW_BAND_2G 0
#define RTW_BAND_5G 1
#define RF_PATH_A 0
#define RF_PATH_B 1
#define IS_CH_2G_BAND(c) ((c) <= 14)
#define MASKDWORD 0xffffffff
#define fallthrough __attribute__((fallthrough))
#define min(a, b) ((a) < (b) ? (a) : (b))
#define min_t(t, a, b) min((t)(a), (t)(b))
#define min3(a, b, c) min(min(a, b), c)
#define clamp_t(t, v, lo, hi) ((t)(v) < (t)(lo) ? (t)(lo) : ((t)(v) > (t)(hi) ? (t)(hi) : (t)(v)))
#define WARN_ON(v) (v)
#define WARN(...) 1
#define rtw_dbg(...) ((void)0)
#define rtw_warn(d, ...) ((d)->warnings++)
#define bcd2bin(v) ((((u8)(v) >> 4) * 10) + ((u8)(v) & 15))
#define DIS_DPD_RATE6M BIT(0)
#define DIS_DPD_RATE9M BIT(1)
#define DIS_DPD_RATEMCS0 BIT(2)
#define DIS_DPD_RATEMCS1 BIT(3)
#define DIS_DPD_RATEMCS8 BIT(4)
#define DIS_DPD_RATEMCS9 BIT(5)
#define DIS_DPD_RATEVHT1SS_MCS0 BIT(6)
#define DIS_DPD_RATEVHT1SS_MCS1 BIT(7)
#define DIS_DPD_RATEVHT2SS_MCS0 BIT(8)
#define DIS_DPD_RATEVHT2SS_MCS1 BIT(9)
#define DIS_DPD_RATEALL GENMASK(9, 0)
#endif
