# 配布に同梱する FFmpeg / mpv を固定バージョンで取得する。
# URL・バージョン・SHA-256 はこのスクリプトに固定する。取得後にハッシュを検証し、
# 未一致なら失敗する。ダウンロードは専用の空ディレクトリ（third_party\media-tools\downloads）
# に置き、その中からは何も実行しない。実行可能ファイルは publish 側で配置先へ
# コピーしたものだけを使う。
#
# 使い方: .\tools\fetch-media-tools.ps1 [-Force]
# 出力先: third_party\media-tools\extracted\{ffmpeg,mpv}
[CmdletBinding()]
param(
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
$projectRoot = Split-Path -Parent $PSScriptRoot

# --- 固定バージョンのアーカイブ定義 ---
# ハッシュは各配布元のリリース情報に記載された SHA-256。
# バージョンを上げるときは URL と Sha256 と Version を同時に更新する。
$Artifacts = @(
    [ordered]@{
        Id = 'ffmpeg'
        Version = '8.1.1'
        Url = 'https://github.com/GyanD/codexffmpeg/releases/download/8.1.1/ffmpeg-8.1.1-essentials_build.zip'
        Sha256 = '6F58CE889F59C311410F7D2B18895B33C03456463486F3B1EBC93D97A0F54541'
        FileName = 'ffmpeg-8.1.1-essentials_build.zip'
    },
    [ordered]@{
        Id = 'mpv'
        Version = '0.42.0'
        Url = 'https://github.com/mpv-player/mpv/releases/download/v0.42.0/mpv-v0.42.0-x86_64-w64-mingw32-full.zip'
        Sha256 = 'C7D4FF6A67DD33659F71D81EFA56335FEA2213C7522FD67235F3ABF0D9EA1DBD'
        FileName = 'mpv-v0.42.0-x86_64-w64-mingw32-full.zip'
    }
)

$toolsRoot = Join-Path $projectRoot 'third_party\media-tools'
$downloadRoot = Join-Path $toolsRoot 'downloads'
$extractRoot = Join-Path $toolsRoot 'extracted'

# ダウンロード専用の空ディレクトリ。前回の残りは捨てて必ず空から始める。
if (Test-Path -LiteralPath $downloadRoot) { Remove-Item -LiteralPath $downloadRoot -Recurse -Force }
New-Item -ItemType Directory -Path $downloadRoot -Force | Out-Null
New-Item -ItemType Directory -Path $extractRoot -Force | Out-Null

function Test-Hash([string]$Path, [string]$ExpectedSha256) {
    $actual = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
    if (-not [string]::Equals($actual, $ExpectedSha256, [StringComparison]::OrdinalIgnoreCase)) {
        throw "SHA-256 が一致しません: $Path`n期待: $ExpectedSha256`n実際: $actual"
    }
}

foreach ($artifact in $Artifacts) {
    $archivePath = Join-Path $downloadRoot $artifact.FileName
    Write-Host ("{0} {1} を取得しています..." -f $artifact.Id, $artifact.Version)

    # キャッシュ済みの展開物があって、中身のハッシュが一致するなら取り直さない。
    $markerPath = Join-Path $extractRoot ($artifact.Id + '.sha256')
    $extractedDir = Join-Path $extractRoot $artifact.Id
    if (-not $Force -and (Test-Path -LiteralPath $markerPath -PathType Leaf) -and (Test-Path -LiteralPath $extractedDir -PathType Container)) {
        $cached = (Get-Content -LiteralPath $markerPath -Raw).Trim()
        if ([string]::Equals($cached, $artifact.Sha256, [StringComparison]::OrdinalIgnoreCase)) {
            Write-Host '  展開済みの同一アーカイブを再利用します。'
            continue
        }
    }

    Invoke-WebRequest -Uri $artifact.Url -OutFile $archivePath -UseBasicParsing
    Test-Hash $archivePath $artifact.Sha256
    Write-Host '  SHA-256 を確認しました。'

    if (Test-Path -LiteralPath $extractedDir) { Remove-Item -LiteralPath $extractedDir -Recurse -Force }
    Expand-Archive -LiteralPath $archivePath -DestinationPath $extractedDir -Force

    # アーカイブ直下に単一のルートフォルダーがある形に揃える
    # （ffmpeg-8.1.1-essentials_build\... / mpv-v0.42.0-...\... のいずれも1階層）。
    $artifact.Sha256 | Set-Content -LiteralPath $markerPath -Encoding ASCII -NoNewline
}

Write-Host "取得完了: $extractRoot"
