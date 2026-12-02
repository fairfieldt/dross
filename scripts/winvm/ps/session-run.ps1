# In the desktop session: start a program, its stdout/stderr going to a log.
# Spec: exe, args (list), cwd, log (path), wait (seconds to wait for exit; 0
# returns once started), env (object of extra variables).
param($Spec)
$ErrorActionPreference = 'Stop'
function Quote([string]$s) {
    if ($s -ne '' -and $s -notmatch '[\s"]') { return $s }
    $q = '"'; $bs = 0
    foreach ($c in $s.ToCharArray()) {
        if ($c -eq '\') { $bs++; continue }
        if ($c -eq '"') { $q += ('\' * (2 * $bs + 1)) + '"' } else { $q += ('\' * $bs) + $c }
        $bs = 0
    }
    return $q + ('\' * (2 * $bs)) + '"'
}
$exe = $Spec.exe
$line = (@($exe) + @($Spec.args | Where-Object { $_ -ne $null })) | ForEach-Object { Quote $_ }
# cmd /s strips only the quotes added around the whole command below, so the
# program and its arguments stay separate words.
$line = $line -join ' '
$log = if ($Spec.log) { $Spec.log } else { 'C:\winvm\out\' + [IO.Path]::GetFileNameWithoutExtension($exe) + '.log' }
$psi = New-Object Diagnostics.ProcessStartInfo
$psi.FileName = "$env:windir\System32\cmd.exe"
# cmd keeps its console hidden; the program's output goes to the log.
$psi.Arguments = "/d /s /c `"$line > `"$log`" 2>&1`""
$psi.UseShellExecute = $false
$psi.CreateNoWindow = $true
$psi.WorkingDirectory = if ($Spec.cwd) { $Spec.cwd } else { Split-Path -Parent $exe }
if ($Spec.env) { foreach ($e in $Spec.env.PSObject.Properties) { $psi.EnvironmentVariables[$e.Name] = [string]$e.Value } }
$cmd = [Diagnostics.Process]::Start($psi)
$child = $null
for ($i = 0; $i -lt 50 -and !$child; $i++) {
    $child = Get-CimInstance Win32_Process -Filter "ParentProcessId=$($cmd.Id)" | Where-Object Name -ne 'conhost.exe' | Select-Object -First 1
    if (!$child) {
        if ($cmd.HasExited) { break }
        Start-Sleep -Milliseconds 100
    }
}
"cmdline=$line"
"log=$log"
if ($child) { "pid=$($child.ProcessId)" } else { "pid=" }
$wait = [int]$Spec.wait
if ($wait -gt 0) {
    if ($cmd.WaitForExit($wait * 1000)) { "exit=$($cmd.ExitCode)" } else { "exit=running" }
} elseif ($cmd.HasExited) {
    "exit=$($cmd.ExitCode)"
}
