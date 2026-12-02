# Grab the VM's console framebuffer through Hyper-V (works whatever the guest
# is doing: boot, sign-in screen, locked desktop). The image is RGB565.
# Writes a PNG to the host's temp folder and prints its path.
param([string]$a)
$p = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($a)) | ConvertFrom-Json
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$video = Get-VMVideo -VMName $p.name
$w = if ($p.width) { [int]$p.width } else { $video.HorizontalResolution }
$h = if ($p.height) { [int]$p.height } else { $video.VerticalResolution }
$ns = 'root\virtualization\v2'
$vm = Get-CimInstance -Namespace $ns -ClassName Msvm_ComputerSystem -Filter "ElementName='$($p.name)'"
$vsms = Get-CimInstance -Namespace $ns -ClassName Msvm_VirtualSystemManagementService
$sd = Get-CimAssociatedInstance -InputObject $vm -ResultClassName Msvm_VirtualSystemSettingData |
    Where-Object VirtualSystemType -eq 'Microsoft:Hyper-V:System:Realized'
$r = Invoke-CimMethod -InputObject $vsms -MethodName GetVirtualSystemThumbnailImage -Arguments @{
    TargetSystem = $sd; WidthPixels = [uint16]$w; HeightPixels = [uint16]$h }
if ($r.ReturnValue -ne 0 -or !$r.ImageData) { throw "GetVirtualSystemThumbnailImage returned $($r.ReturnValue)" }
$bytes = [byte[]]$r.ImageData
$bmp = New-Object System.Drawing.Bitmap($w, $h, [System.Drawing.Imaging.PixelFormat]::Format16bppRgb565)
$data = $bmp.LockBits((New-Object System.Drawing.Rectangle(0, 0, $w, $h)),
    [System.Drawing.Imaging.ImageLockMode]::WriteOnly, $bmp.PixelFormat)
for ($y = 0; $y -lt $h; $y++) {
    [Runtime.InteropServices.Marshal]::Copy($bytes, $y * $w * 2, [IntPtr]($data.Scan0.ToInt64() + $y * $data.Stride), $w * 2)
}
$bmp.UnlockBits($data)
$out = Join-Path $env:TEMP ("$($p.name)-console.png")
$bmp.Save($out, [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()
$out
