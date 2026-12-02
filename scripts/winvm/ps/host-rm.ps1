# Runs on the Hyper-V host. Removes a VM that winvm made (its Notes start with
# "winvm") and its folder. Refuses any other VM.
param([string]$a)
$p = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($a)) | ConvertFrom-Json
$ErrorActionPreference = 'Stop'
$vm = Get-VM -Name $p.name
if ($vm.Notes -notlike 'winvm *') { throw "$($p.name) was not made by winvm (Notes: '$($vm.Notes)'); not removing it" }
$dir = Join-Path 'C:\VMs' $p.name
$disks = @(Get-VMHardDiskDrive -VMName $p.name | ForEach-Object Path)
foreach ($d in $disks) { if (!$d.StartsWith($dir + '\', 'OrdinalIgnoreCase')) { throw "disk $d is outside $dir; not removing" } }
if ($vm.State -ne 'Off') { Stop-VM -Name $p.name -TurnOff -Force }
Remove-VM -Name $p.name -Force
if (Test-Path $dir) { Remove-Item $dir -Recurse -Force }
"removed $($p.name)"
