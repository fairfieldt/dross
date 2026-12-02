# Runs over ssh. Executes C:\scrawl-vm\<script> inside lab's signed-in desktop
# session (where GUI programs must run) and prints what it printed.
#
# A one-shot scheduled task with an Interactive principal runs wscript, which
# starts PowerShell with no window at all (a hidden console would still take
# focus from the app under test). The job's arguments travel in a JSON file.
param([string]$a)
$ErrorActionPreference = 'Stop'
$p = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($a)) | ConvertFrom-Json
$root = 'C:\scrawl-vm'
$jobs = Join-Path $root 'jobs'
New-Item -ItemType Directory $jobs -Force | Out-Null

$user = "$env:COMPUTERNAME\lab"
$shell = Get-Process explorer -IncludeUserName -ErrorAction SilentlyContinue |
    Where-Object { $_.UserName -eq $user -and $_.SessionId -ne 0 }
if (!$shell) { throw "lab has no signed-in desktop session (no explorer.exe); try vm.sh stop then vm.sh start" }

if (!(Test-Path "$root\hidden.vbs")) {
    @'
' Runs session-job.ps1 for one job without creating a window.
Set sh = CreateObject("WScript.Shell")
rc = sh.Run("powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File ""C:\scrawl-vm\session-job.ps1"" -Job """ & WScript.Arguments(0) & """", 0, True)
WScript.Quit rc
'@ | Set-Content "$root\hidden.vbs" -Encoding ascii
}

$id = [guid]::NewGuid().ToString('N').Substring(0, 12)
$job = Join-Path $jobs "$id.json"
@{ script = $p.script; args = $p.args } | ConvertTo-Json -Depth 6 | Set-Content $job -Encoding UTF8

$task = "scrawl-vm-$id"
$action = New-ScheduledTaskAction -Execute 'C:\Windows\System32\wscript.exe' -Argument "//B //NoLogo C:\scrawl-vm\hidden.vbs $id"
$principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances Parallel
Register-ScheduledTask -TaskName $task -Action $action -Principal $principal -Settings $settings -Force | Out-Null
try {
    Start-ScheduledTask -TaskName $task
    $timeout = if ($p.timeout) { [int]$p.timeout } else { 300 }
    $deadline = (Get-Date).AddSeconds($timeout)
    while (!(Test-Path "$jobs\$id.done") -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 200 }
    if (!(Test-Path "$jobs\$id.done")) { throw "session job $id did not finish within $timeout s" }
    if (Test-Path "$jobs\$id.out") { Get-Content "$jobs\$id.out" -Raw | Write-Output }
    $rc = [int](Get-Content "$jobs\$id.done" -Raw)
} finally {
    Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue
    Remove-Item "$jobs\$id.*" -Force -ErrorAction SilentlyContinue
}
exit $rc
