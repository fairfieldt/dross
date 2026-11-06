"""Private monitor transfers for per-boot DTB entropy. No persistent seed artifact."""
import os
from pathlib import Path
import subprocess
import tempfile
from fdt_entropy import MAX_DTB, with_seed


def tcl_path(path):
    value = str(Path(path).resolve())
    if any(c in value for c in '{}\\\r\n'):
        raise ValueError('private transfer path contains unsupported Tcl characters')
    return '{' + value + '}'


def private_transfer(config, action, debug, timeout=60):
    """Run through parked S7, suppress all subprocess output, resume on failure."""
    script = ('init; targets riscv.cpu0; halt; set failed [catch {' + action +
              '} message]; set resume_failed [catch {resume} resume_message]; '
              'if {$failed || $resume_failed} {error {private FDT transfer failed}}; shutdown')
    try:
        result = subprocess.run(['openocd', '-f', str(config), '-c', script],
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                timeout=timeout, check=False)
        if result.returncode != 0:
            raise RuntimeError('private FDT transfer failed')
    except BaseException as error:
        # Timeout/interrupt can stop OpenOCD before Tcl resumes the monitor.
        try:
            subprocess.run(['openocd', '-f', str(config), '-c',
                            'init; targets riscv.cpu0; resume; shutdown'],
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           timeout=30, check=False)
        except BaseException:
            pass
        debug.write(b'Private FDT transfer failed; monitor resume attempted.\n')
        debug.flush()
        if not isinstance(error, Exception):
            raise
        raise RuntimeError('private FDT transfer failed; monitor resume attempted') from None


def install_private_seed(config, size, debug):
    """Dump stock RAM DTB, inject fresh OS randomness, privately verify/upload.

    No seed value or seed-derived CRC/hash is logged. File/buffer erasure is best
    effort; Python/the host filesystem may retain temporary or immutable copies.
    """
    if not 40 <= size <= MAX_DTB:
        raise ValueError('invalid stock DTB size')
    original = seed = seeded = None
    with tempfile.TemporaryDirectory(prefix='dross-boot-fdt-') as temporary:
        directory = Path(temporary)
        os.chmod(directory, 0o700)
        plain, private = directory / 'stock.dtb', directory / 'seeded.dtb'
        try:
            os.close(os.open(plain, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600))
            private_transfer(config, 'dump_image ' + tcl_path(plain) + f' 0x88000000 {size}', debug)
            original = bytearray(plain.read_bytes())
            if len(original) != size:
                raise ValueError('short stock DTB dump')
            seed = bytearray(os.urandom(32))
            seeded = with_seed(original, seed)
            with os.fdopen(os.open(private, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), 'wb') as out:
                out.write(seeded)
            private_transfer(config, 'load_image ' + tcl_path(private) +
                             ' 0x88000000 bin; verify_image ' + tcl_path(private) +
                             ' 0x88000000 bin', debug)
        finally:
            for buffer in (original, seed, seeded):
                if buffer is not None:
                    buffer[:] = bytes(len(buffer))
            for path in (plain, private):
                try:
                    with path.open('r+b') as out:
                        left = path.stat().st_size
                        while left:
                            n = min(left, 65536)
                            out.write(bytes(n))
                            left -= n
                        out.flush()
                        os.fsync(out.fileno())
                except OSError:
                    pass
                try:
                    path.unlink()
                except FileNotFoundError:
                    pass
    debug.write(b'Fresh per-boot entropy installed in private RAM DTB.\n')
    debug.flush()
