# In the desktop session: capture the whole desktop at physical resolution to
# a PNG. Spec: path.
param($Spec)
$ErrorActionPreference = 'Stop'
Add-Type -Namespace WinVm -Name Dpi -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
[DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
'@
[void][WinVm.Dpi]::SetProcessDpiAwarenessContext([IntPtr]-4)
Add-Type -AssemblyName System.Drawing
$x = [WinVm.Dpi]::GetSystemMetrics(76); $y = [WinVm.Dpi]::GetSystemMetrics(77)
$w = [WinVm.Dpi]::GetSystemMetrics(78); $h = [WinVm.Dpi]::GetSystemMetrics(79)
$bmp = New-Object Drawing.Bitmap($w, $h)
$g = [Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($x, $y, 0, 0, $bmp.Size)
$g.Dispose()
$bmp.Save($Spec.path, [Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()
"path=$($Spec.path)"
"size=${w}x${h}"
