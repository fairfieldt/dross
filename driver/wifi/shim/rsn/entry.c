// SPDX-License-Identifier: BSD-3-Clause
// Copyright(c) 2026 Tom Fairfield
#include "includes.h"
#include "common.h"
#include "rsn_supp/wpa.h"

struct deck_rsn_ops {
  void *context;
  void (*state)(void *, u32);
  void (*disconnect)(void *, u16);
  int (*key)(void *, int, int, const u8 *, size_t, const u8 *, size_t, u32);
  int (*send)(void *, const u8 *, u16, const u8 *, size_t);
};
struct deck_rsn {
  struct deck_rsn_ops ops;
  struct wpa_sm *sm;
  enum wpa_states state;
  u8 bssid[6], ssid[32];
  size_t ssid_len;
};
static void state(void *context, enum wpa_states value) {
  struct deck_rsn *d = context;
  d->state = value;
  d->ops.state(d->ops.context, value);
}
static enum wpa_states get_state(void *context) {
  return ((struct deck_rsn *)context)->state;
}
static void disconnect(void *context, u16 reason) {
  struct deck_rsn *d = context;
  d->ops.disconnect(d->ops.context, reason);
}
static void reconnect(void *context) { disconnect(context, 1); }
static int key(void *context, int link, enum wpa_alg alg, const u8 *address,
               int index, int tx, const u8 *seq, size_t seq_len,
               const u8 *bytes, size_t len, enum key_flag flags) {
  struct deck_rsn *d = context;
  (void)tx;
  if (link != -1 || alg != WPA_ALG_CCMP || len != 16 || seq_len > 6 ||
      !address || (!is_multicast_ether_addr(address) &&
                   os_memcmp(address, d->bssid, 6) != 0))
    return -1;
  return d->ops.key(d->ops.context, index, is_multicast_ether_addr(address),
                    seq, seq_len, bytes, len, flags);
}
static void *network(void *context) { return context; }
static int bssid(void *context, u8 *address) {
  os_memcpy(address, ((struct deck_rsn *)context)->bssid, 6);
  return 0;
}
static int send_eapol(void *context, const u8 *dest, u16 protocol,
                      const u8 *bytes, size_t len) {
  struct deck_rsn *d = context;
  return d->ops.send(d->ops.context, dest, protocol, bytes, len);
}
static int beacon(void *context) { (void)context; return 0; }
static void cancel_auth(void *context) { (void)context; }
static u8 *eapol(void *context, u8 type, const void *data, u16 len,
                 size_t *out_len, void **out_data) {
  (void)context;
  struct ieee802_1x_hdr *header = os_zalloc(sizeof(*header) + len);
  if (!header)
    return NULL;
  header->version = 2;
  header->type = type;
  header->length = host_to_be16(len);
  *out_len = sizeof(*header) + len;
  *out_data = header + 1;
  if (data)
    os_memcpy(header + 1, data, len);
  return (u8 *)header;
}
static int add_pmkid(void *context, void *network_context, const u8 *bssid,
                     const u8 *pmkid, const u8 *cache, const u8 *pmk,
                     size_t len, u32 lifetime, u8 threshold, int akmp) {
  (void)context; (void)network_context; (void)bssid; (void)pmkid; (void)cache;
  (void)pmk; (void)len; (void)lifetime; (void)threshold; (void)akmp;
  return 0; // PMKSA remains in the private RSN state machine, no driver cache.
}
static int remove_pmkid(void *context, void *network_context, const u8 *bssid,
                        const u8 *pmkid, const u8 *cache) {
  (void)context; (void)network_context; (void)bssid; (void)pmkid; (void)cache;
  return 0;
}
static int protection(void *context, const u8 *address, int type, int key_type) {
  (void)context; (void)address; (void)type; (void)key_type;
  return 0;
}
void deck_rsn_destroy(struct deck_rsn *d) {
  if (!d)
    return;
  if (d->sm) {
    wpa_sm_notify_disassoc(d->sm);
    wpa_sm_deinit(d->sm);
  }
  bin_clear_free(d, sizeof(*d));
}
struct deck_rsn *deck_rsn_create(const struct deck_rsn_ops *ops,
                                const u8 *own, const u8 *ap,
                                const u8 *pmk, const u8 *ssid, size_t ssid_len,
    const u8 *ap_ie, size_t ap_ie_len,
    const u8 *ap_rsnxe, size_t ap_rsnxe_len,
                                const u8 *assoc_ie, size_t assoc_ie_len) {
  if (!ops || !own || !ap || !pmk || !ssid || !ssid_len || ssid_len > 32)
    return NULL;
  struct deck_rsn *d = os_zalloc(sizeof(*d));
  struct wpa_sm_ctx *ctx = os_zalloc(sizeof(*ctx));
  if (!d || !ctx) { os_free(d); os_free(ctx); return NULL; }
  d->ops = *ops;
  os_memcpy(d->bssid, ap, 6);
  os_memcpy(d->ssid, ssid, ssid_len);
  d->ssid_len = ssid_len;
  ctx->ctx = d;
  ctx->set_state = state;
  ctx->get_state = get_state;
  ctx->deauthenticate = disconnect;
  ctx->reconnect = reconnect;
  ctx->set_key = key;
  ctx->get_network_ctx = network;
  ctx->get_bssid = bssid;
  ctx->ether_send = send_eapol;
  ctx->get_beacon_ie = beacon;
  ctx->cancel_auth_timeout = cancel_auth;
  ctx->alloc_eapol = eapol;
  ctx->add_pmkid = add_pmkid;
  ctx->remove_pmkid = remove_pmkid;
  ctx->mlme_setprotection = protection;
  d->sm = wpa_sm_init(ctx);
  if (!d->sm) { os_free(ctx); deck_rsn_destroy(d); return NULL; }
  struct rsn_supp_config config = { .network_ctx=d,
      .allowed_pairwise_cipher=WPA_CIPHER_CCMP, .ssid=d->ssid,
      .ssid_len=d->ssid_len };
  wpa_sm_set_config(d->sm, &config);
  wpa_sm_set_own_addr(d->sm, own);
  if (wpa_sm_set_param(d->sm, WPA_PARAM_PROTO, WPA_PROTO_RSN) ||
      wpa_sm_set_param(d->sm, WPA_PARAM_PAIRWISE, WPA_CIPHER_CCMP) ||
      wpa_sm_set_param(d->sm, WPA_PARAM_GROUP, WPA_CIPHER_CCMP) ||
      wpa_sm_set_param(d->sm, WPA_PARAM_KEY_MGMT, WPA_KEY_MGMT_PSK) ||
      wpa_sm_set_param(d->sm, WPA_PARAM_RSN_ENABLED, 1) ||
      wpa_sm_set_assoc_wpa_ie(d->sm, assoc_ie, assoc_ie_len) ||
      wpa_sm_set_ap_rsn_ie(d->sm, ap_ie, ap_ie_len) ||
      wpa_sm_set_ap_rsnxe(d->sm, ap_rsnxe, ap_rsnxe_len)) {
    deck_rsn_destroy(d); return NULL;
  }
  wpa_sm_set_pmk(d->sm, pmk, 32, NULL, NULL);
  return d;
}
void deck_rsn_associated(struct deck_rsn *d) {
  state(d, WPA_ASSOCIATED);
  wpa_sm_notify_assoc(d->sm, d->bssid);
}
void deck_rsn_disassociated(struct deck_rsn *d) {
  wpa_sm_notify_disassoc(d->sm);
  state(d, WPA_DISCONNECTED);
}
int deck_rsn_receive(struct deck_rsn *d, const u8 *source,
                      const u8 *bytes, size_t len, int encrypted) {
  return wpa_sm_rx_eapol(d->sm, source, bytes, len,
                         encrypted ? FRAME_ENCRYPTED : FRAME_NOT_ENCRYPTED);
}
