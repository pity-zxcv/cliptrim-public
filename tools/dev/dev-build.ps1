<#
.SYNOPSIS
リポジトリの .dotnet でビルド・テスト・UiHarness を実行する（ビルドロックつき）。

.EXAMPLE
.\tools\dev\dev-build.ps1 -Build -Test -Harness

.EXAMPLE
.\tools\dev\dev-build.ps1 -Project src\ClipTrim.Core\ClipTrim.Core.csproj -Build
#>
param(
    [string]$Project = 'ClipTrim.slnx',
    [switch]$Build,
    [switch]$Test,
    [switch]$Harness
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'dev-lib.ps1')

if (-not ($Build -or $Test -or $Harness)) { $Build = $true }

Invoke-DevBuildLocked {
    param($dotnet)
    $repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
    Set-Location $repo
    $full = if ([System.IO.Path]::IsPathRooted($Project)) { $Project } else { Join-Path $repo $Project }
    $code = 0

    if ($Build) {
        Write-Output "=== build $full"
        & $dotnet build $full -nologo -v m
        if ($LASTEXITCODE -ne 0) { $code = $LASTEXITCODE }
    }

    if ($Test -and $code -eq 0) {
        Write-Output "=== test"
        & $dotnet test $full -nologo -v q
        if ($LASTEXITCODE -ne 0) { $code = $LASTEXITCODE }
    }

    if ($Harness -and $code -eq 0) {
        Write-Output "=== UiHarness"
        & $dotnet run --project (Join-Path $repo 'src\ClipTrim.WinUI\UiHarness\UiHarness.csproj') --no-build
        if ($LASTEXITCODE -ne 0) { $code = $LASTEXITCODE }
    }

    if ($code -ne 0) { exit $code }
}
