# Runs on the Hyper-V host. Lists every VM (winvm's and others'), the dev
# templates, and free memory, so a caller can see what is in use.
param([string]$a)
$ErrorActionPreference = 'Stop'
Get-VM | ForEach-Object {
    $ip = (Get-VMNetworkAdapter -VMName $_.Name).IPAddresses | Where-Object { $_ -match '^\d+\.\d+\.\d+\.\d+$' } | Select-Object -First 1
    $owner = if ($_.Notes -like 'winvm *') { $_.Notes } else { '(not winvm: leave alone)' }
    '{0,-24} {1,-8} {2,3}cpu {3,3}GB {4,-15} {5}' -f $_.Name, $_.State, $_.ProcessorCount, ($_.MemoryStartup / 1GB), $ip, $owner
}
''
Get-ChildItem 'C:\VMs\WindowsDev' -Filter 'windows11-dev-v*.vhdx' -ErrorAction SilentlyContinue | ForEach-Object { "template $($_.Name) $([math]::Round($_.Length / 1GB, 1)) GB $($_.LastWriteTime)" }
"free memory $([math]::Floor((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB)) GB of $([math]::Floor((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB)) GB"
