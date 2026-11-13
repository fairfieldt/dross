// SPDX-License-Identifier: GPL-2.0-only
/*
 * Host fixture for driver/qca-bt: runs the pinned Linux btqca.c (linked whole) and the in-band
 * sleep code of hci_qca.c (extracted by check-source.py) on synthetic files and a fixed script,
 * and prints every byte they would send. examples/source-vectors.rs compares the Rust code.
 *
 * Line format: "<case> <what> <details>"; byte strings are lower-case hex.
 */
#include "qca_shim.h"
#include "btqca.h"

/* ---- Hooks for btqca.c ---- */

struct buf {
	u8 *data;
	size_t len;
};

static const char *cur;
static struct buf patch_buf, nvm_buf;
static u8 version_reply[32];
static size_t version_len;

static void hex(const void *p, size_t n)
{
	const u8 *b = p;
	for (size_t i = 0; i < n; i++)
		printf("%02x", b[i]);
}

static struct sk_buff *new_skb(const u8 *d, size_t n)
{
	struct sk_buff *s = calloc(1, sizeof(*s));
	s->data = s->head + 16;
	memcpy(s->data, d, n);
	s->len = n;
	return s;
}

/* A WCN3990 answering everything with success. */
struct sk_buff *__hci_cmd_sync_ev(struct hci_dev *hdev, u16 opcode, u32 plen, const void *param, u8 event,
				  u32 timeout)
{
	static const u8 seg_ok[] = { 0x00, 0x04, 0x00 };
	static const u8 status_ok[] = { 0x00 };
	const u8 *p = param;

	printf("%s sync %04x ev %02x ", cur, opcode, event);
	hex(param, plen);
	puts("");
	if (opcode == 0xfc00 && plen >= 1 && p[0] == 0x19)
		return new_skb(version_reply, version_len);
	if (opcode == 0xfc00)
		return new_skb(seg_ok, sizeof(seg_ok));
	return new_skb(status_ok, sizeof(status_ok));
}

int __hci_cmd_send(struct hci_dev *hdev, u16 opcode, u32 plen, const void *param)
{
	printf("%s send %04x ", cur, opcode);
	hex(param, plen);
	puts("");
	return 0;
}

int request_firmware(const struct firmware **fw, const char *name, int *dev)
{
	struct buf *b = strstr(name, ".tlv") ? &patch_buf : &nvm_buf;
	struct firmware *f;

	printf("%s fw %s\n", cur, name);
	if (!b->data)
		return -ENOENT;
	f = malloc(sizeof(*f));
	f->size = b->len;
	f->data = b->data;
	*fw = f;
	return 0;
}

void release_firmware(const struct firmware *fw) { free((void *)fw); }
void msleep(unsigned int ms) { printf("%s sleep %u\n", cur, ms); }
void hci_set_fw_info(struct hci_dev *hdev, const char *fmt, ...) {}
void hci_set_msft_opcode(struct hci_dev *hdev, u16 opcode) {}
/* Only qca_inject_cmd_complete_event calls this: host bookkeeping, nothing on the wire. */
int hci_recv_frame(struct hci_dev *hdev, struct sk_buff *skb) { free(skb); return 0; }

struct sk_buff *bt_skb_alloc(unsigned int len, int gfp)
{
	struct sk_buff *s = calloc(1, sizeof(*s));
	s->data = s->head + 16;
	return s;
}

void *skb_put(struct sk_buff *s, unsigned int n)
{
	void *p = s->data + s->len;
	s->len += n;
	return p;
}

void skb_put_u8(struct sk_buff *s, u8 v) { *(u8 *)skb_put(s, 1) = v; }

void *skb_pull_data(struct sk_buff *s, size_t n)
{
	void *p = s->data;
	if (s->len < n)
		return NULL;
	s->data += n;
	s->len -= n;
	return p;
}

void *skb_push(struct sk_buff *s, unsigned int n)
{
	s->data -= n;
	s->len += n;
	return s->data;
}

void kfree_skb(struct sk_buff *s) { free(s); }

static const char *errname(int r)
{
	static char b[16];
	switch (r) {
	case 0: return "0";
	case -EINVAL: return "EINVAL";
	case -EILSEQ: return "EILSEQ";
	case -EIO: return "EIO";
	case -ENOENT: return "ENOENT";
	}
	snprintf(b, sizeof(b), "%d", r);
	return b;
}

/* ---- Kernel services for the hci_qca.c extract ---- */

struct hci_uart {
	void *priv;
	struct hci_dev *hdev;
	void *serdev;
};
typedef int spinlock_t;
#define spin_lock_irqsave(l, f) ((void)(f))
#define spin_lock_irqsave_nested(l, f, n) ((void)(f))
#define spin_unlock_irqrestore(l, f) ((void)(f))
#define SINGLE_DEPTH_NESTING 1
struct timer_list {
	unsigned long expires;
	int pending;
};
struct work_struct {
	void (*fn)(struct work_struct *);
	int queued;
};
struct delayed_work {
	struct work_struct work;
};
struct workqueue_struct {
	int unused;
};
struct completion {
	int done;
};
typedef int wait_queue_head_t;
struct mutex {
	int unused;
};
struct sk_buff_head {
	struct sk_buff *head, *tail;
};
struct qca_memdump_info;
#define container_of(p, type, member) ((type *)((char *)(p) - offsetof(type, member)))
#define from_timer(var, t, field) container_of(t, typeof(*var), field)
#define msecs_to_jiffies(m) (m)

static unsigned long jiffies;
static struct work_struct *works[16];
static int nworks;

static void mod_timer(struct timer_list *t, unsigned long expires)
{
	t->expires = expires;
	t->pending = 1;
}

static int del_timer(struct timer_list *t)
{
	int was = t->pending;
	t->pending = 0;
	return was;
}

/* An ordered work queue: work runs after the caller returns, in queue order. */
static bool queue_work(struct workqueue_struct *wq, struct work_struct *w)
{
	if (w->queued)
		return false;
	w->queued = 1;
	works[nworks++] = w;
	return true;
}

static void skb_queue_tail(struct sk_buff_head *q, struct sk_buff *skb)
{
	skb->next = NULL;
	if (q->tail)
		q->tail->next = skb;
	else
		q->head = skb;
	q->tail = skb;
}

static struct sk_buff *skb_dequeue(struct sk_buff_head *q)
{
	struct sk_buff *s = q->head;
	if (s) {
		q->head = s->next;
		if (!q->head)
			q->tail = NULL;
	}
	return s;
}

static void dev_kfree_skb_irq(struct sk_buff *s) { free(s); }
static void wake_up_interruptible(wait_queue_head_t *q) {}
static void hci_uart_tx_wakeup(struct hci_uart *hu) {}
/* Clock votes and their statistics: no effect on the wire. */
static void serial_clock_vote(unsigned long vote, struct hci_uart *hu) {}

#include "hci-qca-source.h"

/* ---- Synthetic files, laid out with the btqca.h structures ---- */

static struct buf patch_file(size_t body, u8 mode, u16 product, u16 rom, u16 version)
{
	size_t length = sizeof(struct tlv_type_patch) + body;
	struct buf b = { calloc(1, sizeof(struct tlv_type_hdr) + length), sizeof(struct tlv_type_hdr) + length };
	struct tlv_type_hdr *h = (void *)b.data;
	struct tlv_type_patch *p = (void *)h->data;
	u8 *data = (u8 *)(p + 1);

	h->type_len = TLV_TYPE_PATCH | (length << 8);
	p->total_size = b.len;
	p->data_length = body;
	p->format_version = 2;
	p->signature = 3;
	p->download_mode = mode;
	p->product_id = product;
	p->rom_build = rom;
	p->patch_version = version;
	p->entry = 0x12345;
	for (size_t i = 0; i < body; i++)
		data[i] = (u8)(i * 31 + 7);
	return b;
}

struct tag {
	u16 id;
	u16 len;
	const u8 *data;
};

static struct buf nvm_file(const struct tag *tags, int n)
{
	size_t length = 0, at = 0;
	struct buf b;
	struct tlv_type_hdr *h;

	for (int i = 0; i < n; i++)
		length += sizeof(struct tlv_type_nvm) + tags[i].len;
	b.len = sizeof(struct tlv_type_hdr) + length;
	b.data = calloc(1, b.len);
	h = (void *)b.data;
	h->type_len = TLV_TYPE_NVM | (length << 8);
	for (int i = 0; i < n; i++) {
		struct tlv_type_nvm *t = (void *)(h->data + at);
		t->tag_id = tags[i].id;
		t->tag_len = tags[i].len;
		memcpy(t->data, tags[i].data, tags[i].len);
		at += sizeof(struct tlv_type_nvm) + tags[i].len;
	}
	return b;
}

static struct buf nvm_sets(struct buf inner)
{
	struct buf b = { calloc(1, 4 + inner.len), 4 + inner.len };
	struct tlv_type_hdr *h = (void *)b.data;
	h->type_len = 4 | (inner.len << 8);
	memcpy(h->data, inner.data, inner.len);
	return b;
}

static const u8 addr[] = { 0x11, 0x22, 0x33, 0x44, 0x55, 0x66 };
static const u8 hci_unset[] = { 0x02, 0x01, 0x00, 0x20 };
static const u8 hci_set[] = { 0x82, 0x01, 0x11 };
static const u8 tag40[] = { 1, 2, 3, 4, 5 };
static const u8 zero[] = { 0x00 };
static const u8 one[] = { 0x01 };

static struct buf nvm_unset(void)
{
	const struct tag t[] = { { 2, 6, addr }, { 17, 4, hci_unset }, { 40, 5, tag40 }, { 27, 1, zero }, { 60, 0, NULL } };
	return nvm_file(t, 5);
}

static struct buf nvm_set(void)
{
	const struct tag t[] = { { 2, 6, addr }, { 17, 3, hci_set }, { 27, 1, one } };
	return nvm_file(t, 3);
}

static struct buf nvm_big(void)
{
	static u8 big[300];
	memset(big, 7, sizeof(big));
	const struct tag t[] = { { 40, 300, big }, { 17, 4, hci_unset }, { 27, 1, zero } };
	return nvm_file(t, 3);
}

static struct buf truncated(struct buf b, size_t len)
{
	b.len = len;
	return b;
}

/* ---- Cases ---- */

static void setup_case(const char *name, u16 rom, u32 soc, struct buf patch, struct buf nvm)
{
	struct qca_btsoc_version ver = { .product_id = 0x0a, .patch_ver = 2, .rom_ver = rom, .soc_id = soc };
	struct hci_dev hdev = { 0 };
	int r;

	cur = name;
	patch_buf = patch;
	nvm_buf = nvm;
	printf("%s version %08x %04x %04x %08x\n", name, 0x0a, 2, rom, soc);
	printf("%s input-patch ", name);
	hex(patch.data, patch.len);
	printf("\n%s input-nvm ", name);
	hex(nvm.data, nvm.len);
	puts("");
	/* A configured address makes qca_check_bdaddr return before reading the controller's. */
	hdev.public_addr.b[0] = 1;
	r = qca_uart_setup(&hdev, qca_get_baudrate_value(3200000), QCA_WCN3990, ver, NULL);
	printf("%s ret %s\n", name, errname(r));
}

static void version_case(const char *name, const u8 *reply, size_t len)
{
	struct qca_btsoc_version ver = { 0 };
	struct hci_dev hdev = { 0 };
	int r;

	cur = name;
	memcpy(version_reply, reply, len);
	version_len = len;
	printf("%s reply ", name);
	hex(reply, len);
	puts("");
	r = qca_read_soc_version(&hdev, &ver, QCA_WCN3990);
	if (r)
		printf("%s ret %s\n", name, errname(r));
	else
		printf("%s ret 0 %08x %04x %04x %08x\n", name, ver.product_id, ver.patch_ver, ver.rom_ver, ver.soc_id);
}

/* ---- In-band sleep script ---- */

static struct qca_data qd;
static struct hci_uart hu;

static void run_works(void)
{
	for (int i = 0; i < nworks; i++) {
		works[i]->queued = 0;
		works[i]->fn(works[i]);
	}
	nworks = 0;
}

static void report(unsigned long t, const char *what)
{
	struct sk_buff *s;

	run_works();
	printf("ibs %lu %s tx=", t, what);
	while ((s = skb_dequeue(&qd.txq))) {
		hex(s->data, s->len);
		free(s);
	}
	printf(" st=%u/%u\n", qd.tx_ibs_state, qd.rx_ibs_state);
}

static void fire_timers(unsigned long until)
{
	for (;;) {
		struct timer_list *t = NULL;
		if (qd.wake_retrans_timer.pending && qd.wake_retrans_timer.expires <= until)
			t = &qd.wake_retrans_timer;
		if (qd.tx_idle_timer.pending && qd.tx_idle_timer.expires <= until &&
		    (!t || qd.tx_idle_timer.expires < t->expires))
			t = &qd.tx_idle_timer;
		if (!t)
			return;
		jiffies = t->expires;
		t->pending = 0;
		if (t == &qd.wake_retrans_timer)
			hci_ibs_wake_retrans_timeout(t);
		else
			hci_ibs_tx_idle_timeout(t);
		report(jiffies, "timer");
	}
}

static void enqueue(unsigned long t, u8 type, const u8 *data, size_t len)
{
	struct sk_buff *s = bt_skb_alloc(len, 0);

	fire_timers(t);
	jiffies = t;
	memcpy(skb_put(s, len), data, len);
	hci_skb_pkt_type(s) = type;
	qca_enqueue(&hu, s);
	report(t, "enqueue");
}

static void receive(unsigned long t, u8 byte)
{
	fire_timers(t);
	jiffies = t;
	switch (byte) {
	case HCI_IBS_WAKE_IND: device_want_to_wakeup(&hu); break;
	case HCI_IBS_SLEEP_IND: device_want_to_sleep(&hu); break;
	case HCI_IBS_WAKE_ACK: device_woke_up(&hu); break;
	}
	report(t, byte == HCI_IBS_WAKE_IND ? "wake" : byte == HCI_IBS_SLEEP_IND ? "sleep" : "ack");
}

static void ibs_script(void)
{
	static const u8 reset[] = { 0x03, 0x0c, 0x00 };
	static const u8 version[] = { 0x01, 0x10, 0x00 };
	static const u8 acl[] = { 0x01, 0x00, 0x02, 0x00, 0xaa, 0xbb };
	static const u8 flush[] = { 0x05, 0x0c, 0x00 };
	static const u8 read[] = { 0x06, 0x0c, 0x00 };

	/* As qca_open leaves it; IBS enabled (qca_setup succeeded). */
	hu.priv = &qd;
	qd.hu = &hu;
	qd.tx_ibs_state = HCI_IBS_TX_ASLEEP;
	qd.rx_ibs_state = HCI_IBS_RX_ASLEEP;
	qd.wake_retrans = IBS_WAKE_RETRANS_TIMEOUT_MS;
	qd.tx_idle_delay = IBS_HOST_TX_IDLE_TIMEOUT_MS;
	qd.ws_awake_rx.fn = qca_wq_awake_rx;
	qd.ws_awake_device.fn = qca_wq_awake_device;
	qd.ws_rx_vote_off.fn = qca_wq_serial_rx_clock_vote_off;
	qd.ws_tx_vote_off.fn = qca_wq_serial_tx_clock_vote_off;

	enqueue(0, HCI_COMMAND_PKT, reset, sizeof(reset));
	receive(150, HCI_IBS_WAKE_ACK);
	receive(160, HCI_IBS_WAKE_IND);
	enqueue(170, HCI_COMMAND_PKT, version, sizeof(version));
	receive(180, HCI_IBS_SLEEP_IND);
	receive(2200, HCI_IBS_WAKE_ACK);
	enqueue(2300, 0x02, acl, sizeof(acl));
	enqueue(2310, HCI_COMMAND_PKT, flush, sizeof(flush));
	receive(2320, HCI_IBS_WAKE_IND);
	receive(2330, HCI_IBS_WAKE_ACK);
	receive(2340, HCI_IBS_WAKE_ACK);
	enqueue(2400, HCI_COMMAND_PKT, read, sizeof(read));
	receive(2450, HCI_IBS_WAKE_IND);
	fire_timers(5000);
	printf("ibs counters %llu %llu %llu %llu %llu %llu\n", (unsigned long long)qd.ibs_sent_wakes,
	       (unsigned long long)qd.ibs_sent_wacks, (unsigned long long)qd.ibs_sent_slps,
	       (unsigned long long)qd.ibs_recv_wakes, (unsigned long long)qd.ibs_recv_wacks,
	       (unsigned long long)qd.ibs_recv_slps);
}

int main(void)
{
	static const u8 v_ok[] = { 0, 2, 0x0a, 0, 0, 0, 2, 0, 1, 2, 0x14, 2, 1, 0x40 };
	u8 v[15];
	struct buf b;

	/* Constants. */
	printf("const sleep %02x wake %02x ack %02x\n", HCI_IBS_SLEEP_IND, HCI_IBS_WAKE_IND, HCI_IBS_WAKE_ACK);
	printf("const retrans %d host-idle %d soc-idle %d cmd-trans %d\n", IBS_WAKE_RETRANS_TIMEOUT_MS,
	       IBS_HOST_TX_IDLE_TIMEOUT_MS, IBS_BTSOC_TX_IDLE_TIMEOUT_MS, CMD_TRANS_TIMEOUT_MS);
	printf("const pulse-on %02x pulse-off %02x segment %d pre-shutdown %04x\n", QCA_WCN3990_POWERON_PULSE,
	       QCA_WCN3990_POWEROFF_PULSE, MAX_SIZE_PER_TLV_SEGMENT, QCA_PRE_SHUTDOWN_CMD);
	printf("const tlv-hdr %zu patch-hdr %zu nvm-tag-hdr %zu version %zu\n", sizeof(struct tlv_type_hdr),
	       sizeof(struct tlv_type_patch), sizeof(struct tlv_type_nvm), sizeof(struct qca_btsoc_version));

	/* Baud command, as qca_set_baudrate builds it. */
	{
		const int speeds[] = { 115200, 921600, 3000000, 3200000, 3500000, 1234 };
		for (unsigned i = 0; i < sizeof(speeds) / sizeof(speeds[0]); i++) {
			u8 cmd[sizeof(qca_set_baudrate_cmd)];
			memcpy(cmd, qca_set_baudrate_cmd, sizeof(cmd));
			cmd[4] = qca_get_baudrate_value(speeds[i]);
			printf("baud %d ", speeds[i]);
			hex(cmd, sizeof(cmd));
			puts("");
		}
	}

	/* Version reply checks. */
	version_case("ver-ok", v_ok, sizeof(v_ok));
	version_case("ver-short", v_ok, 13);
	memcpy(v, v_ok, 14);
	v[14] = 0;
	version_case("ver-long", v, 15);
	memcpy(v, v_ok, 14);
	v[0] = 1;
	version_case("ver-cresp", v, 14);
	memcpy(v, v_ok, 14);
	v[1] = 0x19;
	version_case("ver-rtype", v, 14);
	memcpy(v, v_ok, 14);
	memset(v + 10, 0, 4);
	version_case("ver-soc0", v, 14);
	memcpy(v, v_ok, 14);
	memset(v + 8, 0, 2);
	version_case("ver-rom0", v, 14);

	/* Whole qca_uart_setup runs. */
	setup_case("setup-mode3", 0x0201, 0x40010214, patch_file(1000, 3, 0x0a, 0x0201, 2), nvm_unset());
	setup_case("setup-exact", 0x0201, 0x40010214, patch_file(3 * 243 - 28, 3, 0x0a, 0x0201, 2), nvm_set());
	setup_case("setup-mode0", 0x0201, 0x40010214, patch_file(500, 0, 0x0a, 0x0201, 2), nvm_unset());
	setup_case("setup-mode1", 0x0201, 0x40010214, patch_file(600, 1, 0x0a, 0x0201, 2), nvm_set());
	setup_case("setup-mode2", 0x0201, 0x40010214, patch_file(300, 2, 0x0a, 0x0201, 2), nvm_set());
	setup_case("setup-sets", 0x0201, 0x40010214, patch_file(300, 3, 0x0a, 0x0201, 2), nvm_sets(nvm_unset()));
	b = nvm_unset();
	b.data[0] = 3;
	setup_case("setup-type3", 0x0201, 0x40010214, patch_file(300, 3, 0x0a, 0x0201, 2), nvm_sets(b));
	setup_case("setup-bignvm", 0x0201, 0x40010214, patch_file(300, 3, 0x0a, 0x0201, 2), nvm_big());
	setup_case("setup-3991", 0x0201, QCA_WCN3991_SOC_ID, patch_file(300, 3, 0x0a, 0x0201, 2), nvm_set());
	setup_case("setup-rom20", 0x0200, 0x40010214, patch_file(300, 3, 0x0a, 0x0200, 2), nvm_set());

	/* Length errors. */
	setup_case("err-short-patch", 0x0201, 0x40010214, truncated(patch_file(500, 3, 0x0a, 0x0201, 2), 27),
		   nvm_set());
	b = nvm_unset();
	setup_case("err-nvm-short", 0x0201, 0x40010214, patch_file(300, 3, 0x0a, 0x0201, 2), truncated(b, b.len - 1));
	{
		const struct tag t[] = { { 40, 3, tag40 } };
		b = nvm_file(t, 1);
		b.data[6] = 4;
		setup_case("err-nvm-overrun", 0x0201, 0x40010214, patch_file(300, 3, 0x0a, 0x0201, 2), b);
	}
	{
		static u8 tiny[] = { 2, 8, 0, 0, 40, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0 };
		setup_case("err-nvm-tiny", 0x0201, 0x40010214, patch_file(300, 3, 0x0a, 0x0201, 2),
			   (struct buf){ tiny, sizeof(tiny) });
	}
	{
		const struct tag t2[] = { { 2, 5, addr }, { 40, 1, zero } };
		const struct tag t17[] = { { 17, 2, hci_set }, { 40, 1, zero } };
		const struct tag t27[] = { { 27, 0, NULL }, { 40, 1, zero } };
		setup_case("err-tag2", 0x0201, 0x40010214, patch_file(300, 3, 0x0a, 0x0201, 2), nvm_file(t2, 2));
		setup_case("err-tag17", 0x0201, 0x40010214, patch_file(300, 3, 0x0a, 0x0201, 2), nvm_file(t17, 2));
		setup_case("err-tag27", 0x0201, 0x40010214, patch_file(300, 3, 0x0a, 0x0201, 2), nvm_file(t27, 2));
	}

	/* Leaving. */
	{
		struct hci_dev hdev = { 0 };
		cur = "pre-shutdown";
		printf("pre-shutdown ret %s\n", errname(qca_send_pre_shutdown_cmd(&hdev)));
	}

	ibs_script();
	return 0;
}
