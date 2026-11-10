# .NET 10 SDK をリポジトリ内 .dotnet へ導入する（システムには入れない）
param(
    [string]$Channel = '10.0',
    [string]$InstallDir = '.dotnet'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if (-not (Test-Path '.\tools\dotnet-install.ps1')) {
        New-Item -ItemType Directory -Force -Path '.\tools' | Out-Null
        Invoke-WebRequest -Uri 'https://dot.net/v1/dotnet-install.ps1' -OutFile '.\tools\dotnet-install.ps1' -UseBasicParsing
    }

    if (Test-Path (Join-Path $InstallDir 'dotnet.exe')) {
        Write-Host "既に存在します: $InstallDir"
    }
    else {
        & '.\tools\dotnet-install.ps1' -Channel $Channel -InstallDir $InstallDir -NoPath
    }

    $env:DOTNET_ROOT = (Resolve-Path $InstallDir).Path
    $env:PATH = "$env:DOTNET_ROOT;$env:PATH"
    & (Join-Path $InstallDir 'dotnet.exe') --version
}
finally {
    Pop-Location
}
