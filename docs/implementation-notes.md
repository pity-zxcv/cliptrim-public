# 実装記録 — ClipTrim（無劣化クリップ編集）

最終更新: 2026-11-10 / 対象: このリポジトリの実装。設計は [design.md](design.md)・[technical-spec.md](technical-spec.md)・[ui-spec.md](ui-spec.md) を正本とする。

この文書は「何を実装し、何を実測で確認し、何が未達か」を設計文書から分離して記録する。
数値はすべて実測値で、推測にはその旨を書く。

## 1. 実装した構成

| プロジェクト | 内容 | 実測 |
| --- | --- | --- |
| `ClipTrim.Core` | 有理数時刻、安全境界、範囲編集（ui-spec §4.1/§4.3/§4.5）、ExportPlanBuilder、容量見積もり、保存名、検証レポート | 単体試験 150 件成功 |
| `ClipTrim.Media` | ffprobe 解析、パケット索引、適格性判定、mpv JSON IPC、サムネイル、波形、録画フォルダー | 試験 59 件成功（実素材試験は `CLIPTRIM_MEDIA_TESTS=1`） |
| `ClipTrim.Media/Export` | FFmpeg CLI による保存、出力検証（payload 照合・時刻・境界復号・全復号）、強検証 | 試験 7 件成功（実素材 10.20–20.10 秒を含む） |
| `ClipTrim.Storage` | 保存トランザクション、receipt、セッション、容量、キャッシュ、元動画削除 | 試験 19 件成功 |
| `ClipTrim.Cli` | probe / index / export / verify のヘッドレス実行 | 実素材・合成素材で実測済み |
| `ClipTrim.WinUI` | 1 画面 UI（XAML + ViewModel）、キーボード、状態機械 | ヘッドレス検証 16 項目成功 |
| `ClipTrim.Desktop` | Win32 ホスト + WinUI XAML Island + 動画用 HWND + mpv 起動 + 合成ルート | 実機で保存まで通し確認済み |

ソリューションは `ClipTrim.slnx`（11 プロジェクト）。`dotnet build ClipTrim.slnx` は 0 警告 / 0 エラー。

## 2. 実行環境（実測）

| 項目 | 値 |
| --- | --- |
| OS | Windows 11 Pro 10.0.26300 x64 |
| .NET SDK | 10.0.403（リポジトリ内 `.dotnet/` にローカル導入。システムには未導入） |
| FFmpeg / ffprobe | 8.1.1-full_build-www.gyan.dev |
| mpv | 0.42.0（`C:\Program Files\MPV Player\mpv.exe`） |
| Windows App SDK | 1.8.260921001（NuGet、`dotnet build` でビルド可能） |
| 実素材 | `D:\obs\Replay 2026-11-07 15-13-25.mp4` 2,378,388,311 bytes / SHA-256 `157dc7e1…ffe5c9b6ffe3` |

## 3. P0-A（WinUI ＋ 再生）の実測

実機で成立した HWND ツリー（実行中アプリから列挙）:

```text
ClipTrim.MainWindow                                 1280x820
├─ ClipTrim.XamlHost (WS_CHILD)
│   └─ Microsoft.UI.Content.DesktopChildSiteBridge   ← WinUI 3 の描画
├─ ClipTrim.VideoHost (WS_CHILD)                     ← プレビュー矩形に追従
│   └─ class='mpv'（mpv が --wid で作成。同一矩形）
└─ ClipTrim.PreviewOverlay (WS_CHILD, layered alpha=1) ← 動画領域の入力受け皿
```

mpv を埋め込んで実素材を再生したときの JSON IPC 実測:

| 項目 | 実測値 |
| --- | --- |
| hwdec-current | `d3d11va`（RX 9070 XT） |
| video-params.pixelformat / hw-pixelformat | `d3d11` / `nv12` |
| 解像度 / fps | 2560x1440 / container-fps 240・estimated-vf-fps 240 |
| frame-drop-count（3 秒再生） | 0 |
| 位置 | time-pos が前進（8.79 秒） |

- XAML の描画と、別 HWND の mpv 描画が同時に見えることをピクセルサンプリングで確認した
  （動画領域 732x412 で 422 色、右パネルは UI 色）。
- 入力: 動画領域のクリック/ホイールはオーバーレイが受け、フォーカスを XAML へ戻す。
- 子プロセス: 自プロセスを Job Object（KILL_ON_JOB_CLOSE）へ入れ、親終了時に mpv を取り残さない。
- 落とし穴（実測）: オーバーレイは `WS_EX_LAYERED` + `SetLayeredWindowAttributes(alpha=1)` が
  正しく適用されないと映像を覆う。適用されない場合は映像が隠れるため、実装では設定を必須にしている。

## 4. P0-B（無劣化保存）の実測

### 4.1 CLI 経路（実素材 10.20–20.10 秒 → 実保存 9.375–20.833333 秒）

| 項目 | 実測値 |
| --- | --- |
| 出力 | 153,920,473 bytes |
| 映像 | 2750 パケット（元 ordinal 2250..4999）size/SHA-256 全一致・PTS = 元 − 144000・不一致 0 |
| 音声 | 538 パケット（ordinal 439..976）全一致・提示 PTS = 元 − 450000（先頭 −464）・不一致 0 |
| AAC | edit list media_time=464 で先行 464 サンプル非提示、末尾追加 448 tick（9.33ms < 1024 サンプル）、累積ずれ 0 |
| 設定 | hev1/mp4a、2560x1440 yuv420p bt709 tv sar=1:1、48kHz/2ch、hvcC・esds 実バイト一致 |
| 境界 | 先頭キーフレーム・先頭単独復号 0 エラー（98ms）・終端 176000 tick（Sout を含まない） |
| 全復号 | 0 エラー・2750 フレーム・7.05 秒 |
| 所要 | export + Standard 検証 2.86 秒 |
| 改変検出 | 出力 1 バイト改変で VideoPayload 不一致 1・終了コード 2 |

範囲の追加試験: 先頭 0 秒 / 末尾 GOP / 1 GOP / 非キーフレーム開始 / 複数 3 本 / 音声なし /
30fps・44.1kHz モノラルの合成素材も合格。

### 4.2 アプリ経由（Desktop 実行、`--autotest`）

実装した Desktop アプリを起動し、実素材を開いて I/O でクリップを作り、保存 → 標準検証 → 保存後強検証まで通した実測:

| 段階 | 実測 |
| --- | --- |
| 読み込み → 索引完成 | 約 1.2 秒（fixture: 51,369 パケット、172 境界） |
| I/O でクリップ作成 | 11.5 秒 / 見積 158MB / 保存ボタン「1件を保存」 |
| 保存前の元動画指紋 | `157dc7e16b2afef1…ffe5c9b6ffe3`（2.38GB の全読み） |
| 保存 + Standard 検証 | 3.92 秒・出力 153,920,473 bytes・13 チェック合格 |
| コミット | partial → 正式名 rename、receipt 保存 |
| 保存後の強検証 | 約 28 秒で完了（全復号を含む）・receipt を Strong へ更新 |
| 削除可否 | 「準備完了」（強検証済み receipt があるときだけ削除可） |

出力サイズが CLI 経路と 1 バイトまで一致した。アプリと CLI が同じ保存・検証実装を通っていることの確認になる。

## 5. 試験

| プロジェクト | 件数 | 実行方法 |
| --- | --- | --- |
| `ClipTrim.Core.Tests` | 150 | `dotnet test` |
| `ClipTrim.Media.Tests` | 59 | `dotnet test`（実素材は `CLIPTRIM_MEDIA_TESTS=1`） |
| `ClipTrim.Storage.Tests` | 19 | `dotnet test` |
| `ClipTrim.IntegrationTests` | 7 | `CLIPTRIM_MEDIA_TESTS=1 dotnet test` |
| `ClipTrim.WinUI.UiHarness` | 16 | `dotnet run --project src/ClipTrim.WinUI/UiHarness` |

Core の試験は実素材の数値（time_base 1/15360、1 フレーム 64 tick、境界間隔 16000 tick、
希望 10.20–20.10 秒 → 144000–320000 tick / 2750 フレーム / 音声 439..976 + priming）を合成索引で固定している。

## 6. 確定した内部契約

1. 境界: `Sin = max{k in K | k <= Rin}`、`Sout = min{k in K ∪ {videoEOF} | k >= Rout}`。映像は `Sin <= PTS < Sout`。
2. 出力時刻: 全トラック共通で `元の PTS - Sin`。トラックごとに 0 へ詰めない。
3. 出力 timescale: 映像と音声の time_base の LCM（本素材 1/384000）。
4. 音声: 区間と重なる完全な access unit を保持（`FirstOrdinal/Count`）。直前 access unit の物理保持
   （`PrimingOrdinal`）は経路依存で、CLI 経路では `-1`（保持しない。先行サンプルは編集情報で非提示）。
5. 元ファイル指紋: `SourceIdentity.Sha256` は開いた直後は空。`SameContentAs` は両方計算済みのときだけ true。
   全読みは保存前・削除前だけ行う。保存時は Desktop が指紋を確定して計画へ入れる。
6. 保存: 一意な `.cliptrim-partial.mp4` へ直書き → Standard 検証 → `FlushFileBuffers` → 上書きなし rename → receipt。
7. 元動画の削除: Strong 検証済みの receipt がある場合だけ可能。UI が組み立てた receipt は使わず、
   保存領域の receipt を読み直してから削除する（Desktop の `VerifiedSourceRemovalService`）。

## 7. 既知の制約・未達

1. **technical-spec §7-2（直前 AAC access unit の物理保持）は未達**。CLI 単一入力では、開始に重なる
   access unit の先頭 464 サンプルを edit list で非提示にするところまで。二重入力は MP4 の seek が
   直前キーフレームへ着地して余計な 48 パケットが入るため不採用。design §4 の remux worker 採用時に
   `ExportPlanOptions.IncludeAudioPriming = true` で満たす設計にしてある。切れ目の聴感確認は実機確認項目。
2. `CodecConfigHash` は ffprobe から hvcC/esds の実バイトが取れないため代用値（codec_tag + profile +
   level + extradata_size）。実際の extradata バイトは出力検証側で MP4 から読んで比較している。
3. 索引のディスク永続化は未実装（メモリー内再利用のみ、再起動で作り直し）。
4. mpv の `frame-back-step` は `--vo=null` のヘッドレスで成功応答を返しながら動かないため、
   「期待量動いたかを検証し、動かなければ絶対シークへ切替」で実装している。埋め込みでの最終確認は実機で行った。
5. サムネイルは WinUI(.NET) の `WriteableBitmap.PixelBuffer` ストリーム拡張が使えないため、
   BGRA を 32bit BMP にして `BitmapImage` へ読み込む方式（再エンコードなし）。
6. ツール解決のバージョン表示だけが `mpv=none` になることがある（起動・再生は成功する）。
   バージョン取得の失敗を握りつぶしているためで、機能には影響しない。
7. UI の見た目の最終調整（DPI 125/150/200%、混在 DPI、960x640 の詰まり）は実機確認が未完了。
8. 元動画の削除操作そのものは実素材では実行していない（実素材を失わないため）。Strong 検証完了と
   削除可否（準備完了）までを実測し、削除は合成素材で試験している。

## 8. 再現手順

```powershell
# ビルド
$env:DOTNET_ROOT = (Resolve-Path .\.dotnet).Path
$env:PATH = "$env:DOTNET_ROOT;$env:PATH"
.\.dotnet\dotnet.exe build ClipTrim.slnx

# アプリ（既定: 空画面）
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop

# アプリで指定の動画を開く
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --open "<動画パス>"

# 実装の結合確認（解析 → 索引 → mpv 埋め込み再生 → シーク）
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --selftest "<動画パス>"

# 画面を動かして保存まで通す自動確認（保存先は既定で <元動画フォルダー>\Clips）
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --open "<動画パス>" --autotest

# CLI
.\.dotnet\dotnet.exe run --project src\ClipTrim.Cli -- probe "<動画パス>"
.\.dotnet\dotnet.exe run --project src\ClipTrim.Cli -- export --source "<動画パス>" --out "<出力先>" --range 10.20-20.10
```

## 9. 次の段階

- P3: 障害試験（容量不足、保存先の読み取り専用、長い日本語パス、名前衝突、中断、source/output 差し替え、
  音声なし/複数音声、強制終了、外付け切断）と、削除操作の実機確認。
- P4: 固定バージョンの FFmpeg/mpv を同梱した x64 配布物（`.NET` / Windows App SDK を同梱）、
  クリーン環境での起動確認。
- remux worker（§7-2 の完全な契約）と、聴感確認を含む AAC 境界の評価。
