# Runs inside the desktop session (started by guest-in-session.ps1 through
# hidden.vbs). Runs C:\scrawl-vm\<script> with the job's arguments, records
# its output and exit code next to the job file.
param([string]$Job)
$jobs = 'C:\scrawl-vm\jobs'
$rc = 0
try {
    $spec = Get-Content "$jobs\$Job.json" -Raw | ConvertFrom-Json
    $script = Join-Path 'C:\scrawl-vm' ([IO.Path]::GetFileName($spec.script))
    $out = & $script -Spec $spec.args *>&1 | Out-String -Width 400
    $out | Set-Content "$jobs\$Job.out" -Encoding UTF8
} catch {
    ($_ | Out-String) | Add-Content "$jobs\$Job.out" -Encoding UTF8
    $rc = 1
}
"$rc" | Set-Content "$jobs\$Job.done" -Encoding ascii
exit $rc
