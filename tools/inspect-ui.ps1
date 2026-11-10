# ClipTrim UI の見た目を数値で確認するスクリプト（視覚確認の補助）
# 使い方: .\tools\inspect-ui.ps1 [-Open "<動画パス>"] [-WaitSeconds 8]
#
# 出力:
#   - ウィンドウ全体のスクリーンショット (out\ui\window.png)
#   - ウィンドウ外周（Mica が見える余白）の色のばらつき（単色なら Mica 非表示の疑い）
#   - 画面全体のユニーク色数（描画されているかの目安）

param(
    [string]$Open = '',
    [int]$WaitSeconds = 8
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing

    $props = @'
using System;
using System.Runtime.InteropServices;
public class UiProbe {
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
}
'@
    Add-Type -TypeDefinition $props -Language CSharp

    $exe = Join-Path $root 'src\ClipTrim.Desktop\bin\Debug\net10.0-windows10.0.19041.0\win-x64\ClipTrim.Desktop.exe'
    $outDir = Join-Path $root 'out\ui'
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null

    Get-Process ClipTrim.Desktop, mpv -ErrorAction SilentlyContinue | Stop-Process -Force
    Start-Sleep -Milliseconds 400
    $arguments = @()
    if ($Open) { $arguments = @('--open', ('"' + $Open + '"')) }
    Start-Process -FilePath $exe -ArgumentList $arguments | Out-Null
    Start-Sleep -Seconds $WaitSeconds

    $handle = (Get-Process ClipTrim.Desktop -ErrorAction SilentlyContinue | Select-Object -First 1).MainWindowHandle
    if ($handle -eq [IntPtr]::Zero) { throw 'ウィンドウが見つかりません（起動に失敗した可能性）' }

    $client = New-Object UiProbe+RECT
    [void][UiProbe]::GetClientRect($handle, [ref]$client)
    $origin = New-Object UiProbe+POINT
    [void][UiProbe]::ClientToScreen($handle, [ref]$origin)
    $width = $client.R - $client.L
    $height = $client.B - $client.T

    $bitmap = New-Object System.Drawing.Bitmap($width, $height)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($origin.X, $origin.Y, 0, 0, $bitmap.Size)
    $graphics.Dispose()
    $png = Join-Path $outDir 'window.png'
    $bitmap.Save($png, [System.Drawing.Imaging.ImageFormat]::Png)

    # ルート余白（Mica が見える帯）: 外周 4〜11px の内側を 4 辺からサンプリング
    $borderColors = @{}
    $borderLuma = @()
    $channelR = @()
    $channelG = @()
    $channelB = @()
    $step = [Math]::Max(1, [int]($width / 240))
    for ($x = 4; $x -lt ($width - 4); $x += $step) {
        foreach ($y in @(4, 6, 8, 10)) {
            $c = $bitmap.GetPixel($x, $y)
            $borderColors["$($c.R),$($c.G),$($c.B)"] = 1
            $borderLuma += (0.299 * $c.R + 0.587 * $c.G + 0.114 * $c.B)
            $channelR += $c.R; $channelG += $c.G; $channelB += $c.B
        }
    }
    for ($y = 4; $y -lt ($height - 4); $y += $step) {
        foreach ($x in @(4, 6, 8, 10)) {
            $c = $bitmap.GetPixel($x, $y)
            $borderColors["$($c.R),$($c.G),$($c.B)"] = 1
            $borderLuma += (0.299 * $c.R + 0.587 * $c.G + 0.114 * $c.B)
            $channelR += $c.R; $channelG += $c.G; $channelB += $c.B
        }
    }

    $allColors = @{}
    $allLuma = @()
    for ($x = 0; $x -lt $width; $x += 11) {
        for ($y = 0; $y -lt $height; $y += 11) {
            $c = $bitmap.GetPixel($x, $y)
            $allColors["$($c.R),$($c.G),$($c.B)"] = 1
            $allLuma += (0.299 * $c.R + 0.587 * $c.G + 0.114 * $c.B)
        }
    }

    $borderStats = $borderLuma | Measure-Object -Minimum -Maximum -Average
    $allStats = $allLuma | Measure-Object -Minimum -Maximum -Average

    ('window client: {0}x{1} at ({2},{3})' -f $width, $height, $origin.X, $origin.Y)
    "screenshot: $png"
    ''
    '=== Mica 領域（クライアント外周 2〜5px） ==='
    "  ユニーク色   : $($borderColors.Count)"
    "  輝度 min/max : $([math]::Round($borderStats.Minimum,1)) / $([math]::Round($borderStats.Maximum,1))（差 $([math]::Round($borderStats.Maximum - $borderStats.Minimum,1))）"
    $spreadR = ($channelR | Measure-Object -Minimum -Maximum)
    $spreadG = ($channelG | Measure-Object -Minimum -Maximum)
    $spreadB = ($channelB | Measure-Object -Minimum -Maximum)
    "  R幅/G幅/B幅  : $($spreadR.Maximum - $spreadR.Minimum) / $($spreadG.Maximum - $spreadG.Minimum) / $($spreadB.Maximum - $spreadB.Minimum)"
    '  → ユニーク色 3 以上かつ色幅 > 2 なら Mica のグラデーションが出ている（単色 1〜2 色・幅 0〜1 は不透明の疑い）'
    ''
    '=== 画面全体 ==='
    "  ユニーク色   : $($allColors.Count)"
    "  輝度 avg/min/max: $([math]::Round($allStats.Average,1)) / $([math]::Round($allStats.Minimum,1)) / $([math]::Round($allStats.Maximum,1))"
    '  → ユニーク色が数百以上あれば文字・カード・グラデーションが描画されている'

    $bitmap.Dispose()

    $log = Join-Path $env:LOCALAPPDATA 'ClipTrim\logs\desktop.log'
    if (Test-Path $log) {
        '=== backdrop / 起動ログ ==='
        Get-Content $log | Select-String -Pattern 'backdrop|timing:' | ForEach-Object { $_.Line }
    }

    Get-Process ClipTrim.Desktop, mpv -ErrorAction SilentlyContinue | Stop-Process -Force
}
finally {
    Pop-Location
}