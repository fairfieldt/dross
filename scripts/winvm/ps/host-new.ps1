# Runs on the Hyper-V host as an administrator. Makes a VM from the newest dev
# template (or version N) and waits until it is ready: renamed, own ssh host
# keys, the caller's ssh keys, lab signed in at the desktop. About 2 minutes.
# Args (base64 JSON): name, cpus, memoryGB, pubkeys (array), version (optional).
param([string]$a)
$p = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($a)) | ConvertFrom-Json
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$Name = $p.name
if ($Name -notmatch '^[a-zA-Z][a-zA-Z0-9-]{0,39}$') { throw "bad VM name '$Name': letters, digits and -, starting with a letter" }
if (Get-VM -Name $Name -ErrorAction SilentlyContinue) { throw "VM already exists: $Name" }
$root = 'C:\VMs\WindowsDev'
$templates = Get-ChildItem $root -Filter 'windows11-dev-v*.vhdx' | ForEach-Object {
    [pscustomobject]@{ path = $_.FullName; version = [int]($_.BaseName -replace '.*-v', '') } } | Sort-Object version
if ($p.version) { $t = $templates | Where-Object version -eq ([int]$p.version) } else { $t = $templates | Select-Object -Last 1 }
if (!$t) { throw "no dev template in $root (see scripts/winvm/README.md, 'Templates')" }
$info = Get-Content ($t.path -replace '\.vhdx$', '.json') -Raw | ConvertFrom-Json
$memoryGB = [int]$p.memoryGB
$freeGB = [math]::Floor((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB)
if ($freeGB -lt $memoryGB + 8) { throw "red has $freeGB GB free; a $memoryGB GB VM needs $($memoryGB + 8). List VMs with 'winvm list' and remove yours that are done." }

$dir = Join-Path 'C:\VMs' $Name
if (Test-Path $dir) { throw "Directory already exists: $dir" }
New-Item -ItemType Directory $dir | Out-Null
$disk = Join-Path $dir 'windows11.vhdx'
New-VHD -Path $disk -ParentPath $t.path -Differencing | Out-Null
New-VM -Name $Name -Generation 2 -MemoryStartupBytes ([int64]$memoryGB * 1GB) -VHDPath $disk -Path $dir -SwitchName 'Default Switch' | Out-Null
Set-VM -Name $Name -Notes "winvm template=v$($t.version) created=$((Get-Date).ToString('s')) by=$($p.by)" `
    -AutomaticStartAction Nothing -AutomaticStopAction ShutDown -AutomaticCheckpointsEnabled $false -CheckpointType Disabled
Set-VMMemory -VMName $Name -DynamicMemoryEnabled $false
Set-VMProcessor -VMName $Name -Count ([int]$p.cpus)
Set-VMKeyProtector -VMName $Name -NewLocalKeyProtector
Enable-VMTPM -VMName $Name
Set-VMFirmware -VMName $Name -EnableSecureBoot Off -SecureBootTemplate MicrosoftWindows -FirstBootDevice (Get-VMHardDiskDrive -VMName $Name)
Set-VMVideo -VMName $Name -HorizontalResolution 1920 -VerticalResolution 1080 -ResolutionType Single
Start-VM -Name $Name
Write-Host "started $Name from template v$($t.version)"

$cred = New-Object PSCredential($info.user, (ConvertTo-SecureString $info.password -AsPlainText -Force))
function Connect([int]$minutes) {
    $deadline = (Get-Date).AddMinutes($minutes)
    while ((Get-Date) -lt $deadline) {
        try { return New-PSSession -VMName $Name -Credential $cred -ErrorAction Stop } catch { Start-Sleep -Seconds 3 }
    }
    throw "PowerShell Direct to $Name did not connect within $minutes minutes"
}
$s = Connect 5
$computer = ($Name -replace '[^a-zA-Z0-9-]', '').ToUpper()
if ($computer.Length -gt 15) { $computer = $computer.Substring(0, 15) }
try {
    Invoke-Command -Session $s -ArgumentList $computer, @($p.pubkeys) -ScriptBlock {
        param($computer, $pubkeys)
        $ErrorActionPreference = 'Stop'
        $ssh = 'C:\ProgramData\ssh'
        & 'C:\Windows\System32\OpenSSH\ssh-keygen.exe' -A | Out-Null
        if (!(Test-Path "$ssh\ssh_host_ed25519_key")) { throw 'ssh-keygen -A made no host keys' }
        Set-Content "$ssh\administrators_authorized_keys" -Value $pubkeys -Encoding ascii
        & icacls.exe "$ssh\administrators_authorized_keys" /inheritance:r /grant:r 'Administrators:F' 'SYSTEM:F' | Out-Null
        Set-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon' DefaultDomainName $computer
        if ($env:COMPUTERNAME -ne $computer) { Rename-Computer -NewName $computer -Force -WarningAction SilentlyContinue }
    }
} finally { Remove-PSSession $s }
# A guest reboot, not Restart-VM's default hard reset, which loses what was just written.
Restart-VM -Name $Name -Type Reboot -Force -Wait -For Heartbeat
$s = Connect 5
try {
    $deadline = (Get-Date).AddMinutes(4)
    do {
        $r = Invoke-Command -Session $s -ScriptBlock {
            $shell = Get-Process explorer -IncludeUserName -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -ne 0 -and $_.UserName -like '*\lab' }
            [pscustomobject]@{ computer = $env:COMPUTERNAME; desktop = [bool]$shell; sshd = (Get-Service sshd).Status.ToString() }
        }
        if ($r.desktop -and $r.sshd -eq 'Running') { break }
        Start-Sleep -Seconds 3
    } while ((Get-Date) -lt $deadline)
} finally { Remove-PSSession $s }
if (!$r.desktop) { throw "$Name booted but lab is not signed in at the desktop after 4 minutes" }
$ip = $null
$deadline = (Get-Date).AddMinutes(2)
while (!$ip -and (Get-Date) -lt $deadline) {
    $ip = (Get-VMNetworkAdapter -VMName $Name).IPAddresses | Where-Object { $_ -match '^\d+\.\d+\.\d+\.\d+$' -and $_ -notlike '169.254.*' } | Select-Object -First 1
    if (!$ip) { Start-Sleep -Seconds 2 }
}
"ready $Name computer=$($r.computer) ip=$ip"
