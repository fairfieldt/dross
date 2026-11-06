#!/usr/bin/env python3
"""Control the Uno relay firmware over USB. A press lasts 300 ms locally."""
import argparse
import fcntl
import os
import select
import termios
import time


class Controller:
    def __init__(self, port):
        self.fd = os.open(port, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        self.pending = b""
        try:
            fcntl.ioctl(self.fd, termios.TIOCEXCL)
            attrs = termios.tcgetattr(self.fd)
            attrs[0] = attrs[1] = attrs[3] = 0
            attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
            attrs[4] = attrs[5] = termios.B115200
            attrs[6][termios.VMIN] = attrs[6][termios.VTIME] = 0
            termios.tcsetattr(self.fd, termios.TCSANOW, attrs)
            # Opening an Uno's port can reset it through DTR. Let its bootloader
            # finish before handshake; closing happens only after release ACK.
            time.sleep(2)
            self.command("PING", "DROSS-POWER 1")
        except BaseException:
            os.close(self.fd)
            raise

    def close(self):
        os.close(self.fd)

    def command(self, text, expected):
        data = (text + "\n").encode("ascii")
        while data:
            if not select.select([], [self.fd], [], 2)[1]:
                raise TimeoutError("controller write")
            try:
                data = data[os.write(self.fd, data):]
            except BlockingIOError:
                pass
        end = time.monotonic() + 3
        while time.monotonic() < end:
            while b"\n" in self.pending:
                line, _, self.pending = self.pending.partition(b"\n")
                line = line.strip().decode("ascii", errors="replace")
                if line.startswith("ERR "):
                    raise RuntimeError(line)
                if line == expected:
                    return line
                if expected is None and line in ("PRESSED", "RELEASED"):
                    return line
            if select.select([self.fd], [], [], .1)[0]:
                self.pending += os.read(self.fd, 1024)
                if len(self.pending) > 4096:
                    raise RuntimeError("unexpected controller response")
        raise TimeoutError(f"controller did not acknowledge {text}")

    def press(self):
        # Wait for the locally timed release, not merely the command receipt.
        self.command("PRESS", "OK RELEASED")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", required=True)
    parser.add_argument("command", choices=["ping", "status", "press", "release"])
    args = parser.parse_args()
    controller = Controller(args.port)
    try:
        if args.command == "press":
            controller.press()
            print("Pressed and released.")
        elif args.command == "release":
            print(controller.command("RELEASE", "OK RELEASED"))
        elif args.command == "status":
            print(controller.command("STATUS", None))
        else:
            print("Controller connected.")
    finally:
        controller.close()


if __name__ == "__main__":
    main()
