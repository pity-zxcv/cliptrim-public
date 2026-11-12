<#
.SYNOPSIS
開発用のビルド補助（ビルドロック）。複数の担当が同じ作業ツリーでビルド・テストを
同時に走らせると bin/obj のロックで失敗するため、端末内の名前付きミューテックスで直列化する。
#>

$script:DevBuildMutexName = 'Local\ClipTrimDevBuildLock'

function Enter-DevBuildLock {
    param([int]$TimeoutSeconds = 1800)
    $mutex = New-Object System.Threading.Mutex($false, $script:DevBuildMutexName)
    if (-not $mutex.WaitOne([TimeSpan]::FromSeconds($TimeoutSeconds))) {
        $mutex.Dispose()
        throw "ビルドロックの取得がタイムアウトしました（$TimeoutSeconds 秒）"
    }
    return $mutex
}

function Exit-DevBuildLock {
    param($Mutex)
    if ($null -eq $Mutex) { return }
    try { $Mutex.ReleaseMutex() } catch { }
    $Mutex.Dispose()
}

function Get-DevDotnet {
    $repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
    $dotnetRoot = Join-Path $repo '.dotnet'
    $dotnet = Join-Path $dotnetRoot 'dotnet.exe'
    if (-not (Test-Path $dotnet)) { throw "dotnet がありません: $dotnet" }
    $env:DOTNET_ROOT = $dotnetRoot
    $env:PATH = "$dotnetRoot;$env:PATH"
    return $dotnet
}

function Invoke-DevBuildLocked {
    param(
        [Parameter(Mandatory = $true)][scriptblock]$Action,
        [int]$TimeoutSeconds = 1800
    )
    $dotnet = Get-DevDotnet
    $mutex = Enter-DevBuildLock -TimeoutSeconds $TimeoutSeconds
    try { & $Action $dotnet } finally { Exit-DevBuildLock $mutex }
}
