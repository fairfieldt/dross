# In the desktop session: send keyboard and mouse input with SendInput.
# Spec: ops (list of strings), delay (ms between ops, default 40).
#   focus:<pid>            bring that process's main window to the front
#   focus:~<regex>         ... or the first visible window whose title matches
#   text:<string>          type the string: key presses where the layout has the character, else Unicode
#   key:<combo>            e.g. enter, ctrl+s, ctrl+shift+z, alt+f4, f5, a
#   click:<x>,<y>[,right|middle|double]   physical desktop pixels, as in shots
#   move:<x>,<y>
#   down:<x>,<y> / up:<x>,<y>             left button, for drags
#   scroll:<clicks>        wheel, positive is up
#   sleep:<ms>
param($Spec)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class WinVmInput {
    [StructLayout(LayoutKind.Explicit, Size = 40)]
    struct INPUT {
        [FieldOffset(0)] public uint type;
        [FieldOffset(8)] public int dx;           // MOUSEINPUT
        [FieldOffset(12)] public int dy;
        [FieldOffset(16)] public uint mouseData;
        [FieldOffset(20)] public uint mflags;
        [FieldOffset(8)] public ushort vk;        // KEYBDINPUT
        [FieldOffset(10)] public ushort scan;
        [FieldOffset(12)] public uint kflags;
    }
    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] i, int size);
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int i);
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool BringWindowToTop(IntPtr h);
    [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr h, int c);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr h, uint c);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] static extern bool AttachThreadInput(uint a, uint b, bool f);
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern short VkKeyScan(char c);
    [DllImport("user32.dll")] static extern uint MapVirtualKey(uint code, uint type);
    delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);

    static void Send(INPUT i) {
        if (SendInput(1, new[] { i }, Marshal.SizeOf(typeof(INPUT))) != 1)
            throw new Exception("SendInput failed, error " + Marshal.GetLastWin32Error() + " (is the target elevated, or the desktop locked?)");
    }
    static void Key(ushort vk, bool up) {
        // With its scan code, as a keyboard sends it: programs that read physical keys (winit) need it.
        var i = new INPUT { type = 1, vk = vk, scan = (ushort)MapVirtualKey(vk, 0) };
        bool ext = (vk >= 0x21 && vk <= 0x2E) || vk == 0x5B || vk == 0x5C || vk == 0x6F || vk == 0x90;
        i.kflags = (up ? 2u : 0u) | (ext ? 1u : 0u);
        Send(i);
    }
    public static void Text(string s) {
        foreach (char c in s) {
            if (c == '\n') { Key(0x0D, false); Key(0x0D, true); continue; }
            if (c == '\r') continue;
            // Real key presses where the keyboard layout has the character (with Shift, Ctrl or
            // Alt as it needs), so programs see keys as from a keyboard; Unicode packets otherwise.
            short ks = VkKeyScan(c);
            int mods = ks == -1 ? 0 : (ks >> 8) & 0xFF;
            if (ks != -1 && (mods & ~7) == 0) {
                ushort vk = (ushort)(ks & 0xFF);
                if ((mods & 1) != 0) Key(0x10, false);
                if ((mods & 2) != 0) Key(0x11, false);
                if ((mods & 4) != 0) Key(0x12, false);
                Key(vk, false); Key(vk, true);
                if ((mods & 4) != 0) Key(0x12, true);
                if ((mods & 2) != 0) Key(0x11, true);
                if ((mods & 1) != 0) Key(0x10, true);
                continue;
            }
            Send(new INPUT { type = 1, scan = c, kflags = 4 });
            Send(new INPUT { type = 1, scan = c, kflags = 4 | 2 });
        }
    }
    static readonly Dictionary<string, ushort> Names = new Dictionary<string, ushort>(StringComparer.OrdinalIgnoreCase) {
        {"ctrl",0x11},{"control",0x11},{"shift",0x10},{"alt",0x12},{"win",0x5B},
        {"enter",0x0D},{"return",0x0D},{"tab",0x09},{"esc",0x1B},{"escape",0x1B},{"space",0x20},
        {"backspace",0x08},{"delete",0x2E},{"del",0x2E},{"insert",0x2D},{"home",0x24},{"end",0x23},
        {"pageup",0x21},{"pagedown",0x22},{"left",0x25},{"up",0x26},{"right",0x27},{"down",0x28},
        {"apps",0x5D},{"menu",0x5D},
    };
    static ushort Vk(string name) {
        ushort v;
        if (Names.TryGetValue(name, out v)) return v;
        if (name.Length > 1 && (name[0] == 'f' || name[0] == 'F')) { int n; if (int.TryParse(name.Substring(1), out n) && n >= 1 && n <= 24) return (ushort)(0x6F + n); }
        if (name.Length == 1) {
            char c = name[0];
            if (char.IsLetterOrDigit(c) && c < 128) return (ushort)char.ToUpperInvariant(c);
            short s = VkKeyScan(c); if (s != -1) return (ushort)(s & 0xFF);
        }
        throw new ArgumentException("unknown key: " + name);
    }
    public static void Combo(string combo) {
        var parts = combo.Split('+');
        var keys = new List<ushort>();
        for (int k = 0; k < parts.Length; k++) {
            // "ctrl++" means ctrl and plus.
            if (parts[k] == "" && k == parts.Length - 1) { keys.Add(Vk("+")); continue; }
            if (parts[k] == "") continue;
            keys.Add(Vk(parts[k]));
        }
        foreach (var k in keys) { Key(k, false); System.Threading.Thread.Sleep(15); }
        for (int k = keys.Count - 1; k >= 0; k--) { Key(keys[k], true); System.Threading.Thread.Sleep(15); }
    }
    static INPUT Mouse(int x, int y, uint flags, uint data) {
        int vx = GetSystemMetrics(76), vy = GetSystemMetrics(77), vw = GetSystemMetrics(78), vh = GetSystemMetrics(79);
        return new INPUT { type = 0, dx = (int)Math.Round((x - vx) * 65535.0 / (vw - 1)), dy = (int)Math.Round((y - vy) * 65535.0 / (vh - 1)), mouseData = data, mflags = flags | 0x8000 | 0x4000 | 0x0001 };
    }
    public static void Move(int x, int y) { Send(Mouse(x, y, 0, 0)); }
    public static void Button(int x, int y, string which, bool down, bool up) {
        uint d = 0x02, u = 0x04;
        if (which == "right") { d = 0x08; u = 0x10; } else if (which == "middle") { d = 0x20; u = 0x40; }
        Move(x, y); System.Threading.Thread.Sleep(20);
        if (down) Send(Mouse(x, y, d, 0));
        if (down && up) System.Threading.Thread.Sleep(30);
        if (up) Send(Mouse(x, y, u, 0));
    }
    public static void Scroll(int clicks) {
        var i = new INPUT { type = 0, mouseData = (uint)(clicks * 120), mflags = 0x0800 };
        Send(i);
    }
    public static IntPtr Find(int pid, string regex) {
        IntPtr found = IntPtr.Zero;
        var re = regex == null ? null : new System.Text.RegularExpressions.Regex(regex);
        EnumWindows((h, l) => {
            if (!IsWindowVisible(h)) return true;
            // By process: its main window, not one it owns. By title: any window, owned ones (dialogs, tool windows) too.
            if (re == null && GetWindow(h, 4) != IntPtr.Zero) return true;
            uint p; GetWindowThreadProcessId(h, out p);
            var sb = new StringBuilder(512); GetWindowText(h, sb, 512);
            if ((re == null && p == pid) || (re != null && re.IsMatch(sb.ToString()))) { found = h; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static string Title(IntPtr h) { var sb = new StringBuilder(512); GetWindowText(h, sb, 512); return sb.ToString(); }
    public static bool Focus(IntPtr h) {
        if (IsIconic(h)) ShowWindow(h, 9);
        uint me = GetCurrentThreadId(), dummy;
        uint fg = GetWindowThreadProcessId(GetForegroundWindow(), out dummy);
        if (fg != me) AttachThreadInput(me, fg, true);
        BringWindowToTop(h);
        SetForegroundWindow(h);
        if (fg != me) AttachThreadInput(me, fg, false);
        System.Threading.Thread.Sleep(100);
        return GetForegroundWindow() == h;
    }
}
'@
[void][WinVmInput]::SetProcessDpiAwarenessContext([IntPtr]-4)
$delay = if ($Spec.delay) { [int]$Spec.delay } else { 40 }
foreach ($op in @($Spec.ops)) {
    $i = $op.IndexOf(':')
    if ($i -lt 0) { throw "bad op '$op' (want kind:value)" }
    $kind = $op.Substring(0, $i); $v = $op.Substring($i + 1)
    switch ($kind) {
        'focus' {
            $deadline = (Get-Date).AddSeconds(15); $h = [IntPtr]::Zero
            while ($h -eq [IntPtr]::Zero -and (Get-Date) -lt $deadline) {
                $h = if ($v.StartsWith('~')) { [WinVmInput]::Find(0, $v.Substring(1)) } else { [WinVmInput]::Find([int]$v, $null) }
                if ($h -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 250 }
            }
            if ($h -eq [IntPtr]::Zero) { throw "no visible window for $v" }
            $ok = [WinVmInput]::Focus($h)
            "focus '$([WinVmInput]::Title($h))' foreground=$ok"
        }
        'text'   { [WinVmInput]::Text($v) }
        'key'    { [WinVmInput]::Combo($v) }
        'sleep'  { Start-Sleep -Milliseconds ([int]$v) }
        'scroll' { [WinVmInput]::Scroll([int]$v) }
        'move'   { $c = $v.Split(','); [WinVmInput]::Move([int]$c[0], [int]$c[1]) }
        'down'   { $c = $v.Split(','); [WinVmInput]::Button([int]$c[0], [int]$c[1], 'left', $true, $false) }
        'up'     { $c = $v.Split(','); [WinVmInput]::Button([int]$c[0], [int]$c[1], 'left', $false, $true) }
        'click'  {
            $c = $v.Split(','); $b = if ($c.Count -gt 2) { $c[2] } else { 'left' }
            if ($b -eq 'double') {
                [WinVmInput]::Button([int]$c[0], [int]$c[1], 'left', $true, $true)
                Start-Sleep -Milliseconds 60
                [WinVmInput]::Button([int]$c[0], [int]$c[1], 'left', $true, $true)
            } else {
                [WinVmInput]::Button([int]$c[0], [int]$c[1], $b, $true, $true)
            }
        }
        default { throw "unknown op kind '$kind'" }
    }
    Start-Sleep -Milliseconds $delay
}
"sent $(@($Spec.ops).Count) ops"
