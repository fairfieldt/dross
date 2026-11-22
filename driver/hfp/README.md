# hfp: a Bluetooth headset's microphone, on the phone's side

The Audio Gateway half of Hands-Free Profile 1.8, the OnePlus 6's route from a headset's eSCO link to
a block of PCM, and the bounded handoff to the voice path. It is the code behind
`dross/phone/plans/bluetooth-headset-mic.md`.

No I/O. [`ag::Ag`] is a state machine: hand it the bytes that arrive on the headset's RFCOMM channel
and the current time, take the replies and link requests it wants, and call [`ag::tick`] by
[`ag::next_deadline`].

| Module | What it holds |
|---|---|
| `at` | Lines split out of the byte stream (bounded), commands parsed, the gateway's replies |
| `features` | HFP's two feature maps (they are not the same map), codec identifiers, `Codec` |
| `ag` | The service-level connection, codec negotiation, the audio fence, every deadline |
| `route` | The board route: second SLIMbus, `SLIMBUS_7_TX`, rates, with the source of each fact |
| `pcm` | A bounded ring of mono samples that takes a block whole or refuses it, and 8 kHz → 16 kHz |
| `input` | Which microphone the voice path reads: the phone's, or a live headset's |

`bt-host`'s `sco` module carries the other half of the link request: `Setup_Synchronous_Connection`
and the events that answer it.

## The rules baked in

- The gateway never starts the microphone by itself. A headset's `AT+BVRA=1` or `AT+BCC` is a
  request the host may decline.
- No silent codec substitution. Which codec was negotiated, and whether the headset negotiated at
  all, is reported; a link that comes up with another air coding, or a headset that answers `AT+BCS`
  with another codec, is refused and released.
- Every step has a deadline; a missing answer ends the step and says why.
- The live link exists only while `Ag::audio()` is `Some`, and that turns `None` on the same call
  that reports the end.

## Tests

```text
cd driver/hfp && cargo test
```

Host tests only: scripted hands-free units, synthetic HCI answers. Nothing here has run against a
real headset; `dross/phone/plans/bluetooth-headset-mic.md` says what a real one still needs.
