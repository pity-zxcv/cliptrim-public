# Highlight editor dogfood results（2026-11-29）

実際の 240fps OBS リプレイ 4 本と合成 120bpm ドラムトラックを使い、GUI と MCP の両方で highlight Edit の制作手順を通した記録。成果物はリポジトリに入れず、`%LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood\` に置いた。

## 成果物

- GUI EditList: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood\dogfood-edit.json`
- GUI 書き出し MP4: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood\dogfood-highlight.mp4`
  - 2560x1440 / 60fps / H.264 / AAC、49.467s、2968 frames、約 150MB、video bitrate 約 24.07Mbps
  - 確認用 frame: `export-frames/export-2.jpg`, `export-20.jpg`, `export-47.jpg`
- GUI 操作ログ: `gui-operation-log.jsonl`（click/key/file-dialog/screenshot を記録）
- GUI 画面証跡: `screenshots/01-startup.jpg` 〜 `45-export-complete.jpg`
- MCP workspace: `mcp-workspace/`、MCP 操作ログ: `mcp-operation-log.jsonl`

GUI Edit は 4 sources / 6 clips / 1 BGM track / 119 markers / project LUT（warm teal, intensity 0.6）。クリップは kill 前 3s・後 2s を基本にし、multi-kill cluster、final flash、Frost Velocity、Cinematic Push、Clean Impact を使った。BGM は著作権フリー合成音として生成した 120bpm drum bed。

## GUI での操作量と時間

自動化のデバッグ時間を含む wall clock は 00:49:56〜01:28:43。操作ログでは 97 clicks / 7 keys / 9 file dialogs / 45 screenshots。段階別:

| 段階 | 時間 | click | key | dialog | 主な内容 |
|---|---:|---:|---:|---:|---|
| 素材追加 | 6:20 | 7 | 0 | 4 | 4 本を個別 dialog で追加 |
| 仮クリップ追加 | 0:34 | 7 | 0 | 0 | bin row 選択と timeline 追加 |
| 解析確認 | 1:23 | 1 | 0 | 0 | 解析タブを開く |
| BGM 追加 | 6:02 | 9 | 0 | 2 | 再生位置 15s に入った問題を削除して入れ直し |
| kill clip 作成 | 6:45 | 22 | 2 | 0 | audition/保留/clip 化、wrong-source clip の削除 |
| 仮クリップ削除 | 3:23 | 4 | 5 | 0 | 自動生成された 5s clip を後始末 |
| style/LUT | 7:13 | 30 | 0 | 1 | 6 clip へ style、project LUT 選択 |
| beat align | 2:05 | 14 | 0 | 0 | 1 clip ずつ marker へ align |
| save | 2:02 | 1 | 0 | 1 | 読み取り専用 `D:\obs` 初期位置から writable path へ入力 |
| export | 2:17 | 2 | 0 | 1 | preflight 確認後に書き出し |

実作業としてもクリップ選択・保存・style 適用の往復が多く、自動化側の再試行を除いても click 数は多い。特に「仮クリップ削除」「BGM 位置修正」「1 clip ずつ拍合わせ」は創作ではなく後始末の操作だった。

## 見つかったつまずき

| # | つまずき | 影響 | 対応 |
|---|---|---|---|
| 1 | GPUI 画面の UIA tree に実質 control が出ず、background computer-use の座標 click も使えない | 外部自動化・支援技術・dogfood が困難 | 大きいため提案に保留 |
| 2 | 素材を bin から明示選択しても、選択中 clip や古い source が優先され、解析 pane が別素材を指す | wrong source の kill を clip 化する事故が実際に起きた | 修正: bin 明示選択を優先し、timeline clip 選択時は bin focus を外す |
| 3 | 素材追加時に 5s の仮 clip が自動で timeline に入る | 4 本追加で 4 個の後始末が必要 | 大きめの仕様変更なので提案に保留 |
| 4 | BGM が 0 ではなく現在 playhead に入る。start 調整は 0.1s stepper のみ | 15s ずれた BGM を直すのに 150 click 相当。実際には削除して入れ直した | 提案: 追加時 0s 開始または直接数値入力 |
| 5 | kill feed line candidate が大量で confidence が同値に近く、confidence sort だけでは有用順にならない | 本当の own kill が埋れる | 提案: event kind 权重・feed dedup・表示 filter |
| 6 | kill 一覧は先頭 8 件固定 | 高 confidence 上位に入らない kill を見落とす | 提案: scroll/pagination/filter |
| 7 | row を選ぶだけで loop audition が始まる | 確認作業が騒がしく、状態変更に見える | 提案: selection と audition 開始を分ける |
| 8 | style 適用時に clip index が古いままだと `clip index out of range` になる | clip 削除後に style を当てられない | 修正: source/time を含む clip を再解決してから適用 |
| 9 | style 適用後の seek / kill row output time が clip-local だった | 先頭 clip 以外で preview が間違った位置へ飛ぶ | 修正: GUI/MCP とも timeline output time に変換 |
| 10 | marker lane が小さく、beat import 後は高密度 | final marker の選択を外し、違う clip/marker を何度か触った | 提案: marker 拡大・nearest marker 明示・選択済み強調 |
| 11 | beat align は 1 clip ずつ、clip 選択と実行で 2 click 以上 | 6 clip で 12 click 以上 | 提案: 「すべて拍に合わせる」batch 操作 |
| 12 | align 結果が必ずしも 0ms にならず赤表示が残る | 成功したのか失敗したのか分かりにくい | 要調査。wrong clip を選んだ可能性と算法の両方を切り分ける |
| 13 | save dialog の初期位置が読み取り専用 `D:\obs`、file name も固定気味 | そのまま保存すると失敗し、full path 入力が必要 | 提案: 前回/既定の writable edit フォルダを使う |
| 14 | media open は 1 本ずつ dialog | 4 本で 4 往復 | 提案: multi-select または folder add |
| 15 | 解析完了が GUI 上で弱い | cache を外から見ないと使える状態か判断しにくい | 提案: source ごとの完了 badge/progress |

## MCP での操作と道具の課題

`hl-mcp.exe --workspace %LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood\mcp-workspace` を stdio JSON-RPC で使い、`analyze_media` → `set_editlist` → `validate_editlist` → `inspect_editlist` → `list_styles` → `apply_style` → `render_proxy_segment` → `get_rendered_frames` の順で同素材から Edit を組んだ。

初回の実測では 180s 級 replay 1 本の `analyze_media` が約 51〜55s。4 本逐次で 3 分以上かかり、AI が並行解析できない/ batch API がないのは大きい。EditList 作成には width/height/fps/duration/colorSpace/sourceType をクライアント側で組み立てる必要があり、`analyze_media` の結果からそのまま使える scaffold がない。

初回 `apply_style` は `EditList readback mismatch; write is failed` で失敗した。これは JSON wire form は同じでも serde 後の struct 内部表現差を厳密等値で比較していたためで、MCP 側の verification を、lossy な object graph の厳密等値ではなく atomic write 後の typed readback 成功までに修正した。既存の MCP stdio integration test が `set_editlist`/`apply_style` を通ることを rust-check で確認する。

残る MCP の課題:

- `analyze_media` が重く、batch/parallel/progress がない
- media metadata → EditList scaffold の helper がない
- kill event を直接指定する API ではなく、AI が analysis event を自分で sourceId/sourceTime へ対応づける必要がある
- beat marker import / beat align の write tool がなく、GUI と同じ仕上げを MCP だけでは再現しにくい
- render proxy は segment 指定が必要で、「全体を低品質で確認」する既定がない
- tool error は文言だけで、次に何を直せばよいかの構造化情報が少ない

2026-11-30 追記（hl-u9）: 上記 6 件は MCP に batch/progress・scaffold・kill event clip・beat import/align・whole-timeline proxy・構造化 error として入った。実装と試験は `docs/highlight-phase5-results.md` の「MCP の AI 操作性（hl-u9）」を参照。hl-app 側の重複実装を共有実装へ寄せる作業だけは u7 完了後に残る。

## 今回直したもの

1. **解析対象 source の focus 順**  
   bin の明示選択を最優先にし、timeline clip を選んだ時は bin focus を外す。wrong-source 解析/clip 化の再発を防ぐ。
2. **古い kill row の clip index を再解決**  
   style 適用前に clip index が source/time を含むか確認し、ずれていれば `refresh_kill_output` で現在の clip を引き直す。
3. **style event output time の timeline 変換**  
   GUI の seek/row 更新と MCP `apply_style` response で、clip-local output time に前 clip の output duration を加えた timeline time を返す。
4. **MCP write verification**  
   `apply_style`/`set_editlist` の readback verification から struct 厳密等値を外し、atomic write 後に typed EditList として読み戻せることまでを確認するようにした。round-trip 後の内部表現差で失敗しない。

## 残す提案（大きいもの）

- GPUI 画面へ meaningful accessibility tree / test automation hooks を出す
- kill feed の dedup・event kind 重み付け・候補一覧の scroll/filter
- 素材追加時の仮 clip 自動生成を止めるか明示的な review 用に分ける
- BGM の直接数値入力・0s 追加・波形上のドラッグ
- marker lane の高密度対応と batch beat alignment
- MCP に batch analyze、EditList scaffold、beat import/align、whole-proxy render を追加する

## 証跡

- GUI: `screenshots/41-all-clips-beat-aligned.jpg`（最終 timeline）、`43-export-preflight.jpg`、`45-export-complete.jpg`
- MP4 probe: 2560x1440, 60fps, 49.467s, H.264 Baseline, AAC stereo 48kHz
- MCP: `mcp-operation-log.jsonl`、`mcp-workspace/editlist.json`、`mcp-workspace/renders/`、`mcp-workspace/frames/`
