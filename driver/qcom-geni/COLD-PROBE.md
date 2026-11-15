# Starting the OnePlus touchscreen

The touchscreen (a Synaptics S3706B on GENI I2C12 at 0x20, both the OnePlus 6 and 6T) is driven from userland by
`qcom-touchd` (dross/user/qcom-touchd), an init `service` (dross/DRIVER-RESTART.md). Every run starts the sensor from
reset, so a run can follow a stop or a crash as often as init starts one; nothing here is once per boot.

## What the kernel gives it

Mechanism only (dross/kernel/src/platform/aarch64/qcom_touch_power.rs), published when the handed tree has the stock
wiring (the I2C12 node and its one Synaptics child, its pins, supplies and pin states, and no field the plan doesn't
know; the 6T's two extra markers are accepted):

- `resource/qcom-touch-power`, power profile 4: MX, CX and XO, the five QUP buses, GPLL0 and the QUP wrapper 1 and SE12
  clock votes (`TouchPower::hold_controller`), then BOB 3.6 V and LDO28 3.008 V, the sensor's AVDD
  (`hold_analog_supply`). Before any vote it checks that SE12's DFS bank 0 is the 19.2 MHz crystal. It writes no pin,
  rate or serial-engine register, and takes no borrow of the probe watchdog (its own 5 s deadline bounds it). The
  lease follows its grant: a new run takes it over once the last holder has stopped or died, with the power as it was.
- `resource/qcom-touch-se`: I2C12's registers, mappable (read or write) only by the lease's holder, since a read with
  the clocks off can hang the bus.
- `resource/qcom-touch-irq`: the attention pin's interrupt. The kernel holds the TLMM summary interrupt (INTID 240) as
  a cascade (qcom_tlmm_irq.rs) and delivers pin 125 through IRQ_BIND: on at bind, off from a fire until the ack, off at
  the last close. phone-buttonsd's bind of 240 still gets its slider pins.
- `hardware/qcom-tlmm-gpio49`, `50`, `88`, `99`, `125`: the bus pins, VIO enable, reset and attention, one TLMM page
  each, read and write. The v2 pinctrl table (the handed tree's compatible) puts 49, 50 and 99 in NORTH and 88 and 125
  in EAST; `tools/check-platform.py` checks the pages against it.

## The sequence

The R11 GPIO and Synaptics source's order, as the kernel's cold probe first ran it on both phones (evidence:
`results/oneplus-6/port-20261111/touch/` in the primary checkout), with VIO also taken low first so a restart starts
from the same reset (`qcom_touchd::pins`):

1. Refuse, before writing, a pin with its TLMM interrupt or direct connection on (INTR_CFG bits 0 and 8: the summary
   interrupt is phone-buttonsd's), a bus pin driven as an output, or a sensor pin given another function.
2. GPIO49 and 50 to `qup12`, 2 mA, no pull. Reset 99 low, then VIO 88 low (output latch before output enable).
3. Take the power lease.
4. Recover the engine from whatever the last owner left (`i2c::reset_engine`: abort a command still active, drain,
   require it idle), and FIFO mode.
5. Wait 10 ms; VIO high; 10 ms; reset high 10 ms, low 10 ms, high. Reset and attention 125 to the active state (16 mA,
   pull-up; reset stays an output, attention an input). Wait 100 ms and read every pin back.
6. Attach the controller (400 kHz from 19.2 MHz), then `rmi4::discovery::identify`: page 0, at most four PDT entries,
   F01 status and the product at QueryBase+11. Only the page select and read pointers are written.
7. F12 discovery, F01 configuration with its seed frame (DISCOVERY.md, REPORTING.md).
8. The attention trigger, level low to the application processor (`pins::arm_attention`, as R11 msm_gpio_irq_set_type
   sets it), then bind the interrupt. Each interrupt: one report read (which clears the sensor's interrupt status),
   the frame to the seat, the ack. A wait with no interrupt reads once a second, so a lost interrupt can't stall
   touch. Transfers themselves poll the engine's status (a few ms at 400 kHz).

Stopping (init's stop request) quiesces the engine (`i2c::quiesce`: no interrupt enables, no route to the GIC), holds
the sensor in reset with VIO off, cancels any contacts still down on the seat and releases the interrupt. A crash
leaves the same to the next run, whose first steps are the same either way.

A sensor that is not the S3706B or a layout the reporting doesn't know is reported once, and the run idles until it is
stopped rather than starting again every five seconds. A wire fault ends the run; init starts the next.

## Tests

`cargo test` in dross/user/qcom-touchd runs the driver against a TLMM model, an S3706B on a fake bus and a GENI engine
model carrying it: the pin order, refusals before any write, a run after a stop and after a crash mid-transfer, the
seat's cancel and snapshot rules. `cargo test` here covers the I2C engine, identity, discovery and reporting.
driver/qcom-tlmm/tests/cascade.rs runs the kernel's TLMM cascade on a modelled TLMM and GIC line.
dross/user/qcom-platform/tools/check-kernel-power.py runs the kernel's profile 4 (touch, touch-not-cxo,
touch-restart) against modeled MMIO; dross/phone/test_touch_grants.py checks the phone image's line against the kernel's
grants. None of these is a run on a phone.

## On a phone

- dross/phone/windowcheck runs the driver under a finite check: it gives qcom-touchd its grants, a seat it relays and
  a stop channel, then stops it and requires exit 0 with no contact left down (its README says how to build it).
- dross/phone/touch_latency.py reads touch latency off a running phone's kernel log: windowd's report-to-seat lines
  (the same code on main, branch phone/touch-latency-windowd, for the kernel path) and qcom-touchd's wake-to-seat lines.
