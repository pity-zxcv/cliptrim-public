# 子 HWND の追従検査: リサイズ・最大化・別 DPI のモニターへの移動のたびに
# GPUI ウィンドウ / 映像ホスト / mpv ウィンドウの矩形と DPI を記録し、wincap で撮る。
# 使い方: powershell -File tools/layout-check.ps1 -OutDir <dir>
param([Parameter(Mandatory)] [string] $OutDir)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $root 'target\release\cliptrim-gpui.exe'
$cap = Join-Path $root 'target\release\wincap.exe'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
Add-Type @'
using System; using System.Text; using System.Collections.Generic; using System.Runtime.InteropServices;
public static class L {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumChildWindows(IntPtr p, EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint f);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L,T,R,B; }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X,Y; }
  public static IntPtr MainWin(uint pid) { IntPtr found = IntPtr.Zero;
    EnumWindows((h,l)=>{ uint p; GetWindowThreadProcessId(h,out p); var sb=new StringBuilder(64); GetClassName(h,sb,64);
      if(p==pid && IsWindowVisible(h) && sb.ToString()=="Zed::Window"){found=h;return false;} return true;}, IntPtr.Zero); return found; }
  public static IntPtr Child(IntPtr parent, string cls) { IntPtr found = IntPtr.Zero;
    EnumChildWindows(parent,(h,l)=>{ var sb=new StringBuilder(64); GetClassName(h,sb,64); if(sb.ToString()==cls){found=h;return false;} return true;}, IntPtr.Zero); return found; }
  public static string R(IntPtr h) { RECT r; GetWindowRect(h, out r); return String.Format("{0},{1} {2}x{3}", r.L, r.T, r.R-r.L, r.B-r.T); }
  public static string ClientOrigin(IntPtr h) { var p = new POINT(); ClientToScreen(h, ref p); RECT c; GetClientRect(h, out c); return String.Format("{0},{1} {2}x{3}", p.X, p.Y, c.R, c.B); }
}
'@
[L]::SetProcessDpiAwarenessContext([IntPtr]-4) | Out-Null
$log = @()
function Snap([string] $name) {
    Start-Sleep -Milliseconds 1500
    $h = [L]::MainWin([uint32]$p.Id)
    $host_ = [L]::Child($h, 'ClipTrimProto.VideoHost')
    $mpvw = [L]::Child($host_, 'mpv')
    $line = "{0,-12} dpi={1,-3} client={2,-22} host={3,-22} mpv={4}" -f $name, [L]::GetDpiForWindow($h), [L]::ClientOrigin($h), [L]::R($host_), [L]::R($mpvw)
    $script:log += $line
    & $cap $p.Id (Join-Path $OutDir "$name.png") | Out-Null
    $line
}
# 1) リサイズ・モニター移動・最大化
$p = Start-Process $exe -ArgumentList @('--background', '--pos', '200,120', '--seek', '52.4') -PassThru
try {
    Start-Sleep -Seconds 6
    $h = [L]::MainWin([uint32]$p.Id)
    Snap 'initial'
    # SWP_NOZORDER|SWP_NOACTIVATE = 0x14
    [L]::SetWindowPos($h, [IntPtr]::Zero, 200, 120, 1100, 720, 0x14) | Out-Null; Snap 'small'
    [L]::SetWindowPos($h, [IntPtr]::Zero, 200, 120, 1900, 1100, 0x14) | Out-Null; Snap 'large'
    [L]::SetWindowPos($h, [IntPtr]::Zero, 200, 120, 1442, 901, 0x14) | Out-Null; Snap 'restored'
    # 別モニターへ（DISPLAY4: -4096,-320 4096x2160）。DPI が違えば WM_DPICHANGED が来る
    [L]::SetWindowPos($h, [IntPtr]::Zero, -3800, 0, 1442, 901, 0x14) | Out-Null; Snap 'monitor4k'
    [L]::SetWindowPos($h, [IntPtr]::Zero, 200, 120, 1442, 901, 0x14) | Out-Null; Snap 'back'
    # 最大化は利用者の作業を邪魔しないよう 4K モニター側で行い、元の前面ウィンドウへ戻す
    $prev = [L]::GetForegroundWindow()
    [L]::SetWindowPos($h, [IntPtr]::Zero, -3800, 0, 1442, 901, 0x14) | Out-Null
    [L]::ShowWindow($h, 3) | Out-Null; Snap 'maximized'   # SW_MAXIMIZE
    [L]::ShowWindow($h, 9) | Out-Null; Snap 'restore2'    # SW_RESTORE
    [L]::SetForegroundWindow($prev) | Out-Null
} finally {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
}

# 2) DPI 変更（96 → 144 → 96）。この PC のモニターはすべて 96 DPI なので WM_DPICHANGED を模擬する
$p = Start-Process $exe -ArgumentList @('--background', '--pos', '200,120', '--seek', '52.4', '--simulate-dpi', '144') -PassThru
try {
    Start-Sleep -Seconds 5; Snap 'dpi96'
    Start-Sleep -Seconds 3; Snap 'dpi144'
    Start-Sleep -Seconds 7; Snap 'dpi96-back'
} finally {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
}
$log | Set-Content -Encoding utf8 (Join-Path $OutDir 'layout-check.txt')
