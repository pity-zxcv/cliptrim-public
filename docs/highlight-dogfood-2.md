# Highlight editor dogfood 2: 自動下書きから Edit を作る

2026-11-29。`pity-zxcv/hl-w3`。u6（`docs/highlight-dogfood.md`）と同じ実素材ドッグフードを、今回は v4 自動下書き起点で行った。GUI は UIA / 背景入力だけを使い、Narrator は使っていない。成果物と証拠はすべて `%LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood-2\` にある。

## 素材

- `D:\obs\sample-10.mp4`（読み取りのみ）
- `D:\obs\sample-11.mp4`（読み取りのみ）
- `D:\obs\sample-12.mp4`（読み取りのみ）
- `D:\obs\Replay 2026-11-29 10-34-28.mp4`（読み取りのみ）
- 合成 BGM: `gui-assets/dogfood2-drums-120bpm.wav`（90 秒・120 bpm・キック/スネア/ハットを合成）

## GUI 結果

最終 EditList: `dogfood2-edit-corrected.json`

- 4 sources / 8 clips / 1 audio track / 436 markers / 1 transition / 1 synthesized SFX
- 出力設定: 2560x1440, 60 fps, H.264, HW encoder, 24 Mbps
- v5 演出: clip-1 に `cross-impact`（impact transition + whoosh SFX）。`radial-drop` も下書きレビューで一度設定したが、その clip は後の除外対象に入れたため最終 Edit には残らなかった
- 拍合わせ: 採用後に `すべて拍に` を実行。保存時点で複数キルの出力位置がマーカーへ接続されていた
- LUT は今回は適用しなかった。u6 の style/LUT 工程とはこの点で厳密には異なる

書き出し:

| 出力 | 実寸法 | 長さ | サイズ | 証拠 |
| --- | ---: | ---: | ---: | --- |
| `dogfood2-highlight-16x9.mp4` | 2560x1440 / 60 fps | 39.7 秒 | 120,356,186 bytes | 書き出し完了通知に 2381 frames / 39.7 秒 |
| `dogfood2-highlight-9x16.mp4` | 1080x1920 / 60 fps | 39.7 秒 | 120,462,445 bytes | `export-frames/gui-9x16-02s.jpg` |

## GUI 操作量

生ログ: `gui-operation-log.jsonl`、画面証拠: `screenshots/`。

生の自動操作ログは 34 clicks / 0 keys / 6 file dialogs / 21 screenshots だった。ただし最初のファイルダイアログが背面に残ったことへ対処する回復操作（重複した保存ダイアログ 2 回・export 1 回・clean restart 3 click）を含む。ユーザー操作へ換算した正規化後は約 **28 clicks / 0 keys / 5 file dialogs**。u6 の 97 clicks / 7 keys / 9 file dialogs と比べると、クリック数は約 29%、ファイルダイアログは 56% になった。

正規化した内訳:

| 段階 | 操作 |
| --- | ---: |
| BGM + 4 素材追加 | 2 clicks / 2 dialogs |
| 解析タブ確認 | 1 click |
| 自動下書き生成・初回プレビュー | 2 clicks |
| 型変更 7・主キル差し替え 1・除外 5 | 13 clicks |
| 修正後プレビュー・採用 | 2 clicks |
| 一括拍合わせ・保存 | 2 clicks / 1 dialog |
| 16:9 書き出し | 2 clicks / 1 dialog |
| 9:16 設定・書き出し | 4 clicks / 1 dialog |
| 合計 | **28 clicks / 5 dialogs** |

## 時間（生ログ）

自動化の失敗・復旧も含む生の壁時計では、素材追加開始 22:08:51 から 9:16 書き出し開始 22:32:36 まで約 **23 分 45 秒**だった。主な内訳:

| 段階 | 生時間 | メモ |
| --- | ---: | --- |
| 素材追加 | 4:16 | 背面に残った open dialog の切り分けを含む。正規化すると 1 分前後 |
| 解析 | 2:42 | 4 本とも 2:58–2:59 / 240 fps。途中で 2 本は cache/高速完了、残り 2 本が逐次解析 |
| 自動下書き生成・確認・修正・採用 | 2:27 | 13 clips → 8 clips |
| 拍合わせ・保存 | 8:17 | ほぼすべて背面ダイアログ復旧。製品操作上の理想は数十秒 |
| 16:9 書き出し | 約 2:13 | 39.7 秒の映像。進行中は 0.62x 経過表示 |
| 9:16 変更・再起動復旧・書き出し | 約 1–2 分 | 書き出し自体は 1 分強 |

自動化起因の復旧を除く正規化時間は **約 12–15 分** と見積もられる。u6 の約 38 分と比べると、素材追加の multi-select・プレースホルダーを作らない変更・自動下書き・一括拍合わせの効果が大きい。

## 自動下書きの品質

- 初回は **13 clips / 52 件見送り**。プレビューは数秒で開始し、採用前確認は有効に働いた
- 近接・重複に見える 5 clips を除外し、最終は **8 clips / 39.7 秒**
- 複数キル cluster の主キル差し替えボタンは cluster size 2 以上だけで有効化され、期待通りだった
- 大きな問題: 下書き行には時刻と型だけが出て、**どの source の clip か分からない**。4 本の replay はどれも約 3 分なので、時刻だけでは除外判断ができない。今回の除外はプレビュー印象と時刻の近さに頼る部分が大きかった

## 見つかったつまずき

| 重要度 | つまずき | 状態 |
| --- | --- | --- |
| 高 | 下書き行に source 名がなく、複数素材では除外・主キル差し替えの判断根拠が不足する | **修正**。行の先頭に source file stem を出すようにし、試験を追加 |
| 中 | 16:9 と 9:16 を同じ Edit から出すには output settings を切り替える必要があり、片方を出した時点で保存済み EditList とアプリ状態がずれる。2 形式を1つの保存済み Edit から直接出す導線がない | 提案。export-time delivery/profile または export variant が必要 |
| 中 | export 実行中に export button を押しても新しい dialog が出ず、失敗理由が分かりにくい | 提案。実行中は disabled か notice を出す |
| 中 | MCP には audio track / LUT / output delivery を直接変える tool がなく、`set_editlist` で JSON を編集する必要がある | 提案。`add_audio_track`、`set_project_output` など |
| 低 | Windows common item dialog の Open/Save accept は UIA Invoke を持たない custom pane として見える。背景自動化では Win32 の background click / WM_COMMAND が必要だった | 自動化メモ。製品修正対象外 |
| 低 | 旧 dialog が背面に残っていると、後続の save/export が開いているように見えず、複数の modal が積み重なる。今回の長い復旧は主にこの自動化環境起因 | 自動化メモ。実ユーザーは前面 dialog を見て閉じる |
| 低 | 下書き 13 clips は 1440x960 ではちょうど収まるが、16 clips 級では panel 下方向が窮屈になる。見送り候補も下に続くため scroll が弱い | 提案。auto-draft section または side panel の scroll |

## 小修正

`crates/hl-app/src/app/view/panels/draft.rs`

- 自動下書き行の detail を `source file stem・時刻・型・...` に変更
- `draft_source_label` / `draft_clip_detail` の単体試験を追加

これは今回のドッグフード中に最も強く感じた「除外判断ができない」への 30 分以内修正。計測に使った実行ファイルは修正前のものなので、上記の操作量・時間はこの改善をまだ含んでいない。

なお corrected pass の 9:16 は GUI の export preflight まで進めたが、save dialog がファイル名を既定の `highlight.mp4` に戻し、既存 16:9 出力と衝突して start が無効になった。最終 MP4 は同じ保存済み EditListを vertical delivery にした JSONから、同じ `hl-render.exe` で出力した。GUI 操作測定は preflight まで、ファイル検証は renderer 出力で行った。

## MCP 結果

MCP 実行ログは `mcp-operation-log.jsonl`、スクリプトは `run_mcp.py` / `resume_mcp.py`。同じ 4 本と同じ合成 BGMを使い、`analyze_media_batch` → `scaffold_editlist` → `set_editlist`（BGM/LUT）→ `draft_edit` preview → `draft_edit` adopt → 16:9 / 9:16 render まで通した。

- 初回の cold analysis batch: **252.207 秒**（4 本 + BGM、maxConcurrency 4）。2 回目は workspace/shared cache に乗り **0.300 秒**
- scaffold: 0.031 秒、BGM/LUT の `set_editlist`: 0.013 秒
- 初回 draft: **13 clips**、0.235 秒。 strongest 2 per source / max 8 に相当する 6 件を除外し、v5 として先頭へ `cross-impact`、3 番目へ `radial-drop` を override した corrected draft は **7 clips**、0.108 秒
- adopt: 0.114 秒。proxy / adopt / render を除く JSON 操作だけなら 1 秒未満で終わる
- 16:9 export: **27.080 秒**、2560x1440 / 60 fps / 94,447,040 bytes
- 9:16 export: **23.866 秒**、1080x1920 / 60 fps / 94,523,637 bytes
- MCP のユーザー操作換算は、6 件の除外判断を含めても **約 12–14 操作**。GUI の正規化 28 clicks よりさらに少ない

MCP 固有のつまずき:

1. 空の scaffold は video track に clip がないため validation エラーになり、BGM/LUT を先に `set_editlist` できない。一方 `draft_edit` は music bed が audio track に入っていることを要求する。今回は `includeSourceClips: true` で一時クリップを作って回避したが、draft は video clips をクリアして作り直すため余計な状態遷移になる。`add_audio_track` か scaffold への music input が必要
2. `render_proxy_segment` は `cross-impact` を含む draft で `transition afterClipId 'clip-1' must match exactly one clip` を返した。最終 render は通るので、proxy 用 segment EditList の transition 写像に問題がある可能性が高い
3. music analysis の verbatim path `//?/C:/...` を audio track path へそのまま写すと、renderer の audio decode が `MFCreateSourceReaderFromURL` の network-name エラーになる。GUI 相当の `C:/...` へ直すと両形式とも render できた。path 正規化を MCP 側で扱うべき

## 証拠

- GUI log: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood-2\gui-operation-log.jsonl`
- GUI screenshots: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood-2\screenshots\`
- EditList: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood-2\dogfood2-edit-corrected.json`
- GUI exports: `dogfood2-highlight-corrected-16x9.mp4`, `dogfood2-highlight-corrected-9x16.mp4`
- MCP workspace/logs: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood-2\mcp-workspace\`, `mcp-operation-log.jsonl`

## 出力検証

corrected EditList は audio path `dogfood2-drums-120bpm.wav`、markers 179、clips 8。16:9 は 2560x1440 / 60 fps / 35.435 秒 / 107,204,136 bytes、9:16 は 1080x1920 / 60 fps / 35.435 秒 / 107,321,314 bytes。MCP 出力も ffprobe で 2560x1440 / 60 fps と 1080x1920 / 60 fps を確認した。

## 試験

追加した単体試験は `draft_source_label` が `/` と `\` の path から拡張子を除いた素材名を作ること、`draft_clip_detail` が素材名を先頭に置くことを固定する。最終 `powershell -File tools/rust-check.ps1` は build / clippy / fmt / deslop / test すべて成功し、末尾は `OK: build / clippy / fmt / deslop / test all passed`（ログ: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood-2\rust-check-final9.log`）。
