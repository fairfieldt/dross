# Over ssh: sign lab out of the desktop and wait until auto-logon (with
# ForceAutoLogon) has signed back in and Explorer is up again.
param([string]$a)
$ErrorActionPreference = 'Stop'
$user = "$env:COMPUTERNAME\lab"
function Shell { Get-Process explorer -IncludeUserName -ErrorAction SilentlyContinue | Where-Object { $_.UserName -eq $user -and $_.SessionId -ne 0 } | Select-Object -First 1 }
$old = Shell
if ($old) {
    & logoff.exe $old.SessionId
    $deadline = (Get-Date).AddSeconds(60)
    while ((Get-Process -Id $old.Id -ErrorAction SilentlyContinue) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
}
$deadline = (Get-Date).AddMinutes(3)
do { Start-Sleep -Seconds 2; $new = Shell } while (!$new -and (Get-Date) -lt $deadline)
if (!$new) { throw 'lab did not sign back in within 3 minutes' }
# Let the shell finish starting before anything is launched into it.
Start-Sleep -Seconds 8
"signed in again: session $($new.SessionId)"
