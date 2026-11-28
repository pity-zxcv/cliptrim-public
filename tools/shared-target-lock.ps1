# Serializes every build entry point that uses the shared cargo target dir
# (%LOCALAPPDATA%\cliptrim-target\shared): rust-check.ps1, publish-rust.ps1,
# publish-highlight.ps1. Parallel agents building into the same target caused
# rustc 0xc0000005 crashes and LNK1201 PDB write failures (2026-11), and a
# publish must also finish copying artifacts before another build relinks them.
#
# The lock is a named mutex owned by the calling PowerShell process. It is held
# until the process exits; Windows releases an abandoned mutex automatically if
# the process dies, and the next waiter takes it over. Do not call this from a
# long-lived interactive shell (the lock would be held until that shell exits);
# run the scripts with `powershell -File`.
#
# Set CLIPTRIM_NO_TARGET_LOCK=1 to skip the lock (diagnostics only).
#
# NOTE: keep this file ASCII-only (Windows PowerShell 5.1 misreads non-ASCII
# UTF-8 without BOM).

function Enter-SharedTargetLock {
    param([string]$Purpose = 'build')

    if ($env:CLIPTRIM_NO_TARGET_LOCK -eq '1') {
        Write-Host "shared target lock skipped (CLIPTRIM_NO_TARGET_LOCK=1)"
        return
    }

    $name = 'Local\cliptrim-shared-target'
    $created = $false
    $mutex = New-Object System.Threading.Mutex($false, $name, [ref]$created)
    $started = Get-Date
    $acquired = $false
    while (-not $acquired) {
        try {
            $acquired = $mutex.WaitOne([TimeSpan]::FromSeconds(60))
        } catch [System.Threading.AbandonedMutexException] {
            # The previous holder exited without releasing; ownership passes to us.
            $acquired = $true
        }
        if (-not $acquired) {
            $waited = [int]((Get-Date) - $started).TotalSeconds
            Write-Host "waiting for the shared target lock ($Purpose, pid $PID): another build or publish is running ($waited s so far)"
        }
    }
    # Keep a reference for the life of the process so the mutex is not collected.
    $script:CliptrimSharedTargetMutex = $mutex
    $waitedTotal = [int]((Get-Date) - $started).TotalSeconds
    Write-Host "shared target lock acquired ($Purpose, pid $PID, waited $waitedTotal s)"
}

function Sync-SharedTargetCheckout {
    # Cargo decides whether a workspace crate is fresh from file mtimes, and the
    # artifact names of workspace members do not depend on the checkout path.
    # With one shared target dir, a build from another worktree therefore leaves
    # artifacts that this checkout would wrongly treat as up to date (its own
    # sources are older than that build). When the previous builder was a
    # different checkout, bump the mtime of this checkout's sources so cargo
    # rebuilds the workspace crates from them. Call after Enter-SharedTargetLock.
    param([string]$RepoRoot, [string]$TargetDir)

    if (-not $TargetDir) { return }
    $root = (Resolve-Path $RepoRoot).Path.ToLowerInvariant()
    if (-not (Test-Path -LiteralPath $TargetDir)) { New-Item -ItemType Directory -Path $TargetDir -Force | Out-Null }
    $marker = Join-Path $TargetDir '.last-checkout'
    $previous = ''
    if (Test-Path -LiteralPath $marker) { $previous = (Get-Content -LiteralPath $marker -Raw -Encoding UTF8).Trim() }
    if ($previous -ne $root) {
        $now = Get-Date
        $count = 0
        foreach ($dir in @('crates', 'vendor')) {
            $path = Join-Path $RepoRoot $dir
            if (-not (Test-Path -LiteralPath $path)) { continue }
            Get-ChildItem -LiteralPath $path -Recurse -File -Include '*.rs', 'Cargo.toml', '*.hlsl', '*.wgsl', '*.json' -ErrorAction SilentlyContinue |
                Where-Object { -not $_.FullName.ToLowerInvariant().Contains([IO.Path]::DirectorySeparatorChar + 'target' + [IO.Path]::DirectorySeparatorChar) } |
                ForEach-Object { $_.LastWriteTime = $now; $count++ }
        }
        $label = if ($previous) { $previous } else { '(none)' }
        Write-Host "shared target was last built from $label; refreshed $count source mtimes so this checkout rebuilds from its own sources"
    }
    Set-Content -LiteralPath $marker -Value $root -Encoding UTF8
}
