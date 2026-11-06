# Unmatched power-button controller

An Uno R3 receives USB serial commands and drives ULN2003 input IN1 through
Uno D7. The output starts released. `PRESS` drives D7 high for 300 ms and
releases it using the Uno's own clock, independently of the host connection.
There is no sustained-on command. A new press while active returns ERR BUSY.

Initial bench wiring, with USB unplugged:

| Uno | ULN2003 board |
| --- | --- |
| 5V | Power + |
| GND | Power − |
| D7 | IN1 |

Keep the board's power jumper installed. The board is supplied with 5 V even
though its silkscreen says 5–12 V. Test its channel-A LED before connecting
the relay. Relay coil/contact wiring and the physical button connection
must be checked separately; a successful serial acknowledgement does not
verify those connections. Only the relay's isolated normally-open contacts
will connect to the Unmatched's power-button header, pins 6 and 8.

Protocol: 115200 8N1, newline-terminated ASCII. PING returns `DROSS-POWER 1`;
STATUS returns RELEASED or PRESSED; PRESS acknowledges activation, then sends
OK RELEASED after the timed release; RELEASE immediately releases the output.
Unknown/overlong commands do not activate it. Opening the USB serial port may
reset the Uno, which also releases its output. Never automatically retry a
press after losing its acknowledgement: the physical button might already
have been pressed.

From the repository root:

```sh
python3 dross/rv64/power.py --port /dev/cu.usbmodem201401 ping
python3 dross/rv64/power.py --port /dev/cu.usbmodem201401 status
python3 dross/rv64/power.py --port /dev/cu.usbmodem201401 press
```

The helper checks the firmware identity before issuing a command and keeps
the port open until the release acknowledgement. It does not control the
smart plug, infer whether the Unmatched is running, or retry a button press.

Build the sketch for `arduino:avr:uno`. Pinkerton's macOS 27 cannot execute the
Intel-only AVR/ctags/avrdude tools included in Arduino AVR 1.8.8. The bench
build used native Homebrew AVR GCC 9.5.0 and avrdude 8.3, plus Arduino's own
ctags 5.8-arduino11 built from source. Universal Ctags is not a compatible
replacement for Arduino's prototype generator. Native tool paths were passed
as build properties; the installed Arduino package was not modified.

Build and upload transcripts, the HEX image, and tool-source details are
archived in `results/rv64/power-controller-20261105/` outside Git.
