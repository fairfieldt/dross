#!/usr/bin/env python3
"""Host USB control tool for Fossil Gen 6 (hoki) running Dross (`hoki-usbd`, 1209:0006).

Talks to the watch's ChipIdea CI13XXX EP0 control interface over libusb-1.0 so
the host can verify Dross USB liveness (`--ping`) and reboot the watch cleanly
back into `lk2nd` fastboot (`--reboot`) or stock fastboot (`--stock-fastboot`)
without manual button presses.
"""
import argparse
import ctypes
import ctypes.util
import shutil
import subprocess
import sys
import time
from pathlib import Path

USB_VID = 0x1209
USB_PID = 0x0006
DEFAULT_SERIAL = 'K6F1V42203B2365'

REQ_PING = 0x01
REQ_INFO = 0x02
REQ_LOG_INFO = 0x04
REQ_LOG_READ = 0x05
REQ_REBOOT_LK2ND = 0x52  # 'R'
REQ_REBOOT_STOCK = 0x42  # 'B'

LIBUSB_SUCCESS = 0
LIBUSB_ERROR_NO_DEVICE = -4
LIBUSB_ERROR_PIPE = -9
LIBUSB_ERROR_IO = -1


class DeviceDescriptor(ctypes.Structure):
    _fields_ = [
        ('bLength', ctypes.c_uint8),
        ('bDescriptorType', ctypes.c_uint8),
        ('bcdUSB', ctypes.c_uint16),
        ('bDeviceClass', ctypes.c_uint8),
        ('bDeviceSubClass', ctypes.c_uint8),
        ('bDeviceProtocol', ctypes.c_uint8),
        ('bMaxPacketSize0', ctypes.c_uint8),
        ('idVendor', ctypes.c_uint16),
        ('idProduct', ctypes.c_uint16),
        ('bcdDevice', ctypes.c_uint16),
        ('iManufacturer', ctypes.c_uint8),
        ('iProduct', ctypes.c_uint8),
        ('iSerialNumber', ctypes.c_uint8),
        ('bNumConfigurations', ctypes.c_uint8),
    ]


def _load_libusb():
    candidates = [
        '/opt/homebrew/lib/libusb-1.0.dylib',
        '/usr/local/lib/libusb-1.0.dylib',
        ctypes.util.find_library('usb-1.0'),
        'libusb-1.0.so.0',
        'libusb-1.0.dylib',
    ]
    lib = None
    for cand in candidates:
        if not cand:
            continue
        if cand.startswith('/') and not Path(cand).exists():
            continue
        try:
            lib = ctypes.CDLL(cand)
            break
        except OSError:
            continue
    if lib is None:
        raise RuntimeError('libusb-1.0 not found (install via `brew install libusb` or `apt install libusb-1.0-0`)')

    lib.libusb_init.argtypes = [ctypes.POINTER(ctypes.c_void_p)]
    lib.libusb_init.restype = ctypes.c_int
    lib.libusb_exit.argtypes = [ctypes.c_void_p]
    lib.libusb_exit.restype = None
    lib.libusb_get_device_list.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))]
    lib.libusb_get_device_list.restype = ctypes.c_ssize_t
    lib.libusb_free_device_list.argtypes = [ctypes.POINTER(ctypes.c_void_p), ctypes.c_int]
    lib.libusb_free_device_list.restype = None
    lib.libusb_get_device_descriptor.argtypes = [ctypes.c_void_p, ctypes.POINTER(DeviceDescriptor)]
    lib.libusb_get_device_descriptor.restype = ctypes.c_int
    lib.libusb_open.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
    lib.libusb_open.restype = ctypes.c_int
    lib.libusb_close.argtypes = [ctypes.c_void_p]
    lib.libusb_close.restype = None
    lib.libusb_get_string_descriptor_ascii.argtypes = [
        ctypes.c_void_p, ctypes.c_uint8, ctypes.c_char_p, ctypes.c_int
    ]
    lib.libusb_get_string_descriptor_ascii.restype = ctypes.c_int
    lib.libusb_control_transfer.argtypes = [
        ctypes.c_void_p,
        ctypes.c_uint8,
        ctypes.c_uint8,
        ctypes.c_uint16,
        ctypes.c_uint16,
        ctypes.c_char_p,
        ctypes.c_uint16,
        ctypes.c_uint,
    ]
    lib.libusb_control_transfer.restype = ctypes.c_int
    return lib


class HokiUsb:
    """Context manager for talking to a single Fossil Gen 6 running `hoki-usbd`."""

    def __init__(self, serial: str = DEFAULT_SERIAL):
        self.serial = serial
        self.lib = _load_libusb()
        self.ctx = ctypes.c_void_p()
        self.handle = ctypes.c_void_p()

    def __enter__(self):
        rc = self.lib.libusb_init(ctypes.byref(self.ctx))
        if rc != LIBUSB_SUCCESS:
            raise RuntimeError(f'libusb_init failed: {rc}')
        devs = ctypes.POINTER(ctypes.c_void_p)()
        count = self.lib.libusb_get_device_list(self.ctx, ctypes.byref(devs))
        if count < 0:
            self.lib.libusb_exit(self.ctx)
            raise RuntimeError(f'libusb_get_device_list failed: {count}')
        try:
            for i in range(count):
                dev = devs[i]
                desc = DeviceDescriptor()
                if self.lib.libusb_get_device_descriptor(dev, ctypes.byref(desc)) != LIBUSB_SUCCESS:
                    continue
                if desc.idVendor != USB_VID or desc.idProduct != USB_PID:
                    continue
                h = ctypes.c_void_p()
                if self.lib.libusb_open(dev, ctypes.byref(h)) != LIBUSB_SUCCESS:
                    continue
                if self.serial and desc.iSerialNumber:
                    buf = ctypes.create_string_buffer(64)
                    n = self.lib.libusb_get_string_descriptor_ascii(h, desc.iSerialNumber, buf, 64)
                    got = buf.raw[:max(0, n)].decode('ascii', errors='replace')
                    if got != self.serial:
                        self.lib.libusb_close(h)
                        continue
                self.handle = h
                break
        finally:
            self.lib.libusb_free_device_list(devs, 1)
        if not self.handle:
            self.lib.libusb_exit(self.ctx)
            self.ctx = ctypes.c_void_p()
            raise FileNotFoundError(f'Hoki Dross USB device {USB_VID:04x}:{USB_PID:04x} ({self.serial}) not found')
        return self

    def __exit__(self, *_exc):
        if self.handle:
            self.lib.libusb_close(self.handle)
            self.handle = ctypes.c_void_p()
        if self.ctx:
            self.lib.libusb_exit(self.ctx)
            self.ctx = ctypes.c_void_p()

    def ctrl_in(self, req: int, length: int = 64, timeout_ms: int = 2000, wvalue: int = 0, windex: int = 0) -> bytes:
        buf = ctypes.create_string_buffer(length)
        n = self.lib.libusb_control_transfer(self.handle, 0xC0, req, wvalue, windex, buf, length, timeout_ms)
        if n < 0:
            raise OSError(f'libusb_control_transfer IN req={req:#x} failed: {n}')
        return buf.raw[:n]

    def ctrl_out(self, req: int, timeout_ms: int = 2000) -> None:
        rc = self.lib.libusb_control_transfer(self.handle, 0x40, req, 0, 0, None, 0, timeout_ms)
        # Device may immediately detach/reset right after ACK on reboot requests.
        if rc < 0 and rc not in (LIBUSB_ERROR_NO_DEVICE, LIBUSB_ERROR_PIPE, LIBUSB_ERROR_IO):
            raise OSError(f'libusb_control_transfer OUT req={req:#x} failed: {rc}')


def is_dross_usb_present(serial: str = DEFAULT_SERIAL) -> bool:
    try:
        with HokiUsb(serial):
            return True
    except (FileNotFoundError, RuntimeError):
        return False


def ping(serial: str = DEFAULT_SERIAL, timeout_s: float = 0.0) -> str:
    deadline = time.monotonic() + timeout_s
    while True:
        try:
            with HokiUsb(serial) as dev:
                data = dev.ctrl_in(REQ_PING, 32)
                return data.rstrip(b'\x00').decode('ascii', errors='replace')
        except (FileNotFoundError, OSError):
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.25)


def wait_for_fastboot(serial: str = DEFAULT_SERIAL, wait_s: float = 25.0) -> bool:
    fb = shutil.which('fastboot') or '/opt/homebrew/bin/fastboot'
    deadline = time.monotonic() + wait_s
    while time.monotonic() < deadline:
        out = subprocess.check_output([fb, 'devices'], text=True)
        if serial in out:
            return True
        time.sleep(0.5)
    return False


def reboot_to_lk2nd(serial: str = DEFAULT_SERIAL, wait_s: float = 25.0) -> bool:
    with HokiUsb(serial) as dev:
        dev.ctrl_out(REQ_REBOOT_LK2ND)
    if wait_s <= 0:
        return True
    return wait_for_fastboot(serial, wait_s)


def reboot_to_stock(serial: str = DEFAULT_SERIAL, wait_s: float = 25.0) -> bool:
    with HokiUsb(serial) as dev:
        dev.ctrl_out(REQ_REBOOT_STOCK)
    if wait_s <= 0:
        return True
    return wait_for_fastboot(serial, wait_s)


def read_live_log(serial: str = DEFAULT_SERIAL, tail_bytes: int = 0) -> str:
    import struct
    with HokiUsb(serial) as dev:
        meta = dev.ctrl_in(REQ_LOG_INFO, 12)
        if len(meta) < 12:
            return ''
        _start, size, _cap = struct.unpack('<III', meta[:12])
        if size == 0:
            return ''
        off = max(0, size - tail_bytes) if tail_bytes > 0 else 0
        chunks = []
        while off < size:
            want = min(64, size - off)
            part = dev.ctrl_in(REQ_LOG_READ, want, wvalue=off & 0xFFFF, windex=(off >> 16) & 0xFFFF)
            if not part:
                break
            chunks.append(part)
            off += len(part)
        return b''.join(chunks).decode('utf-8', errors='replace')


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--serial', default=DEFAULT_SERIAL, help='Fossil Gen 6 USB serial number')
    parser.add_argument('--wait', type=float, default=25.0, help='seconds to wait for device/fastboot')
    parser.add_argument('--tail', type=int, default=0, help='with --log, read only the last N bytes')
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument('--ping', action='store_true', help='verify Dross hoki-usbd answers over USB')
    group.add_argument('--info', action='store_true', help='query hoki-usbd info string')
    group.add_argument('--log', action='store_true', help='read live Dross console log over USB without rebooting')
    group.add_argument('--reboot', action='store_true', help='reboot watch cleanly into lk2nd fastboot')
    group.add_argument('--stock-fastboot', action='store_true', help='reboot watch into stock fastboot')
    args = parser.parse_args()

    if args.ping:
        reply = ping(args.serial, timeout_s=args.wait)
        print(f'PASS: {args.serial} answered {reply!r}')
        return 0 if reply == 'HOKI-DROSS-USB1' else 1
    if args.info:
        with HokiUsb(args.serial) as dev:
            print(dev.ctrl_in(REQ_INFO, 64).decode('ascii', errors='replace').strip())
        return 0
    if args.log:
        sys.stdout.write(read_live_log(args.serial, tail_bytes=args.tail))
        return 0
    if args.reboot:
        ok = reboot_to_lk2nd(args.serial, wait_s=args.wait)
        if ok:
            print(f'PASS: {args.serial} rebooted cleanly over USB into lk2nd fastboot')
            return 0
        print(f'FAIL: {args.serial} did not appear in fastboot within {args.wait}s', file=sys.stderr)
        return 1
    if args.stock_fastboot:
        ok = reboot_to_stock(args.serial, wait_s=args.wait)
        if ok:
            print(f'PASS: {args.serial} rebooted cleanly over USB into stock fastboot')
            return 0
        print(f'FAIL: {args.serial} did not appear in fastboot within {args.wait}s', file=sys.stderr)
        return 1
    return 2


if __name__ == '__main__':
    sys.exit(main())
