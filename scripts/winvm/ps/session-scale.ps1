# In the desktop session: read, and optionally set, the display scale of
# every active display the way Settings > Display > Scale does (the
# DisplayConfig DPI-scale request; Windows saves it per monitor).
# Spec: percent (optional: 100, 125, 150, 175, ...).
param($Spec)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class WinVmScale {
    [StructLayout(LayoutKind.Sequential)] public struct LUID { public uint Low; public int High; }
    [StructLayout(LayoutKind.Sequential)] public struct PATH {
        public LUID srcAdapter; public uint srcId; public uint srcMode; public uint srcFlags;
        public LUID tgtAdapter; public uint tgtId; public uint tgtMode; public int tech; public int rot; public int scaling;
        public uint refN; public uint refD; public int scan; public int avail; public uint tgtFlags;
        public uint flags;
    }
    [StructLayout(LayoutKind.Sequential, Size = 64)] public struct MODE { public int infoType; }
    [StructLayout(LayoutKind.Sequential)] public struct GET { public int type; public int size; public LUID adapter; public uint id; public int min; public int cur; public int max; }
    [StructLayout(LayoutKind.Sequential)] public struct SET { public int type; public int size; public LUID adapter; public uint id; public int scale; }
    [DllImport("user32.dll")] static extern int GetDisplayConfigBufferSizes(uint f, out uint np, out uint nm);
    [DllImport("user32.dll")] static extern int QueryDisplayConfig(uint f, ref uint np, [Out] PATH[] p, ref uint nm, [Out] MODE[] m, IntPtr t);
    [DllImport("user32.dll")] static extern int DisplayConfigGetDeviceInfo(ref GET g);
    [DllImport("user32.dll")] static extern int DisplayConfigSetDeviceInfo(ref SET s);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
    [DllImport("user32.dll")] public static extern uint GetDpiForSystem();
    [DllImport("user32.dll")] public static extern IntPtr MonitorFromPoint(long pt, uint f);
    [DllImport("shcore.dll")] public static extern int GetDpiForMonitor(IntPtr m, int t, out uint x, out uint y);
    public static readonly int[] Steps = { 100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500 };
    public static PATH[] Paths() {
        uint np, nm;
        int r = GetDisplayConfigBufferSizes(2, out np, out nm);
        if (r != 0) throw new Exception("GetDisplayConfigBufferSizes " + r);
        var p = new PATH[np]; var m = new MODE[nm];
        r = QueryDisplayConfig(2, ref np, p, ref nm, m, IntPtr.Zero);
        if (r != 0) throw new Exception("QueryDisplayConfig " + r);
        Array.Resize(ref p, (int)np);
        return p;
    }
    // Returns {recommended %, current %, max %}.
    public static int[] Get(PATH p) {
        var g = new GET { type = -3, size = Marshal.SizeOf(typeof(GET)), adapter = p.srcAdapter, id = p.srcId };
        int r = DisplayConfigGetDeviceInfo(ref g);
        if (r != 0) throw new Exception("get DPI scale " + r);
        int rec = Math.Abs(g.min);
        int cur = Math.Max(0, Math.Min(Steps.Length - 1, rec + g.cur));
        int max = Math.Max(0, Math.Min(Steps.Length - 1, rec + g.max));
        return new[] { Steps[rec], Steps[cur], Steps[max] };
    }
    public static void Set(PATH p, int percent) {
        int want = Array.IndexOf(Steps, percent);
        if (want < 0) throw new Exception("unsupported scale " + percent);
        var g = new GET { type = -3, size = Marshal.SizeOf(typeof(GET)), adapter = p.srcAdapter, id = p.srcId };
        int r = DisplayConfigGetDeviceInfo(ref g);
        if (r != 0) throw new Exception("get DPI scale " + r);
        int rec = Math.Abs(g.min);
        if (want - rec > g.max) throw new Exception(percent + "% is above this display's maximum of " + Steps[rec + g.max] + "%");
        var s = new SET { type = -4, size = Marshal.SizeOf(typeof(SET)), adapter = p.srcAdapter, id = p.srcId, scale = want - rec };
        r = DisplayConfigSetDeviceInfo(ref s);
        if (r != 0) throw new Exception("set DPI scale " + r);
    }
}
'@
[void][WinVmScale]::SetProcessDpiAwarenessContext([IntPtr]-4)
$paths = [WinVmScale]::Paths()
if ($Spec.percent) {
    foreach ($p in $paths) { [WinVmScale]::Set($p, [int]$Spec.percent) }
    Start-Sleep -Seconds 2
}
$i = 0
foreach ($p in $paths) {
    $v = [WinVmScale]::Get($p)
    "display$i recommended=$($v[0])% current=$($v[1])% max=$($v[2])%"
    $i++
}
$x = 0; $y = 0
[void][WinVmScale]::GetDpiForMonitor([WinVmScale]::MonitorFromPoint(0, 1), 0, [ref]$x, [ref]$y)
$sys = [WinVmScale]::GetDpiForSystem()
"monitor_dpi=$x monitor_scale=$([math]::Round($x * 100 / 96))% system_dpi=$sys system_scale=$([math]::Round($sys * 100 / 96))%"
$lp = (Get-ItemProperty 'HKCU:\Control Panel\Desktop' -ErrorAction SilentlyContinue).LogPixels
"logpixels=$lp"
