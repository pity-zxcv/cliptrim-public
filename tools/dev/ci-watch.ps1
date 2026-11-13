# 開発用: out\ci\req\*.txt の要求を順に処理する監視ループ（決まった操作だけを実行する）。
# 起動: powershell -NoProfile -ExecutionPolicy Bypass -File tools\dev\ci-watch.ps1
# 要求ファイルの中身: 1 行目に操作名（build / test-core / test-media / test-storage / test-integration /
#   harness / lint / publish / learn-status / all）。test-* は "test-core Filter" のように
#   2 語目にテスト名フィルター（英数字と ._=~|&! のみ）を付けられる。
# 結果: out\ci\res\<id>.log と out\ci\res\<id>.done（終了コード）。stop を送ると終了する。
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
Set-Location $root
$env:DOTNET_ROOT = (Resolve-Path '.dotnet').Path
$env:PATH = "$env:DOTNET_ROOT;$env:PATH"
$env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
$env:DOTNET_NOLOGO = '1'
$env:DOTNET_CLI_UI_LANGUAGE = 'en'
$env:VSLANG = '1033'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$OutputEncoding = [Text.Encoding]::UTF8
$dotnet = Join-Path $env:DOTNET_ROOT 'dotnet.exe'
$req = Join-Path $root 'out\ci\req'; $res = Join-Path $root 'out\ci\res'
New-Item -ItemType Directory -Force -Path $req, $res | Out-Null
Write-Host "ci-watch: $root を監視中（Ctrl+C で終了）"
while ($true) {
  $f = Get-ChildItem -LiteralPath $req -Filter '*.txt' -File -ErrorAction SilentlyContinue | Sort-Object LastWriteTime | Select-Object -First 1
  if (-not $f) { Start-Sleep -Milliseconds 700; continue }
  $id = $f.BaseName
  $line = (Get-Content -LiteralPath $f.FullName -Raw -ErrorAction SilentlyContinue)
  Remove-Item -LiteralPath $f.FullName -Force -ErrorAction SilentlyContinue
  if ($null -eq $line) { continue }
  $wt = ''
  $trim = $line.Trim()
  if ($trim -match '^wt=([a-z0-9-]+)\s+(.*)$') { $wt = $Matches[1]; $trim = $Matches[2] }
  $parts = $trim -split '\s+', 2
  $name = $parts[0]; $filter = if ($parts.Count -gt 1) { $parts[1] } else { '' }
  if ($name -eq 'stop') { break }
  if ($filter -and ($filter -notmatch '^[A-Za-z0-9_.=~|&!]+$')) { 'bad filter' | Set-Content (Join-Path $res "$id.log"); '2' | Set-Content (Join-Path $res "$id.done"); continue }
  $log = Join-Path $res "$id.log"
  Write-Host "[$(Get-Date -Format HH:mm:ss)] $id : $wt $name $filter"
  . (Join-Path $PSScriptRoot 'ci-actions.ps1')   # 毎回読み直す（監視を再起動せずに操作を変更できる）
  $sw = [Diagnostics.Stopwatch]::StartNew()
  if ($wt) { $wtPath = Join-Path $root ".wt\$wt"; if (-not (Test-Path $wtPath)) { "no worktree $wt" | Set-Content $log; '2' | Set-Content (Join-Path $res "$id.done"); continue }; Set-Location $wtPath }
  $code = 0
  try {
    $out = @(Invoke-Action $name $filter)
    $code = $out[$out.Count-1]
    if ($out.Count -gt 1) { $out[0..($out.Count-2)] | Out-File -LiteralPath $log -Encoding utf8 } else { '' | Out-File -LiteralPath $log -Encoding utf8 }
  }
  catch { $_ | Out-String | Out-File -LiteralPath $log -Encoding utf8; $code = 99 }
  "elapsed: $([int]$sw.Elapsed.TotalSeconds)s" | Out-File -LiteralPath $log -Append -Encoding utf8
  Set-Location $root
  "$code" | Set-Content -LiteralPath (Join-Path $res "$id.done")
  Write-Host "  -> $code ($([int]$sw.Elapsed.TotalSeconds)s)"
}
