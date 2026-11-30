# Highlight Frost テーマ結果

## 実装

`design/mock/highlight-frost.html` を正本に、`crates/hl-app` へ Frost のダーク/ライトを入れた。

- `theme.rs`: モックの `.mock` / `.mock[data-theme="light"]` から `glass`、`glass_2`、`glass_deep`、`rim`、`glass_line`、`fill` 系、`label` 系、`inv`、`accent`、`kill`、`beat`、`ok`、`warn`、`wave` 系などのトークンを写した。状態色はキル/警告/成功だけに限定し、選択と主操作は白黒の反転面へ寄せた。
- `ui_prefs.rs`: 明暗とガラス有無を `highlight-ui-settings.json` に保存する。`theme_dark=None` はシステム設定に従う既定で、既存の `highlight-editor.json` / `lastSaveDir` は触らない。上バーの月/日ボタンで明暗を切り替え、設定タブの「すりガラスを使う」でガラスを切り替える。
- `background.rs`: 現在の停止/再生フレームを 64x36 へ落とし、3 回の box blur、地の色、ヴィネット、粒子を 128x72 の 1 枚へ焼く。再生時間を 0.5 秒単位に丸めたキーでキャッシュし、ガラスなしでは新しい霞画像を作らない。描画中に古い画像を捨てず、次フレームで `drop_image` する。
- `ui.rs` / `view`: パネルは `paint_backdrop` の blur 40・saturation 1.4、上辺の光、1px の線を持つすりガラス。ガラスなしでは backdrop blur を描かず、`glass_2` の不透明に近い面へ切り替える。
- レイアウトは上バー、3 列（素材 272px / プレビュー / 編集 368px）、全幅タイムライン。既存の速度グラフは削除せず「演出」タブへ移し、クリップ速度編集・ease・実効 fps の操作と UIA を残した。
- 素材行は実動画から抽出した縮小画像、解析状態チップ、進行バー、解析イベント数を表示する。タイムラインのクリップにも実動画の縮小画像と `timeMap` から計算した速度曲線を重ねた。演出タブの型カードは `SpeedCurveStyle` の approach/brake/hold/release から出した線を見せる。縮小画像は最大 2 件ずつ裏で抽出し、失敗キーは再投入しない。
- プレビューには現在クリップと速度のチップ、クリップ境界・キル位置・再生位置を描くシークバーを追加した。シークバーは `hl.preview-scrub` を持ち、クリックで既存の停止/seek/preview 経路へ入る。
- タイムライン高さをモック側へ寄せ、クリップレーンを高く、補助レーンを薄くした。既存のクリップ/音声/マーカー/解析点の hit test、zoom/pan、並べ替え、分割、UIA アイテムは残した。

無いデータは作っていない。キル数は解析 document のイベント数、縮小画像は実ソース/実クリップのフレーム、速度曲線は `timeMap`、キル位置は既存のキル候補の output time から出す。

## 画面証拠

実アプリを作業用フォルダーへコピーした `hl-app.exe` で `--demo --size 1440x900 --panel analysis` として起動し、PrintWindow で保存した。Narrator は起動していない。

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\dark-glass.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\dark-flat.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\light-glass.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\light-flat.png`

モックとの対応: 上バーのブランド/ファイル状態/undo/redo/ファイル操作/明暗、左の素材カード、中央プレビューと下のシークバー、右のタブ編集パネル、全幅タイムライン、クリップ内縮小画像と速度曲線、選択クリップの反転縁、ガラスありでは映像の色が窓全体へ滲む。ガラスなしでは同じ layout のまま背景の霞と backdrop blur を落とし、パネルが不透明になる。

既知の視覚差: モックの 96px レーン見出し列や小節番号の専用レーンまでは再構成していない。既存の音声・マーカー・解析レーン操作を壊さないため、補助レーンは従来の機能を薄い行として残した。自動下書きカードには主キルの実フレームを使う 32px の帯を足した。

## UIA

`tools/uia-probe.ps1 -Operation tree` を実行し、72 nodes を取得した。主要な AutomationId が見えることを確認した。

- `hl.root`、`hl.main-toolbar`
- `hl.new`、`hl.open`、`hl.save`、`hl.export`
- `hl.theme-dark`、`hl.theme-light`
- `hl.panel-tablist`
- `hl.preview-video`、`hl.preview-scrub`、`hl.play`
- `hl.timeline`
- `hl.source.*`

生データ: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\uia-tree.json`

## 性能

測定用 exe は shared target から `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\bin\hl-app.exe` へコピーして実行した。`--demo --play`、10 秒、1/2 品質・先読みあり、`HL_PLAYBACK_STATS` の frame=30 刻みログを使った。デモ起動直後は解析と縮小画像抽出も走るため CPU 値は UI だけの純粋な比較ではない。

最終バイナリでの代表値:

| 設定 | fps 平均（開始後の標本） | 終端付近 | CPU（全コア合計） | 備考 |
|---|---:|---:|---:|---|
| ガラスあり | 58.50fps | 60.03fps | 3.07% | 累計 10 dropped。4.5-5.5s は 52-55fps、その後 60fps |
| ガラスなし | 58.23fps | 60.02fps | 3.05% | 累計 11 dropped。4.5-6s は 51-55fps、その後 60fps |

ガラスなしの 1 回目は 5.5-6s に 17.65fps まで落ちる外れ値（平均 47.03fps）が出たが、2 回目は上表のとおり 60fps へ戻った。クリップ境界・解析/縮小画像 worker・ffmpeg の立ち上がりが重なる区間で瞬間低下が出る。ぼかし背景を切っても起動直後の落ち込みが消えるわけではないため、この低下は Frost のガラスだけが原因とは言えない。

生データ:

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\playback-stats-glass-on.log`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\playback-stats-glass-off.log`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\playback-stats-glass-off-second.log`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\playback-measure.json`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\playback-measure-off-second.json`

アイドル時は従来どおり再生中だけ `request_animation_frame` を呼ぶ。霞画像は再生位置を 0.5 秒へ丸めたキーと、停止画の完了済み `PreviewKey` でキャッシュし、実プレビューが差し替わったときだけ作り直す。ガラスなしでは `Ambient::get` が画像を返さず、backdrop blur も描かない。

厳密な同一 checkout の before/after は取れなかった。実装前の exe を保存していなかったため、過去の `hl-r4` コピーは版が古く比較に使わなかった。比較としては、実装前の phase2 実測が同種デモで平均 55.46fps・終了時 60.005fps、今回の最終バイナリがガラスあり 58.50fps・ガラスなし 58.23fpsで、終端は両方 60fps である。

## 試験

追加/更新した試験:

- 明暗パレットのトークン差と Frost 色の意味（`theme::tests`）
- UI prefs の既定と JSON round-trip（`ui_prefs::tests`）
- 既存のレイアウト/解析/タイムライン/プレビュー/再生試験は全て継続

最終確認は `powershell -File tools/rust-check.ps1`。結果は `OK: build / clippy / fmt / deslop / test all passed`。ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\rust-check-final.log`。

## 残り

- モックのレーン見出し列・小節番号の完全な再現
- ガラスあり/なしの性能差の再測定（解析が走らない済み素材で複数回）
- ライト/ダーク切り替えを OS 設定変更へ実行時追従させるかどうか（現在は起動時のシステム既定 + 明示保存）
