# Runs in the guest as an administrator (ssh or PowerShell Direct). Turns on
# permanent auto-logon for lab and keeps it on.
#
# This Windows build turns auto-logon off after each automatic sign-in: it sets
# AutoAdminLogon=0 and deletes DefaultPassword (seen on 10.0.26300, 2026-12-02;
# no template script or policy does it). So a SYSTEM task re-arms it from
# C:\Lab\credentials.json 15 s after every sign-in, ready for the next reboot or
# sign-out. The password stays in the guest.
param([string]$a)
$ErrorActionPreference = 'Stop'
$root = 'C:\winvm'
New-Item -ItemType Directory $root -Force | Out-Null
@'
$c = Get-Content C:\Lab\credentials.json -Raw | ConvertFrom-Json
$w = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
Set-ItemProperty $w DefaultUserName $c.username
Set-ItemProperty $w DefaultDomainName $env:COMPUTERNAME
Set-ItemProperty $w DefaultPassword $c.password
Set-ItemProperty $w AutoAdminLogon '1'
Set-ItemProperty $w ForceAutoLogon '1'
Remove-ItemProperty $w AutoLogonCount -ErrorAction SilentlyContinue
$d = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\PasswordLess\Device'
New-Item $d -Force | Out-Null
Set-ItemProperty $d DevicePasswordLessBuildVersion 0 -Type DWord
'@ | Set-Content "$root\arm-autologon.ps1" -Encoding ascii
& icacls.exe "$root\arm-autologon.ps1" /inheritance:r /grant:r 'Administrators:F' 'SYSTEM:F' | Out-Null
$action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File $root\arm-autologon.ps1"
$logon = New-ScheduledTaskTrigger -AtLogOn
$logon.Delay = 'PT15S'
$boot = New-ScheduledTaskTrigger -AtStartup
$principal = New-ScheduledTaskPrincipal -UserId 'SYSTEM' -LogonType ServiceAccount -RunLevel Highest
Register-ScheduledTask -TaskName 'winvm-autologon' -Action $action -Trigger @($logon, $boot) -Principal $principal -Force | Out-Null
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$root\arm-autologon.ps1"
$v = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
"autologon armed: AutoAdminLogon=$($v.AutoAdminLogon) user=$($v.DefaultUserName)"
