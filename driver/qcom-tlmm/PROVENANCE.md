# Source provenance

Pin pages, register offsets and field positions follow the OnePlus kernel "R11", commit
`1f584f0fefc7a67853f95b00880847a0d4302d1c`, under GPL-2.0-only:

- [`drivers/pinctrl/qcom/pinctrl-sdm845-v2.c`](https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/1f584f0fefc7a67853f95b00880847a0d4302d1c/drivers/pinctrl/qcom/pinctrl-sdm845-v2.c),
  SHA256 `c3fcc8d84c04a00c67e8c4ed6284275f0750824df1c0e9d680c5aa608fa6b324` (tiles, `PINGROUP`, rows 24, 52, 124, 126).
  The stock tree's TLMM node is `qcom,sdm845-pinctrl-v2` at `0x03400000`.
- [`drivers/pinctrl/qcom/pinctrl-msm.c`](https://github.com/OnePlusOSS/android_kernel_oneplus_sdm845/blob/1f584f0fefc7a67853f95b00880847a0d4302d1c/drivers/pinctrl/qcom/pinctrl-msm.c),
  SHA256 `a17131366821db3f16a17ab2e76f23d335776a78e2f094008e827059ad7a2bc9` (`msm_gpio_irq_set_type`, `msm_gpio_irq_ack`).

`tools/check-tlmm.py --v2 FILE --msm FILE` verifies both hashes and compares 40 facts with the C text.

Rows come from the stock `tri_state_key` and `gpio_keys/hallsensor_key` nodes (plan buttons-vibration-led.md 4.4).
GPIO 0-3 and 81-84 are secure-world pins (Linux master `sdm845-oneplus-common.dtsi` `gpio-reserved-ranges`) and
are never rows. GPIO 49, 50, 88, 99, 125 belong to `qcom_touch.rs`.


The active and suspend states of the three alert-slider pins select GPIO inputs with drive code zero
(2 mA) and bias code zero. The Enchilada project 17819 / hardware 22 overlay digest is
`0905d5482a86ccaf32e5dbf84edcc7522e3e5b8665b1da671f6ca2b4d0999dd5`.
The Dross physical inventory found all three CTL words at `0x1` on entry.
See `results/kernel-boundary-hardware-20261123/oneplus6/pmic-usb2-inventory/physical-1/trial.console.log`.
