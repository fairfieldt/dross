/* SPDX-License-Identifier: BSD-3-Clause */
#ifndef DECK_RFK_TYPES_H
#define DECK_RFK_TYPES_H
typedef unsigned char u8;
typedef signed char s8;
typedef unsigned short u16;
typedef signed short s16;
typedef unsigned int u32;
typedef signed int s32;
typedef unsigned long long u64;
typedef signed long long s64;
typedef unsigned long size_t;
typedef u32 __le32;
typedef _Bool bool;
#define true 1
#define false 0
#define NULL ((void *)0)
#define BIT(n) (1U << (n))
#define GENMASK(h,l) ((~0U << (l)) & (~0U >> (31-(h))))
#define FIELD_GET(m,v) (((v)&(m)) >> __builtin_ctz((u32)(m)))
#define FIELD_PREP(m,v) (((v) << __builtin_ctz((u32)(m))) & (m))
#define __ffs(v) __builtin_ctz((u32)(v))
#define ARRAY_SIZE(a) (sizeof(a)/sizeof((a)[0]))
#define EXPORT_SYMBOL(v)
#define RTW_RF_PATH_MAX 4
#define RF_GAIN_NUM 11
#define RF_HW_OFFSET_NUM 10
#define DPK_RF_PATH_NUM 2
#define DPK_RF_REG_NUM 7
#define DPK_BB_REG_NUM 18
#define DPK_CHANNEL_WIDTH_80 1
#define NL80211_BAND_2GHZ 0
#define NL80211_BAND_5GHZ 1
#define NL80211_BAND_60GHZ 2
#define RF_PATH_A 0
#define RF_PATH_B 1
#define RFREG_MASK 0xfffff
#define MASKBYTE0 0xff
#define MASKBYTE1 0xff00
#define MASKBYTE3 0xff000000
#define MASKLWORD 0xffff
#define MASKHWORD 0xffff0000
#define MASKDWORD 0xffffffff
#define MASK20BITS 0xfffff
#define RTW_HCI_TYPE_PCIE 0
#define BUILD_BUG_ON(v) _Static_assert(!(v), "upstream RFK layout")
#define DECLARE_BITMAP(name,n) unsigned long name[((n)+63)/64]
struct ewma_thermal { unsigned long internal; };
static void ewma_thermal_init(struct ewma_thermal *v) { v->internal = 0; }
static bool test_bit(u32 bit, const unsigned long *v) { return !!(v[bit/64] & (1UL << (bit%64))); }
static void set_bit(u32 bit, unsigned long *v) { v[bit/64] |= 1UL << (bit%64); }
static void clear_bit(u32 bit, unsigned long *v) { v[bit/64] &= ~(1UL << (bit%64)); }
static void le32p_replace_bits(__le32 *p, u32 value, u32 mask) { *p = (*p & ~mask) | FIELD_PREP(mask,value); }
#define min(a,b) ((a)<(b)?(a):(b))
#define max(a,b) ((a)>(b)?(a):(b))
#define abs(a) ((a)<0?-(a):(a))
#define __fls(v) (31-__builtin_clz((u32)(v)))
#define DIV_ROUND_CLOSEST(v,d) (((v)+(d)/2)/(d))
#define rtw_dbg(...) ((void)0)
#define rtw_warn(d,...) ((d)->warnings++)
#define rtw_err(d,...) do { (d)->warnings++; (d)->ops.fault((d)->ops.context); } while (0)
#endif
