# Measure startup-to-first-paint and idle footprint of the Rust applications.
# The applications write first-paint reports themselves so process creation and
# loader time are included. Memory/CPU/GPU memory are sampled from process start,
# through first paint and initial settling, and then at a short cadence to 30 s.
[CmdletBinding()]
param(
    [string]$ClipTrimExe,
    [string]$HighlightExe,
    [string]$OutDir,
    [string]$ClipTrimArgs = '',
    [string]$HighlightArgs = '',
    [string]$ClipTrimDataDir = '',
    [int]$Iterations = 5,
    [int]$IdleSeconds = 4,
    [int]$TimelineSeconds = 30,
    [int]$SampleMilliseconds = 250
)
$ErrorActionPreference = 'Stop'
if (-not $OutDir) {
    $OutDir = Join-Path $env:LOCALAPPDATA 'ClipTrim-dev-artifacts\hl-q1-dist\measurements'
}
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null

function Get-Median([double[]]$Values) {
    if ($null -eq $Values -or $Values.Count -eq 0) { return $null }
    $sorted = $Values | Sort-Object
    $middle = [int]($sorted.Count / 2)
    if (($sorted.Count % 2) -eq 1) { return [double]$sorted[$middle] }
    return (([double]$sorted[$middle - 1] + [double]$sorted[$middle]) / 2.0)
}

$script:GpuCounters = @{}
$script:GpuCounterRefreshUtc = [DateTime]::MinValue

function Update-GpuCounters {
    if (([DateTime]::UtcNow - $script:GpuCounterRefreshUtc).TotalMilliseconds -lt 1000) { return }
    try {
        $category = New-Object System.Diagnostics.PerformanceCounterCategory('GPU Process Memory')
        $instances = $category.GetInstanceNames()
    } catch {
        return
    }
    $seen = @{}
    foreach ($instance in $instances) {
        if ($instance -notmatch '^pid_(\d+)_luid_') { continue }
        $seen[$instance] = $true
        if (-not $script:GpuCounters.ContainsKey($instance)) {
            try {
                $script:GpuCounters[$instance] = @{
                    pid = [int]$Matches[1]
                    dedicated = New-Object System.Diagnostics.PerformanceCounter('GPU Process Memory', 'Dedicated Usage', $instance, $true)
                    shared = New-Object System.Diagnostics.PerformanceCounter('GPU Process Memory', 'Shared Usage', $instance, $true)
                }
            } catch {}
        } else {
            $script:GpuCounters[$instance].pid = [int]$Matches[1]
        }
    }
    foreach ($key in @($script:GpuCounters.Keys)) {
        if (-not $seen.ContainsKey($key)) {
            try { $script:GpuCounters[$key].dedicated.Dispose() } catch {}
            try { $script:GpuCounters[$key].shared.Dispose() } catch {}
            $script:GpuCounters.Remove($key)
        }
    }
    $script:GpuCounterRefreshUtc = [DateTime]::UtcNow
}

function Get-GpuUsageBytes {
    param([Parameter(Mandatory=$true)][int]$ProcessId)
    $result = [ordered]@{ dedicated = 0.0; shared = 0.0 }
    Update-GpuCounters
    $stale = @()
    foreach ($key in @($script:GpuCounters.Keys)) {
        $entry = $script:GpuCounters[$key]
        if ([int]$entry.pid -ne $ProcessId) { continue }
        try {
            $result.dedicated += [double]$entry.dedicated.NextValue()
            $result.shared += [double]$entry.shared.NextValue()
        } catch {
            $stale += $key
        }
    }
    foreach ($key in $stale) {
        try { $script:GpuCounters[$key].dedicated.Dispose() } catch {}
        try { $script:GpuCounters[$key].shared.Dispose() } catch {}
        $script:GpuCounters.Remove($key)
        $script:GpuCounterRefreshUtc = [DateTime]::MinValue
    }
    return $result
}

function Read-FootprintSample {
    param(
        [Parameter(Mandatory=$true)][System.Diagnostics.Process]$Process,
        [Parameter(Mandatory=$true)][DateTime]$ProcessStartUtc,
        [Parameter(Mandatory=$true)][string]$Phase
    )
    $Process.Refresh()
    if ($Process.HasExited) { return $null }
    $gpu = Get-GpuUsageBytes -ProcessId $Process.Id
    return [ordered]@{
        elapsed_ms = ([DateTime]::UtcNow - $ProcessStartUtc).TotalMilliseconds
        phase = $Phase
        working_set_mb = [double]$Process.WorkingSet64 / 1MB
        private_mb = [double]$Process.PrivateMemorySize64 / 1MB
        peak_working_set_mb = [double]$Process.PeakWorkingSet64 / 1MB
        peak_private_mb = [double]$Process.PeakPagedMemorySize64 / 1MB
        gpu_dedicated_mb = [double]$gpu.dedicated / 1MB
        gpu_shared_mb = [double]$gpu.shared / 1MB
        total_cpu_ms = $Process.TotalProcessorTime.TotalMilliseconds
    }
}

function Get-MaxSampleValue {
    param(
        [Parameter(Mandatory=$true)]$Samples,
        [Parameter(Mandatory=$true)][string]$Name
    )
    $values = @($Samples | ForEach-Object { [double]$_.$Name })
    if ($values.Count -eq 0) { return 0.0 }
    return ($values | Measure-Object -Maximum).Maximum
}

function Measure-OneApp {
    param(
        [Parameter(Mandatory=$true)][string]$Name,
        [Parameter(Mandatory=$true)][string]$Exe,
        [string]$DataDir = '',
        [string]$ExtraArgs = ''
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
        # Keep app stderr/stdout out of the measuring shell. PowerShell 5.1 otherwise
        # surfaces the app's startup diagnostic as a NativeCommandError and can also
        # keep a redirected pipeline open through the measured child process.
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        # Windows PowerShell 5.1 (.NET Framework) has no ArgumentList.
        $psi.Arguments = '--startup-report "{0}" --pos 30,30' -f $report
        if ($ExtraArgs) {
            $psi.Arguments += ' ' + $ExtraArgs
        }
        if ($Name -eq 'cliptrim') {
            $psi.EnvironmentVariables['CLIPTRIM_DATA_DIR'] = $DataDir
        }
        # The first PDH category enumeration can cost several hundred milliseconds.
        # Pay it before creating the measured process so the startup timeline stays dense.
        Update-GpuCounters
        $processStartUtc = [DateTime]::UtcNow
        $process = [System.Diagnostics.Process]::Start($psi)
        $timeline = @()
        $deadline = [DateTime]::UtcNow.AddSeconds(15)
        while (-not (Test-Path -LiteralPath $report -PathType Leaf) -and [DateTime]::UtcNow -lt $deadline) {
            $sample = Read-FootprintSample -Process $process -ProcessStartUtc $processStartUtc -Phase 'before_first_paint'
            if ($null -eq $sample) { throw "$Name run $i exited before first paint" }
            $timeline += $sample
            Start-Sleep -Milliseconds 100
        }
        if (-not (Test-Path -LiteralPath $report -PathType Leaf)) {
            try { $process.Kill() } catch {}
            throw "$Name run $i did not write a first-paint report"
        }
        $startup = Get-Content -LiteralPath $report -Raw | ConvertFrom-Json
        $firstPaintMs = [double]$startup.first_paint_ms_since_process

        # Let initial layout, decode/device probing, and worker startup settle before
        # the steady-state CPU measurement, while keeping the memory timeline dense.
        while (([DateTime]::UtcNow - $processStartUtc).TotalMilliseconds -lt ($firstPaintMs + 1500.0)) {
            $sample = Read-FootprintSample -Process $process -ProcessStartUtc $processStartUtc -Phase 'first_paint_to_settle'
            if ($null -eq $sample) { throw "$Name run $i exited before settling" }
            $timeline += $sample
            Start-Sleep -Milliseconds $SampleMilliseconds
        }

        $process.Refresh()
        $cpu0 = $process.TotalProcessorTime.TotalMilliseconds
        $t0 = [DateTime]::UtcNow
        $endWs = 0.0
        $endPrivate = 0.0
        $endGpuDedicated = 0.0
        $endGpuShared = 0.0
        $samples = [Math]::Max(1, [int][Math]::Ceiling($IdleSeconds * 1000.0 / $SampleMilliseconds))
        for ($s = 0; $s -lt $samples; $s++) {
            Start-Sleep -Milliseconds $SampleMilliseconds
            $sample = Read-FootprintSample -Process $process -ProcessStartUtc $processStartUtc -Phase 'steady_window'
            if ($null -eq $sample) { throw "$Name run $i exited during measurement" }
            $timeline += $sample
            $endWs = [double]$sample.working_set_mb * 1MB
            $endPrivate = [double]$sample.private_mb * 1MB
            $endGpuDedicated = [double]$sample.gpu_dedicated_mb * 1MB
            $endGpuShared = [double]$sample.gpu_shared_mb * 1MB
        }
        $process.Refresh()
        if ($process.HasExited) {
            throw "$Name run $i exited during measurement"
        }
        $cpu1 = $process.TotalProcessorTime.TotalMilliseconds
        $wallMs = ([DateTime]::UtcNow - $t0).TotalMilliseconds
        $cpuPercent = if ($wallMs -gt 0) { (($cpu1 - $cpu0) / $wallMs) * 100.0 } else { 0.0 }

        # Continue the short-cycle timeline to 30 s even though the compact summary
        # remains the settled first seconds. This is where delayed worker/device costs show up.
        while (([DateTime]::UtcNow - $processStartUtc).TotalMilliseconds -lt ($TimelineSeconds * 1000.0)) {
            $sample = Read-FootprintSample -Process $process -ProcessStartUtc $processStartUtc -Phase 'timeline_30s'
            if ($null -eq $sample) { throw "$Name run $i exited during the 30 s timeline" }
            $timeline += $sample
            Start-Sleep -Milliseconds $SampleMilliseconds
        }
        $last = $timeline[-1]
        try { $process.Kill() } catch {}
        $process.WaitForExit(3000) | Out-Null
        $runs += [ordered]@{
            iteration = $i
            main_ms = [double]$startup.main_ms_since_process
            first_paint_ms = $firstPaintMs
            working_set_mb = $endWs / 1MB
            private_mb = $endPrivate / 1MB
            gpu_dedicated_mb = $endGpuDedicated / 1MB
            gpu_shared_mb = $endGpuShared / 1MB
            peak_working_set_mb = Get-MaxSampleValue -Samples $timeline -Name 'working_set_mb'
            peak_private_mb = Get-MaxSampleValue -Samples $timeline -Name 'private_mb'
            peak_gpu_dedicated_mb = Get-MaxSampleValue -Samples $timeline -Name 'gpu_dedicated_mb'
            peak_gpu_shared_mb = Get-MaxSampleValue -Samples $timeline -Name 'gpu_shared_mb'
            at_30s = [ordered]@{
                working_set_mb = [double]$last.working_set_mb
                private_mb = [double]$last.private_mb
                gpu_dedicated_mb = [double]$last.gpu_dedicated_mb
                gpu_shared_mb = [double]$last.gpu_shared_mb
            }
            idle_cpu_percent_all_cores = $cpuPercent
            timeline = $timeline
        }
    }
    return [ordered]@{
        runs = $runs
        median = [ordered]@{
            first_paint_ms = Get-Median @($runs | ForEach-Object { [double]$_.first_paint_ms })
            working_set_mb = Get-Median @($runs | ForEach-Object { [double]$_.working_set_mb })
            private_mb = Get-Median @($runs | ForEach-Object { [double]$_.private_mb })
            gpu_dedicated_mb = Get-Median @($runs | ForEach-Object { [double]$_.gpu_dedicated_mb })
            gpu_shared_mb = Get-Median @($runs | ForEach-Object { [double]$_.gpu_shared_mb })
            peak_working_set_mb = Get-Median @($runs | ForEach-Object { [double]$_.peak_working_set_mb })
            peak_private_mb = Get-Median @($runs | ForEach-Object { [double]$_.peak_private_mb })
            peak_gpu_dedicated_mb = Get-Median @($runs | ForEach-Object { [double]$_.peak_gpu_dedicated_mb })
            peak_gpu_shared_mb = Get-Median @($runs | ForEach-Object { [double]$_.peak_gpu_shared_mb })
            idle_cpu_percent_all_cores = Get-Median @($runs | ForEach-Object { [double]$_.idle_cpu_percent_all_cores })
        }
    }
}

$result = [ordered]@{
    created_at = (Get-Date).ToString('o')
    iterations = $Iterations
    idle_seconds = $IdleSeconds
    timeline_seconds = $TimelineSeconds
    sample_milliseconds = $SampleMilliseconds
    cliptrim_args = $ClipTrimArgs
    highlight_args = $HighlightArgs
    cliptrim_data_dir = $ClipTrimDataDir
    apps = [ordered]@{}
}
if ($ClipTrimExe) {
    $data = if ($ClipTrimDataDir) { $ClipTrimDataDir } else { Join-Path $OutDir 'cliptrim-isolated-data' }
    New-Item -ItemType Directory -Path $data -Force | Out-Null
    $result.apps.cliptrim = Measure-OneApp -Name cliptrim -Exe $ClipTrimExe -DataDir $data -ExtraArgs $ClipTrimArgs
}
if ($HighlightExe) {
    $result.apps.highlight = Measure-OneApp -Name highlight -Exe $HighlightExe -DataDir '' -ExtraArgs $HighlightArgs
}
$outJson = Join-Path $OutDir 'measure-footprint.json'
$result | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $outJson -Encoding UTF8
foreach ($name in $result.apps.Keys) {
    $m = $result.apps[$name].median
    Write-Host ("{0}: first-paint {1:N1} ms, WS {2:N1} MB, private {3:N1} MB, GPU d/s {4:N1}/{5:N1} MB, peak WS/private {6:N1}/{7:N1} MB, idle CPU {8:N2}%" -f $name, $m.first_paint_ms, $m.working_set_mb, $m.private_mb, $m.gpu_dedicated_mb, $m.gpu_shared_mb, $m.peak_working_set_mb, $m.peak_private_mb, $m.idle_cpu_percent_all_cores)
}
Write-Host "wrote $outJson"
