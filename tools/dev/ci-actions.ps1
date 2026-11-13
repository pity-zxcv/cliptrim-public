# ci-watch.ps1 が要求ごとに読み直す操作表。
$tests = @{
  'test-core' = 'tests\ClipTrim.Core.Tests\ClipTrim.Core.Tests.csproj'
  'test-media' = 'tests\ClipTrim.Media.Tests\ClipTrim.Media.Tests.csproj'
  'test-storage' = 'tests\ClipTrim.Storage.Tests\ClipTrim.Storage.Tests.csproj'
  'test-integration' = 'tests\ClipTrim.IntegrationTests\ClipTrim.IntegrationTests.csproj'
}
function Invoke-Action([string]$name, [string]$filter) {
  switch ($name) {
    'build' { & $dotnet build ClipTrim.slnx -v q --nologo 2>&1; return $LASTEXITCODE }
    'harness' { & $dotnet run --project 'src\ClipTrim.WinUI\UiHarness\UiHarness.csproj' 2>&1; return $LASTEXITCODE }
    'lint' { & powershell -NoProfile -ExecutionPolicy Bypass -File 'tools\lint-grid.ps1' 2>&1; return $LASTEXITCODE }
    'publish' { & powershell -NoProfile -ExecutionPolicy Bypass -File 'tools\publish-app.ps1' 2>&1; return $LASTEXITCODE }
    'learn-status' { & $dotnet run --project 'src\ClipTrim.Cli' -- learn status 2>&1; & $dotnet run --project 'src\ClipTrim.Cli' -- learn eval 2>&1; return $LASTEXITCODE }
    'all' {
      $code = 0
      foreach ($a in @('build','test-core','test-media','test-storage','test-integration','harness','lint')) {
        "===== $a ====="; $o = @(Invoke-Action $a ''); $c = $o[$o.Count-1]; if ($o.Count -gt 1) { $o[0..($o.Count-2)] }; if ($c -ne 0) { $code = $c; "!!!!! $a failed ($c)" }
      }
      return $code
    }
    default {
      if ($tests.ContainsKey($name)) {
        $args2 = @('test', $tests[$name], '-v', 'q', '--nologo')
        if ($filter) { $args2 += @('--filter', $filter) }
        if ($name -eq 'test-integration') { $env:CLIPTRIM_MEDIA_TESTS = '1' }
        & $dotnet @args2 2>&1
        $c = $LASTEXITCODE
        Remove-Item Env:\CLIPTRIM_MEDIA_TESTS -ErrorAction SilentlyContinue
        return $c
      }
      "unknown action: $name"; return 2
    }
  }
}
