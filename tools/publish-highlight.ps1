# Highlight editor (hl-app) self-contained x64 distribution.
# Builds hl-app in release mode, app-local copies the Visual C++ runtime,
# writes license notices and build-info.json, and creates a zip.
# No ffmpeg or mpv is bundled. AMF is loaded dynamically from the AMD driver
# when rendering; the app starts without it and falls back where supported.
#
# CARGO_TARGET_DIR handling matches tools\rust-check.ps1: one fixed shared
# target outside OneDrive. Do not set CARGO_TARGET_DIR in the caller.
#
# Usage:
#   .\tools\publish-highlight.ps1
#   .\tools\publish-highlight.ps1 -InstallDirectory out\dist-highlight\Highlight `
#       -ZipPath out\dist-highlight\Highlight-win-x64.zip
[CmdletBinding()]
param(
    [string]$InstallDirectory,
    [string]$ZipPath
)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
# $PSScriptRoot is empty in default parameter expressions on Windows PowerShell 5.1.
if (-not $InstallDirectory) { $InstallDirectory = Join-Path $projectRoot 'out\dist-highlight\Highlight' }
if (-not $ZipPath) { $ZipPath = Join-Path $projectRoot 'out\dist-highlight\Highlight-win-x64.zip' }
$installPath = [IO.Path]::GetFullPath($InstallDirectory)
$appExePath = Join-Path $installPath 'hl-app.exe'

# sccache rustc crashes were reproducible in this repository; keep the same
# policy as rust-check.ps1 unless explicitly opted in.
if ($env:CLIPTRIM_USE_SCCACHE -ne '1') {
    $env:RUSTC_WRAPPER = ''
    $env:CARGO_BUILD_RUSTC_WRAPPER = ''
}

# One fixed shared target dir for every clone/worktree/session copy. This must
# stay in sync with rust-check.ps1 and must not be overridden by the caller.
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA 'cargo-targets\cliptrim'
    Write-Host "CARGO_TARGET_DIR is unset; using $env:CARGO_TARGET_DIR"
}

# Serialize all entry points that share the target dir (see toolsshared-target-lock.ps1).
. (Join-Path $PSScriptRoot "shared-target-lock.ps1")
Enter-SharedTargetLock -Purpose "publish-highlight"
Sync-SharedTargetCheckout -RepoRoot (Split-Path $PSScriptRoot -Parent) -TargetDir $env:CARGO_TARGET_DIR
$releaseDir = Join-Path $env:CARGO_TARGET_DIR 'release'

# Locate redistributable Visual C++ runtime DLLs. Static CRT is intentionally
# not used: libucrt math results can differ from ucrtbase.dll by more than the
# C# differential-test tolerance. App-local DLLs make the distribution work on
# a PC without the VC++ redistributable installed.
function Resolve-VcRuntimeDirectory {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path -LiteralPath $vswhere -PathType Leaf) {
        $install = & $vswhere -latest -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($install) {
            $redist = Join-Path $install 'VC\Redist\MSVC'
            if (Test-Path -LiteralPath $redist -PathType Container) {
                $latest = Get-ChildItem -LiteralPath $redist -Directory |
                    Sort-Object { try { [version]$_.Name } catch { [version]'0.0' } } -Descending |
                    Select-Object -First 1
                if ($latest) {
                    $crt = Get-ChildItem -LiteralPath (Join-Path $latest.FullName 'x64') -Directory |
                        Where-Object { $_.Name -like 'Microsoft.VC*.CRT' } |
                        Select-Object -First 1
                    if ($crt) { return $crt.FullName }
                }
            }
        }
    }
    if (Test-Path -LiteralPath "$env:windir\System32\vcruntime140.dll" -PathType Leaf) {
        return "$env:windir\System32"
    }
    return ''
}


function Resolve-WindowsResourceCompiler {
    # embed-resource の SDK 探索が環境によって落ちることがあるため、見つかる場合は
    # rc.exe を明示する（見つからない場合は従来どおり embed-resource に任せる）。
    $kitRoots = @(
        'C:\Program Files (x86)\Windows Kits\10\bin',
        'C:\Program Files\Windows Kits\10\bin'
    )
    foreach ($kitRoot in $kitRoots) {
        if (-not (Test-Path -LiteralPath $kitRoot -PathType Container)) { continue }
        $versions = Get-ChildItem -LiteralPath $kitRoot -Directory | Sort-Object Name -Descending
        foreach ($version in $versions) {
            $rc = Join-Path $version.FullName 'x64\rc.exe'
            if (Test-Path -LiteralPath $rc -PathType Leaf) { return $rc }
        }
    }
    return ''
}

Push-Location $projectRoot
try {
    $rcCompiler = Resolve-WindowsResourceCompiler
    if ($rcCompiler -and -not $env:RC) { $env:RC = $rcCompiler }
    Write-Host 'cargo build --release -p hl-app -p hl-mcp...'
    & cargo build --release --locked -p hl-app -p hl-mcp -p hl-analysis --bins
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed (exit code $LASTEXITCODE)." }
    $builtExe = Join-Path $releaseDir 'hl-app.exe'
    if (-not (Test-Path -LiteralPath $builtExe -PathType Leaf)) {
        throw "release output is missing: $builtExe"
    }

    # Only overwrite a directory created by this script (or an empty one).
    if (Test-Path -LiteralPath $installPath -PathType Container) {
        $previousOutput = Test-Path -LiteralPath (Join-Path $installPath 'build-info.json') -PathType Leaf
        $isEmpty = -not (Get-ChildItem -LiteralPath $installPath -Force | Select-Object -First 1)
        if (-not ($previousOutput -or $isEmpty)) {
            throw "install directory is non-empty and was not created by this script: $installPath"
        }
        Remove-Item -LiteralPath $installPath -Recurse -Force
    }
    New-Item -ItemType Directory -Path $installPath -Force | Out-Null
    Copy-Item -LiteralPath $builtExe -Destination $installPath -Force
    # MCP server for AI clients (stdio). Optional for users; the editor does not need it.
    $builtMcp = Join-Path $releaseDir 'hl-mcp.exe'
    if (-not (Test-Path -LiteralPath $builtMcp -PathType Leaf)) { throw "release output is missing: $builtMcp" }
    Copy-Item -LiteralPath $builtMcp -Destination $installPath -Force

    Write-Host 'copying Visual C++ runtime DLLs...'
    $vcRuntimeDirectory = Resolve-VcRuntimeDirectory
    if (-not $vcRuntimeDirectory) {
        throw 'redistributable Visual C++ runtime DLLs were not found (vcruntime140.dll).'
    }
    $vcRuntimeNames = @(
        'vcruntime140.dll', 'vcruntime140_1.dll', 'vcruntime140_threads.dll',
        'msvcp140.dll', 'msvcp140_1.dll', 'msvcp140_2.dll',
        'msvcp140_atomic_wait.dll', 'msvcp140_codecvt_ids.dll',
        'concrt140.dll', 'vccorlib140.dll'
    )
    $vcRuntimeFiles = @()
    foreach ($name in $vcRuntimeNames) {
        $source = Join-Path $vcRuntimeDirectory $name
        if (Test-Path -LiteralPath $source -PathType Leaf) {
            Copy-Item -LiteralPath $source -Destination $installPath -Force
            $vcRuntimeFiles += $name
        }
    }
    if (-not ($vcRuntimeFiles -contains 'vcruntime140.dll')) {
        throw "vcruntime140.dll is missing in $vcRuntimeDirectory."
    }
    $vcRuntimeVersion = (Get-Item -LiteralPath (Join-Path $installPath 'vcruntime140.dll')).VersionInfo.ProductVersion

    Write-Host 'writing license notices...'
    $licenseDirectory = Join-Path $installPath 'licenses'
    New-Item -ItemType Directory -Path $licenseDirectory -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $releaseDir 'hl-audio-template.exe') -Destination $installPath
    Copy-Item -LiteralPath (Join-Path $projectRoot 'LICENSE') -Destination $licenseDirectory
    Copy-Item -LiteralPath (Join-Path $projectRoot 'vendor\gpui-pre\LICENSE-APACHE') -Destination $licenseDirectory

    # cargo tree gives the dependency closure actually used by hl-app (normal
    # dependencies only). The license token is empty for workspace crates and a
    # few crates without metadata, so keep those rows explicit rather than
    # dropping them silently.
    $rustNoticesPath = Join-Path $licenseDirectory 'RUST-THIRD-PARTY.txt'
    $treeFormat = '{p} {l}'
    $treeLines = & cargo tree --locked -p hl-app --target x86_64-pc-windows-msvc --edges normal --prefix none --format $treeFormat 2>$null
    if ($LASTEXITCODE -eq 0 -and $treeLines) {
        $dependencyLines = $treeLines |
            ForEach-Object { $_.TrimEnd() -replace ' \(\*\)$', '' } |
            Where-Object { $_ -and $_ -notlike 'hl-app v*' -and $_ -notlike 'hl-render v*' -and $_ -notlike 'hl-analysis v*' -and $_ -notlike 'hl-editlist v*' -and $_ -notlike 'cliptrim-core v*' -and $_ -notlike 'cliptrim-media v*' } |
            Sort-Object -Unique
    } else {
        $dependencyLines = @('cargo tree failed; inspect Cargo.lock for the complete dependency list')
    }
    @(
        'Highlight editor (hl-app) third-party Rust crates',
        '',
        'Format: package-id license. The dependency closure is for normal target dependencies of hl-app on x86_64-pc-windows-msvc.'
        ''
    ) + $dependencyLines | Set-Content -LiteralPath $rustNoticesPath -Encoding UTF8

    @'
Highlight editor third-party software

Bundled files:
- hl-app.exe
- hl-mcp.exe (MCP server for AI clients, stdio: hl-mcp.exe --workspace <folder>)
- vcruntime140*.dll / msvcp140*.dll and other Microsoft Visual C++ runtime DLLs

Not bundled:
- ffmpeg, ffprobe, mpv: not used by this distribution
- AMF runtime: amfrt64.dll is part of the AMD graphics driver and is loaded
  dynamically only when AMF encoding is used

Microsoft Visual C++ runtime
- Redistributable files copied from Visual Studio VC\Redist\MSVC or the
  installed system runtime
- (c) Microsoft Corporation

Rust crates
- Package IDs and license fields: RUST-THIRD-PARTY.txt
- Built with the Rust toolchain recorded in build-info.json
'@ | Set-Content -LiteralPath (Join-Path $licenseDirectory 'THIRD-PARTY-NOTICES.txt') -Encoding UTF8

    @'
Highlight editor

Double-click hl-app.exe to start the editor.
No account, command-line setup, ffmpeg, mpv, or SDK installation is required.

AMF encoding uses the AMD graphics driver when available. On systems without a
compatible AMF driver the application falls back to the supported Media
Foundation path or reports the render failure without affecting editing.

Move or copy the whole folder, not just the exe: the Visual C++ runtime DLLs
next to the exe are required on PCs without the VC++ redistributable.
'@ | Set-Content -LiteralPath (Join-Path $installPath 'README-FIRST.txt') -Encoding UTF8

    $workspaceVersion = ([regex]::Match(
        (Get-Content -LiteralPath (Join-Path $projectRoot 'Cargo.toml') -Raw),
        '(?m)^version\s*=\s*"([^"]+)"')).Groups[1].Value
    $manifest = [ordered]@{
        CreatedAt = (Get-Date).ToString('o')
        Architecture = 'win-x64'
        Flavor = 'highlight-editor'
        Profile = 'release'
        RustcVersion = (& rustc --version 2>$null)
        WorkspaceVersion = $workspaceVersion
        Executable = $appExePath
        BundledTools = @()
        ExternalRuntimeExpectations = [ordered]@{
            Amf = 'AMD driver (dynamic, optional)'
            Ffmpeg = 'not used'
            Mpv = 'not used'
            UniversalCrt = 'Windows 10/11 system component'
        }
        VcRuntimeVersion = $vcRuntimeVersion
        VcRuntimeFiles = $vcRuntimeFiles
        SourceRevision = (& git rev-parse HEAD 2>$null)
        SourceTreeDirty = [bool](& git status --porcelain 2>$null)
    }
    $manifest | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $installPath 'build-info.json') -Encoding UTF8

    if ($ZipPath) {
        $zipFullPath = [IO.Path]::GetFullPath($ZipPath)
        New-Item -ItemType Directory -Path (Split-Path -Parent $zipFullPath) -Force | Out-Null
        if (Test-Path -LiteralPath $zipFullPath) { Remove-Item -LiteralPath $zipFullPath -Force }
        Write-Host 'creating distribution zip...'
        Compress-Archive -LiteralPath $installPath -DestinationPath $zipFullPath -CompressionLevel Optimal
        Write-Host "zip created: $zipFullPath"
    }

    $files = Get-ChildItem -LiteralPath $installPath -Recurse -File
    $totalBytes = ($files | Measure-Object -Property Length -Sum).Sum
    Write-Host ("distribution: {0} files / {1:N1} MB" -f $files.Count, ($totalBytes / 1MB))
    Write-Host "created: $appExePath"
}
finally { Pop-Location }
