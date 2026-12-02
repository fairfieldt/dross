# start | stop | status | create for the VM. create makes a Gen 2 VM on a
# differencing disk over the plain Windows 11 template (never written).
param([string]$a)
$p = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($a)) | ConvertFrom-Json
$ErrorActionPreference = 'Stop'
$Name = $p.name
switch ($p.action) {
'create' {
    $template = 'C:\VMs\WindowsLab\windows11.vhdx'
    $dir = Join-Path 'C:\VMs' $Name
    $disk = Join-Path $dir 'windows11.vhdx'
    if (Get-VM -Name $Name -ErrorAction SilentlyContinue) { throw "VM already exists: $Name" }
    if (!(Test-Path $disk)) {
        if (Test-Path $dir) { throw "Directory already exists: $dir" }
        New-Item -ItemType Directory $dir | Out-Null
        New-VHD -Path $disk -ParentPath $template -Differencing | Out-Null
    }
    New-VM -Name $Name -Generation 2 -MemoryStartupBytes ([int64]$p.memoryGB * 1GB) -VHDPath $disk -Path $dir -SwitchName 'Default Switch' | Out-Null
    Set-VMMemory -VMName $Name -DynamicMemoryEnabled $false
    Set-VMProcessor -VMName $Name -Count ([int]$p.cpus)
    Set-VM -Name $Name -Notes "winvm built-from=windows11.vhdx created=$((Get-Date).ToString('s'))" -AutomaticStartAction Nothing -AutomaticStopAction ShutDown -AutomaticCheckpointsEnabled $false -CheckpointType Disabled
    Set-VMKeyProtector -VMName $Name -NewLocalKeyProtector
    Enable-VMTPM -VMName $Name
    Set-VMFirmware -VMName $Name -EnableSecureBoot Off -SecureBootTemplate MicrosoftWindows -FirstBootDevice (Get-VMHardDiskDrive -VMName $Name)
    Set-VMVideo -VMName $Name -HorizontalResolution 1920 -VerticalResolution 1080 -ResolutionType Single
    Start-VM -Name $Name
    "created and started $Name; the template's first boot now signs in once and reboots (about 10 minutes)"
}
'start' {
    if ((Get-VM -Name $Name).State -ne 'Running') { Start-VM -Name $Name }
    $deadline = (Get-Date).AddMinutes(5)
    while ((Get-Date) -lt $deadline) {
        $ip = (Get-VMNetworkAdapter -VMName $Name).IPAddresses | Where-Object { $_ -match '^\d+\.\d+\.\d+\.\d+$' -and $_ -notlike '169.254.*' } | Select-Object -First 1
        if ($ip) { $ip; return }
        Start-Sleep -Seconds 3
    }
    throw 'VM started but reported no IPv4 address within 5 minutes'
}
'stop' {
    # Guest shutdown through the integration service; no forced power-off.
    if ((Get-VM -Name $Name).State -eq 'Running') { Stop-VM -Name $Name }
    (Get-VM -Name $Name).State
}
'status' {
    $vm = Get-VM -Name $Name
    $ip = (Get-VMNetworkAdapter -VMName $Name).IPAddresses -join ' '
    $video = Get-VMVideo -VMName $Name
    "state=$($vm.State) uptime=$($vm.Uptime) cpus=$($vm.ProcessorCount) memoryGB=$($vm.MemoryStartup / 1GB) heartbeat=$($vm.Heartbeat) ip=$ip video=$($video.HorizontalResolution)x$($video.VerticalResolution)"
}
default { throw "unknown action $($p.action)" }
}
