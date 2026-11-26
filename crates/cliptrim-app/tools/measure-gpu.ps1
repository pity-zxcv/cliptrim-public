# Measure cliptrim-app GPU cost with the fake scene.
# Keep this file ASCII-only (Windows PowerShell 5.1 misreads UTF-8 without BOM).
param(
  [Parameter(Mandatory)][string]$Exe,
  [Parameter(Mandatory)][ValidateSet('playing','paused')][string]$Mode,
  [Parameter(Mandatory)][ValidateSet('on','off')][string]$Glass,
  [Parameter(Mandatory)][ValidateSet('normal','max')][string]$SizeMode,
  [int]$Warmup=2,
  [int]$Seconds=10,
  [Parameter(Mandatory)][string]$OutPrefix
)
$ErrorActionPreference='Stop'
$appArgs = @('--pos','120,60','--size','1442x901','--fake','--theme','dark','--no-mpv','--glass',$Glass)
if ($SizeMode -eq 'max') { $appArgs += '--maximized' }
if ($Mode -eq 'playing') { $appArgs += @('--scene','review','--play-at','0.5') } else { $appArgs += @('--scene','review','--pause-at','0.5') }
$psi = [System.Diagnostics.ProcessStartInfo]::new()
$psi.FileName = $Exe
$psi.Arguments = (($appArgs | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }) -join ' ')
$psi.UseShellExecute = $false
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true
$psi.Environment['DEVHUB_GPUI_GPUTIME'] = '1'
$psi.Environment['DEVHUB_GPUI_GPUTIME_FRAMES'] = '60'
$p = [System.Diagnostics.Process]::new()
$p.StartInfo = $psi
[void]$p.Start()
$samples = New-Object System.Collections.Generic.List[object]
try {
  # Prime the PDH counters, then sample live counter instances. typeperf was not
  # used for the final numbers: its fixed wildcard column set stopped reporting
  # this process's GPU engine after a few seconds even while rendering continued.
  Start-Sleep -Seconds $Warmup
  # Prime at the measurement boundary so the first sample does not include startup or warm-up work.
  try { Get-Counter '\GPU Engine(*)\Utilization Percentage','\GPU Process Memory(*)\Dedicated Usage' -ErrorAction SilentlyContinue | Out-Null } catch {}
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  while ($sw.Elapsed.TotalSeconds -lt $Seconds) {
    $all = (Get-Counter '\GPU Engine(*)\Utilization Percentage','\GPU Process Memory(*)\Dedicated Usage' -ErrorAction SilentlyContinue).CounterSamples
    $eng = @($all | Where-Object { $_.Path -like '*gpu engine*' -and $_.InstanceName -like "pid_$($p.Id)_*" })
    $memc = @($all | Where-Object { $_.Path -like '*gpu process memory*' -and $_.InstanceName -like "pid_$($p.Id)_*" })
    $util = 0.0; foreach($c in $eng){ $util += [double]$c.CookedValue }
    $util3d = 0.0; foreach($c in ($eng | Where-Object { $_.InstanceName -like '*engtype_3d*' })){ $util3d += [double]$c.CookedValue }
    $mem = 0.0; foreach($c in $memc){ $mem += [double]$c.CookedValue }
    $samples.Add([pscustomobject]@{ t=$sw.Elapsed.TotalSeconds; util=$util; util3d=$util3d; memBytes=$mem })
    Start-Sleep -Milliseconds 200
  }
} finally {
  if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
}
$stderr = $p.StandardError.ReadToEnd()
$stdout = $p.StandardOutput.ReadToEnd()
$errPath = "$OutPrefix.stderr.txt"
$outPath = "$OutPrefix.stdout.txt"
$samplePath = "$OutPrefix.samples.csv"
Set-Content -Path $errPath -Value $stderr -Encoding UTF8
Set-Content -Path $outPath -Value $stdout -Encoding UTF8
$samples | Export-Csv -Path $samplePath -NoTypeInformation -Encoding UTF8
$gpuLines = @($stderr -split "`r?`n" | Where-Object { $_ -like 'GPUTIME*' })
$frames=0; $frameWeighted=0.0; $frameMax=0.0; $bdWeighted=0.0; $bdMax=0.0
foreach($line in ($gpuLines | Select-Object -Skip 1)){
  if($line -match 'frames=(\d+) frame avg=([0-9.]+)ms .* max=([0-9.]+)ms backdrop avg=([0-9.]+)ms .* max=([0-9.]+)ms'){
    $n=[int]$Matches[1]; $frames += $n
    $frameWeighted += $n*[double]$Matches[2]; $frameMax=[Math]::Max($frameMax,[double]$Matches[3])
    $bdWeighted += $n*[double]$Matches[4]; $bdMax=[Math]::Max($bdMax,[double]$Matches[5])
  }
}
function Avg($values){ if(@($values).Count -eq 0){0}else{($values | Measure-Object -Average).Average} }
function Max($values){ if(@($values).Count -eq 0){0}else{($values | Measure-Object -Maximum).Maximum} }
$result=[pscustomobject]@{
  mode=$Mode; glass=$Glass; sizeMode=$SizeMode; pid=$p.Id; seconds=$Seconds; samples=$samples.Count
  gpuUtilAvg=[double](Avg ($samples | ForEach-Object util)); gpuUtilMax=[double](Max ($samples | ForEach-Object util))
  gpu3dAvg=[double](Avg ($samples | ForEach-Object util3d)); gpu3dMax=[double](Max ($samples | ForEach-Object util3d))
  dedicatedMBAvg=[double]((Avg ($samples | ForEach-Object memBytes))/1MB); dedicatedMBMax=[double]((Max ($samples | ForEach-Object memBytes))/1MB)
  timedFrames=$frames; frameMsAvg=$(if($frames){$frameWeighted/$frames}else{$null}); frameMsMax=$(if($frames){$frameMax}else{$null})
  backdropMsAvg=$(if($frames){$bdWeighted/$frames}else{$null}); backdropMsMax=$(if($frames){$bdMax}else{$null})
  gpuTimeLines=[Math]::Max(0,$gpuLines.Count - 1); stderr=$errPath; stdout=$outPath; samplesCsv=$samplePath
}
$jsonPath = "$OutPrefix.json"
$result | ConvertTo-Json -Depth 4 | Set-Content -Path $jsonPath -Encoding UTF8
$result | ConvertTo-Json -Compress
