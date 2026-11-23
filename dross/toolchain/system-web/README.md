# Oscar system information

From the repository root, start the native x86_64 guest with:

```sh
python3 dross/toolchain/system-web/run-vm.py
```

Open [the system page](http://127.0.0.1:8080/) or request
[the JSON representation](http://127.0.0.1:8080/api/system). The app reports
the target architecture, CPU count, physical RAM in bytes, and seconds since
guest boot. Measurements are sampled for each request. Use `--port PORT` to
select the host's loopback port. The app listens on port 8080 inside the VM.
Press Ctrl-C to stop the guest.

Run the HTTP checks and stop the guest automatically with:

```sh
python3 dross/toolchain/system-web/run-vm.py --check
```

To build just the ELF, run `python3 dross/toolchain/system-web/build.py`. The
build uses the Oscar Rust SDK and the repository's pinned native Mio, socket2,
and Tokio adapters. Axum serves HTTP/1 through Tokio's native TCP listener.
Use `build.py --test-host` to test the routes with a fixed data sample.
