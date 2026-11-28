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
