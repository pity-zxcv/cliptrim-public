# ClipTrim Rust quality gate (docs/rust-rewrite-plan.md section 6).
#
#   powershell -File tools\rust-check.ps1
#
# Runs: build (0 warnings, RUSTFLAGS=-D warnings) -> clippy (-D warnings)
# -> fmt --check -> test.
# If CARGO_TARGET_DIR is unset, uses one fixed shared target dir
# (%LOCALAPPDATA%\cargo-targets\cliptrim) for every clone/worktree/session copy,
# so the target dir stays outside OneDrive and cannot multiply. Cargo dedupes
# dependency artifacts by content fingerprint and serializes concurrent builds
# with its own lock. (Per-clone hashing cost 150-200 GB/day when parallel
# orchestration agents each built in their own ephemeral copies.)
# In CI mode (CLIPTRIM_CI=1), leaves CARGO_TARGET_DIR unset so Cargo uses the
# workspace target dir, and skips the shared-target lock and checkout sync.
# Exits non-zero on failure.
#
# NOTE: keep this file ASCII-only (or save as UTF-8 with BOM); Windows
# PowerShell 5.1 misreads non-ASCII UTF-8 without BOM.

$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)

# Some Windows installs have the pinned toolchain but no rustup shims.
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $toml = Get-Content -LiteralPath rust-toolchain.toml -Raw
    if ($toml -match 'channel\s*=\s*"([^"]+)"') {
        $bin = Join-Path $env:USERPROFILE ".rustup\toolchains\$($Matches[1])-x86_64-pc-windows-msvc\bin"
        if (Test-Path -LiteralPath (Join-Path $bin "cargo.exe")) {
            $env:Path = "$bin;$env:Path"
        }
    }
}
if (-not (Get-Command deslop-please -ErrorAction SilentlyContinue)) {
    throw "Structural lint is required. Run cargo install deslop-please --version 0.3.0 --locked"
}

# rustc crashed (0xc0000005 / 0xc0000374) several times only when run through sccache.
# Bypass the wrapper unless CLIPTRIM_USE_SCCACHE=1.

if ($env:CLIPTRIM_USE_SCCACHE -ne "1") {
    $env:RUSTC_WRAPPER = ""
    $env:CARGO_BUILD_RUSTC_WRAPPER = ""
}

$ciMode = $env:CLIPTRIM_CI -eq "1"

if (-not $ciMode) {
    if (-not $env:CARGO_TARGET_DIR) {
        # ONE shared target dir for every clone, worktree and ephemeral session copy of
        # this repository. Cargo fingerprints artifacts by compiler version, flags and
        # dependency graph, so sharing across clones is safe; its own file lock keeps
        # concurrent builds correct. (The previous git-common-dir hash scheme spawned a
        # separate ~15 GB target for every ephemeral orchestration session copy and cost
        # 150-200 GB per day; do not reintroduce per-path hashing.)
        $env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA "cargo-targets\cliptrim"
        Write-Host "CARGO_TARGET_DIR is unset; using $env:CARGO_TARGET_DIR"
    }

    # Serialize all entry points that share the target dir (see tools\shared-target-lock.ps1).
    . (Join-Path $PSScriptRoot "shared-target-lock.ps1")
    Enter-SharedTargetLock -Purpose "rust-check"
    Sync-SharedTargetCheckout -RepoRoot (Split-Path $PSScriptRoot -Parent) -TargetDir $env:CARGO_TARGET_DIR
} else {
    Write-Host "CLIPTRIM_CI=1; using Cargo's default workspace target dir and skipping shared-target lock/sync"
}


function Resolve-WindowsResourceCompiler {
    # embed-resource's SDK lookup can crash on this machine; prefer the newest
    # installed Windows 10 SDK rc.exe when one is present.
    $kitRoots = @(
        'C:\Program Files (x86)\Windows Kits\10\bin',
        'C:\Program Files\Windows Kits\10\bin'
    )
    foreach ($kitRoot in $kitRoots) {
        if (-not (Test-Path -LiteralPath $kitRoot -PathType Container)) { continue }
        foreach ($version in (Get-ChildItem -LiteralPath $kitRoot -Directory | Sort-Object Name -Descending)) {
            $rc = Join-Path $version.FullName 'x64\rc.exe'
            if (Test-Path -LiteralPath $rc -PathType Leaf) { return $rc }
        }
    }
    return ''
}

$rcCompiler = Resolve-WindowsResourceCompiler
if ($rcCompiler -and -not $env:RC) { $env:RC = $rcCompiler }

function Invoke-Step($name, [scriptblock]$body) {
    Write-Host ""
    Write-Host "=== $name ==="
    & $body
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FAILED: $name (exit $LASTEXITCODE)"
        exit $LASTEXITCODE
    }
}

Invoke-Step "cargo build --workspace --all-targets" {
    $env:RUSTFLAGS = "-D warnings"
    try {
        & cargo build --workspace --all-targets
    } finally {
        Remove-Item Env:\RUSTFLAGS -ErrorAction SilentlyContinue
    }
}

Invoke-Step "cargo clippy --workspace --all-targets -- -D warnings" {
    & cargo clippy --workspace --all-targets -- -D warnings
}

Invoke-Step "cargo fmt --check" {
    & cargo fmt --all -- --check
}

# Check every structural diagnostic in the workspace.
Invoke-Step "deslop-please (structural lint)" {
    & deslop-please
}

Invoke-Step "cargo test --workspace" {
    if ($ciMode) {
        # Rust has no runtime skip status; passing tests hide captured output by
        # default. In CI, show the SKIP lines that explain environment-dependent
        # tests which returned early.
        & cargo test --workspace -- --nocapture
    } else {
        & cargo test --workspace
    }
}

Write-Host ""
Write-Host "OK: build / clippy / fmt / deslop / test all passed"
