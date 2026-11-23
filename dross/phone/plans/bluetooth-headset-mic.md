# Bluetooth headset microphone: development plan

Written 2026-11-22, after `bluetooth.md` (the radio), `microphones.md` (the rule and the capture
path) and `audio-earpiece-headphones.md` (the codec). The user's target headset is **AirPods Pro 3**.

## The rule that governs this plan

The microphone rule from `microphones.md` binds this work exactly as it binds the phone's own
microphones: nothing here may open, enable, bias, route, capture from or probe a microphone without
the user's explicit OK for that specific step. A paired headset's microphone is a microphone. In
particular:

- opening the eSCO link at all starts the headset's microphone (§4.2 below), so no boot may do it
  without the OK for that boot;
- pairing, connecting to or paging any device is a separate step; a device that is not one the user
  named is never paired, and no pairing is attempted in a stage that has no OK;
- a scan still sees other people's devices, so the counting rules of `bluetooth.md` §5 apply here
  unchanged;
- an unattended boot never opens this path end to end. Every audio stage is attended.

## 1. Summary

A Bluetooth headset's microphone reaches a phone through **HFP** (Hands-Free Profile): a
service-level connection of AT commands over RFCOMM, a codec negotiated in it (CVSD at 8 kHz,
mandatory, or mSBC at 16 kHz), and then an eSCO link that carries the audio. The phone is the
**Audio Gateway** (AG); the headset is the **hands-free unit** (HF).

On this phone the eSCO audio is not carried over HCI. The stock tree routes it out of the WCN3990
through a **second SLIMbus controller** (`slim@17240000`), where the chip is a codec named
`btfmslim_codec`, into the ADSP: `bt_sco_rx` / `bt_sco_tx`, AFE port `SLIMBUS_7_TX`, mixer path
`audio-record bt-sco` (narrowband) or `audio-record bt-sco-wb` (16 kHz). The host's part is exactly
what this plan's code does: run the AT connection, choose the codec, ask the controller for the link
with the matching voice setting, and configure the ADSP's capture port at the codec's rate.

**What was built (host-tested, nothing run on the phone):** `driver/hfp`, the Audio Gateway state
machine with its AT layer, feature maps, codec negotiation and audio fencing; `driver/hfp`'s route,
bounded PCM handoff and input selection; and `bt-host`'s `sco` module, `Setup_Synchronous_Connection`
and the two synchronous-connection events. 41 host tests in `hfp`, 8 in `bt-host`'s `sco`.

**What is missing before a real headset can be heard:** a BR/EDR link to the headset — paging, an
**SDP server** answering for the Audio Gateway service, an **RFCOMM server** — and the ADSP's
SLIMbus capture path (`microphones.md`'s capture work, still unbuilt). The tree has no BR/EDR
connection, no SDP and no RFCOMM for any platform (section 3).

## 2. Definition of done

Observed on the phone, attended, after the user's OK for that boot:

1. A paired headset is bonded and connected over BR/EDR, and its HFP service-level connection is up:
   the console prints the headset's `AT+BRSF` features, the codecs it offered in `AT+BAC`, and the
   codec this gateway chose.
2. On the user's request (a key, or the parent task's wake path), the console prints `Headset
   microphone on`, the codec and the rate, before any capture path is enabled.
3. The capture lasts at most 2 s (`microphones.md` §2), and the level line moves when the user
   speaks into the headset. This is the end-to-end proof: speech in the headset, numbers on the
   phone's screen, nothing stored.
4. Teardown: the eSCO link is released, the AFE port is stopped, the capture stream closed, and the
   indicator says `Headset microphone off`. A following `Microphone off` check passes (the port's
   own stop and the stream's close are acknowledged).
5. The phone's own microphone still works in its own capture, unchanged, and either input can be
   chosen but not both at once.
6. A disconnect in each step fails closed: the console names the step, nothing is handed on as
   audio, and no capture stays open.
7. Stock Android returns after every run.

Out of scope: A2DP (music is not input), phone calls and the modem voice path, headset buttons and
volume, multipoint, LC3/LE Audio, the headset's own voice trigger (section 12), and any stored audio.

## 3. Baseline: what exists

| Area | State |
|---|---|
| HCI, LE scan, LE central, L2CAP, ATT, SMP, HID over GATT | Built and host-tested (`driver/bt-host`) |
| BR/EDR connection (paging, accept, role switch, `Create_Connection`) | Built in `bt-host`'s `hci` and `classic` (this work) |
| SDP, RFCOMM | Built in `bt-host`'s `sdp` and `rfcomm` (this work) |
| Classic pairing and bonding (SSP, a bond store) | **None.** The classic link works only with the link key a caller supplies: no pairing, no bond file |
| Shared Bluetooth service, discovery, LE pairing, LE HID | Built (`driver/bt-host`, `dross/user/bluetooth-control`, `PROTOCOL.md`) |
| The phone's Bluetooth owner | `dross/user/phone-btd`, `dross/user/bt-owner`: start-up, receive-only discovery; Pair/Connect refused with `Denied` |
| Headset audio (HFP, SCO, eSCO) | **None** before this work |
| Audio DSP / AFE / ASM / ADM on this phone | Not built; speaker work (#2020) has ADSP load and one APR exchange, no capture |
| SLIMbus driver, WCD934x codec | Not built (`audio-earpiece-headphones.md`) |
| `audiod` | Intel HDA playback on the Mac; no capture (`dross/user/audiod/README.md`) |
| This work | `driver/hfp` (new), `bt-host`'s `sco`, `sdp`, `rfcomm` and `classic`, `bt-owner`'s `headset` session, and `btcheck` stage 6 (new); host tests, and a phone program that has not run |

So the AT conversation, the codec decision and the link request are the parts that can be built and
tested without the radio. The radio side needs three new pieces of Bluetooth before any of it runs
on the phone; they are listed in section 9.

## 4. How this phone's route works

### 4.1 The facts

| Fact | Value | Source |
|---|---|---|
| Second SLIMbus controller | `slim@17240000`, `compatible = "qcom,slim-ngd"`, `reg = <0x17240000 0x2c000 0x17204000 0x20000>`, IRQs 0x123/0x124, `qcom,iommu-s1-bypass` | `stock-input.dtb`, decompiled: `/soc/slim@17240000` |
| The Bluetooth chip on it | child `wcn3990`, `compatible = "qcom,btfmslim_slave"`, `elemental-addr = [00 01 20 02 17 02]`, codec `btfmslim_codec`, DAIs `bt_sco_rx` / `bt_sco_tx` | same |
| Capture mixer path, narrowband | `audio-record bt-sco`: `MultiMedia1 Mixer SLIM_7_TX` = 1 | `mixer_paths_tavil.xml:1510-1512` |
| Capture mixer path, wideband | `audio-record bt-sco-wb`: `BT SampleRate` = `KHZ_16`, then `audio-record bt-sco` | `mixer_paths_tavil.xml:1514-1517` |
| Narrowband default | `BT SampleRate` = `KHZ_8` | `mixer_paths_tavil.xml:317` |
| AFE port numbering | `SLIMBUS_0_TX` = `0x4001`; seven ports on, `SLIMBUS_7_TX` = `0x400F` | `microphones.md` §11.4 (`q6afe.c:91`); the mixer names `SLIM_7_TX` |
| AFE SLIMbus parameters | interface module `0x0001020C`, SLIMbus config `0x00010212` | `microphones.md` §11.4 (`q6afe.c:34,42`) |
| The capture stream | ASM open-read v3, read v2, read-done v2; ADM live-record on the transmit matrix; 16-bit, one channel, 16 kHz for the voice path | `microphones.md` §11.4 and §6 ("Stream design") |
| The eSCO link's air settings | Voice_Setting `0x0060` (CVSD) or `0x0063` (transparent, mSBC); T2 packets (EV3 + 2-EV3) | Core Vol 4 Part E §7.3.26; BlueZ `lib/bluetooth/bluetooth.h` (`BT_VOICE_CVSD_16BIT`, `BT_VOICE_TRANSPARENT_16BIT`) |

### 4.2 The chain from the headset's microphone to a block of PCM

1. The headset's microphone is digitised in the headset.
2. The headset encodes it with the negotiated codec — CVSD (8 kHz) or mSBC (16 kHz) — and sends it on
   the eSCO link.
3. The WCN3990 *decodes* it. This is the board's own design: a controller on a PCM/SLIMbus audio
   interface decodes the air coding itself and puts linear PCM on the bus. (If it did not, the
   payload would arrive at the host as HCI synchronous data packets and the host would decode it;
   `bt-host`'s `sco` module still carries the link request either way.)
4. The chip drives SLIMbus controller 2 as `btfmslim_codec`; the ADSP's AFE port `SLIMBUS_7_TX`
   receives the samples at the codec's rate — 8 kHz for CVSD, 16 kHz for mSBC.
5. The ADSP's ADM transmit matrix routes that port to the capture stream, which the host reads as
   16 kHz, 16-bit mono. For a narrowband link the ADSP converts 8 kHz to 16 kHz
   (`route::Capture::needs_rate_conversion`); for a wideband link it does not.

Nothing in steps 3-5 has been run under Dross. Section 11 lists what the first boot has to show.

### 4.3 Why the host still sends an HCI request

The eSCO link is a Bluetooth link: it is set up by the controller under the host's direction. The
host sends `Setup_Synchronous_Connection` (E §7.1.26, 17 parameter bytes) on the ACL handle with
the voice setting for the chosen codec, and learns the outcome from Synchronous_Connection_Complete
(E §7.7.32, 17 parameter bytes) — including the **air mode** the controller actually used, which is
where a CVSD link that was asked for as wideband shows up.

## 5. What HFP negotiates

The service-level connection, in HFP 1.8 §4.2's order. This gateway implements it as
`hfp::ag::Ag`:

| Step | HF sends | The gateway answers | Notes |
|---|---|---|---|
| 1 | `AT+BRSF=<HF features>` | `+BRSF: <AG features>`, `OK` | HF bit 7 and AG bit 9 are "codec negotiation": not the same bit |
| 2 | `AT+BAC=<codec ids>` | `OK` | Only when both claimed codec negotiation. 1 = CVSD, 2 = mSBC |
| 3 | `AT+CIND=?` | `+CIND: ("service",(0-1)),…`, `OK` | The mandatory indicator set |
| 4 | `AT+CIND?` | `+CIND: 1,0,0,5,5,0`, `OK` | No call ever exists; no `+CIEV` follows |
| 5 | `AT+CMER=3,0,0,1` | `OK` | The connection is complete after this (no three-way calling is claimed) |
| 6 | `AT+BVRA=1` or `AT+BCC` | `OK` | **A request only.** The host decides; nothing starts |
| 7 | — | `+BCS: <codec>` | The gateway starts audio: mSBC if offered and the route has it, else CVSD |
| 8 | `AT+BCS=<codec>` | `OK`, then the HCI link request | Another codec here is answered `ERROR` and no link is made |
| 9 | `AT+BVRA=0` | `OK` | A live link is released |

Anything else is answered `ERROR`: this gateway has no telephony (`AT+CHUP`, `ATA`, `ATD`,
`AT+CLCC`), no volume control, and no vendor extensions (`AT+XAPL`, `AT+IPHONEACCEV` are answered
`ERROR`, not pretended to be served — BlueZ's gateway does the same and Apple headsets work with it).

## 6. What was built

### 6.1 `driver/hfp` (new crate)

| Module | What it is |
|---|---|
| `at` | Bounded line splitter (`MAX_LINE` 128, over-long is an error, never a truncation), command parser (name, Set/Read/Test/Basic, arguments), reply writer |
| `features` | AG and HF feature bits in separate modules, `Codec` (id, voice setting, rate, band), `Codecs` set |
| `ag` | The state machine: `WaitingBrsf → WaitingBac → WaitingIndicators → WaitingCmer → Ready ↔ CodecSetup → ScoPending → Audio`, and `Down` |
| `route` | `plan(codec)`: AFE port `0x400F`, SLIMbus port 7, back end at the codec's rate, stream at 16 kHz, and `needs_rate_conversion` |
| `pcm` | `Ring`: a block is taken whole or refused (`Full`), with no overwrite mode; `double_rate` for an 8 kHz back end |
| `input` | `Selector`: one input at a time; the headset only while `Ag::audio()` is `Some`; a link's end ends the selection |

### 6.2 `driver/bt-host`: the classic link (`sco.rs`, `sdp.rs`, `rfcomm.rs`, `classic.rs`)

| Module | What it is |
|---|---|
| `sco` | The eSCO request and its answer (E §7.1.26, §7.7.32), including the air-mode check |
| `sdp` | A server with the Audio Gateway record (`0x111F`, RFCOMM channel 1, HFP 1.8, `SupportedFeatures`), answering searches and attribute requests |
| `rfcomm` | The TS 07.10 multiplexer: frames with GSM 07.10's FCS, the start/PN/MSC/credit exchange, one data channel |
| `classic` | The link: page the one device, reject every other (`0x0B`), prove the supplied key (`Link_Key_Request_Reply`), drop the link when authentication fails (`0x05`), run L2CAP signalling, open SDP and RFCOMM, carry the AT bytes; timers on the page, the authentication and the AT channel |

### 6.3 `hfp::headset`, `bt_owner::headset` and the owner

- `hfp::headset::Headset` is the order the pieces run in and the capture window's owner; its
  `Backend` trait is what the ADSP work plugs into (section 6.4).
- `bt_owner::headset::Session` is the phone-side control path: packets in and out, console lines, a
  verdict, a pairing and its key, and **no way to ask for audio at all**.
- `bt_owner::Phone` hosts one session: the user's choice of a *discovered* classic device through
  `bluetooth/control` (`Pair`), `Confirm` for a comparison, `Forget` for the bond, `devices` and
  `pairing`; the session is driven from the owner's poll, and a key is handed to the owner to store
  and only counts when the owner says it reached the store. No address is configured: a discovery
  (passive LE scan plus a BR/EDR inquiry) offers the devices, and `Pair` refuses anything it did not
  hear.
- `btd` (the phone owner) loads the bond from `links` in fsd's private Bluetooth store and saves or
  drops the key through `@btstore`; the image gives it the store's view (`phone.toml`'s
  `[features.bluetooth]`: fsd's `%bluetooth-root=/bluetooth`, `@btstore=view/btstore` with the one
  rule `bluetooth:files`) and no device, address or key. `dross/phone/test_shell_image_graph.py`
  holds the generated init.conf to that, and to a browser-only probe that keeps the disk and has no
  Bluetooth at all.
- The diagnostic `btcheck` stage 6 that took an address and a key from its init file is **removed**:
  there is no route by which a key enters the phone except a pairing the user asked for.

### 6.5 The fail-closed rules, as tested

| Situation | What happens | Test |
|---|---|---|
| Audio asked for before the connection is up | `Refused(NotReady)`, nothing sent, no link request | `asking_before_the_connection_is_up_is_refused` |
| Headset offers no codec the route carries | `Refused(NoCodec)`; no `+BCS`, no link; not downgraded to one it did not offer | `a_headset_offering_nothing_this_route_carries_is_refused_rather_than_downgraded` |
| Headset answers `AT+BCS` with another codec | `ERROR`, `Refused(CodecMismatch)`, no link; the connection stays up | `a_headset_answering_with_another_codec_gets_no_link` |
| Link comes up with another air coding | Link released, `Refused(WrongAirMode)`, nothing live | `a_link_that_comes_up_with_another_coding_is_released` |
| Controller refuses the link | `Refused(ScoFailed(status))`, nothing live | `a_failed_link_is_reported_with_the_controllers_status` |
| No `AT+BCS` in time | `Refused(CodecTimeout)`, back to `Ready` | `a_headset_that_never_answers_the_codec_step_is_dropped_to_ready` |
| No Synchronous_Connection_Complete in time | `Refused(ScoTimeout)`, nothing live | `a_link_that_never_completes_is_reported_and_leaves_nothing_live` |
| Audio outlives its bound (2 s) | Link released, `AudioDown(Timeout)` | `a_live_microphone_ends_at_its_deadline_and_the_controller_is_told` |
| Headset disappears mid-audio | `AudioDown(PeerGone)`, `Down`, further input refused | `a_peer_that_goes_away_mid_audio_ends_the_link_and_the_connection` |
| Connection stalls in a step | `Fault(SlcTimeout)`, `Down` | `a_connection_that_stalls_in_its_first_step_fails_closed` |
| Line over the bound | `Fault(LineTooLong)`, `Down`; a strange *command* is only `ERROR` | `an_over_long_line_fails_closed_but_a_strange_command_does_not` |
| Link nobody asked for | Released | `a_link_nobody_asked_for_is_released` |
| Host cancels during setup | Released when it completes, `AudioDown(Cancelled)` | `a_cancelled_setup_releases_the_link_when_it_completes` |
| Headset asks for audio | `OK` and `HeadsetWantsAudio`; nothing starts | `a_headset_request_is_only_a_request` |
| Headset stops it | Link released, `AudioDown(HeadsetEnded)` | `a_headset_that_stops_voice_recognition_stops_a_live_link` |
| Selection while another is held | `Busy` | `only_one_input_at_a_time` |
| Selection ends with its link | The selection is returned to the caller; no fallback | `a_headset_selection_ends_with_its_link_and_does_not_become_the_phone_microphone` |
| Capture falls behind | `Ring::push` refuses the block; caller ends the capture | `a_block_that_does_not_fit_is_refused_and_changes_nothing` |
| Another device pages the phone | `Reject_Connection_Request` with `0x0B`, and the page to the selected device goes on | `only_the_selected_device_is_accepted` |
| A link key is asked for that is not the selected device's | Negative reply, no key | `a_key_request_from_another_device_is_refused_without_a_key` |
| Authentication fails | `Disconnect(0x05)`, `Down(Authentication)`, nothing else | `a_key_that_does_not_prove_ends_the_link` |
| The page, the authentication or the AT channel times out | `Down(Timeout(step))` | `a_page_that_never_answers_fails_closed`, `an_at_channel_that_never_opens_fails_closed` |
| A PSM or a signalling command this end does not serve | `Connection_Response` with bad PSM, `Command_Reject`; the link stays up | `an_unknown_service_or_command_is_refused_and_the_link_stays_up` |
| The capture backend cannot open | Nothing is claimed, the eSCO link is released | `a_backend_that_cannot_open_releases_the_link_and_claims_nothing` |
| The capture backend cannot stop | `Ended(BackendFailed)`, not a quiet end | `a_stop_that_is_not_acknowledged_is_not_a_quiet_end` |
| The link goes away mid-capture | Port and stream closed first, then `Ended(LinkGone)` and `Down` | `the_link_going_away_ends_the_capture_first` |
| A pairing with no stored key | Secure simple pairing on, key request refused, I/O capability NoInputNoOutput, the controller's key out once as `Bond` | `a_pairing_the_user_asked_for_makes_a_key_and_hands_it_out_once` |
| A comparison nobody answers | Refused at its own bound, `Down(Timeout("confirmation"))`; nothing stored | `a_comparison_nobody_answers_is_refused_and_the_link_fails_closed`, `a_confirmation_waits_for_the_user` |
| A key from a device that is not the selected one | No bond; the link falls as unproved | `a_key_from_another_device_or_without_consent_is_refused` |
| A key before the pairing completed, or after it failed | Kept aside at most; nothing stored, and a failed pairing drops it | `a_key_without_a_completed_pairing_is_not_a_bond` |
| A link "authenticated" with no key of this side's and no pairing | `Disconnect(0x05)`, `Down(Unproved)` | `a_link_declared_authenticated_without_a_proof_is_dropped` |
| Pairing a device the discovery never heard | `Denied`, counted; nothing paged | `only_a_discovered_device_may_be_paired` |
| A bond the owner could not store | Not paired: no peer, `PairingState::Failed`, and the line says so | `a_key_that_did_not_reach_the_store_is_not_a_bond` |
| Forget | The bond and the peer go; the store is told to drop it; no page afterwards | `forgetting_drops_the_bond_and_the_owner_stops_paging` |
| Reconnect | A stored key answers the controller and the completion proves it; no pairing commands | `a_stored_key_proves_a_reconnect_without_pairing`, `a_bond_the_store_keeps_is_the_only_reason_to_page_at_power_on` |
| A bonded link asked to pair | Refuses the capability request; its key answers the key request | `a_bonded_link_takes_no_part_in_pairing` |
| Pairing fails | `Down(Pairing(status))` | `a_failed_pairing_ends_the_link` |
| A control probe that a headset asks to listen to | No setup or accept of a synchronous connection, no synchronous data packet, ever | `the_control_path_never_asks_for_a_synchronous_link` |
| A synchronous connection request from a peer | Refused (`0x0D`) at the connection request; no voice setting, no port, no capture | `a_connection_request_is_accepted_only_for_acl_in_the_paging_phase` |
| An ACL frame before authentication, or for another handle | Refused unparsed; no SDP or RFCOMM answer | `acl_frames_before_authentication_or_for_another_handle_are_refused` |
| An eSCO request with no audio path | Refused before it is made: `setup_synchronous` is false and nothing is sent | `an_es_co_link_is_never_requested_without_an_audio_path` |
| A synchronous link the controller reports unsolicited | Released (`Disconnect`), reported as `AudioDisabled`, nothing captured | `an_unsolicited_synchronous_link_on_an_audio_path_is_released_too`, `a_platform_with_no_audio_path_neither_asks_for_voice_nor_uses_a_link_it_is_offered` |
| A bond handed out before the link is authenticated | Nothing leaves until `Authentication_Complete` for this handle, SSP success, the key, and any confirmation | `a_pairing_hands_the_key_out_once_only_after_it_completes` |
| A Forget whose store write failed | Not reported as removed; nothing reconnects in the run | `a_forget_the_store_did_not_do_leaves_nothing_to_reconnect` |
| A save that fails at any step (0600, write, sync, rename, directory) | The save fails, the staged file is removed, the old key is not replaced | `every_failed_step_fails_the_save_and_leaves_no_pending_secret` |
| A bond file that is damaged, duplicated or oversized | Refused whole (`Malformed`/`Limit`), never read in part | `a_damaged_file_is_refused_whole`, `the_number_of_links_is_bounded` |
| A link key in a log | `links::Link`'s `Debug` prints neither the key nor the address | `a_link_key_never_appears_in_debug_output` |

### 6.6 Tests run

```text
cd driver/hfp     && cargo test          # 51 tests: 19 ag, 10 headset, 6 at, 7 input, 5 pcm, 4 route
cd driver/bt-host && cargo test          # 162 tests, 31 of them new: 8 sco, 23 classic, 8 sdp, 9 rfcomm
cd dross/user/bt-owner && cargo test     # 37 tests: the owner, the session, pairing, discovery and the control path
cd dross && cargo test -p oscar-bluetooth-control   # 24 tests, 7 of them the link-key store
cd dross/phone && python3 -m unittest test_shell_image_graph   # 7 tests: the generated init.conf
cd dross && cargo build --manifest-path user/phone-btd/Cargo.toml --target aarch64-unknown-none
```

All synthetic: a scripted headset, a fake controller, generated keys. No radio, no phone boot, no
pairing with a real device.

All on this host (macOS, `cargo 1.99.1`), no hardware, no phone, no headset, no microphone.

### 6.7 Persistent credentials

A link key is the whole secret of a bond, so it is kept in one place and handled one way:

| Protection | How |
|---|---|
| Where it lives | `links` in fsd's private Bluetooth directory (`bluetooth`), hidden from every Files service, beside the LE `bonds`; 0600, written to a new file, synced, then renamed over |
| Where it does not | never in the image, an init file, a command line, a broker channel, a console line or a log; the session hands a new key out once (`take_bond`) and keeps no copy, and `btd` writes it to the store and nowhere else |
| In memory | the encode buffer is zeroed after a save, the read buffer after a load; `links::Link`'s `Debug` redacts the address and the key |
| What a log may say | that a key was made, stored or dropped — never its bytes; `a_link_key_never_appears_in_debug_output` and the pairing test check it |
| A damaged file | refused whole (`Malformed`), a duplicate or a zero key refused, at most four records |
| Who may ask for a pairing | only the one selected classic peer, only through `bluetooth/control`'s Pair with Manage admission, only while no bond exists; every other device is denied and counted |
| Unattended | none of this runs without the user's OK for the radio step; the control path never opens a microphone |

## 7. Evidence: hardware or simulated

| Claim | Evidence |
|---|---|
| The AT sequence, feature bits, codec choice and refusals | Simulated: scripted HF peers in `driver/hfp/tests/ag.rs` |
| The classic link, SDP, RFCOMM and the capture window | Simulated: a scripted headset in `bt-host/tests/classic.rs` and `hfp/tests/headset.rs` |
| The phone program that drives it (btcheck stage 6) | Built for `aarch64-unknown-none`; **not run** |
| The 17- and 21-byte HCI requests, the events, the air-mode check | Simulated, against field layouts from Linux's `hci.h` |
| The board route (SLIMbus 2, `btfmslim_slave`, `SLIM_7_TX`, 8/16 kHz) | Read in the phone's stock DTB and mixer paths; **not run** |
| The AFE port number `0x400F` | Derived from the verified `SLIMBUS_0_TX` `0x4001`; not read from this firmware |
| AirPods Pro 3's HFP version, codec list, and whether they send `AT+BVRA` | **Unknown.** The gateway records the features and codec list the headset actually sends; the first live run is what fills this table |
| That the WCN3990 decodes mSBC/CVSD onto SLIMbus rather than handing it to the host | Read in the stock tree's design (the SLIMbus codec and the absence of any host-side decoder); unconfirmed on this firmware |

## 8. Design decisions

- **The phone's microphone stays the default input.** The headset is added as a selectable input
  (`input::Selector`), never a replacement; the caller chooses, and one input is live at a time.
- **The gateway never starts the microphone.** Both directions of request are the host's to grant;
  the headset's `AT+BVRA` only asks.
- **No codec fallback inside one audio attempt.** If the negotiated codec cannot be used, the
  attempt fails; the next attempt may negotiate again.
- **The audio bound is the capture bound**: `Config::audio_max_ms` defaults to 2000 ms, the window
  the microphones plan allows in one boot.

- **The phone program that runs it is `btcheck` stage 6, not the long-lived `btd`.** btd exists to
  serve `bluetooth/control`; with no capture backend there is nothing for a long-lived owner to
  serve on this path, only to refuse, and a bounded stage with a PASS line is what a first run needs.
  `bt_owner::headset::Session` is the same code btd will host once the ADSP capture exists.
- **CVSD is not called a fallback.** A headset without codec negotiation gets CVSD because HFP
  makes it mandatory; `Ag::codecs_negotiated()` and the `+BCS: 1` that precedes the link say so.

## 9. What remains before a real headset test

| # | Piece | What it is | Size |
|---|---|---|---|
| 1 | ~~BR/EDR link, SDP, RFCOMM~~ | Built in `bt-host` and tested against a scripted headset | done |
| 2 | ~~Pairing and a bond file~~ | Built: secure simple pairing with the user's Pair from `bluetooth/control`, `links` in fsd's private Bluetooth store, Forget drops it | done |
| 3 | ~~The image's lines~~ | Built: `phone.toml`'s `[features.bluetooth]` adds fsd's `%bluetooth-root`, the owner's one view of it, and `@btstore` on the owner's line — no address, no key | done |
| 4 | SLIMbus driver | Controller 2's windows, the `btfmslim_slave` codec's channels, the ADSP's `bt_sco_rx`; the earpiece plan owns the same bus for the WCD934x | Large; shared |
| 4a | ~~AFE `SLIMBUS_7_TX` port and the capture handoff~~ | Built in `driver/qcom-audio` (`afe.rs`, `hfp_route.rs`, feature `headset-capture`): the SLIMbus configuration payload, device start/stop, bounded waits, the route from `hfp::headset::Backend` to the shared 16 kHz read stream, and an uncertain-teardown state that blocks reopen | done, host-tested |
| 4b | ~~The SLIMbus block, the shared channel and the chip's port~~ | Verified and built: `AFE_SLIMBUS_DEVICE_2` = 1 (R11 `apr_audio-v2.h:2458-2461`, `msm-dai-q6-v2.c:1716-1736`); the SCO TX port's shared channel **161** (`sdm845.c:4223,4421` — `tx_ch[] = {159,160,161}`, assigned in port-table order so `SCO_Tx` takes 161 — and `btfm_slim_codec.c:222-260,284`); the WCN3990's SCO TX register program through the interface device with `SLIM_SLAVE_REG_OFFSET` 0x800 (`btfm_slim_wcn3990.c:31-32,158-215`, `.h:137-141`, `btfm_slim.c:30-58`); and the bus manager's channel owner (`bus.rs`). All checked by `tests/oracle.rs`, which parses the pinned sources vendored in `qcom-audio/reference/` | done |
| 5 | AFE SLIMbus port | `SLIMBUS_7_TX` configure at 8 or 16 kHz, start and stop, with the parameter layouts from the techpack's `q6afe.h` | Moderate |
| 6 | ASM/ADM capture | The read stream and the live-record matrix, the same work `microphones.md` needs for the handset microphone | Large; shared |
| 7 | The input service | The capture lease and `Microphone on` indicator, with the headset as one named input | Small, once the parent task's handset capture exists |

Step 4a and 4b are this work's, in `driver/qcom-audio` (`hfp_route.rs`, `btfm.rs`, `afe.rs`); the
interface it needs from the shared capture is
`hfp_route::Stream` (open at a rate with one period's size, read a period, close and confirm) and
`hfp_route::Mixer` (`MultiMedia1 Mixer SLIM_7_TX` connect and disconnect), so one owner holds the ASM
read session and the lease for both sources. The stream is the ASM `HandsFree` one, fixed at 16 kHz
for both codecs; the cutoff reaches the capture through `hfp::headset::Config::cutoff`, and a route
whose teardown was not confirmed stays `Uncertain` until the caller's `recover()`.

Steps 1-3 are this work's; 4-7 are the microphones plan's. Nothing in the host code changes for
them: the `Backend` trait is where the DSP capture plugs in, and `route::plan` names the port.

**What is still needed before an attended pairing test:** a built image (nothing here has been
built or booted), and the user's agreement to *that* step — a discovery, a pairing and a page, which
transmit, even though no microphone opens. The plan's rule is the user's OK for the step, not for
the work. Then: Bluetooth on, Discover, choose the AirPods, Pair (their case's button puts them in
pairing mode), the key stored, `headset link authenticated` and `AT channel open` on the console.

## 10. Work plan

Every stage after A needs the user's OK for its own boots, because every stage that touches the
link can open a microphone, and none may. A stage that fails leaves stock Android booted and nothing
captured.

### Stage A: host code and the route design. Done. 0 boots.

`driver/hfp`, `bt-host`'s `sco`, `sdp`, `rfcomm` and `classic`, and `bt-owner`'s headset session,
with the tests in 6.6, plus this plan's route evidence read from the stock configuration. No radio
and no microphone.

Exit: `cargo test` green in the three crates, and the fail-closed table of 6.5 complete.

### Stage B: the classic link and the AT channel on the phone. Gated: the user's own headset only.
### 1 attended session. Built, not run.

The owner (`btd`) hosts the session (section 6.3): a discovery the user asks for offers the classic
devices nearby, the user picks the AirPods and Pairs, and the controller's key goes to the private
store. A later power-on pages that device with the stored key, authenticates, answers SDP, opens
RFCOMM and the service-level connection, and prints the headset's features and codec list. The
control path never asks for audio (section 6.5), so no microphone is opened even momentarily.

What this boot settles: whether the phone can page and authenticate the headset at all, which
service channel it opens, whether it runs HFP codec negotiation, which codecs it offers, its HFP
version, and whether it ever sends `AT+BVRA` by itself. None of that has been seen yet.

Exit: `headset link authenticated` and `AT channel open`, with the feature and codec lines on
camera, and no audio packet in the log.

### Stage C: the capture path without a headset call. Gated. 1 boot.

The ADSP's `SLIMBUS_7_TX` configured and started at 8 kHz with SLIMbus controller 2 up, then
stopped; then the ASM read stream at 16 kHz. This is `microphones.md`'s capture stage narrowed to
port 7, with the headset connected but silent, so no headset microphone is opened.

Exit: the port starts and stops with acknowledgements, the stream opens and closes, and the off
check passes.

### Stage D: end to end. Gated and attended. 3 boots.

The headset's microphone, `Ag::request_audio`, the level line, at most 2 s per boot, three boots in
a row. This is the definition of done.

Exit: all seven items of section 2, with the numbers kept in
`results/oneplus-6/bluetooth-headset-<date>/`.

## 11. The first live test, when the pieces exist

One attended boot, after the user's OK for that boot, with the headset already paired:

1. Boot; console prints the controller's start-up and the bond it loaded (a count, never a key).
2. Page the headset, connect, open the RFCOMM channel, and print: `AT+BRSF` features, the `AT+BAC`
   codec list, the chosen codec, and the two ends' rate.
3. On request, start audio; print `Headset microphone on`, codec, rate, and the AFE port's rate.
4. Capture at most 2 s; print a level line four times a second. The user speaks into the headset;
   the level must rise by at least 10 dB over the silence before it (the microphones plan's
   threshold).
5. Teardown; print `Headset microphone off` and the stop/close acknowledgements.
6. Print the off check and reboot to stock Android.

What has to be measured for the first time: whether the headset accepts an AG-initiated eSCO with no
call in progress (section 11), the air mode the controller reports, whether the AFE port's stop and
the stream's close are acknowledged, and the level with and without speech. Recorded:
`results/oneplus-6/bluetooth-headset-<date>/`, with camera frames of the console lines and the
numbers; no audio leaves the phone.

## 12. Risks and unknowns

| Unknown | Why it matters | What settles it |
|---|---|---|
| Whether AirPods Pro 3 accept the phone as a non-Apple Audio Gateway | The whole path | The first live connection: the AT log either runs or it does not |
| Whether they support mSBC, and their HFP version | 16 kHz with no ADSP conversion, vs 8 kHz | `AT+BRSF` and `AT+BAC` as they actually arrive |
| Whether AirPods Pro 3 ever ask for the microphone themselves | Their own voice trigger is Apple's, not HFP, and HFP §4.24's `AT+BVRA` is a request the *headset* makes; whether AirPods send it to a non-Apple gateway is unknown. If they do not, only the phone can start the audio | Stage B's AT log: the console prints every command they send |
| Whether an AG may set up audio with no call | HFP's audio link exists for calls and for voice recognition; phones set it up when their assistant starts. A headset may refuse | The first live attempt; `Refused(ScoFailed(…))` names the reason |
| Whether the WCN3990 puts PCM on SLIMbus 2 under Dross's own firmware | If it does not, the host decodes SCO data packets instead, which needs a CVSD/mSBC decoder this tree does not have | The first audio boot's AFE port and the controller's air mode |
| Whether ADM converts 8 kHz to 16 kHz on capture | CVSD at 16 kHz on the stream | The first audio boot; `pcm::double_rate` is the host-side answer if it does not |
| Whether `SLIMBUS_7_TX` is `0x400F` on this DSP build | A wrong port is a silent failure | The port's config acknowledgement |
| Whether the capture path can share the ADSP with the speaker session | The boot's audio is one graph | #2020's session work |
| Power: the eSCO link and the ADSP port both wake the phone | The capture window is short and attended | 2 s bound; no continuous listening in this design |

## 13. Decisions that are the user's

1. **The trigger.** Should the headset's microphone be opened by the phone's own voice trigger, by a
   key, or on a schedule? The headset may never ask for it itself (section 12), so the phone decides
   when to listen.
2. **AirPods Pro 3 alone, or any HFP headset?** The code handles any HFP 1.8 headset; the test plan
   names AirPods Pro 3 because that is the target.
3. **Calls.** This gateway has no telephony at all: it cannot answer, dial or show a call. If calls
   are ever wanted, that is a separate plan with the modem voice path (`cellular-modem-sim.md`).

## 14. Sources

- Hands-Free Profile 1.8, Bluetooth SIG: §4.2 (connection establishment), §4.11 (codec
  negotiation), §4.13/§4.24 (`AT+BCC`, `AT+BVRA`), §4.31 (eSCO T2 settings), §4.33 (AT commands),
  §4.36.1 and §4.36.2 (the two feature maps).
- 3GPP TS 27.007: §4-§5 (AT command syntax, result codes), §8 (`+CIND`, `+CMER`).
- Bluetooth Core Specification, Vol 4 Part E: §5.4.1 (command packets), §7.1.26, §7.1.27
  (synchronous connection setup and accept), §7.3.26 (voice setting), §7.7.32, §7.7.33.
- Linux `include/net/bluetooth/hci.h` (`hci_cp_create_conn`, `hci_cp_accept_conn_req`,
  `hci_ev_conn_complete`, `hci_ev_auth_complete`, `hci_ev_link_key_req`, `setup_sync_conn_cp`,
  `evt_sync_conn_complete`, `evt_sync_conn_changed`), `include/net/bluetooth/l2cap.h` (signalling
  codes, results and configuration options), `include/net/bluetooth/rfcomm.h` and
  `net/bluetooth/rfcomm/core.c` (frame types, the FCS table, the PN/MSC/credit rules), for the
  field layouts and the bit-level behaviour; BlueZ `lib/bluetooth/bluetooth.h` for
  `BT_VOICE_CVSD_16BIT` / `BT_VOICE_TRANSPARENT_16BIT` and `lib/bluetooth/sdp.h` for the SDP
  identifiers and the Audio Gateway service class (`0x111F`).
- This phone's stock configuration, kept in `results/oneplus-6/port-20261111/`:
  `wifi/rfsa-inputs/stock-input.dtb` (`slim@17240000`, `wcn3990`, `btfmslim_slave`,
  `bt_sco_rx`/`bt_sco_tx`) and
  `inventory/audio-config/vendor/etc/mixer_paths_tavil.xml:317,1510-1517`.
- In the tree: `dross/phone/plans/microphones.md` (the rule, the capture path, §11.4's DSP
  identifiers), `dross/phone/plans/bluetooth.md` (§5 constraints, "what audio would depend on"),
  `dross/phone/plans/audio-earpiece-headphones.md`, `driver/hfp/README.md`,
  `driver/bt-host/src/sco.rs`, `dross/user/bluetooth-control/PROTOCOL.md`.
