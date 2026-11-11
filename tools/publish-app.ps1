# このPCでダブルクリック起動できるWindows x64版を作る。
# 使い方: .\tools\publish-app.ps1
[CmdletBinding()]
param(
    [string]$InstallDirectory = (Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Programs\ClipTrim'),
    [string]$FfmpegPath,
    [string]$FfprobePath,
    [string]$MpvPath,
    [switch]$NoShortcuts
)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot
$installPath = [IO.Path]::GetFullPath($InstallDirectory)
$exePath = Join-Path $installPath 'ClipTrim.Desktop.exe'

function Resolve-Tool([string]$ExplicitPath, [string]$Name) {
    if ($ExplicitPath) {
        $resolved = (Resolve-Path -LiteralPath $ExplicitPath).Path
        if (-not (Test-Path -LiteralPath $resolved -PathType Leaf)) { throw "実行ファイルではありません: $resolved" }
        return $resolved
    }
    $command = Get-Command "$Name.exe" -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($command) { return $command.Source }
    if ($Name -eq 'mpv') {
        foreach ($programRoot in @($env:ProgramFiles, ${env:ProgramFiles(x86)})) {
            if (-not $programRoot) { continue }
            $candidate = Join-Path $programRoot 'MPV Player\mpv.exe'
            if (Test-Path -LiteralPath $candidate -PathType Leaf) { return $candidate }
        }
    }
    throw "$Name.exe が見つかりません。-$($Name.Substring(0,1).ToUpper() + $Name.Substring(1))Path で場所を指定してください。"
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

$ffmpeg = Resolve-Tool $FfmpegPath 'ffmpeg'
$ffprobe = Resolve-Tool $FfprobePath 'ffprobe'
$mpv = Resolve-Tool $MpvPath 'mpv'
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
    & $dotnet publish 'src\ClipTrim.Desktop\ClipTrim.Desktop.csproj' -c Release -r win-x64 --self-contained true `
        '-p:PublishSingleFile=false' '-p:PublishTrimmed=false' '-p:DebugType=None' '-p:DebugSymbols=false' `
        -o $installPath --nologo -v minimal
    if ($LASTEXITCODE -ne 0) { throw "publishに失敗しました（終了コード $LASTEXITCODE）。" }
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

    $licenseDirectory = Join-Path $installPath 'licenses'
    New-Item -ItemType Directory -Path $licenseDirectory -Force | Out-Null
    $ffmpegRoot = Split-Path -Parent (Split-Path -Parent $ffmpeg)
    $ffmpegLicense = Join-Path $ffmpegRoot 'LICENSE'
    if (Test-Path -LiteralPath $ffmpegLicense -PathType Leaf) {
        Copy-Item -LiteralPath $ffmpegLicense -Destination (Join-Path $licenseDirectory 'FFmpeg-LICENSE.txt') -Force
    }
    $mpvDocumentation = Join-Path (Split-Path -Parent $mpv) 'doc'
    if (Test-Path -LiteralPath $mpvDocumentation -PathType Container) {
        $mpvLicenseDirectory = Join-Path $licenseDirectory 'mpv'
        New-Item -ItemType Directory -Path $mpvLicenseDirectory -Force | Out-Null
        Get-ChildItem -LiteralPath $mpvDocumentation -File |
            ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $mpvLicenseDirectory -Force }
    }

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

    $manifest = [ordered]@{
        CreatedAt = (Get-Date).ToString('o')
        Architecture = 'win-x64'
        Executable = $exePath
        BundledTools = @('tools\ffmpeg\bin\ffmpeg.exe', 'tools\ffmpeg\bin\ffprobe.exe', 'tools\mpv\mpv.exe')
        SourceRevision = (& git rev-parse HEAD 2>$null)
        WorkingTreeChangesIncluded = $true
    }
    $manifest | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $installPath 'build-info.json') -Encoding UTF8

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
