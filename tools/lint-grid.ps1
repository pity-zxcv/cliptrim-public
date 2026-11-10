# ClipTrim: XAML の見た目トークンを機械検査する（unslop の 4px グリッド / 角丸 / 文字サイズ）
# 使い方: .\tools\lint-grid.ps1 [-Path src\ClipTrim.WinUI]
# 出力: 違反の一覧（file:line: 属性=値）と集計。違反があれば終了コード 1。

param(
    [string]$Path = 'src\ClipTrim.WinUI'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $spacingAttributes = @('Padding', 'Margin', 'Spacing', 'RowSpacing', 'ColumnSpacing', 'Width', 'Height', 'MinWidth', 'MinHeight', 'MaxWidth', 'MaxHeight')
    $radiusAttributes = @('CornerRadius')
    $fontAttributes = @('FontSize')

    $allowedRadius = @(0, 2, 4, 6, 8, 10, 12, 14, 16, 20, 24)
    $allowedFont = @(12, 13, 14, 16, 20, 24, 28, 32, 40, 48)

    $violations = New-Object System.Collections.ArrayList
    $warnings = New-Object System.Collections.ArrayList
    $files = Get-ChildItem -Path $Path -Recurse -File -Filter '*.xaml' | Where-Object { $_.FullName -notmatch '\\obj\\|\\bin\\' }

    function Test-OnGrid([double]$value) {
        if ($value -le 4) { return $true }              # ヘアライン・キーキャップ角丸
        return ([Math]::Abs($value % 4) -lt 0.001)
    }

    foreach ($file in $files) {
        $lineNumber = 0
        foreach ($line in (Get-Content -LiteralPath $file.FullName -Encoding UTF8)) {
            $lineNumber++
            # コメント行は無視
            if ($line -match '^\s*<!--') { continue }

            foreach ($attribute in $spacingAttributes) {
                $pattern = $attribute + '="([^"]+)"'
                foreach ($match in [regex]::Matches($line, $pattern)) {
                    $raw = $match.Groups[1].Value
                    if ($raw -match '[{}*A-Za-z]') { continue }   # バインディング・Auto・* は対象外
                    foreach ($token in ($raw -split ',')) {
                        $value = 0.0
                        if (-not [double]::TryParse($token.Trim(), [ref]$value)) { continue }
                        if (-not (Test-OnGrid $value)) {
                            [void]$violations.Add(("{0}:{1}: {2}={3}" -f $file.Name, $lineNumber, $attribute, $raw))
                        }
                    }
                }
            }

            foreach ($attribute in $radiusAttributes) {
                $pattern = $attribute + '="([^"]+)"'
                foreach ($match in [regex]::Matches($line, $pattern)) {
                    $raw = $match.Groups[1].Value
                    if ($raw -match '[{}A-Za-z]') { continue }
                    foreach ($token in ($raw -split ',')) {
                        $value = 0.0
                        if (-not [double]::TryParse($token.Trim(), [ref]$value)) { continue }
                        if ($allowedRadius -notcontains [int]$value) {
                            [void]$violations.Add(("{0}:{1}: {2}={3}（角丸は 4,6,8,10,12,14,16,20 のいずれか）" -f $file.Name, $lineNumber, $attribute, $raw))
                        }
                    }
                }
            }

            foreach ($attribute in $fontAttributes) {
                $pattern = $attribute + '="([^"]+)"'
                foreach ($match in [regex]::Matches($line, $pattern)) {
                    $raw = $match.Groups[1].Value
                    if ($raw -match '[{}A-Za-z]') { continue }
                    $value = 0.0
                    if (-not [double]::TryParse($raw.Trim(), [ref]$value)) { continue }
                    # 窓操作（最小化・最大化・閉じる）の FontIcon は OS 標準として 10 を許可
                    if ($value -eq 10 -and $line -match 'FontIcon') { continue }
                    if ($allowedFont -notcontains [int]$value) {
                        [void]$violations.Add(("{0}:{1}: {2}={3}（文字は 12/13/14/16/20/24/28/32）" -f $file.Name, $lineNumber, $attribute, $raw))
                    }
                }
            }

            # 文言の検査: 内部事情・装飾記号・絵文字
            foreach ($banned in @('HWND', 'XAML では', 'ui-spec', '✨', '🚀', '⚠', '■', '◆', '◀', '▶')) {
                if ($line -match [regex]::Escape($banned) -and $line -notmatch '^\s*<!--') {
                    [void]$warnings.Add(("{0}:{1}: 文言に「{2}」" -f $file.Name, $lineNumber, $banned))
                }
            }
        }
    }

    "検査したファイル: $($files.Count)"
    ''
    if ($violations.Count -eq 0) {
        'グリッド・角丸・文字サイズの違反: 0'
    }
    else {
        "違反 $($violations.Count) 件:"
        $violations | Select-Object -First 60 | ForEach-Object { '  ' + $_ }
        if ($violations.Count -gt 60) { "  ... ほか $($violations.Count - 60) 件" }
    }
    ''
    if ($warnings.Count -gt 0) {
        "警告（文言）$($warnings.Count) 件:"
        $warnings | Select-Object -First 30 | ForEach-Object { '  ' + $_ }
    }
    $violations.Count | Set-Content -Path 'out\lint-grid.count' -Encoding utf8
    if ($violations.Count -gt 0) { exit 1 }
}
finally {
    Pop-Location
}