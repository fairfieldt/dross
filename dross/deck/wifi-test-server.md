Run the Wi-Fi proof server in the user's Terminal:

```sh
python3 /Users/fairfieldt/dev/dross-deck/dross/deck/wifi-test-server.py
```

Leave Terminal open. Control-C stops the server and its owned proof client.
Startup runs no test and makes no Deck connection.

The fixed address is `http://ms.tdf.sh:8767` (tailnet bind100.101.45.117).
Root sends an empty `POST /run` only after the native proof image is ready.
A202 response identifies the job;409 means another job is active. No request
can select a command, target, client, output path or timeout.

- `GET /healthz`: validate the local frozen client; no Deck probe.
- `GET /status?job=ID`: job state and archive directory.
- `GET /result?job=ID`: bounded stdout/stderr and parsed client report.
- Omit `job` to inspect the latest job. IDs are generated32-character hex.

If a POST response is lost, inspect status before sending another POST.
Failed, interrupted and timed-out jobs are never automatically retried.

Each job executes a read-only copy of the SHA256-validated `2c28fec0…` client,
using the same Python executable as the Terminal server. Target192.168.0.94
and the report path are fixed. Jobs live under
`target/deck-wifi-terminal-proof/ID/`, with status, client copy, stdout/stderr,
report and client/server source hashes. Keep copies needed for long-term
archives: the service retains the latest8 jobs.

Runtime is bounded550s, followed by SIGINT/3s grace and kill if necessary.
Each log and retained report is bounded64KiB. The child inherits the wrapper's
exclusive lease, preventing another server from overlapping an orphaned proof.
No worker restart, privacy setting change, boot, SSH or camera operation occurs.

For a new checkout, prepare the pinned client from the tracked source before
starting the server. Startup verifies its exact hash and refuses a changed copy.

```sh
mkdir -p target/deck-wifi-host-client-diag-1
cp driver/wifi/scripts/pm-echo-client.py target/deck-wifi-host-client-diag-1/
```

CPU checks (fake children/local pipes; no TCP listener or Deck connection):

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s dross/deck -p test_wifi_test_server.py -v
```
