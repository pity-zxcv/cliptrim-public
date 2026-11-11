# ClipTrim の性能・検証の実測スクリプト
# 使い方: .\tools\measure.ps1 [-Source "<動画パス>"] [-SkipBuild]
#
# 実測する内容:
#   1) ソリューションビルドと全テスト
#   2) CLI: probe / index（コールド・ウォーム）/ 保存+Standard 検証
#   3) アプリ: 開く→最初のフレーム / 索引完成（コールド・ウォーム）/ 保存→強検証
# 出力は表形式で表示し、詳細は out\measure\ に残す。

param(
    [string]$Source = 'D:\obs\Replay 2026-11-07 15-13-25.mp4',
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'

# ネイティブコマンドの stderr は PS 5.1 ではエラーレコードになる。計測中だけ抑止する。
function Measure-Native([scriptblock]$Block) {
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $ms = (Measure-Command $Block).TotalMilliseconds
    $ErrorActionPreference = $previous
    return $ms
}

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $env:DOTNET_ROOT = (Resolve-Path '.dotnet').Path
    $env:PATH = "$env:DOTNET_ROOT;$env:PATH"
    $dotnet = Join-Path $env:DOTNET_ROOT 'dotnet.exe'
    $outDir = Join-Path $root 'out\measure'
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    # 実利用の状態と保存先を汚さないよう、計測専用のデータ領域を使う。
    $dataDir = Join-Path $outDir 'appdata'
    $appExportDir = Join-Path $outDir 'app-export'
    New-Item -ItemType Directory -Force -Path $dataDir, $appExportDir | Out-Null
    @{ SchemaVersion = 1; LastOutputDirectory = $appExportDir } |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $dataDir 'settings.json') -Encoding utf8
    $previousDataDir = $env:CLIPTRIM_DATA_DIR
    $env:CLIPTRIM_DATA_DIR = $dataDir
    $indexCache = Join-Path $dataDir 'cache\index'
    $appLog = Join-Path $dataDir 'logs\desktop.log'
    $trackedApps = [Collections.Generic.List[Diagnostics.Process]]::new()
    $appExe = Join-Path $root 'src\ClipTrim.Desktop\bin\Debug\net10.0-windows10.0.19041.0\win-x64\ClipTrim.Desktop.exe'
    $cliExe = Join-Path $root 'src\ClipTrim.Cli\bin\Debug\net10.0\cliptrim.exe'
    $results = [ordered]@{}

    if (-not $SkipBuild) {
        $ErrorActionPreference = 'Continue'
        & $dotnet build ClipTrim.slnx -v q --nologo
        $ErrorActionPreference = 'Stop'
    }

    $ErrorActionPreference = 'Continue'
    foreach ($t in @(
        @('Core', 'tests\ClipTrim.Core.Tests\ClipTrim.Core.Tests.csproj'),
        @('Media', 'tests\ClipTrim.Media.Tests\ClipTrim.Media.Tests.csproj'),
        @('Storage', 'tests\ClipTrim.Storage.Tests\ClipTrim.Storage.Tests.csproj'))) {
        $line = & $dotnet test $t[1] -v q --nologo 2>&1 | Select-String -Pattern '合格:' | Select-Object -Last 1
        $results["test:$($t[0])"] = if ($line) { $line.Line.Trim() } else { 'no result' }
    }
    $env:CLIPTRIM_MEDIA_TESTS = '1'
    $line = & $dotnet test 'tests\ClipTrim.IntegrationTests\ClipTrim.IntegrationTests.csproj' -v q --nologo 2>&1 | Select-String -Pattern '合格:' | Select-Object -Last 1
    $results['test:Integration'] = if ($line) { $line.Line.Trim() } else { 'no result' }
    Remove-Item Env:\CLIPTRIM_MEDIA_TESTS -ErrorAction SilentlyContinue
    $line = & $dotnet run --project 'src\ClipTrim.WinUI\UiHarness\UiHarness.csproj' 2>&1 | Select-String -Pattern '結果:' | Select-Object -Last 1
    $results['test:UiHarness'] = if ($line) { $line.Line.Trim() } else { 'no result' }
    $ErrorActionPreference = 'Stop'

    # probe は --no-sha256 で解析時間だけを測る（既定は 2.38GB の指紋計算を含むため）。
    $probeMs = (1..3 | ForEach-Object { Measure-Native { & $cliExe probe $Source --no-sha256 2>&1 | Out-Null } } | Sort-Object)[1]
    $results['cli.probe.ms'] = [math]::Round($probeMs, 1)

    $coldMs = (1..3 | ForEach-Object {
        Remove-Item $indexCache -Recurse -Force -ErrorAction SilentlyContinue
        Measure-Native { & $cliExe index $Source 2>&1 | Out-Null }
    } | Sort-Object)[1]
    $results['cli.index.cold.ms'] = [math]::Round($coldMs, 1)

    $warmMs = (1..3 | ForEach-Object { Measure-Native { & $cliExe index $Source 2>&1 | Out-Null } } | Sort-Object)[1]
    $results['cli.index.warm.ms'] = [math]::Round($warmMs, 1)

    $dest = Join-Path $outDir 'export'
    Remove-Item $dest -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force -Path $dest | Out-Null
    $exportJson = Join-Path $outDir 'export.json'
    $exportMs = Measure-Native {
        & $cliExe export --source $Source --out $dest --range 10.20-20.10 2>$null | Set-Content -Encoding utf8 $exportJson
    }
    $results['cli.export.standard.ms'] = [math]::Round($exportMs, 1)
    $json = Get-Content $exportJson -Raw | ConvertFrom-Json
    $results['cli.export.elapsedMs'] = $json.elapsedMs
    $results['cli.export.size'] = $json.clips[0].size
    $results['cli.export.verify'] = $json.clips[0].verification.summary
    $results['cli.export.priming'] = $json.clips[0].audioPrimingMode

    function Measure-AppOpen([bool]$clearCache) {
        if ($clearCache) { Remove-Item $indexCache -Recurse -Force -ErrorAction SilentlyContinue }
        if (Test-Path $appLog) { Remove-Item $appLog -Force }
        $app = Start-Process -FilePath $appExe -ArgumentList @('--open', ('"' + $Source + '"')) -PassThru
        $trackedApps.Add($app)
        Start-Sleep -Seconds 10
        if (-not $app.HasExited) { Stop-Process -Id $app.Id -Force }
        $lines = Get-Content $appLog -ErrorAction SilentlyContinue
        $first = $lines | Select-String -Pattern 'first frame (\d+) ms' | Select-Object -Last 1
        $index = $lines | Select-String -Pattern 'index ready (\d+) ms' | Select-Object -Last 1
        [pscustomobject]@{
            FirstFrameMs = if ($first) { [int]$first.Matches[0].Groups[1].Value } else { -1 }
            IndexReadyMs = if ($index) { [int]$index.Matches[0].Groups[1].Value } else { -1 }
        }
    }

    $cold = Measure-AppOpen -clearCache $true
    $results['app.firstFrame.cold.ms'] = $cold.FirstFrameMs
    $results['app.indexReady.cold.ms'] = $cold.IndexReadyMs
    $warm = Measure-AppOpen -clearCache $false
    $results['app.firstFrame.warm.ms'] = $warm.FirstFrameMs
    $results['app.indexReady.warm.ms'] = $warm.IndexReadyMs

    if (Test-Path $appLog) { Remove-Item $appLog -Force }
    Remove-Item $appExportDir -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force -Path $appExportDir | Out-Null
    $autotestApp = Start-Process -FilePath $appExe -ArgumentList @('--open', ('"' + $Source + '"'), '--autotest') -PassThru
    $trackedApps.Add($autotestApp)
    Start-Sleep -Seconds 150
    if (-not $autotestApp.HasExited) { Stop-Process -Id $autotestApp.Id -Force }
    $exportMs = -1
    $strongMs = -1
    $strongReady = 'unknown'
    foreach ($line in (Get-Content $appLog -ErrorAction SilentlyContinue)) {
        if ($line -match '\[auto\].*export finished \((\d+) ms\)') { $exportMs = [int]$matches[1] }
        if ($line -match '\[auto\].*strong verification: ready=(\w+) \((\d+) ms\)') {
            $strongReady = $matches[1]
            $strongMs = [int]$matches[2]
        }
    }
    $results['app.export.ms'] = $exportMs
    $results['app.strongVerification.ms'] = $strongMs
    $results['app.strongVerification.ready'] = $strongReady

    Write-Host ''
    Write-Host '=== results ==='
    $results.GetEnumerator() | ForEach-Object { '{0,-32} {1}' -f $_.Key, $_.Value }
    $results.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" } | Set-Content -Encoding utf8 (Join-Path $outDir 'results.txt')
}
finally {
    foreach ($tracked in $trackedApps) {
        if (-not $tracked.HasExited) { Stop-Process -Id $tracked.Id -Force }
    }
    $env:CLIPTRIM_DATA_DIR = $previousDataDir
    Pop-Location
}
