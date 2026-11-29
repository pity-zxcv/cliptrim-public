# Highlight editor results — 2026-11

## Highlight v1: 演出の型×拍合わせ・解析 4fps 統一・MCP validation/外部更新（2026-11-29）

### 修正

- **演出の型と拍合わせ（#1）**: `hl-editlist` の共有処理で解くようにした。型適用は slow 頂点を現在のキル出力位置へ固定したまま approach 速度だけを解き、拍合わせは 5 キーの型カーブを認識して同じ拘束で再計算する。型適用→拍合わせと拍合わせ→型適用で timeMap・Impact.at が一致し、非型カーブだけ従来どおり全体速度スケールを使う。GUI と MCP は同じ `apply_style_to_editlist` / `align_clip_event_to_output_time` を通る
- **解析 4fps と cache 統一（#3）**: `AnalyzeOptions::highlight_video()` は `sample_fps=4.0`・`sample_width=480`・`max_duration_seconds=None`・映像 `source_type=replayPov`。GUI と ClipTrim 保存後解析は既にこの関数を使っていたため cliptrim-app 側の変更は不要で、MCP の省略値も同じ実効値へ揃えた。MCP が `sourceType` を省略した場合は映像入力なら `replayPov`、音声だけなら None として GUI 音声解析と一致させる
- 共有解析 cache の正本を `%LOCALAPPDATA%\ClipTrim\cache\analysis` へ移し、`cacheVersion` を 2 にした。旧 dev-artifacts cache と v1 cache は移行せず、次回アクセス時に一度だけ再解析する。キル判定には使わない evidence frame path は cache key に入れず、cache 本文には保存しない。cache hit で呼び出し側の evidence dir に PNG が無い event だけ再抽出し、既にある PNG は再利用する
- **MCP validation_details（#6）**: `ownKillCandidate` が小写 `kill` 照合で落ちる問題を ASCII lowercase 照合で直した。`nearestEventDeltaMs` は analysis event のソース時刻を clip.timeMap で出力時刻へ変換し、`nearestBeatDeltaMs` は解析音声拍ではなく EditList marker（出力タイムライン座標）を使う
- **外部更新検知（#6）**: hl-app は開いた/保存した EditList バイト列の fingerprint を持ち、MCP などによる外部変更を検知する。通常保存は上書きせず中断し、GUI は「上書きして保存 / 外部版を開き直す / キャンセル」を出す。開いている間も 1 秒間隔で監視し、外部変更へ遷移したときだけ通知する。明示上書きと開き直しは利用者操作だけに限定した

### 回帰試験

- `style_application_and_beat_alignment_commute_at_the_kill_instant`: 両順序で timeMap/effects が一致し、キル出力位置・Impact.at・slow key が目標拍に残る
- hl-editlist: style カーブの Impact がキルへ追従し、既にキル位置にある Impact は二重移動しない
- hl-analysis: cache key がオプション・実体署名で変わること、v2 cache 命中で decode しないこと、cache 本文から evidence path を落としても event を残すこと
- hl-mcp: `beat_event_alignment_uses_timemap_output_time_with_speed_changes` で ownKillCandidate・timeMap 変換・marker delta を固定
- hl-app: 外部変更で通常保存を止め明示上書きだけ通すこと、開いた model が外部の不正 JSON 置換も検知すること

### 計測・評価

ClipTrim 保存後解析に相当する公開 cache API を、`D:\obs\sample-14.mp4` で 2fps/4fps に変えて測った（evidence 出力なし。cold は cache miss 解析、warm は cache hit、各 1 回）。cold は 2fps **53,423.7ms**・4fps **45,067.2ms**、warm cache hit は 2fps **7.52ms**・4fps **6.43ms** だった。4fps でフレーム数は倍でも、この素材では音声解析と cache/デコード warmup が支配的で、単発測定では保存後解析時間の増加は観測できなかった。cache hit は数 ms級のままなので、事前解析済みクリップを開く待ち時間には増分が出ない。結果は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v1-review\fps-pure\` にある。

キル検出 6 本は 480px/4fps で評価した。5 本は素材から再解析し、`sample-15.mp4` は `D:\obs` に素材が残っていないため、同一 480px/4fps 条件の既存解析 artifact を再採点に使った（検出器はこの変更で触っていない）。生 JSON は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v1-review\eval4fps\` にある。

| group | rows TP/FP/FN | rows P/R/F1 | own TP/FP/FN | own P/R/F1 |
|---|---:|---:|---:|---:|
| five | 80/2/4 | 0.9524/0.9756/0.9639 | 21/1/1 | 0.9545/0.9545/0.9545 |
| six | 101/4/3 | 0.9619/0.9712/0.9665 | 28/1/2 | 0.9655/0.9333/0.9492 |
| holdout | 21/0/1 | 1.0000/0.9545/0.9767 | 7/0/1 | 1.0000/0.8750/0.9333 |

`sample-13.mp4` に残り誤差が集中し、rows は TP18/FP4/FN2（F1 0.8571）、own kills は TP6/FP1/FN1（F1 0.8571）。他の 5 本では rows FP は 0 だった。

### 検証

`powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test all passed
