# RAM filesystem: sparse-file growth hits the 8 MiB limit

Status: follow-up to file on Forgejo.

The in-memory filesystem rejects mutable-file growth beyond 8 MiB even when the file would contain only a few bytes of actual data. This prevents sparse-file workloads such as CPython's 2 GiB seek/write probe.

Reproducer (run on the RAM root, without fsd):

```python
import os
fd = os.open('/tmp/sparse-limit', os.O_CREAT | os.O_TRUNC | os.O_RDWR, 0o600)
os.lseek(fd, 1 << 31, os.SEEK_SET)
os.write(fd, b'tail')
```

Observed on both x86_64 and RV64, using the same source with 4 CPUs and 2 GiB RAM:

- `lseek` succeeds.
- The 4-byte write fails with `ENOSPC` (errno 28).
- File size remains zero; a subsequent small write at offset zero succeeds.
- The same CPython probe passed on the ext4-backed x86 test root.

Imported read-only boot files can be larger; this reproducer concerns mutable RAM files. The growth limit is `MAX_FILE = 8 << 20` in `dross/user/unixd/src/compat/linux/unix/vfs.rs`. This is a shared RAM-backend limit, not an RV64 Linux ABI regression. The RV64 CPython functional probe currently passes 44/45 checks, with this sparse-file check the only failure.

Follow-up: support large logical sparse files with bounded/accounted physical backing, or explicitly document and test the RAM backend's size restriction. Keep real allocation quotas and ENOSPC recovery checks; raising a quota alone does not provide sparse-file behavior.

Retained evidence: `results/ram-sparse-backends-20261105/comparison.json`, x86 and RV64 serial logs and input hashes. The standalone reproducer is `dross/linux/ram-sparse-test.c` on the `unix-rv64` integration branch. Reproducer SHA-256: `f7a32c36d9e4537f8c9e5fadfaf490971505af2f605bcc948e05fa7324352f2c`.
