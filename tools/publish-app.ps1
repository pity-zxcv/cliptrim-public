# このPCでダブルクリック起動できるWindows x64版を作る。
# .NET・Windows App SDK は自己完結で同梱し、FFmpeg/mpv は tools\fetch-media-tools.ps1 が
# 固定バージョン・SHA-256 検証済みで取得したものを既定で同梱する
# （-FfmpegPath などで個別のツールへ差し替えることもできる）。
#
# 使い方:
#   .\tools\publish-app.ps1
#   .\tools\publish-app.ps1 -InstallDirectory out\dist\ClipTrim -NoShortcuts `
#       -ZipPath out\dist\ClipTrim-win-x64.zip    # 配布用 zip を作る
[CmdletBinding()]
param(
    [string]$InstallDirectory = (Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Programs\ClipTrim'),
    [string]$FfmpegPath,
    [string]$FfprobePath,
    [string]$MpvPath,
    [string]$ZipPath,
    [switch]$NoShortcuts
)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$installPath = [IO.Path]::GetFullPath($InstallDirectory)
$exePath = Join-Path $installPath 'ClipTrim.Desktop.exe'
$pinnedRoot = Join-Path $projectRoot 'third_party\media-tools\extracted'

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

function Write-Shortcut([string]$ShortcutPath) {
    $shortcut = $script:shortcutShell.CreateShortcut($ShortcutPath)
    $shortcut.TargetPath = $exePath
    $shortcut.WorkingDirectory = $installPath
    $shortcut.Description = 'ClipTrim - 無劣化クリップ編集'
    $shortcut.IconLocation = "$exePath,0"
    $shortcut.Save()
}

$ffmpeg = Resolve-Tool $FfmpegPath 'ffmpeg' 'ffmpeg.exe'
$ffprobe = Resolve-Tool $FfprobePath 'ffmpeg' 'ffprobe.exe'
$mpv = Resolve-Tool $MpvPath 'mpv' 'mpv.exe'
$pinnedTools = -not ($FfmpegPath -or $FfprobePath -or $MpvPath)
$dotnet = Join-Path $projectRoot '.dotnet\dotnet.exe'
if (-not (Test-Path -LiteralPath $dotnet -PathType Leaf)) {
    $dotnet = (Get-Command dotnet.exe -CommandType Application -ErrorAction Stop).Source
}

$running = Get-Process -Name 'ClipTrim.Desktop' -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -and [string]::Equals($_.Path, $exePath, [StringComparison]::OrdinalIgnoreCase) }
if ($running) {
    # 編集中のウィンドウは終了させない。新しい版へショートカットだけを切り替える。
    $installPath = Join-Path $installPath ('versions\' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
    $exePath = Join-Path $installPath 'ClipTrim.Desktop.exe'
    Write-Host '起動中のClipTrimを保持したまま、新しい版を別フォルダーへ配置します。'
}

Push-Location $projectRoot
try {
    Write-Host '起動用のWindows版を作成しています...'
    $publishArgs = @('-p:PublishSingleFile=false', '-p:PublishTrimmed=false', '-p:DebugType=None', '-p:DebugSymbols=false')
    & $dotnet publish 'src\ClipTrim.Desktop\ClipTrim.Desktop.csproj' -c Release -r win-x64 --self-contained true `
        @publishArgs -o $installPath --nologo -v minimal
    if ($LASTEXITCODE -ne 0) { throw "publishに失敗しました（終了コード $LASTEXITCODE）。" }
    # ヘッドレス CLI も同じフォルダーへ入れる（.NET 不要の検証・手動操作用）。
    & $dotnet publish 'src\ClipTrim.Cli\ClipTrim.Cli.csproj' -c Release -r win-x64 --self-contained true `
        @publishArgs -o $installPath --nologo -v minimal
    if ($LASTEXITCODE -ne 0) { throw "CLIのpublishに失敗しました（終了コード $LASTEXITCODE）。" }
    if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) { throw '起動用EXEが生成されませんでした。' }
    if (-not (Test-Path -LiteralPath (Join-Path $installPath 'ClipTrim.Desktop.pri') -PathType Leaf)) {
        throw '起動に必要なWinUIリソースが公開フォルダーにありません。'
    }

    Write-Host '再生・保存ツールを同梱しています...'
    $ffmpegDestination = Join-Path $installPath 'tools\ffmpeg\bin'
    $mpvDestination = Join-Path $installPath 'tools\mpv'
    Copy-Tool $ffmpeg $ffmpegDestination
    Copy-Tool $ffprobe $ffmpegDestination
    Copy-Tool $mpv $mpvDestination
    # mpv.com はコンソール出力用の伴走EXE。あれば同梱してバージョン確認に使う。
    $mpvCom = Join-Path (Split-Path -Parent $mpv) 'mpv.com'
    if (Test-Path -LiteralPath $mpvCom -PathType Leaf) {
        Copy-Item -LiteralPath $mpvCom -Destination $mpvDestination -Force
    }

    $licenseDirectory = Join-Path $installPath 'licenses'
    New-Item -ItemType Directory -Path $licenseDirectory -Force | Out-Null
    $ffmpegRoot = Split-Path -Parent (Split-Path -Parent $ffmpeg)
    foreach ($name in @('LICENSE', 'LICENSE.txt')) {
        $ffmpegLicense = Join-Path $ffmpegRoot $name
        if (Test-Path -LiteralPath $ffmpegLicense -PathType Leaf) {
            Copy-Item -LiteralPath $ffmpegLicense -Destination (Join-Path $licenseDirectory 'FFmpeg-LICENSE-GPLv3.txt') -Force
        }
    }
    $ffmpegReadme = Join-Path $ffmpegRoot 'README.txt'
    if (Test-Path -LiteralPath $ffmpegReadme -PathType Leaf) {
        Copy-Item -LiteralPath $ffmpegReadme -Destination (Join-Path $licenseDirectory 'FFmpeg-README.txt') -Force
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

    @"
ClipTrim に同梱している第三者ソフトウェア

同梱物: tools\ffmpeg\bin\ffmpeg.exe, tools\ffmpeg\bin\ffprobe.exe, tools\mpv\mpv.exe

- FFmpeg 8.1.1（ffmpeg / ffprobe）
  - 配布元: https://github.com/GyanD/codexffmpeg/releases/tag/8.1.1
    （gyan.dev の 64bit static essentials ビルド）
  - ライセンス: GNU General Public License v3（FFmpeg-LICENSE-GPLv3.txt）
  - ソース: https://github.com/FFmpeg/FFmpeg（リリースノート記載のコミット）
- mpv 0.42.0
  - 配布元: https://github.com/mpv-player/mpv/releases/tag/v0.42.0
    （mpv 公式 CI の x86_64-w64-mingw32-full ビルド）
  - ライセンス: GNU General Public License v3（mpv-LICENSE-GPL.txt）
  - ソース: https://github.com/mpv-player/mpv
- .NET 10（Microsoft .NET ランタイム、MIT ライセンス）
  - https://github.com/dotnet/runtime
- Windows App SDK / WinUI 3（Microsoft、MIT ライセンス）
  - https://github.com/microsoft/microsoft-ui-xaml
"@ | Set-Content -LiteralPath (Join-Path $licenseDirectory 'THIRD-PARTY-NOTICES.txt') -Encoding UTF8

    @'
ClipTrim - 無劣化クリップ編集

ClipTrim.Desktop.exe をダブルクリックして起動してください。
デスクトップとスタートメニューの「ClipTrim」からも起動できます。
初回のアカウント登録・コマンド入力・SDKのインストールは不要です。

動画を開き、Iで開始・Oで終了を指定して「保存」を押します。
保存後も元動画は保持され、削除には別の確認操作が必要です。

このフォルダーには.NET、Windows App SDK、FFmpeg、ffprobe、mpvを同梱しています。
EXEと同じフォルダーのDLLやtoolsも必要なので、移動する場合はフォルダーごと移動してください。
'@ | Set-Content -LiteralPath (Join-Path $installPath 'はじめに.txt') -Encoding UTF8

    # バージョン確認は配置先の同梱物を実行する（ダウンロード領域からは何も実行しない）。
    $ffmpegVersion = (& (Join-Path $ffmpegDestination 'ffmpeg.exe') -hide_banner -version 2>$null |
        Select-Object -First 1) -replace '^ffmpeg version\s+', ''
    $mpvConsole = Join-Path $mpvDestination 'mpv.com'
    if (-not (Test-Path -LiteralPath $mpvConsole -PathType Leaf)) { $mpvConsole = Join-Path $mpvDestination 'mpv.exe' }
    $mpvVersion = (& $mpvConsole --version 2>$null |
        Select-Object -First 1) -replace '^mpv\s+v?', ''
    $manifest = [ordered]@{
        CreatedAt = (Get-Date).ToString('o')
        Architecture = 'win-x64'
        Executable = $exePath
        BundledTools = @('tools\ffmpeg\bin\ffmpeg.exe', 'tools\ffmpeg\bin\ffprobe.exe', 'tools\mpv\mpv.exe')
        ToolVersions = [ordered]@{ Ffmpeg = $ffmpegVersion; Mpv = $mpvVersion }
        PinnedTools = $pinnedTools
        SourceRevision = (& git rev-parse HEAD 2>$null)
        WorkingTreeChangesIncluded = $true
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

    if (-not $NoShortcuts) {
        $script:shortcutShell = New-Object -ComObject WScript.Shell
        $desktop = [Environment]::GetFolderPath('DesktopDirectory')
        $programs = [Environment]::GetFolderPath('Programs')
        Write-Shortcut (Join-Path $desktop 'ClipTrim.lnk')
        Write-Shortcut (Join-Path $programs 'ClipTrim.lnk')
    }
    Write-Host "作成しました: $exePath"
}
finally { Pop-Location }
