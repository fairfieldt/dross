// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
// CPU-only public fixtures. This object is never built for the native binary.
#include "includes.h"
#include "common.h"
#include "common/wpa_common.h"
#include "common/ieee802_11_defs.h"
#include "crypto/aes_wrap.h"
u8 *ccmp_encrypt(const u8 *, u8 *, size_t, size_t, const u8 *, const u8 *,
                  const u8 *, const u8 *, const u8 *, int, size_t *);
static const u8 rsn[] = {48,20,1,0,0,15,172,4,1,0,0,15,172,4,1,0,0,15,172,2,0,0};
static int ptk(const u8 *pmk, const u8 *own, const u8 *ap, const u8 *m2,
                size_t m2_len, struct wpa_ptk *out) {
  if (m2_len < 99)
    return -1;
  u8 anonce[32]; os_memset(anonce, 0x42, sizeof(anonce));
  return wpa_pmk_to_ptk(pmk,32,"Pairwise key expansion",ap,own,anonce,
                        m2+17,out,WPA_KEY_MGMT_PSK,WPA_CIPHER_CCMP,NULL,0,0);
}
static int fixture_m3(const u8 *pmk, const u8 *own, const u8 *ap,
                        const u8 *m2, size_t m2_len, u8 replay,
                        bool rsnxe, u8 *out, size_t capacity) {
  size_t plain_len=rsnxe ? 56 : 48, size=99+plain_len+8;
  if (capacity < size) return -1;
  struct wpa_ptk keys;
  if (ptk(pmk,own,ap,m2,m2_len,&keys)) return -1;
  u8 plain[56] = {0}, wrapped[64];
  os_memcpy(plain,rsn,sizeof(rsn));
  u8 *gtk=plain+sizeof(rsn); gtk[0]=221; gtk[1]=22; gtk[2]=0;
  gtk[3]=15;gtk[4]=172;gtk[5]=1;gtk[6]=1;gtk[7]=0;
  os_memset(gtk+8,0x77,16);
  if (rsnxe) { plain[46]=244;plain[47]=1;plain[48]=0;plain[49]=221; }
  else plain[46]=221;
  if (aes_wrap(keys.kek,keys.kek_len,plain_len/8,plain,wrapped)) return -1;
  os_memset(out,0,size); out[0]=2;out[1]=3;WPA_PUT_BE16(out+2,size-4);
  out[4]=2;WPA_PUT_BE16(out+5,0x13ca);WPA_PUT_BE16(out+7,16);
  out[16]=replay;os_memset(out+17,0x42,32);WPA_PUT_BE16(out+97,plain_len+8);
  os_memcpy(out+99,wrapped,plain_len+8);
  int result=wpa_eapol_key_mic(keys.kck,keys.kck_len,WPA_KEY_MGMT_PSK,
                              RSN_HASH_NOT_SPECIFIED,2,out,size,out+81);
  forced_memzero(&keys,sizeof(keys));
  return result ? -1 : size;
}
int deck_rsn_fixture_m3(const u8 *pmk, const u8 *own, const u8 *ap,
                        const u8 *m2, size_t m2_len, u8 replay,
                        u8 *out, size_t capacity) {
  return fixture_m3(pmk,own,ap,m2,m2_len,replay,false,out,capacity);
}
int deck_rsn_fixture_m3_rsnxe(const u8 *pmk, const u8 *own, const u8 *ap,
                        const u8 *m2, size_t m2_len, u8 replay,
                        u8 *out, size_t capacity) {
  return fixture_m3(pmk,own,ap,m2,m2_len,replay,true,out,capacity);
}
int deck_rsn_fixture_data(const u8 *pmk, const u8 *own, const u8 *ap,
                          const u8 *m2, size_t m2_len, u64 packet_number,
                          int group, u8 *out, size_t capacity) {
  struct wpa_ptk keys;
  if (ptk(pmk,own,ap,m2,m2_len,&keys)) return -1;
  u8 frame[36] = {0}, pn[6];
  WPA_PUT_LE16(frame,group ? 0x2208 : 0x0208); // FromDS, optionally MoreData.
  if (group) os_memset(frame+4,255,6); else os_memcpy(frame+4,own,6);
  os_memcpy(frame+10,ap,6);frame[16]=2;frame[21]=3;
  frame[24]=0xaa;frame[25]=0xaa;frame[26]=3;frame[30]=8;
  os_memcpy(frame+32,"data",4);
  for (unsigned i=0;i<6;i++) pn[5-i]=packet_number>>(i*8);
  u8 gtk[16];os_memset(gtk,0x77,16);
  size_t size=0;u8 *encrypted=ccmp_encrypt(group ? gtk : keys.tk,frame,
      sizeof(frame),24,NULL,NULL,NULL,NULL,pn,group ? 1 : 0,&size);
  forced_memzero(&keys,sizeof(keys));
  if (!encrypted || size>capacity) { os_free(encrypted);return -1; }
  os_memcpy(out,encrypted,size);os_free(encrypted);return size;
}
