# Print the guest's current IPv4 address (empty if none yet).
param([string]$a)
$p = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($a)) | ConvertFrom-Json
$ErrorActionPreference = 'Stop'
(Get-VMNetworkAdapter -VMName $p.name).IPAddresses |
    Where-Object { $_ -match '^\d+\.\d+\.\d+\.\d+$' -and $_ -notlike '169.254.*' } |
    Select-Object -First 1
