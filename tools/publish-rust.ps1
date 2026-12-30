# ClipTrim Rust版の自己完結 x64 配布物を作る（docs/rust-rewrite-plan.md の R6a）。
# cargo build --release で cliptrim-app / cliptrim-cli をビルドし、
# tools\fetch-media-tools.ps1 が固定バージョン・SHA-256 検証済みで取得した
# mpv を、cliptrim-media のツール解決順で見つかる tools\ 配置で同梱する。
# ffmpeg/ffprobe は同梱しない（N6: 保存・検証・probe/index・サムネイル・波形は
# すべてネイティブ実装。フォールバック経路だけが ffmpeg を使うため、入った
# 環境ではそちらが自動で使われる）。
# Visual C++ ランタイム（vcruntime140*.dll）は再頒布パッケージの導入に頼らないよう
# VC\Redist の DLL を exe と同じフォルダーに app-local 同梱する（R6b）。
# （静的 CRT = -C target-feature=+crt-static は、libucrt の数学関数が
#   ucrtbase.dll と 1ulp を超えてずれ、C# 版との差分試験を壊すため使わない。）
# C# 版の publish-app.ps1 に対応する Rust 版。
#
# CARGO_TARGET_DIR と sccache の扱いは tools\rust-check.ps1 と同じ
# （target は OneDrive の外、sccache は既定オフ）。
#
# 使い方:
#   .\tools\publish-rust.ps1
#   .\tools\publish-rust.ps1 -InstallDirectory out\dist-rust\ClipTrim `
#       -ZipPath out\dist-rust\ClipTrim-rust-win-x64.zip
[CmdletBinding()]
param(
    [string]$InstallDirectory,
    [string]$MpvPath,
    [string]$ZipPath,
    # mpv を同梱する（既定は同梱しない。再生は alhazen が既定エンジンで、mpv は
    # CLIPTRIM_PLAYER=mpv の退避経路。同梱しない場合その退避は別途 mpv を用意した環境だけで効く）
    [switch]$IncludeMpv
)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
# $PSScriptRoot は param の既定値式では空になる（PowerShell 5.1）ため本文で決める。
if (-not $InstallDirectory) { $InstallDirectory = Join-Path $projectRoot 'out\dist-rust\ClipTrim' }
$installPath = [IO.Path]::GetFullPath($InstallDirectory)
$appExePath = Join-Path $installPath 'cliptrim-app.exe'
$cliExePath = Join-Path $installPath 'cliptrim.exe'
$pinnedRoot = Join-Path $projectRoot 'third_party\media-tools\extracted'

# sccache 経由の rustc が不安定（0xc0000005 / 0xc0000374）なため既定では外す。
# CLIPTRIM_USE_SCCACHE=1 で有効にできる（rust-check.ps1 と同じ方針）。
if ($env:CLIPTRIM_USE_SCCACHE -ne '1') {
    $env:RUSTC_WRAPPER = ''
    $env:CARGO_BUILD_RUSTC_WRAPPER = ''
}

# target は OneDrive の外に置く。worktree・セッション複製をまたいで 1 つの
# 固定 shared target を使う（rust-check.ps1 と同じ決め方。複製ごとの target を
# 増やさない）。
if (-not $env:CARGO_TARGET_DIR) {
    $env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA 'cargo-targets\cliptrim'
    Write-Host "CARGO_TARGET_DIR is unset; using $env:CARGO_TARGET_DIR"
}

# Serialize all entry points that share the target dir (see toolsshared-target-lock.ps1).
. (Join-Path $PSScriptRoot "shared-target-lock.ps1")
Enter-SharedTargetLock -Purpose "publish-rust"
Sync-SharedTargetCheckout -RepoRoot (Split-Path $PSScriptRoot -Parent) -TargetDir $env:CARGO_TARGET_DIR
$releaseDir = Join-Path $env:CARGO_TARGET_DIR 'release'

function Resolve-Tool([string]$ExplicitPath, [string]$Name, [string]$PinnedFilter) {
    if ($ExplicitPath) {
        $resolved = (Resolve-Path -LiteralPath $ExplicitPath).Path
        if (-not (Test-Path -LiteralPath $resolved -PathType Leaf)) { throw "実行ファイルではありません: $resolved" }
        return $resolved
    }
    # 既定は固定バージョンの同梱物。無ければ取得スクリプトを実行する。
    $extractedDir = Join-Path $pinnedRoot $Name
    if (-not (Test-Path -LiteralPath $extractedDir -PathType Container)) {
        & (Join-Path $PSScriptRoot 'fetch-media-tools.ps1')
    }
    $candidate = Get-ChildItem -LiteralPath $extractedDir -Recurse -File -Filter $PinnedFilter |
        Select-Object -First 1
    if (-not $candidate) {
        throw "固定バージョンの $PinnedFilter が $extractedDir にありません。tools\fetch-media-tools.ps1 の結果を確認してください。"
    }
    return $candidate.FullName
}

function Copy-Tool([string]$Source, [string]$Destination) {
    New-Item -ItemType Directory -Path $Destination -Force | Out-Null
    Copy-Item -LiteralPath $Source -Destination $Destination -Force
    # shared buildの依存DLLと、mpvのD3Dコンパイラーも同梱する。
    Get-ChildItem -LiteralPath (Split-Path -Parent $Source) -Filter '*.dll' -File |
        ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $Destination -Force }
}

# exe のインポートにある VC++ ランタイム DLL（vcruntime140*.dll / msvcp140*.dll）を
# exe と同じフォルダーへ app-local 配置するための、再頒布可能 DLL の置き場所を探す。
# 見つからなければ空文字列（同梱は VC 再頒布の導入に依存したまま＝自己完結でないので
# その場合はスクリプトを止める）。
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
    # フォールバック: 既に導入済みの VC 再頒布（同一バイナリ）。
    if (Test-Path -LiteralPath "$env:windir\System32\vcruntime140.dll" -PathType Leaf) {
        return "$env:windir\System32"
    }
    return ''
}

$mpv = ''
$pinnedTools = $false
if ($IncludeMpv -or $MpvPath) {
    $mpv = Resolve-Tool $MpvPath 'mpv' 'mpv.exe'
    $pinnedTools = -not $MpvPath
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
    Write-Host 'cargo build --release（cliptrim-app / cliptrim-cli）を実行しています...'
    & cargo build --release --locked -p cliptrim-cli -p cliptrim-app -p hl-analysis --bins
    if ($LASTEXITCODE -ne 0) { throw "cargo build に失敗しました（終了コード $LASTEXITCODE）。" }
    foreach ($exe in @('cliptrim-app.exe', 'cliptrim.exe')) {
        if (-not (Test-Path -LiteralPath (Join-Path $releaseDir $exe) -PathType Leaf)) {
            throw "release 出力がありません: $releaseDir\$exe"
        }
    }

    # 配置先は必ずこのスクリプトの出力だけで構成する。前回の出力か空の場所以外には
    # 中身を消して配置しない（誤って別フォルダーを指したときに残存物を消さないため）。
    if (Test-Path -LiteralPath $installPath -PathType Container) {
        $previousOutput = Test-Path -LiteralPath (Join-Path $installPath 'build-info.json') -PathType Leaf
        $isEmpty = -not (Get-ChildItem -LiteralPath $installPath -Force | Select-Object -First 1)
        if (-not ($previousOutput -or $isEmpty)) {
            throw "配置先が空でなく、このスクリプトの出力でもありません（build-info.json なし）: $installPath"
        }
        Remove-Item -LiteralPath $installPath -Recurse -Force
    }
    New-Item -ItemType Directory -Path $installPath -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $releaseDir 'cliptrim-app.exe') -Destination $installPath -Force
    Copy-Item -LiteralPath (Join-Path $releaseDir 'cliptrim.exe') -Destination $installPath -Force

    Write-Host 'Visual C++ ランタイムを同梱しています...'
    # exe と同じフォルダーの app-local 配置。VC 再頒布パッケージの導入に頼らずに済む。
    # （静的 CRT は libucrt の数学関数が ucrtbase.dll とずれ、C# 版との差分試験を
    #   壊すため使わない。debug 版（*d.dll）は再頒布不可なので対象外。）
    $vcRuntimeDirectory = Resolve-VcRuntimeDirectory
    if (-not $vcRuntimeDirectory) {
        throw 'Visual C++ ランタイムの再頒布 DLL（vcruntime140.dll）が見つかりません。Visual Studio の VC ツールまたは VC 再頒布パッケージを確認してください。'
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
        throw "vcruntime140.dll が $vcRuntimeDirectory にありません。"
    }
    $vcRuntimeVersion = (Get-Item -LiteralPath (Join-Path $installPath 'vcruntime140.dll')).VersionInfo.ProductVersion

    $licenseDirectory = Join-Path $installPath 'licenses'
    New-Item -ItemType Directory -Path $licenseDirectory -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $releaseDir 'hl-audio-template.exe') -Destination $installPath
    Copy-Item -LiteralPath (Join-Path $projectRoot 'LICENSE') -Destination $licenseDirectory
    Copy-Item -LiteralPath (Join-Path $projectRoot 'vendor\gpui-pre\LICENSE-APACHE') -Destination $licenseDirectory

    if ($mpv) {
        Write-Host '再生ツールを同梱しています...'
        # cliptrim-media の解決順（tools.rs: tools\mpv）に合わせる。
        $mpvDestination = Join-Path $installPath 'tools\mpv'
        Copy-Tool $mpv $mpvDestination
        # mpv.com はコンソール出力用の伴走EXE。あれば同梱してバージョン確認に使う。
        $mpvCom = Join-Path (Split-Path -Parent $mpv) 'mpv.com'
        if (Test-Path -LiteralPath $mpvCom -PathType Leaf) {
            Copy-Item -LiteralPath $mpvCom -Destination $mpvDestination -Force
        }

        $mpvLicenseCandidates = @(
            (Join-Path (Split-Path -Parent $mpv) 'LICENSE.GPL'),
            (Join-Path (Split-Path -Parent $mpv) 'LICENSE')
        )
        foreach ($mpvLicense in $mpvLicenseCandidates) {
            if (Test-Path -LiteralPath $mpvLicense -PathType Leaf) {
                Copy-Item -LiteralPath $mpvLicense -Destination (Join-Path $licenseDirectory 'mpv-LICENSE-GPL.txt') -Force
                break
            }
        }
        $mpvDocumentation = Join-Path (Split-Path -Parent $mpv) 'doc'
        if (Test-Path -LiteralPath $mpvDocumentation -PathType Container) {
            $mpvLicenseDirectory = Join-Path $licenseDirectory 'mpv'
            New-Item -ItemType Directory -Path $mpvLicenseDirectory -Force | Out-Null
            Get-ChildItem -LiteralPath $mpvDocumentation -File |
                ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $mpvLicenseDirectory -Force }
        }

    }

    Write-Host 'ライセンス文書を配置しています...'

    # Rust 依存の一覧。cargo-about があればそちら、無ければ cargo metadata の
    # （名前・解決版・license フィールド）を列挙する簡易版を出す。
    $rustNoticesPath = Join-Path $licenseDirectory 'RUST-THIRD-PARTY.txt'
    $usedCargoAbout = $false
    # cargo サブコマンドの有無は cargo-about.exe の存在で判定する（未導入時に
    # `cargo about` を実行すると stderr → NativeCommandError で止まるため）。
    $hasCargoAbout = [bool](Get-Command 'cargo-about.exe' -ErrorAction SilentlyContinue)
    if ($hasCargoAbout -and (Test-Path -LiteralPath (Join-Path $projectRoot 'about.toml') -PathType Leaf)) {
        & cargo about generate (Join-Path $projectRoot 'about.toml') --output-file $rustNoticesPath
        $usedCargoAbout = ($LASTEXITCODE -eq 0)
    }
    if (-not $usedCargoAbout) {
        $metadataJson = (& cargo metadata --format-version 1 --locked --offline) -join "`n"
        if ($LASTEXITCODE -ne 0) { throw 'cargo metadata に失敗しました。' }
        # ConvertFrom-Json は PS 5.1 では大きな JSON（依存数百件）で数分かかるため、
        # パッケージ先頭の固定キー順（name, version, id, license）を正規表現で拾う。
        # id が path+ 始まりでないものだけが外部依存（registry / git）。
        $packagePattern = '"name":"(?<name>[^"]+)","version":"(?<version>[^"]+)","id":"(?<id>[^"]+)","license":("(?<license>(?:[^"\\]|\\.)*)"|null)'
        $dependencyLines = [regex]::Matches($metadataJson, $packagePattern) |
            Where-Object { $_.Groups['id'].Value -notlike 'path+*' } |
            ForEach-Object {
                $license = $_.Groups['license'].Value
                if (-not $license) { $license = '(license field not set)' }
                '{0} {1}  {2}' -f $_.Groups['name'].Value, $_.Groups['version'].Value, $license
            } |
            Sort-Object
        @(
            'ClipTrim (Rust) third-party Rust crates',
            '',
            'Cargo.lock で解決した全依存の一覧（name version  license）。'
            'license フィールドは各クレートのマニフェストの記載どおり。'
            'workspace 内クレート（cliptrim-*）と dev/build 以外の target 固有依存も含む網羅版。'
            ''
        ) + $dependencyLines | Set-Content -LiteralPath $rustNoticesPath -Encoding UTF8
    }

    $mpvNotice = if ($mpv) {
        @'
- mpv 0.42.0
  - 配布元: https://github.com/mpv-player/mpv/releases/tag/v0.42.0
    （mpv 公式 CI の x86_64-w64-mingw32-full ビルド）
  - ライセンス: GNU General Public License v3（mpv-LICENSE-GPL.txt）
  - ソース: https://github.com/mpv-player/mpv
'@
    } else { '' }
    @"
ClipTrim（Rust 版）に同梱している第三者ソフトウェア

$mpvNotice
- Microsoft Visual C++ ランタイム（vcruntime140*.dll / msvcp140*.dll ほか）
  - Visual Studio の再頒布可能ファイル（VC\Redist\MSVC）をそのまま同梱
  - © Microsoft Corporation
- Rust クレート（cargo で解決した依存、Rust 1.98.1 でビルド）
  - 一覧と各ライセンス: RUST-THIRD-PARTY.txt
"@ | Set-Content -LiteralPath (Join-Path $licenseDirectory 'THIRD-PARTY-NOTICES.txt') -Encoding UTF8

    @'
ClipTrim - 無劣化クリップ編集（Rust 版）

cliptrim-app.exe をダブルクリックして起動してください。
初回のアカウント登録・コマンド入力・SDKのインストールは不要です。

確認画面の削除を2回押すと、動画をごみ箱へ移します。
同名の新しい録画を守るため、ごみ箱の動画には「 (ClipTrim-識別子)」が付きます。
復元後に元の名前へ戻す場合は、同名の録画を上書きしないようにしてください。
片付け画面での削除は完全削除です。ごみ箱からは復元できません。

cliptrim.exe はコマンドライン版です（probe/index/export/verify/learn）。
「cliptrim --help」で使い方を表示します。

移動する場合は、実行ファイルと一緒にフォルダーごと移動してください。
'@ | Set-Content -LiteralPath (Join-Path $installPath 'はじめに.txt') -Encoding UTF8

    # バージョン確認は配置先の同梱物を実行する（ダウンロード領域からは何も実行しない）。
    $mpvVersion = ''
    if ($mpv) {
        $md = Join-Path $installPath 'tools\mpv'
        $mpvConsole = Join-Path $md 'mpv.com'
        if (-not (Test-Path -LiteralPath $mpvConsole -PathType Leaf)) { $mpvConsole = Join-Path $md 'mpv.exe' }
        $mpvVersion = (& $mpvConsole --version 2>$null | Select-Object -First 1) -replace '^mpv\s+v?', ''
    }
    $workspaceVersion = ([regex]::Match(
        (Get-Content -LiteralPath (Join-Path $projectRoot 'Cargo.toml') -Raw),
        '(?m)^version\s*=\s*"([^"]+)"')).Groups[1].Value
    $manifest = [ordered]@{
        CreatedAt = (Get-Date).ToString('o')
        Architecture = 'win-x64'
        Flavor = 'rust'
        Profile = 'release'
        RustcVersion = (& rustc --version 2>$null)
        WorkspaceVersion = $workspaceVersion
        Executable = $appExePath
        CliExecutable = $cliExePath
        BundledTools = @(if ($mpv) { 'tools\mpv\mpv.exe' })
        ToolVersions = [ordered]@{ Mpv = $mpvVersion }
        VcRuntimeVersion = $vcRuntimeVersion
        VcRuntimeFiles = $vcRuntimeFiles
        PinnedTools = $pinnedTools
        SourceRevision = (& git rev-parse HEAD 2>$null)
        SourceTreeDirty = [bool](& git status --porcelain 2>$null)
    }
    $manifest | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $installPath 'build-info.json') -Encoding UTF8

    if ($ZipPath) {
        $zipFullPath = [IO.Path]::GetFullPath($ZipPath)
        New-Item -ItemType Directory -Path (Split-Path -Parent $zipFullPath) -Force | Out-Null
        if (Test-Path -LiteralPath $zipFullPath) { Remove-Item -LiteralPath $zipFullPath -Force }
        Write-Host '配布用 zip を作成しています...'
        Compress-Archive -LiteralPath $installPath -DestinationPath $zipFullPath -CompressionLevel Optimal
        Write-Host "zip を作成しました: $zipFullPath"
    }

    $files = Get-ChildItem -LiteralPath $installPath -Recurse -File
    $totalBytes = ($files | Measure-Object -Property Length -Sum).Sum
    Write-Host ("配布物: {0} ファイル / {1:N1} MB" -f $files.Count, ($totalBytes / 1MB))
    Write-Host "作成しました: $appExePath"
}
finally { Pop-Location }
