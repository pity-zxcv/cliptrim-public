# 実測: 起動〜最初のフレーム / ズーム・パンのフレーム時間（--bench）/ アイドル・再生中の CPU とメモリ / exe サイズ。
# 使い方: powershell -File tools/measure.ps1 -OutDir <dir> [-Runs 3]
param([Parameter(Mandatory)] [string] $OutDir, [int] $Runs = 3, [int] $SampleSec = 10)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $root 'target\release\cliptrim-gpui.exe'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$cores = [Environment]::ProcessorCount

# 1) bench（起動時間 + ズーム/パン 360 フレーム）
$benches = @()
for ($i = 1; $i -le $Runs; $i++) {
    $out = Join-Path $OutDir "bench-$i.json"
    $p = Start-Process $exe -ArgumentList @('--background', '--pos', '200,120', '--bench', $out, '--exit-after-bench') -PassThru
    if (-not $p.WaitForExit(90000)) { Stop-Process -Id $p.Id -Force; throw 'bench timeout' }
    $benches += (Get-Content $out -Raw -Encoding UTF8 | ConvertFrom-Json)
}

function Get-MpvChild([int] $parentId) {
    $c = Get-CimInstance Win32_Process -Filter "Name='mpv.exe' AND ParentProcessId=$parentId"
    if ($c) { Get-Process -Id $c.ProcessId } else { $null }
}
function Sample([string] $label, [string[]] $extra) {
    $p = Start-Process $exe -ArgumentList (@('--background', '--pos', '200,120') + $extra) -PassThru
    try {
        Start-Sleep -Seconds 8
        $app = Get-Process -Id $p.Id; $mpv = Get-MpvChild $p.Id
        $a0 = $app.TotalProcessorTime; $m0 = $mpv.TotalProcessorTime; $t0 = Get-Date
        Start-Sleep -Seconds $SampleSec
        $app.Refresh(); $mpv.Refresh()
        $wall = ((Get-Date) - $t0).TotalSeconds
        [pscustomobject]@{
            state = $label
            app_cpu_core_pct = [math]::Round(($app.TotalProcessorTime - $a0).TotalSeconds / $wall * 100, 1)
            app_cpu_total_pct = [math]::Round(($app.TotalProcessorTime - $a0).TotalSeconds / $wall / $cores * 100, 2)
            app_ws_mb = [math]::Round($app.WorkingSet64 / 1MB, 1)
            app_private_mb = [math]::Round($app.PrivateMemorySize64 / 1MB, 1)
            mpv_cpu_core_pct = [math]::Round(($mpv.TotalProcessorTime - $m0).TotalSeconds / $wall * 100, 1)
            mpv_ws_mb = [math]::Round($mpv.WorkingSet64 / 1MB, 1)
            mpv_private_mb = [math]::Round($mpv.PrivateMemorySize64 / 1MB, 1)
        }
    } finally {
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        Start-Sleep -Seconds 1
    }
}
$idle = Sample 'idle' @('--seek', '52.4')
$play = Sample 'playing' @('--autoplay')

$size = (Get-Item $exe).Length
$summary = [pscustomobject]@{
    cores = $cores
    exe_bytes = $size
    exe_mb = [math]::Round($size / 1MB, 2)
    first_paint_ms = ($benches | ForEach-Object { [math]::Round($_.first_paint_ms_since_process, 1) })
    first_video_frame_ms = ($benches | ForEach-Object { [math]::Round($_.first_video_frame_ms_since_process, 1) })
    main_ms = ($benches | ForEach-Object { [math]::Round($_.main_ms_since_process, 1) })
    zoom_pan_work_p50_ms = ($benches | ForEach-Object { [math]::Round($_.work_ms.p50, 2) })
    zoom_pan_work_p95_ms = ($benches | ForEach-Object { [math]::Round($_.work_ms.p95, 2) })
    zoom_pan_interval_p50_ms = ($benches | ForEach-Object { [math]::Round($_.interval_ms.p50, 2) })
    zoom_pan_interval_p95_ms = ($benches | ForEach-Object { [math]::Round($_.interval_ms.p95, 2) })
    probe_ms = ($benches | ForEach-Object { $_.probe_ms })
    index_ms = ($benches | ForEach-Object { $_.index_ms })
    thumbs_ms = ($benches | ForEach-Object { $_.thumbs_ms })
    idle = $idle
    playing = $play
}
$summary | ConvertTo-Json -Depth 4 | Out-File -Encoding utf8 (Join-Path $OutDir "summary.json")
