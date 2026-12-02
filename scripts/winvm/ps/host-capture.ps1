# Runs on the Hyper-V host as an administrator. Captures a running, set-up VM
# (bootstrap + toolchain done) as a new read-only dev template, without
# stopping it: a production checkpoint freezes its disk, the frozen chain is
# merged into a standalone VHDX, the checkpoint is merged back, and the copy is
# cleaned offline (work folders, ssh keys) before it is marked read-only.
# Args (base64 JSON): name, version.
param([string]$a)
$p = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($a)) | ConvertFrom-Json
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$Name = $p.name
$root = 'C:\VMs\WindowsDev'
$out = Join-Path $root "windows11-dev-v$($p.version).vhdx"
if (Test-Path $out) { throw "template already exists: $out (pick a new version; templates are never overwritten)" }
New-Item -ItemType Directory $root -Force | Out-Null
$vm = Get-VM -Name $Name
if ($vm.State -ne 'Running') { throw "$Name must be running (its guest makes the checkpoint consistent)" }
$disk = (Get-VMHardDiskDrive -VMName $Name).Path
$oldType = $vm.CheckpointType
$snap = "winvm-capture-$([guid]::NewGuid().ToString('N').Substring(0,8))"
$partial = Join-Path $root "partial-windows11-dev-v$($p.version).vhdx"
Set-VM -Name $Name -CheckpointType ProductionOnly
try {
    Checkpoint-VM -Name $Name -SnapshotName $snap
    Write-Host "checkpoint $snap taken; merging $disk into $partial"
    Convert-VHD -Path $disk -DestinationPath $partial -VHDType Dynamic
} finally {
    if (Get-VMSnapshot -VMName $Name -Name $snap -ErrorAction SilentlyContinue) {
        Remove-VMSnapshot -VMName $Name -Name $snap
        while ((Get-VM -Name $Name).Status -match 'Merging') { Start-Sleep -Seconds 2 }
    }
    Set-VM -Name $Name -CheckpointType $oldType
}
Write-Host 'cleaning the copy offline'
$mount = Join-Path $env:TEMP ('winvm-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $mount | Out-Null
$vhd = Mount-VHD -Path $partial -NoDriveLetter -Passthru
try {
    $d = $vhd | Get-Disk
    $part = Get-Partition -DiskNumber $d.Number | Where-Object Type -eq 'Basic' | Sort-Object Size -Descending | Select-Object -First 1
    Add-PartitionAccessPath -DiskNumber $d.Number -PartitionNumber $part.PartitionNumber -AccessPath ($mount + '\')
    try {
        foreach ($rel in 'Users\lab\src', 'scrawl-vm', 'work', 'winvm\out', 'winvm\jobs', 'Users\lab\Documents\Scrawl',
                         'ProgramData\ssh\administrators_authorized_keys', 'ProgramData\ssh\sshd.pid', 'ProgramData\ssh\logs') {
            $t = Join-Path $mount $rel
            if (Test-Path $t) { Remove-Item $t -Recurse -Force; Write-Host "removed C:\$rel" }
        }
        Get-ChildItem (Join-Path $mount 'ProgramData\ssh') -Filter 'ssh_host_*' | Remove-Item -Force
        Write-Host 'removed ssh host keys (each clone makes its own)'
        $cred = Get-Content (Join-Path $mount 'Lab\credentials.json') -Raw | ConvertFrom-Json
        if (!(Test-Path (Join-Path $mount 'winvm\arm-autologon.ps1'))) { throw 'the source VM has no winvm-autologon task; run guest-autologon.ps1 in it first' }
    } finally {
        Remove-PartitionAccessPath -DiskNumber $d.Number -PartitionNumber $part.PartitionNumber -AccessPath ($mount + '\')
    }
} finally {
    Dismount-VHD -Path $partial
    Remove-Item $mount -Force -ErrorAction SilentlyContinue
}
Move-Item $partial $out
Set-ItemProperty $out -Name IsReadOnly -Value $true
# The guest account's password, for PowerShell Direct when a clone is made.
$info = Join-Path $root "windows11-dev-v$($p.version).json"
@{ vhdx = $out; user = $cred.username; password = $cred.password; source = $Name; created = (Get-Date).ToString('o') } |
    ConvertTo-Json | Set-Content $info -Encoding UTF8
& icacls.exe $info /inheritance:r /grant:r 'Administrators:F' 'SYSTEM:F' | Out-Null
"template $out ($([math]::Round((Get-Item $out).Length / 1GB, 1)) GB)"
