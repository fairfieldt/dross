# dwc3d sources

Read for the hardware's behaviour; no code is copied.

| Source | Pin | Used for |
| --- | --- | --- |
| Linux v6.12 | `adc218676eef25575469234709c2d87185ca223a` | |
| `drivers/usb/dwc3/core.c`, `core.h`, `gadget.c`, `gadget.h` | | Core init order, soft reset, Run/Stop, register names and bits, ring layout (`dwc3_alloc_trb_pool`, one link TRB) |
| `drivers/usb/dwc3/ep0.c` | | Control stages; OUT data in whole packets (`__dwc3_ep0_do_control_data`) |
| `drivers/usb/dwc3/dwc3-qcom.c` | | `dwc3_qcom_select_utmi_clk`, `dwc3_qcom_vbus_override_enable` |
| `drivers/usb/gadget/function/f_acm.c` | | ACM descriptors and `acm_setup`'s three requests, default line coding |
| `drivers/usb/gadget/function/f_ecm.c` | | ECM descriptors and notifications |
| `drivers/phy/qualcomm/phy-qcom-qusb2.c` | | PHY init order, PLL_STATUS / CORE_READY_STATUS, no reference clock on SDM845 |
| `drivers/clk/qcom/gcc-sdm845.c`, `gdsc.c` | | Kernel profile 7 (`qcom_platform::usb`) |
| OnePlus kernel `android_kernel_oneplus_sdm845` | `1f584f0fefc7a67853f95b00880847a0d4302d1c` | |
| `drivers/usb/phy/phy-msm-qusb-v2.c` | | Stock `qusb_phy_init`: power down, init sequence, power up, 150 us, PLL check |
| `arch/arm64/boot/dts/qcom/enchilada.dtsi`, `enchilada-pvt-v2.1-overlay.dts` | | The OnePlus PHY tuning |
| Stock tree | `results/oneplus-6/port-20261111/wifi/rfsa-inputs/stock-input.dtb` | `ssusb@a600000`, `dwc3@a600000`, `qusb@88e2000` |
| Stock overlay | `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-09.dts:5185-5190` | The overlay's `qcom,qusb-phy-init-seq` |
| Stock fajita overlay | `results/oneplus-6t/firmware/extracted/11.1.2.2/dtbo/entry-21.dts:5296-5304` | The 6T's `qcom,qusb-phy-init-seq` |
| CDC 1.2, PSTN 1.2 | usb.org | Functional descriptors, line coding layout |
| macOS 27.0.1 driver match tables | `results/oneplus-6t/usb/macos-drivers.txt`; `AppleUSBACM.kext` Info.plist on Pinkerton | What macOS binds |
