# ClipTrim Rust quality gate (docs/rust-rewrite-plan.md section 6).
#
#   powershell -File tools\rust-check.ps1
#
# Runs: build (0 warnings, RUSTFLAGS=-D warnings) -> clippy (-D warnings)
# -> fmt --check -> test.
# If CARGO_TARGET_DIR is unset, uses %LOCALAPPDATA%\cliptrim-target\<repo hash> so the
# target dir stays outside OneDrive. The hash is of the git common dir, so every
# worktree of the same repository shares ONE target dir: cargo dedupes dependency
# artifacts across worktrees and serializes concurrent builds with its own lock.
# (Per-checkout hashing cost 200+ GB when many Orca worktrees were active.)
# Exits non-zero on failure.
#
# NOTE: keep this file ASCII-only (or save as UTF-8 with BOM); Windows
# PowerShell 5.1 misreads non-ASCII UTF-8 without BOM.

$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)

# rustc crashed (0xc0000005 / 0xc0000374) several times only when run through sccache.
# Bypass the wrapper unless CLIPTRIM_USE_SCCACHE=1.

if ($env:CLIPTRIM_USE_SCCACHE -ne "1") {
    $env:RUSTC_WRAPPER = ""
    $env:CARGO_BUILD_RUSTC_WRAPPER = ""
}

if (-not $env:CARGO_TARGET_DIR) {
    # Share one target dir across all worktrees of this repository: key by the git
    # common dir (same for every worktree, different across clones). Cargo's own
    # file lock keeps concurrent builds correct; artifacts are content-keyed and reused.
    $root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path.ToLowerInvariant()
    $common = (& git rev-parse --git-common-dir 2>$null)
    if ($LASTEXITCODE -eq 0 -and $common) {
        # --git-common-dir is relative to the cwd (the repo root we cd'ed into) or absolute.
        $commonPath = if ([System.IO.Path]::IsPathRooted($common)) { $common } else { Join-Path $root $common }
        $resolved = Resolve-Path $commonPath -ErrorAction SilentlyContinue
        if ($resolved) { $root = $resolved.Path.ToLowerInvariant() }
    }
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $hash = -join ($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($root))[0..5] | ForEach-Object { $_.ToString("x2") })
    $env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA ("cliptrim-target\" + $hash)
    Write-Host "CARGO_TARGET_DIR is unset; using $env:CARGO_TARGET_DIR"
}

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

# Structural lint (deep modules, narrow interfaces). Baseline lives in
# .deslop-please.allow; only NEW violations fail the gate. Requires
# `cargo install deslop-please` and the rust-analyzer component.
if (Get-Command deslop-please -ErrorAction SilentlyContinue) {
    Invoke-Step "deslop-please (structural lint, baseline: .deslop-please.allow)" {
        & deslop-please --allow .deslop-please.allow
    }
} else {
    Write-Host "deslop-please not installed; skipping structural lint (cargo install deslop-please)"
}

Invoke-Step "cargo test --workspace" {
    & cargo test --workspace
}

Write-Host ""
Write-Host "OK: build / clippy / fmt / deslop / test all passed"
