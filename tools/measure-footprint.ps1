# Measure startup-to-first-paint and idle footprint of the Rust applications.
# The applications write first-paint reports themselves so process creation and
# loader time are included. Memory/CPU are sampled after the window settles.
[CmdletBinding()]
param(
    [string]$ClipTrimExe,
    [string]$HighlightExe,
    [string]$OutDir,
    [int]$Iterations = 5,
    [int]$IdleSeconds = 4
)
$ErrorActionPreference = 'Stop'
if (-not $OutDir) {
    $OutDir = Join-Path $env:LOCALAPPDATA 'ClipTrim-dev-artifacts\hl-q1-dist\measurements'
}
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null

function Get-Median([double[]]$Values) {
    if (-not $Values -or $Values.Count -eq 0) { return $null }
    $sorted = $Values | Sort-Object
    $middle = [int]($sorted.Count / 2)
    if (($sorted.Count % 2) -eq 1) { return [double]$sorted[$middle] }
    return (([double]$sorted[$middle - 1] + [double]$sorted[$middle]) / 2.0)
}

function Measure-OneApp {
    param(
        [Parameter(Mandatory=$true)][string]$Name,
        [Parameter(Mandatory=$true)][string]$Exe,
        [string]$DataDir = ''
    )
    if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) { throw "missing exe: $Exe" }
    $Exe = [IO.Path]::GetFullPath($Exe)
    $runs = @()
    for ($i = 1; $i -le $Iterations; $i++) {
        $report = Join-Path $OutDir "$Name-startup-$i.json"
        Remove-Item -LiteralPath $report -Force -ErrorAction SilentlyContinue
        $psi = [System.Diagnostics.ProcessStartInfo]::new()
        $psi.FileName = $Exe
        $psi.UseShellExecute = $false
        $psi.CreateNoWindow = $false
        # Windows PowerShell 5.1 (.NET Framework) has no ArgumentList.
        $psi.Arguments = '--startup-report "{0}" --pos 30,30' -f $report
        if ($Name -eq 'cliptrim') {
            $psi.EnvironmentVariables['CLIPTRIM_DATA_DIR'] = $DataDir
        }
        $process = [System.Diagnostics.Process]::Start($psi)
        $deadline = [DateTime]::UtcNow.AddSeconds(15)
        while (-not (Test-Path -LiteralPath $report -PathType Leaf) -and [DateTime]::UtcNow -lt $deadline) {
            Start-Sleep -Milliseconds 80
        }
        if (-not (Test-Path -LiteralPath $report -PathType Leaf)) {
            try { $process.Kill() } catch {}
            throw "$Name run $i did not write a first-paint report"
        }
        $startup = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json

        # Let initial layout, decode/device probing, and worker startup settle before sampling.
        Start-Sleep -Milliseconds 1500
        $process.Refresh()
        $cpu0 = $process.TotalProcessorTime.TotalMilliseconds
        $t0 = [DateTime]::UtcNow
        $peakWs = [double]$process.WorkingSet64
        $peakPrivate = [double]$process.PrivateMemorySize64
        $samples = [Math]::Max(1, $IdleSeconds * 2)
        for ($s = 0; $s -lt $samples; $s++) {
            Start-Sleep -Milliseconds 500
            $process.Refresh()
            if ($process.HasExited) { break }
            $peakWs = [Math]::Max($peakWs, [double]$process.WorkingSet64)
            $peakPrivate = [Math]::Max($peakPrivate, [double]$process.PrivateMemorySize64)
        }
        $process.Refresh()
        if ($process.HasExited) {
            throw "$Name run $i exited during measurement"
        }
        $endWs = [double]$process.WorkingSet64
        $endPrivate = [double]$process.PrivateMemorySize64
        $cpu1 = $process.TotalProcessorTime.TotalMilliseconds
        $wallMs = ([DateTime]::UtcNow - $t0).TotalMilliseconds
        $cpuPercent = if ($wallMs -gt 0) { (($cpu1 - $cpu0) / $wallMs) * 100.0 } else { 0.0 }
        try { $process.Kill() } catch {}
        $process.WaitForExit(3000) | Out-Null
        $runs += [ordered]@{
            iteration = $i
            main_ms = [double]$startup.main_ms_since_process
            first_paint_ms = [double]$startup.first_paint_ms_since_process
            working_set_mb = $endWs / 1MB
            private_mb = $endPrivate / 1MB
            peak_working_set_mb = $peakWs / 1MB
            peak_private_mb = $peakPrivate / 1MB
            idle_cpu_percent_all_cores = $cpuPercent
        }
    }
    return [ordered]@{
        runs = $runs
        median = [ordered]@{
            first_paint_ms = Get-Median @($runs | ForEach-Object { [double]$_.first_paint_ms })
            working_set_mb = Get-Median @($runs | ForEach-Object { [double]$_.working_set_mb })
            private_mb = Get-Median @($runs | ForEach-Object { [double]$_.private_mb })
            idle_cpu_percent_all_cores = Get-Median @($runs | ForEach-Object { [double]$_.idle_cpu_percent_all_cores })
        }
    }
}

$result = [ordered]@{
    created_at = (Get-Date).ToString('o')
    iterations = $Iterations
    idle_seconds = $IdleSeconds
    apps = [ordered]@{}
}
if ($ClipTrimExe) {
    $data = Join-Path $OutDir 'cliptrim-isolated-data'
    New-Item -ItemType Directory -Path $data -Force | Out-Null
    $result.apps.cliptrim = Measure-OneApp -Name cliptrim -Exe $ClipTrimExe -DataDir $data
}
if ($HighlightExe) {
    $result.apps.highlight = Measure-OneApp -Name highlight -Exe $HighlightExe -DataDir ''
}
$outJson = Join-Path $OutDir 'measure-footprint.json'
$result | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $outJson -Encoding UTF8
foreach ($name in $result.apps.Keys) {
    $m = $result.apps[$name].median
    Write-Host ("{0}: first-paint {1:N1} ms, WS {2:N1} MB, private {3:N1} MB, idle CPU {4:N2}%" -f $name, $m.first_paint_ms, $m.working_set_mb, $m.private_mb, $m.idle_cpu_percent_all_cores)
}
Write-Host "wrote $outJson"
