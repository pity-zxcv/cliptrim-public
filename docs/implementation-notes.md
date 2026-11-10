# 実装記録 — ClipTrim（無劣化クリップ編集）

最終更新: 2026-11-10 / 対象: このリポジトリの実装（設計は [design.md](design.md)・[technical-spec.md](technical-spec.md)・[ui-spec.md](ui-spec.md)）

この文書は「何を実装し、何を実測で確認し、何が未達か」を設計文書から分離して記録する。
設計文書の要求と実装の関係を読み取れるようにする。数値はすべて実測で、推測はその旨を書く。

## 1. 実装した構成

| プロジェクト | 内容 | 状態 |
| --- | --- | --- |
| `ClipTrim.Core` | 有理数時刻、安全境界、範囲編集（ui-spec §4.1/§4.3/§4.5）、ExportPlan、容量見積もり、保存名、検証レポート | 実装・単体試験あり |
| `ClipTrim.Media` | ffprobe 解析、パケット索引、適格性判定、mpv JSON IPC、サムネイル、波形、録画フォルダー | 実装・実素材で実測 |
| `ClipTrim.Media/Export` | FFmpeg CLI による保存、出力検証（payload 照合・時刻・境界復号・全復号） | 実装・実素材で実測 |
| `ClipTrim.Storage` | 保存トランザクション、receipt、セッション、容量、キャッシュ | 実装 |
| `ClipTrim.Cli` | probe / index / export / verify のヘッドレス実行 | 実装 |
| `ClipTrim.WinUI` | 1 画面 UI（XAML + ViewModel）、キーボード、状態機械 | 実装 |
| `ClipTrim.Desktop` | Win32 ホスト + WinUI XAML Island + 動画用 HWND + mpv 起動 | 実装・実機で実測 |

## 2. 実行環境（実測）

| 項目 | 値 |
| --- | --- |
| OS | Windows 11 Pro 10.0.26300 x64 |
| .NET SDK | 10.0.403（リポジトリ内 `.dotnet/` にローカル導入。システムには未導入） |
| FFmpeg / ffprobe | 8.1.1-full_build-www.gyan.dev（PATH） |
| mpv | 0.42.0（`C:\Program Files\MPV Player\mpv.exe`） |
| Windows App SDK | 1.8.260921001（NuGet、`dotnet build` でビルド可能を確認） |
| 実素材 | `D:\obs\Replay 2026-11-07 15-13-25.mp4` 2,378,388,311 bytes |

## 3. P0-A（WinUI ＋ 再生）の実測

Win32 ホスト + `DesktopWindowXamlSource` + 動画用子 HWND の構成が実機で成立することを確認した。

実測した HWND ツリー（実行中のアプリから列挙）:

```text
ClipTrim.MainWindow                        1280x820
├─ ClipTrim.XamlHost (WS_CHILD)
│   └─ Microsoft.UI.Content.DesktopChildSiteBridge    ← WinUI 3 の描画
├─ ClipTrim.VideoHost (WS_CHILD)
│   └─ class='mpv'（mpv が --wid で作成した子ウィンドウ、同一矩形）
└─ ClipTrim.PreviewOverlay (WS_CHILD, layered alpha=1) ← 入力の受け皿
```

mpv を `--wid=<VideoHost>` で埋め込み、実素材を再生したときの JSON IPC 実測:

| 項目 | 実測値 |
| --- | --- |
| hwdec-current | `d3d11va`（RX 9070 XT の D3D11VA） |
| vo-configured | true |
| video-params.pixelformat / hw-pixelformat | `d3d11` / `nv12` |
| 解像度 | 2560x1440 |
| container-fps / estimated-vf-fps | 240 / 240 |
| frame-drop-count（3 秒再生） | 0 |
| time-pos | 前進（8.79 秒） |

- Grid の描画・レイアウトは XAML Island、映像は別 HWND で重ねる構成で、両者が同時に見えることをピクセルサンプリングで確認した。
- 子プロセスは Job Object（KILL_ON_JOB_CLOSE）に自プロセスを入れて管理し、親終了時に mpv を取り残さない。
- 注意: 動画 HWND の上に置く入力用オーバーレイは `WS_EX_LAYERED` + `SetLayeredWindowAttributes(alpha=1)` が正しく適用されないと映像を覆う。実装ではこの設定を必須とし、失敗時に映像が隠れる状態を残さない。

## 4. P0-B（無劣化保存）の実測

（保存経路の実測結果をここに記載）

## 5. 確定した内部契約

1. 境界: `Sin = max{k in K | k <= Rin}`、`Sout = min{k in K ∪ {videoEOF} | k >= Rout}`。映像は `Sin <= PTS < Sout`。
2. 出力時刻: 全トラック共通で `元の PTS - Sin`。トラックごとに 0 へ詰めない。
3. 出力 timescale: 映像と音声の time_base の LCM（本素材では 1/384000）。
4. 音声: 区間と重なる完全な access unit を保持（`FirstOrdinal/Count`）。直前 access unit の物理保持（`PrimingOrdinal`）は**経路により任意**で、CLI 経路では `-1`（保持しない）。
5. 元ファイルの指紋: `SourceIdentity.Sha256` は開いた直後は空。`SameContentAs` は両方計算済みのときだけ true。全読みは保存前・削除前だけ行う。
6. 未計算の指紋で「同じ内容」と判定しない。パス・サイズ・更新時刻だけで同一と扱わない。

## 6. 既知の制約・未達

- technical-spec §7-2（直前 AAC access unit を復号準備用に物理保持）は CLI 経路では未達。先頭サンプルは MP4 の編集情報（edit list）で非提示にする方式を採る。design §4 が定める remux worker が将来の対応先。
- （その他は実装完了時に追記）
