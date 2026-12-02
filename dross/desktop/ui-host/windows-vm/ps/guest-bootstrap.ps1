# Runs inside the guest as lab through PowerShell Direct (see host-bootstrap).
# Installs and opens OpenSSH Server for one key, sets permanent auto-logon,
# and stops the desktop from sleeping or locking.
param([string]$PubKey, [string]$Password)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

# End the template's first-boot loop (it restarts the VM every few minutes
# while its own auto-logon fails) and mark the clone ready.
foreach ($t in 'Lab-clone-bootstrap', 'Lab-first-boot') {
    if (Get-ScheduledTask -TaskName $t -ErrorAction SilentlyContinue) {
        Stop-ScheduledTask -TaskName $t -ErrorAction SilentlyContinue
        Unregister-ScheduledTask -TaskName $t -Confirm:$false
    }
}
Remove-Item 'C:\Lab\bootstrap-attempts.txt' -Force -ErrorAction SilentlyContinue
if (!(Test-Path 'C:\Lab\clone-ready.json')) {
    @{ ready = $true; computer = $env:COMPUTERNAME; user = 'lab'; by = 'scrawl-dev bootstrap'; time = (Get-Date).ToString('o') } |
        ConvertTo-Json | Set-Content 'C:\Lab\clone-ready.json'
}

# OpenSSH Server.
$cap = Get-WindowsCapability -Online -Name 'OpenSSH.Server*'
if ($cap.State -ne 'Installed') {
    Write-Host "installing $($cap.Name)"
    Add-WindowsCapability -Online -Name $cap.Name | Out-Null
}
Set-Service sshd -StartupType Automatic
Start-Service sshd
if (!(Get-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -ErrorAction SilentlyContinue)) {
    New-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -DisplayName 'OpenSSH Server (sshd)' -Enabled True -Direction Inbound -Protocol TCP -Action Allow -LocalPort 22 -Profile Any | Out-Null
} else {
    Set-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -Enabled True -Profile Any
}
# lab is an administrator, so sshd reads administrators_authorized_keys.
$keys = 'C:\ProgramData\ssh\administrators_authorized_keys'
$existing = if (Test-Path $keys) { Get-Content $keys } else { @() }
if ($existing -notcontains $PubKey) { Add-Content -Path $keys -Value $PubKey -Encoding ascii }
& icacls.exe $keys /inheritance:r /grant:r 'Administrators:F' 'SYSTEM:F' | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'could not set the authorized keys ACL' }

# Permanent auto-logon, also after a sign-out (ForceAutoLogon).
$wl = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
Set-ItemProperty $wl DefaultUserName 'lab'
Set-ItemProperty $wl DefaultDomainName $env:COMPUTERNAME
Set-ItemProperty $wl DefaultPassword $Password
Set-ItemProperty $wl AutoAdminLogon '1'
Set-ItemProperty $wl ForceAutoLogon '1'
Remove-ItemProperty $wl AutoLogonCount -ErrorAction SilentlyContinue

# No sleep, no display off, no lock screen, no surprise update restarts.
& powercfg.exe /change monitor-timeout-ac 0
& powercfg.exe /change standby-timeout-ac 0
& powercfg.exe /change hibernate-timeout-ac 0
$pol = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Personalization'
New-Item $pol -Force | Out-Null
New-ItemProperty $pol NoLockScreen -Value 1 -PropertyType DWord -Force | Out-Null
$au = 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU'
New-Item $au -Force | Out-Null
New-ItemProperty $au NoAutoRebootWithLoggedOnUsers -Value 1 -PropertyType DWord -Force | Out-Null
$sys = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System'
New-ItemProperty $sys InactivityTimeoutSecs -Value 0 -PropertyType DWord -Force | Out-Null

New-Item -ItemType Directory 'C:\scrawl-vm\out' -Force | Out-Null
Write-Host "sshd: $((Get-Service sshd).Status); computer: $env:COMPUTERNAME"
