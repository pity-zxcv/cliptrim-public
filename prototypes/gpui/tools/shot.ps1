# 試作を背景で起動 → 待つ → wincap で撮る → 終了。フォーカスは奪わない。
# 使い方: powershell -File tools/shot.ps1 -Out screenshots/main.png [-Wait 7] [-Args '--airspace-test']
param(
    [Parameter(Mandatory)] [string] $Out,
    [int] $Wait = 7,
    [string] $Args = ''
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $root 'target\release\cliptrim-gpui.exe'
$cap = Join-Path $root 'target\release\wincap.exe'
$argList = @('--background', '--pos', '200,120') + ($Args -split ' ' | Where-Object { $_ })
$p = Start-Process $exe -ArgumentList $argList -PassThru
try {
    Start-Sleep -Seconds $Wait
    & $cap $p.Id $Out
} finally {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
}
