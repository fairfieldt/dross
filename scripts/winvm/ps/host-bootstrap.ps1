# Runs on the Hyper-V host. vm.sh prepends $a (base64 JSON: name, pubkey)
# and $GuestScript (the text of guest-bootstrap.ps1).
#
# 1. Waits for the template's own first boot to set the clone's password.
# 2. Shuts the VM down, mounts its disk read-only and reads the clone's
#    password from C:\Lab\credentials.json. The password stays in this
#    process; it is never printed or sent back.
# 3. Starts the VM and runs guest-bootstrap.ps1 through PowerShell Direct.
$ErrorActionPreference = 'Stop'
$p = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($a)) | ConvertFrom-Json
$Name = $p.name

function Read-Clone {
    $diskPath = (Get-VMHardDiskDrive -VMName $Name).Path
    $mountRoot = Join-Path $env:TEMP ('winvm-' + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory $mountRoot | Out-Null
    $vhd = Mount-VHD -Path $diskPath -ReadOnly -NoDriveLetter -Passthru
    try {
        $disk = $vhd | Get-Disk
        $part = Get-Partition -DiskNumber $disk.Number | Where-Object Type -eq 'Basic' | Sort-Object Size -Descending | Select-Object -First 1
        Add-PartitionAccessPath -DiskNumber $disk.Number -PartitionNumber $part.PartitionNumber -AccessPath ($mountRoot + '\')
        try {
            $r = @{ ready = Test-Path "$mountRoot\Lab\clone-ready.json"; password = $null }
            if (Test-Path "$mountRoot\Lab\credentials.json") {
                $r.password = (Get-Content "$mountRoot\Lab\credentials.json" -Raw | ConvertFrom-Json).password
            }
            $r
        } finally {
            Remove-PartitionAccessPath -DiskNumber $disk.Number -PartitionNumber $part.PartitionNumber -AccessPath ($mountRoot + '\')
        }
    } finally {
        Dismount-VHD -Path $diskPath
        Remove-Item $mountRoot -Force -ErrorAction SilentlyContinue
    }
}

function Stop-Guest {
    if ((Get-VM -Name $Name).State -eq 'Running') { Stop-VM -Name $Name }
    if ((Get-VM -Name $Name).State -ne 'Off') { throw 'VM did not shut down; no forced power-off was tried' }
}

# The template's first boot sets a random password (credentials.json) and then
# tries to auto-logon to write clone-ready.json. That auto-logon does not
# happen on this template (lab-01 never got clone-ready either), so only the
# password is waited for; guest-bootstrap.ps1 ends the template's loop.
$clone = $null
for ($try = 0; $try -lt 4; $try++) {
    $vm = Get-VM -Name $Name
    if ($vm.State -eq 'Running') {
        # OOBE takes 5-10 minutes with restarts; the password is written
        # about 3 minutes into the first boot after it.
        $deadline = (Get-Date).AddMinutes(25)
        while ((Get-Date) -lt $deadline) {
            $vm = Get-VM -Name $Name
            if ($vm.Heartbeat -like 'Ok*' -and $vm.Uptime.TotalMinutes -ge 2) { break }
            Start-Sleep -Seconds 15
        }
        Write-Host "shutting down to read the clone password (uptime $($vm.Uptime))"
        Stop-Guest
    }
    $clone = Read-Clone
    if ($clone.password) { break }
    Write-Host 'no clone password yet; starting the VM again'
    Start-VM -Name $Name
    Start-Sleep -Seconds 60
}
if (!$clone.password) { throw 'The clone never wrote C:\Lab\credentials.json' }
Write-Host "clone password found (template clone-ready: $($clone.ready))"

if ((Get-VM -Name $Name).State -ne 'Running') { Start-VM -Name $Name }
$cred = New-Object PSCredential("lab", (ConvertTo-SecureString $clone.password -AsPlainText -Force))
$deadline = (Get-Date).AddMinutes(10)
$session = $null
while (!$session -and (Get-Date) -lt $deadline) {
    try { $session = New-PSSession -VMName $Name -Credential $cred -ErrorAction Stop } catch { Start-Sleep -Seconds 10 }
}
if (!$session) { throw 'PowerShell Direct did not connect within 10 minutes' }
try {
    Invoke-Command -Session $session -ScriptBlock ([scriptblock]::Create($GuestScript)) -ArgumentList $p.pubkey, $clone.password
} finally {
    Remove-PSSession $session
}
# Restart so auto-logon brings up the desktop the scripts expect.
Write-Host 'restarting the guest'
Restart-VM -Name $Name -Type Reboot -Force -Wait -For Heartbeat
Write-Host 'bootstrap done'
