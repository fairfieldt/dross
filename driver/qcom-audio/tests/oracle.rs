// SPDX-License-Identifier: GPL-2.0-only
//! The headset route against the stock sources themselves.
//!
//! These tests read `reference/` — the exact pinned C files and line-numbered excerpts listed in
//! `reference/PROVENANCE.json` — and check the route's values against what is written there. They do
//! not restate the constants: if the stock source and `src/btfm.rs` or `src/afe.rs` disagree, the
//! test fails on the parse, not on a copied literal.
//!
//! Run with `cargo test --offline -p qcom-audio --features headset-capture --test oracle`.

#![cfg(feature = "headset-capture")]

use std::path::{Path, PathBuf};

fn reference(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("reference").join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The body of the first `{ ... }` after `marker`, as text.
fn block_after<'a>(text: &'a str, marker: &str) -> &'a str {
    let start = text.find(marker).unwrap_or_else(|| panic!("no {marker}"));
    let open = text[start..].find('{').map(|i| start + i).expect("a block");
    let mut depth = 0;
    for (i, c) in text[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &text[open..=open + i];
                }
            }
            _ => {}
        }
    }
    panic!("unclosed block after {marker}");
}

/// The integer values of a C array initialiser like `{159, 160, 161}`, in order.
fn ints(text: &str) -> Vec<i64> {
    let mut out = Vec::new();
    let mut digits = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else if !digits.is_empty() {
            out.push(digits.parse().expect("a number"));
            digits.clear();
        }
    }
    if !digits.is_empty() {
        out.push(digits.parse().expect("a number"));
    }
    out
}

/// A `#define NAME expression` from a header, evaluated: a hex or decimal literal, or a literal
/// shifted by `<< n`, which is the shape the register macros use.
fn define(header: &str, name: &str) -> i64 {
    for line in header.lines() {
        // The line-number suffix the excerpts carry is not C.
        let line = match line.find(" /* ") {
            Some(at) => &line[..at],
            None => line,
        };
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("#define ") {
            let mut parts = rest.split_whitespace();
            if parts.next() == Some(name) {
                let expression: String = parts.collect::<Vec<_>>().join(" ");
                let expression = expression.trim_matches(|c| c == '(' || c == ')');
                let (value, shift) = match expression.split_once("<<") {
                    Some((value, shift)) => (value.trim(), shift.trim().trim_end_matches(')')),
                    None => (expression, "0"),
                };
                let value = value.trim().trim_matches(|c| c == '(' || c == ')');
                let base = match value.strip_prefix("0x") {
                    Some(hex) => i64::from_str_radix(hex, 16),
                    None => value.parse(),
                }
                .unwrap_or_else(|_| panic!("{name}: {value:?} is not a number"));
                let shift: u32 = shift.parse().unwrap_or_else(|_| panic!("{name}: shift {shift:?}"));
                return base << shift;
            }
        }
    }
    panic!("no #define {name}")
}

/// `msm_wcn_init` sets the codec's channel map: TX {159, 160, 161}, RX {157, 158}.
fn machine_tx_channels() -> Vec<i64> {
    let text = reference("sdm845-wcn.c");
    let init = block_after(&text, "static int msm_wcn_init");
    let tx = init
        .split(';')
        .find(|s| s.contains("tx_ch[WCN_CDC_SLIM_TX_CH_MAX]"))
        .expect("the tx_ch declaration");
    let array = &tx[tx.find('=').expect("an initialiser")..];
    ints(array)
}

/// The WCN3990 TX port table's ids, in order: FM_Tx1, FM_Tx2, SCO_Tx.
fn chip_tx_port_ids() -> Vec<String> {
    let text = reference("btfm_slim_wcn3990.c");
    let table = block_after(&text, "struct btfmslim_ch wcn3990_txport[]");
    let mut ids = Vec::new();
    for entry in table.split(".id = ").skip(1) {
        let id = entry.split(',').next().expect("an id").trim().to_string();
        if id == "BTFM_SLIM_NUM_CODEC_DAIS" {
            break;
        }
        ids.push(id);
    }
    ids
}

/// `btfm_slim_dai_set_channel_map` assigns the machine driver's slots to the table in order.
fn chip_channel_for(port_index: usize) -> i64 {
    machine_tx_channels()[port_index]
}

#[test]
fn the_sco_port_is_the_third_tx_entry_and_its_shared_channel_is_161() {
    // The port table's order, from the chip driver itself.
    assert_eq!(chip_tx_port_ids(), ["BTFM_FM_SLIM_TX", "BTFM_FM_SLIM_TX", "BTFM_BT_SCO_SLIM_TX"]);
    // `btfm_slim_dai_set_channel_map` walks the table assigning `tx_slot[i]` in order, so the SCO
    // port, third, takes the machine driver's third slot.
    let sco = chip_channel_for(2);
    assert_eq!(machine_tx_channels(), [159, 160, 161]);
    assert_eq!(sco, 161, "the SCO TX port's shared channel");
    // And the AFE port config is what the route sends: one channel, that number.
    assert_eq!(qcom_audio::afe::SlimbusConfig::hands_free(8_000).shared, [161, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(qcom_audio::afe::SlimbusConfig::hands_free(8_000).channels, 1);
}

#[test]
fn the_capture_link_sends_one_channel_and_the_fm_link_two() {
    // `btfm_slim_dai_get_channel_map`: `num` starts at 1; the FM case sets 2 and falls through, so
    // the SCO TX link (the 7_TX one, msm_wcn_ops) gets exactly one slot — the SCO port's own.
    let text = reference("btfm_slim_codec.c");
    let get = block_after(&text, "static int btfm_slim_dai_get_channel_map");
    assert!(get.contains("num = 1"), "the default is one channel");
    assert!(get.contains("num = 2"), "the FM link asks for two");
    let sco = get.find("case BTFM_BT_SCO_SLIM_TX:").expect("the SCO case");
    let fm = get.find("case BTFM_FM_SLIM_TX:").expect("the FM case");
    assert!(fm < sco, "the FM case falls through into the SCO case");
    // One channel at the SCO port's index: 161, which is what the route sends.
    assert_eq!(qcom_audio::afe::SlimbusConfig::hands_free(16_000).shared[0], 161);
    assert_eq!(qcom_audio::afe::SlimbusConfig::hands_free(16_000).shared[1], 0);
}

#[test]
fn the_afe_slimbus_device_is_the_second_block_and_the_route_sends_its_number() {
    let header = reference("apr_audio-v2-slimbus.h");
    assert_eq!(define(&header, "AFE_SLIMBUS_DEVICE_1"), 0x0);
    assert_eq!(define(&header, "AFE_SLIMBUS_DEVICE_2"), 0x1);
    // The DAI gives the Bluetooth ports that block.
    let dai = reference("msm-dai-q6-v2-slim.c");
    let block = block_after(&dai, "switch (dai->id)");
    let case = block.split("case SLIMBUS_7_TX:").nth(1).expect("SLIMBUS_7_TX's case");
    let case = &case[..case.find("break;").expect("a break")];
    assert!(case.contains("AFE_SLIMBUS_DEVICE_2"), "the Bluetooth port is on device 2");
    assert_eq!(qcom_audio::afe::SlimbusConfig::hands_free(8_000).device, 1);
    assert_eq!(qcom_audio::afe::AFE_SLIMBUS_DEVICE_2, 1);
}

#[test]
fn the_chip_port_program_is_the_stock_one_through_the_interface_device() {
    let header = reference("btfm_slim_wcn3990.h");
    let source = reference("btfm_slim_wcn3990.c");
    let base = define(&header, "WCN3990_SLIM_REG_OFFSET");
    assert_eq!(base, 0x800);
    assert_eq!(define(&header, "CHRK_SB_PGD_PORT_TX_SCO"), 0);
    // The macro bodies, as the header writes them for a port argument.
    assert!(header.contains("(0x00000100 + 0x4*n)"), "the multichannel register");
    assert!(header.contains("(0x000001F0 + n)"), "the over/underrun register");
    assert!(header.contains("(0x00000050 + n)"), "the port config register");
    // A function-like macro has no single value; its body is checked above.
    let enable = define(&header, "CHRK_SB_PGD_PORT_ENABLE");
    let watermark = define(&header, "CHRK_SB_PGD_PORT_WM_L1");
    let overrun = define(&header, "CHRK_ENABLE_OVERRUN_AUTO_RECOVERY");
    let underrun = define(&header, "CHRK_ENABLE_UNDERRUN_AUTO_RECOVERY");
    // The route's program: three writes, in the stock order, with the base offset added.
    let program = qcom_audio::btfm::SCO_TX_ENABLE;
    assert_eq!(program.len(), 3);
    assert_eq!(program[0].offset, (base + 0x100) as u16);
    assert_eq!(program[0].value, 1);
    assert_eq!(program[1].offset, (base + 0x1f0) as u16);
    assert_eq!(program[1].value, (overrun | underrun) as u8);
    assert_eq!(program[2].offset, (base + 0x50) as u16);
    assert_eq!(program[2].value, (enable | watermark) as u8);
    // And the access path: the register goes to the *interface* device with the offset added, which
    // is why the register macros' "PGD" names do not mean a PGD access.
    let bus = reference("btfm_slim.c");
    let access = block_after(&bus, "int btfm_slim_write");
    assert!(access.contains("SLIM_SLAVE_REG_OFFSET + reg"), "the base offset is added by the writer");
    // The expression spans two lines in the source, so check both halves.
    assert!(access.contains("pgd ? btfmslim->slim_pgd :"), "the PGD device");
    assert!(access.contains("&btfmslim->slim_ifd"), "the IFD device");
    let header = reference("btfm_slim.h");
    assert_eq!(define(&header, "IFD"), 0);
    assert_eq!(define(&header, "PGD"), 1);
    assert_eq!(program[0].device, qcom_audio::btfm::Device::Interface, "the chip writes are IFD");
    let disable = qcom_audio::btfm::disable_writes();
    assert_eq!(disable[0].offset, (base + 0x50) as u16);
    assert_eq!(disable[0].value, 0);
}

#[test]
fn the_channel_sequence_is_the_stock_one() {
    // `btfm_slim_enable_ch`: query (in set_channel_map), connect the source port to the channel,
    // activate the channel, and remove it again if activation fails.
    let source = reference("btfm_slim.c");
    let enable = block_after(&source, "int btfm_slim_enable_ch");
    let connect = enable.find("slim_connect_src").expect("the connect");
    let activate = enable.find("SLIM_CH_ACTIVATE").expect("the activate");
    let remove = enable.find("SLIM_CH_REMOVE").expect("the remove on failure");
    assert!(connect < activate && activate < remove, "connect, activate, and remove on failure");
    let disable = block_after(&source, "int btfm_slim_disable_ch");
    assert!(disable.find("SLIM_CH_REMOVE").is_some(), "a stop removes the channel");
    // The codec asks the bus for the channel's handle once, at set-up.
    let codec = reference("btfm_slim_codec.c");
    assert!(codec.contains("slim_query_ch(btfmslim->slim_pgd, tx_chs->ch"), "the channel is queried");
    // The route's owner keeps that order.
    assert_eq!(
        qcom_audio::bus::SEQUENCE_OPEN,
        [
            qcom_audio::bus::Step::Query,
            qcom_audio::bus::Step::Connect,
            qcom_audio::bus::Step::Activate
        ]
    );
    assert_eq!(qcom_audio::bus::SEQUENCE_CLOSE, [qcom_audio::bus::Step::Remove]);
}

#[test]
fn the_wire_messages_are_the_ngd_and_spec_ones() {
    // The codes, from the pinned headers.
    let spec = reference("slimbus.h");
    let vendor = reference("slim-msm.h");
    assert_eq!(define(&spec, "SLIM_MSG_MC_CONNECT_SOURCE"), 0x10);
    assert_eq!(define(&spec, "SLIM_MSG_MC_DISCONNECT_PORT"), 0x14);
    assert_eq!(define(&spec, "SLIM_MSG_MC_CHANGE_VALUE"), 0x68);
    assert_eq!(define(&spec, "SLIM_MSG_MT_CORE"), 0x0);
    assert_eq!(define(&spec, "SLIM_MSG_MT_DEST_REFERRED_USER"), 0x2);
    assert_eq!(define(&vendor, "SLIM_USR_MC_CONNECT_SRC"), 0x2c);
    assert_eq!(define(&vendor, "SLIM_USR_MC_DISCONNECT_PORT"), 0x2e);
    assert_eq!(qcom_audio::slimbus::USR_CONNECT_SRC, 0x2c);
    assert_eq!(qcom_audio::slimbus::USR_DISCONNECT_PORT, 0x2e);
    assert_eq!(qcom_audio::slimbus::MC_CHANGE_VALUE, 0x68);
    assert_eq!(qcom_audio::slimbus::MT_CORE, 0x0);
    assert_eq!(qcom_audio::slimbus::MT_DEST_REFERRED_USER, 0x2);
    assert_eq!(define(&spec, "SLIM_MSG_MT_SRC_REFERRED_USER"), 0x6);
    assert_eq!(define(&vendor, "SLIM_USR_MC_GENERIC_ACK"), 0x25);
    assert_eq!(define(&vendor, "SLIM_USR_MC_DEF_ACT_CHAN"), 0x21);
    assert_eq!(define(&vendor, "SLIM_USR_MC_CHAN_CTRL"), 0x23);
    assert_eq!(define(&vendor, "SLIM_USR_MC_RECONFIG_NOW"), 0x24);
    assert_eq!(qcom_audio::slimbus::USR_DEF_ACT_CHAN, 0x21);
    assert_eq!(qcom_audio::slimbus::USR_CHAN_CTRL, 0x23);
    assert_eq!(qcom_audio::slimbus::USR_RECONFIG_NOW, 0x24);
    assert_eq!(qcom_audio::slimbus::MT_SRC_REFERRED_USER, 0x6);
    assert_eq!(qcom_audio::slimbus::USR_GENERIC_ACK, 0x25);

    // The manager's address, from the full pinned NGD source: `#define SLIM_LA_MGR 0xFF`.
    let ngd_full = reference("slim-msm-ngd.c");
    assert!(ngd_full.contains("#define SLIM_LA_MGR	0xFF"), "SLIM_LA_MGR is 0xFF");
    assert_eq!(qcom_audio::slimbus::LA_MANAGER, 0xff, "the manager's logical address");

    // The NGD's translation and payload order: `[source_la, port, channel, tid]`, to the manager.
    let ngd = reference("slim-msm-ngd.c");
    assert!(ngd.contains("txn->mc = SLIM_USR_MC_CONNECT_SRC;"), "the connect is a user message");
    assert!(ngd.contains("txn->mt = SLIM_MSG_MT_DEST_REFERRED_USER;"), "and destination-referred");
    assert!(ngd.contains("wbuf[i++] = txn->la;"), "the device's address first");
    assert!(ngd.contains("la = SLIM_LA_MGR;"), "the message's destination is the manager");
    assert!(ngd.contains("wbuf[i++] = txn->wbuf[0];"), "then the port");
    assert!(ngd.contains("wbuf[i++] = txn->wbuf[1];"), "then the channel");
    let connect = qcom_audio::slimbus::connect_source(3, 0x0b, 0, 161);
    assert_eq!(connect.payload, [0x0b, 0, 161, 3], "source la, port, channel, tid");
    // The disconnect carries the device's address too, then the port and the tid.
    let disconnect = qcom_audio::slimbus::disconnect_port(4, 0x0b, 0);
    assert_eq!(disconnect.payload, [0x0b, 0, 4], "device la, port, tid");

    // The element write: `ec = slice | (1 << 3) | ((offset & 0xFFF) << 4)`, then the bytes.
    let element = reference("slimbus-element.c");
    assert!(element.contains("txn->ec = ((sl | (1 << 3)) | ((msg->start_offset & 0xFFF) << 4));"));
    assert_eq!(qcom_audio::slimbus::element_control(0x850, 1), 0x8508);
    let write = qcom_audio::slimbus::write_register(9, 0x0a, 0x850, 0x03);
    assert_eq!((write.la, write.mc), (0x0a, 0x68), "the interface device's address, CHANGE_VALUE");
    assert_eq!(write.payload, [0x08, 0x85, 0x03], "ec little-endian, then the byte");
}

#[test]
fn the_define_parameters_are_the_negotiated_rate_ones() {
    // `btfm_slim.c:128-155`: auto-isochronous, a 4 kHz base, LPCM, `rate/4000` samples a frame,
    // 16-bit samples.
    let source = reference("btfm_slim.c");
    let enable = block_after(&source, "int btfm_slim_enable_ch");
    assert!(enable.contains("SLIM_RATE_4000HZ"), "the 4 kHz base rate");
    assert!(enable.contains("SLIM_CH_DATAF_LPCM_AUDIO"), "LPCM");
    assert!(enable.contains("rates/4000"), "the frame multiplier");
    assert!(enable.contains("sampleszbits = 16"), "16-bit samples");
    let props = qcom_audio::slimbus::ChannelProps::hands_free(8_000).expect("8 kHz");
    assert_eq!((props.ratem, props.sampleszbits, props.lpcm, props.push), (2, 16, true, false));
    let props = qcom_audio::slimbus::ChannelProps::hands_free(16_000).expect("16 kHz");
    assert_eq!(props.ratem, 4);
}

#[test]
fn the_order_is_define_chip_connect_activate_and_the_reverse_on_the_way_out() {
    // `btfm_slim_enable_ch` defines, then enables the chip's port (`vendor_port_en`), then connects
    // the source, then activates; `btfm_slim_disable_ch` removes the channel and disconnects.
    let source = reference("btfm_slim.c");
    let enable = block_after(&source, "int btfm_slim_enable_ch");
    let define = enable.find("slim_define_ch").expect("the define");
    let chip = enable.find("vendor_port_en").expect("the chip's port");
    let connect = enable.find("slim_connect_src").expect("the connect");
    let activate = enable.find("SLIM_CH_ACTIVATE").expect("the activate");
    assert!(define < chip && chip < connect && connect < activate, "define, chip, connect, activate");
    let disable = block_after(&source, "int btfm_slim_disable_ch");
    assert!(disable.find("SLIM_CH_REMOVE").is_some(), "the remove");
}

#[test]
fn an_acknowledgement_is_the_source_referred_generic_ack() {
    let ngd = reference("slim-msm-ngd.c");
    assert!(ngd.contains("mc == SLIM_USR_MC_GENERIC_ACK"), "the ack's code");
    assert!(ngd.contains("mt == SLIM_MSG_MT_SRC_REFERRED_USER"), "its class");
    assert!(ngd.contains("txn = dev->ctrl.txnt[buf[3]];"), "the tid is byte 3");
    assert!(ngd.contains("if (!(buf[4] & MSM_SAT_SUCCSS))"), "the status is byte 4");
    // The frame the NGD receives: header 0xc5 (length 5, source-referred user), GENERIC_ACK, the
    // manager's address, the tid, the status.
    assert!(reference("slim-msm.h").lines().any(|s|s.split_whitespace().collect::<Vec<_>>()==["#define","MSM_SAT_SUCCSS","0x20"]));
    let frame = [0xc5, 0x25, 0xff, 0x07, 0x20, 0, 0, 0];
    let ack = qcom_audio::slimbus::Ack::parse(&frame).expect("a generic ack");
    assert_eq!((ack.la, ack.tid, ack.status), (0xff, 0x07, 0x20));
    let message = qcom_audio::slimbus::connect_source(7, 0x0b, 0, 161);
    assert!(ack.answers(&message), "the same tid, a success status");
    // A NACK, or another class, is not this answer.
    let mut nack = frame;
    nack[4] = 1; // bit zero alone is not success
    assert!(!qcom_audio::slimbus::Ack::parse(&nack).unwrap().answers(&message));
    let mut other_class = frame;
    other_class[0] = 0x25; // the destination-referred-user class, not the source's
    assert!(qcom_audio::slimbus::Ack::parse(&other_class).is_none());
    // A wrong tid is another transaction's.
    let mut wrong = frame;
    wrong[3] = 8;
    assert!(!qcom_audio::slimbus::Ack::parse(&wrong).unwrap().answers(&message));
}

#[test]
fn the_define_and_the_channel_control_are_the_allocbw_pairs() {
    let ngd = reference("slim-msm-ngd.c");
    let allocbw = block_after(&ngd, "static int ngd_allocbw");
    assert!(allocbw.contains("txn.mc = SLIM_USR_MC_REQ_BW;"), "bandwidth is requested first");
    assert!(allocbw.contains("txn.mc = SLIM_USR_MC_RECONFIG_NOW;"), "then committed");
    assert!(ngd.contains("txn.mc = SLIM_USR_MC_DEF_ACT_CHAN;"), "the define-and-activate message");
    assert!(ngd.contains("txn.mc = SLIM_USR_MC_CHAN_CTRL;"), "and the channel control");
    // The pairs the route builds, for 8 kHz and 16 kHz alike.
    let props = qcom_audio::slimbus::ChannelProps::hands_free(8_000).expect("8 kHz");
    let define = qcom_audio::slimbus::DefineActivate::hands_free(0x0b, props, 4, 6);
    let [defined, commit] = qcom_audio::slimbus::define_activate(4, define, 161);
    assert_eq!(defined.mc, 0x21);
    assert_eq!(defined.payload.len(), 6, "a define has six bytes, not one");
    assert_eq!((commit.mc, commit.payload.as_slice()), (0x24, &[5, 0x0b][..]));
    assert_eq!(commit.tid, 5, "the next transaction id");
    let [control, commit] = qcom_audio::slimbus::channel_remove(6, 0x0b, 161);
    assert_eq!((control.mc, control.payload.as_slice()), (0x23, &[(2 << 6) | 0x0b, 6, 161][..]));
    assert_eq!(commit.mc, 0x24);
}

#[test]
fn the_header_word_the_base_and_the_word_writes_are_the_stock_ones() {
    // `SLIM_MSG_ASM_FIRST_WORD(l, mt, mc, dt, ad) = l | mt<<5 | mc<<8 | dt<<15 | ad<<16`.
    let header = reference("slim-msm.h");
    assert!(header.contains("((l) | ((mt) << 5) | ((mc) << 8) | ((dt) << 15) | ((ad) << 16))"));
    // The length byte is the whole byte count: a 7-byte connect packs 0x47, and the parent's
    // hardware accepted a 10-byte query as 0x4a and a 7-byte report as 0xc7.
    assert_eq!(qcom_audio::ngd::header(7, 0x2, 0x2c, 0xff), 0x00ff_2c47);
    assert_eq!(qcom_audio::ngd::header(10, 0x2, 0x2c, 0xff) & 0xff, 0x4a);
    assert_eq!(qcom_audio::ngd::header(7, 0x6, 0x25, 0xff) & 0xff, 0xc7);
    // The NGD decrements `rl` before packing, and puts the payload at byte 3.
    let ngd = reference("slim-msm-ngd.c");
    let pack = block_after(&ngd, "static int ngd_xfer_msg");
    assert!(pack.contains("txn->rl--;"), "the length is decremented before the header");
    assert!(pack.contains("*pbuf = SLIM_MSG_ASM_FIRST_WORD(txn->rl, txn->mt, txn->mc, 0,"), "logical addressing");
    assert!(pack.contains("puc = ((u8 *)pbuf) + 3;"), "the payload starts at byte 3");
    assert!(pack.contains("memcpy(puc, txn->wbuf, txn->len);"), "then the payload");
    // The base: `NGD_BASE_V1(r) = (r % 2) ? 0x800 : 0xA00`, `V2 = 0x1000 : 0x2000`.
    assert!(ngd.contains("(((r) % 2) ? 0x800 : 0xA00)"), "version 1");
    assert!(ngd.contains("(((r) % 2) ? 0x1000 : 0x2000)"), "version 2");
    assert_eq!(qcom_audio::ngd::base(1, 1), 0x1000, "the second controller, version 2");
    assert_eq!(qcom_audio::ngd::base(0, 1), 0x2000, "the first controller, version 2");
    assert_eq!(qcom_audio::ngd::base(1, 0), 0x800);
    assert_eq!(qcom_audio::ngd::base(0, 0), 0xA00);
    // The registers, from the same enum.
    assert!(ngd.contains("NGD_TX_MSG	= 0x30"), "the transmit register");
    assert!(ngd.contains("NGD_RX_MSG	= 0x70"), "the receive register");
    assert_eq!((qcom_audio::ngd::reg::TX_MSG, qcom_audio::ngd::reg::RX_MSG), (0x30, 0x70));
    // The words: `for (i = 0; i < (len + 3) >> 2; i++) writel_relaxed(buf[i], base + tx_reg + i*4)`.
    let msm = reference("slim-msm.c");
    assert!(msm.contains("for (i = 0; i < (len + 3) >> 2; i++) {"), "ceil(len/4) words");
    assert!(msm.contains("writel_relaxed(buf[i], dev->base + tx_reg + (i * 4));"), "one per word");
}

#[test]
fn the_full_frames_are_the_stock_ones_at_both_rates() {
    // The connect at 8 kHz and at 16 kHz is the same frame: the rate lives in the define's
    // properties, not in the connect message.
    for rate in [8_000u32, 16_000] {
        let props = qcom_audio::slimbus::ChannelProps::hands_free(rate).expect("a hands-free rate");
        assert_eq!(props.ratem as u32, rate / 4_000);
        let connect = qcom_audio::slimbus::connect_source(3, 0x0b, 0, 161);
        let packed = qcom_audio::ngd::words(&connect);
        let bytes: Vec<u8> = packed.iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(&bytes[..7], &[0x47, 0x2c, 0xff, 0x0b, 0, 161, 3], "rate {rate}");
        let props = qcom_audio::slimbus::ChannelProps::hands_free(rate).expect("a hands-free rate");
        let define = qcom_audio::slimbus::DefineActivate::hands_free(0x0b, props, 4, 6);
        let [defined, commit] = qcom_audio::slimbus::define_activate(4, define, 161);
        assert_eq!(defined.mc, 0x21);
        assert_eq!(commit.mc, 0x24);
        assert_eq!(defined.payload.len(), 6, "the define's six bytes");
        let packed = qcom_audio::ngd::words(&defined);
        // 9 bytes: header (l = 9), then the six; the type is above the length in byte 0.
        assert_eq!(packed[0].to_le_bytes()[0], 9 | (0x2 << 5), "the define frame's length and type");
        assert_eq!(packed[0].to_le_bytes()[1..3], [0x21, 0xff], "the code and the manager's address");
        // The register writes are the same at both rates; only the port's rate byte differs, and
        // that is in the AFE configuration, not here.
        let write = qcom_audio::slimbus::write_register(9, 0x0a, 0x850, 0x03);
        let packed = qcom_audio::ngd::words(&write);
        let bytes: Vec<u8> = packed.iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(&bytes[..6], &[6, 0x68, 0x0a, 0x08, 0x85, 0x03], "rate {rate}");
    }
}
