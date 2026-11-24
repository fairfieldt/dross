# OnePlus 6 hardware plans: index

Written 2026-11-12. Baseline: webb3/f84ee13a41 at 01fea7fa.

One development plan per piece of phone hardware that Dross does not support yet. Each plan is
written for a task that starts with no context: summary, definition of done, what exists, how the
hardware works on this phone (with a source for each fact), design, staged work plan with phone
boot counts, tests, risks and the decisions that are the user's.

Nothing in these plans has been run on the phone. "Verified" in a plan means read in the named
source.

## Plans

| Plan | Hardware | Needs first | Provides for others | Phone boots |
|---|---|---|---|---|
| [usb-device.md](usb-device.md) | USB device mode, network link, SSH | Long-session watchdog rule (#2035) from its stage 7 | A shell and a second output channel | about 23 |
| [cellular-modem-sim.md](cellular-modem-sim.md) | Modem state, SIM, registration, data, SMS | User QRTR ports (#2035); a SIM (none is fitted) | Modem operating-mode facts; IPA data path | about 28 |
| [bluetooth.md](bluetooth.md) | WCN3990 Bluetooth, LE scan and one GATT read | Nothing unbuilt | GENI UART; the classic link and RFCOMM for the headset plan | about 32 |
| [battery-charging.md](battery-charging.md) | Fuel gauge, charger status, `powerd` feed | SPMI read (buttons plan) from its stage 3; long sessions for the soak | GENI I2C bus service | 13 short, 3 long |
| [cpu-speed-thermal.md](cpu-speed-thermal.md) | CPU frequency, temperature sensors, thermal guard | Long-session rule from its stage 3; SPMI read for the last stage | Frequency and temperature snapshot; thermal guard | about 25 |
| [sleep.md](sleep.md) | CPU idle, screen blank, system suspend | Buttons plan (power key), battery plan (current reading) for later stages; a display driver that no plan owns | CPU idle states; wake table | 10 to 12 for the first task |
| [buttons-vibration-led.md](buttons-vibration-led.md) | Power and volume keys, alert slider, motor, RGB LED | Nothing unbuilt | SPMI PMIC access; TLMM GPIO input and interrupt path | about 21 |
| [sensors.md](sensors.md) | Accelerometer, gyroscope, magnetometer, proximity, light | Modem-link generalisation (#2035/#2020) from its stage 5 | Third remote processor (SLPI); FastRPC; two GLINK channels on one edge | about 19 |
| [cameras.md](cameras.md) | One raw still from the rear secondary camera; later the others and the flash | Nothing unbuilt (flash needs SPMI) | Camera clock and power profile | about 20 |
| [fingerprint.md](fingerprint.md) | Rear fingerprint sensor | Nothing | Nothing unless its probe is positive | 3 to 4 |
| [nfc.md](nfc.md) | NFC tag read | I2C bus service (battery plan); TLMM path (buttons plan) | Nothing | about 12 |
| [audio-earpiece-headphones.md](audio-earpiece-headphones.md) | Earpiece, headphone jack, plug detect | Speaker playback path (#2020); QRTR on the ADSP edge | SLIMbus; WCD934x codec | 21 to 28 |
| [microphones.md](microphones.md) | Built-in and headset microphones | Earpiece and headphones plan; the user's OK before every stage after the first | Nothing | up to 18 |
| [bluetooth-headset-mic.md](bluetooth-headset-mic.md) | A paired Bluetooth headset's microphone (HFP) | The ADSP capture path from microphones.md (its section 9) | The Audio Gateway, the classic link, and this phone's `bt-sco` route | 5 attended, 1 of them built |

## What can start now

No unbuilt dependency: buttons, vibration, LED; Bluetooth; cameras (first task); fingerprint
(feasibility only); USB device up to its stage 6. Every plan also has an Android reference stage
and a host-only stage that can start at once.

The buttons plan unblocks the most: battery (charger), CPU thermal (PMIC sensors), sleep (power
key), NFC (pins), camera flash. The USB plan helps every other plan by replacing camera reading
of the screen with text over SSH.

There is one phone. The plans together ask for roughly 250 boots, queued through gpuq machine
`oneplus6`. Stages that need a person present are marked "attended" in each plan and are batched.

## Findings that cross plans

- **The phone's stock overlay is kept locally.** `stock-input.dtb` is the base tree only; most
  board devices are in DTBO entry 5. A byte-identical copy is
  `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dtbo` (decompiled beside it),
  matched by SHA-256 in `results/oneplus-6/port-20261111/touch/ownership/geni-overlay-lineage-4.json`.
- **Fingerprint:** the plan recommends not attempting matching. Capture and matching run in a
  vendor program in the secure world; the plan schedules a short feasibility stage only.
- **Cellular:** no SIM is fitted. Mobile data needs the IPA hardware data path, the largest piece
  in that plan. Voice calls are left to a later plan.
- **Cameras:** the rear main camera uses C-PHY, which mainline Linux does not support on this
  chip, so the first camera is the rear secondary.
- **Microphones:** the rule "nothing opens, enables, biases or probes a microphone without the
  user's OK for that step" also binds other plans: headset plug classification (earpiece plan),
  the speaker's sense port (#2020), Bluetooth headset and call audio (`bluetooth-headset-mic.md`),
  and any USB audio function.
- **No proven thermal protection** exists under Dross beyond a session ending. The CPU plan's
  kernel guard should land before other plans run sessions longer than a minute.

## Work no plan owns

- A display driver (DSI and the display controller): panel off, brightness, and direct scanout.
  The sleep plan needs it for a real screen-off.
- A real-time clock (PM8998 RTC). The sleep plan names it as a wake source.
- Voice calls. The cellular plan lists what a later plan needs.
