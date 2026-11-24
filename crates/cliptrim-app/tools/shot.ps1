# Start cliptrim-app in the background, wait, capture its window with wincap, then stop it.
# Usage: powershell -File crates/cliptrim-app/tools/shot.ps1 -Exe <cliptrim-app.exe> -Cap <wincap.exe> -Out <png> [-Wait 5] [-AppArgs '--scene ready --theme light']
# wincap = prototypes/gpui/tools/wincap.rs (Windows.Graphics.Capture; does not steal focus).
# NOTE: keep this file ASCII-only (Windows PowerShell 5.1).
param(
    [Parameter(Mandatory)] [string] $Exe,
    [Parameter(Mandatory)] [string] $Cap,
    [Parameter(Mandatory)] [string] $Out,
    [int] $Wait = 5,
    [string] $AppArgs = ''
)
$ErrorActionPreference = 'Stop'
$argList = @('--background', '--pos', '120,60') + ($AppArgs -split ' ' | Where-Object { $_ })
$p = Start-Process $Exe -ArgumentList $argList -PassThru
try {
    Start-Sleep -Seconds $Wait
    & $Cap $p.Id $Out
} finally {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
}
