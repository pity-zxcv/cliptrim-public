# ハイライトエディタ MCP を AI 利用者として使った試験（2 回目）

2026-12-01。1 回目のつまずきを直した版の MCP `highlight` を、開発者ではなく AI の利用者として使い、Valorant リプレイから Edit を作った。作業中は道具説明・schema・返値・エラーだけを頼りにし、コードと 1 回目の記録は読まなかった。`docs/highlight-mcp-ai-test.md` は、出力と検証が終わった後の比較作成時にだけ読んだ。

## 素材と成果物

素材は `D:\obs` の読み取り専用リプレイ 4 本。1 回目とは別のファイルを選んだ。いずれも 2560x1440 / 240fps / HEVC / 約 180 秒。

- `sample-07.mp4`（`nov16-2320a`）
- `Replay 2026-11-16 23-20-46.mp4`（`nov16-2320b`）
- `sample-08.mp4`（`nov17-1826`）
- `Replay 2026-11-20 20-35-00.mp4`（`nov20-2035`）

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\mcp-devin-2\` に集めた。代表ファイルは `final\` 以下にある。

- `valorant-ai-test-2-16x9.mp4` — 2560x1440 / 60fps / 54.87 秒 / 290,295,401 bytes / HEVC / 実測約 42.3 Mbps
- `valorant-ai-test-2-9x16.mp4` — 1080x1920 / 60fps / 54.87 秒 / 146,440,159 bytes / HEVC / 実測約 21.4 Mbps
- `valorant-ai-test-2.editlist.json` — 最終 EditList。base は 2560x1440 / 60fps / HEVC / 40 Mbps / hardware / quality のまま
- `valorant-ai-test-2.draft.json` — 採用前の最終自動下書き
- `synthetic-128bpm-72s.wav` — `synthesize_bgm` で生成した 128 BPM / 72 秒 / intensity 0.75 の procedural BGM
- `contact-sheet-16x9.png` / `contact-sheet-9x16.png` / `contact-sheet-draft-proxy.png`

途中ファイルは `mcp2-analysis\`、`mcp2-edit\`、`mcp2-render\`、`mcp2-render-frames\`、`mcp2-review-frames\` 以下にも残っている。なお MCP サーバーはホスト設定上 `%LOCALAPPDATA%\ClipTrim-dev-artifacts\mcp-devin\workspace` を workspace にして起動されていたため、生成物は一度そこへ出て、最後に `mcp-devin-2` へコピーした。

## 使った道具の順番と回数

回数は MCP tool 呼び出しを 1 回ずつ数えた。`tools/list` 自体、shell、PIL、ffprobe は数えていない。ホストが `Failed to connect to MCP server 'highlight'` だけを返した失敗は tool 名が分からないため独立に数え、直接 stdio で同じ MCP tool を呼んだ fallback も 1 回ずつ数えた。合計 **83 回**。

| 順番 | 道具 | 回数 | 用途 |
| --- | --- | ---: | --- |
| 1 | `list_styles` | 3 | 内蔵演出の確認と疎通確認 |
| 2 | `get_frames` | 5 | 素材 4 本の代表フレーム、ownKill 疑義箇所の周辺フレーム |
| 3 | `analyze_media_batch` | 1 | 4 本の解析開始 |
| 4 | `get_analysis_batch_status` | 3 | 解析進捗の確認 |
| 5 | `synthesize_bgm` | 1 | 128 BPM / 72 秒の BGM 生成 |
| 6 | `analyze_media` | 1 | 合成 BGM の beat/downbeat 解析 |
| 7 | `list_analysis_events` | 5 | キル候補、ownKill 候補、confidence、証拠フレームの確認 |
| 8 | `scaffold_editlist` | 1 | 4 ソースの EditList 雛形 |
| 9 | `add_audio_track` | 1 | BGM を audio track `bgm` へ追加 |
| 10 | `set_kill_review_statuses` | 5 | 時刻 0 の誤検出 reject 1 回、4 動画の候補一括登録 4 回。更新操作は計 76 件 |
| 11 | `draft_edit` | 5 | 直接 stdio 経由で server へ届いた呼び出し。panic 1、usable event なし 1、preview 成功 2、token adopt 失敗 1 |
| 12 | `add_manual_kill` | 17 | 目視確認した 15 キルの追加。2 回は Windows の file lock / os error 5、再試行で成功 |
| 13 | `render_proxy_segment` | 1 | 採用前 draft 全体の 640x360/30 proxy render |
| 14 | `get_rendered_frames` | 3 | draft proxy、最終 16:9、最終 9:16 の contact sheet |
| 15 | `set_editlist` | 1 | token adopt が使えなかったため、生成済み draft object をそのまま EditList へ適用 |
| 16 | `set_project_output` | 1 | production output を 2560x1440/60/HEVC/40 Mbps/quality へ変更 |
| 17 | `apply_style` | 4 | `cross-impact` と `radial-drop` の明示適用、normal 指定漏れ後に multi/final grade へ修正 |
| 18 | `align_clip_to_beat` | 2 | 明示演出を変えた `clip-6` と `clip-11` の拍合わせ |
| 19 | `validate_editlist` | 1 | validation、density、audio alignment の確認 |
| 20 | `render_export` | 1 | 16:9 / 9:16 の 2 variant を同時に production export |
| 21 | `get_render_export_status` | 2 | export 進捗と完了 report |
| 22 | `inspect_rendered_media` | 2 | 両 MP4 の streams、duration、black/frozen frame 検査 |
| -- | MCP host 接続失敗 | 17 | `Failed to connect` のみで tool 名を返さない失敗。前半 15 回、draft/adopt 時に 2 回 |

このうち server へ届いた 66 回は、成功 61 回、構造化・非構造化の tool error 5 回だった。error 5 回は `draft_edit` panic、usable own-kill なし、token adopt の引数エラー、`add_manual_kill` の os error 5 が 2 回である。

## 所要時間

- 全体: **13:22:12 開始、14:00:08 に両形式の MP4 完了**。書き出しまで約 **37 分 56 秒**
- 素材選定: 13:22:26–13:30:42。接続失敗の切り分けと代表フレーム確認を含み約 8 分
- 4 本の解析 batch: 13:31 頃–13:34:19。4/4 成功、すべて uncached
- BGM: `synthesize_bgm` 自体は数秒。128 BPM / 72 秒 / peak -4.57 dBFS の WAV ができた
- 初回 draft / panic 切り分け / review: 13:36–13:52 頃。キルフィード crop sheet の目視確認が主な時間
- draft proxy render: **45.249 秒**（640x360/30、1.280x realtime）
- production export: 2 variant 並列で、16:9 は **95.745 秒**（0.573x realtime）、9:16 は **93.577 秒**（0.586x realtime）
- export 後の `inspect_rendered_media`・contact sheet・成果物集約: 14:00–14:02 頃

## キル候補レビューと最終 Edit

自動解析では、4 本とも多数の `killFeedLineCandidate` が出たが、`ownKillCandidate` はほとんど使えなかった。

- `nov16-2320a` / `nov16-2320b` では ownKill 候補が立たなかった
- `nov17-1826` では時刻 0 に 4 件の ownKill が出たが、開始時点の持ち越し表示による誤検出と判断して reject した
- `nov20-2035` では 41.5 / 73.25 秒が ownKill 候補だったが、証拠フレームとズームした killfeed を見ると attacker が `自分` ではなく誤検出だった
- 一方で killfeed の attacker 列を目視すると、ownKill 検出器が逃した自分キルが複数あった

そのため、killfeed の全候補を crop sheet で確認し、自分キルではない行と重複行を `set_kill_review_statuses` で一括 reject、自分キルの行を confirm した。ただし confirm した `killFeedLineCandidate` だけでは `draft_edit` が `no usable own-kill events were found` を返したため、目視で確定した時刻を `add_manual_kill` でも登録した。登録した自分キルは次の 15 件。

- `nov16-2320a`: 155.00 / 160.50 / 168.00 / 169.50
- `nov16-2320b`: 114.25 / 120.00 / 127.50 / 129.00 / 175.25
- `nov17-1826`: 76.50 / 84.50 / 131.00
- `nov20-2035`: 160.50 / 161.75 / 163.75

最終 Edit は **11 clips / 54.88 秒**。4 本すべてが入り、ソース内訳は `nov16-2320a` 3 clips、`nov16-2320b` 4 clips、`nov17-1826` 3 clips、`nov20-2035` 1 clip。最後の `nov20-2035` clip は 8.25 秒で、160.50 / 161.75 / 163.75 秒の連続キルを 1 つの多キル場面として収めている。`168.00/169.50` や `127.50/129.00` も 5 秒範囲の clip にまとまっており、15 件の確認キルは編集内に入っている。

draft 時点で `frost-velocity` / `clean-impact` / `cinematic-push` / `final-flash` が自動選択されていた。その上で演出手順として、`clip-6` に `cross-impact` を multi grade、最終 `clip-11` に `radial-drop` を final grade で明示適用した。最初は grade を指定せず normal になったため、同じ style を grade 指定で再適用して修正した。

`align_clip_to_beat` は `clip-6` / `clip-11` に実行した。返値上、before deviation はそれぞれ -344.37ms / +139.38ms、after deviation は両方 0.0ms、speed_scale は 0.8288 / 1.1858 だった。最終 validation は errors/warnings なし。density は duration 54.88 秒、impact 13、shake 13、flash 3、speed changes 22、impact+shake 2.37/10秒、speed changes 4.01/10秒。

## できた Edit の評価

### 成立している点

- **キルが入っている**: 16:9 / 9:16 両方の抽出フレームで、中心のキルメダル、skull、敵の撃ち合い、最後のラウンド勝利表示が確認できる。静止・黒フレームの切れ端はない
- **4 本の素材が使われている**: 前半は SMG/ライフルの近距離戦、後半はスナイパーと最終連続キルへ進み、単一リプレイの繰り返しにはなっていない
- **尺とテンポ**: 68 秒の予算に対し 54.88 秒。1 回目より短く、連続キルは 1 clip にまとまっているためテンポは良い
- **演出**: 速度変化は荒れすぎず、紫系の `frost-velocity`、中央の impact、多キル部の `cross-impact`、最後の `radial-drop` がフレームから読み取れる。最終クリップだけ強めになっている
- **拍合わせ**: draft の自動拍合わせに加え、明示演出を変えた 2 clip は `align_clip_to_beat` で 0ms に揃った。BGM の beat marker 76 件が EditList に入っている
- **音**: 両 MP4 に AAC / 48kHz / stereo / 54.869 秒の音声がある。`ffmpeg volumedetect` は両方 mean -24.5 dB / max -0.7 dB で、無音ではない。1 回目の max -0.2 dB より少し余裕がある
- **本番品質**: 16:9 は 2560x1440/60/HEVC/実測 42.3 Mbps、9:16 は 1080x1920/60/HEVC/実測 21.4 Mbps。1 回目の 4 Mbps proxy 的な出力ではなく、配信に近い品質になった

### 弱い点

- **9:16 cropCenter は HUD と killfeed を大きく切る**。照準・敵・中心メダルは残るが、右上 killfeed の文脈はほぼ読めない。`fitOverBlur` またはキル/被写体位置ベースの reframe が必要
- **縦型では左上 minimap も欠ける**。アクション中心の Shorts としては見られるが、Valorant の状況把握には向かない
- **自動 ownKill 検出だけでは編集できなかった**。今回の 4 本では、真の自分キルよりも誤検出の方が目立ち、結局 killfeed 目視と manualKill が中心になった
- **複数 clip の同じような撃ち合いが続く**。11 clips / 55 秒は妥当だが、公開用ならさらに 8–9 clips / 45 秒前後へ絞る編集判断もある
- **max -0.7 dB はやや熱い**。クリップ音・BGM・SFX が重なる瞬間の余裕は少ない。ただし 1 回目よりは改善している

総合では、**キル中心の Valorant highlight Edit として成立し、1 回目より短く高品質な出力ができた**。16:9 はかなり見られる。9:16 もアクションは追えるが、HUD 文脈を残す構図改善が次に必要である。

## つまずきと改善案

重要度: 高 = 進行不能または誤判断を招く、中 = 往復・時間・品質へ大きく効く、低 = 分かりにくいが回避できる。

### 高

1. **`Failed to connect to MCP server 'highlight'` が断続的に 17 回出た**
   - 同じ executable は直接 stdio では MCP initialize に応答し、実際の tool も実行できた。つまり server 本体だけでなく、ホスト側の接続管理・既存 process・workspace ロック周辺に問題があるように見える
   - 失敗時は tool 名・retryable・server pid・log path が分からず、AI は入力ミスなのか接続問題なのか区別できない
   - 改善: host 側 error に tool 名、server process state、stderr tail、retryable、次の診断手順を入れる。少なくとも「tool は実行されなかった」ことを保証する

2. **previewToken が server process をまたぐと adopt できなかった**
   - draft preview は直接 stdio fallback で成功したが、その process 終了後に `write=true` + `previewToken` だけを送ると `editlistPath is required for a fresh draft preview` になった
   - 1 回目で修正された token-only adopt は、同一 server process に draft が残っている前提らしい。接続失敗・再起動・fallback と相性が悪い
   - 今回は生成済み draft object を `set_editlist` へそのまま適用して回避した。手編集はしていないが、本来の previewToken workflow ではない
   - 改善: retained draft を workspace に永続化し、token だけで process 再起動後も adopt できるようにする。無理なら `preview_token_not_found` / `server_restart_lost_preview` を返す

3. **confirm した `killFeedLineCandidate` は own-kill として扱われなかった**
   - killfeed 行を confirm しても `draft_edit` は `no usable own-kill events were found` を返した。自分キル確定の semantics が `add_manual_kill` と `killFeedLineCandidate confirmed` で違うことが、道具説明だけでは分かりにくい
   - 改善: confirm 済み killfeed 行を own-kill として採用するか、少なくとも error / tool 説明に「ownKillCandidate または manualKill が必要」と明記する。`set_kill_review_statuses` へ `markAsOwnKill` 相当の意味を持たせる選択肢もよい

4. **時刻 0 の誤検出が残っていると `draft_edit` が `min > max ... max=-0.25` panic 相当になる**
   - panic は catch され、`internal_panic`・`logPath`・`retryable` の構造化エラーになった点は 1 回目より良い。ただし AI が原因へ辿り着くには遠い
   - 改善: draft 前に event time - preSeconds が負になる候補を validation で弾き、`event_before_preroll` として time/kind/analysisPath を返す。時刻 0 の killfeed/ownKill 候補は analysis 側でも uncertain にする

### 中

5. **`add_manual_kill` の連続書き込みで Windows の os error 5 が出た**
   - 14 件を 1 server process 内で直列実行しても 2 件が `Access is denied` / ファイル置換失敗になり、数秒待って再試行すると成功した。エラーメッセージは文字化けした
   - 改善: sidecar 書き込みに retry/backoff または process-wide lock を入れ、UTF-8 の構造化 error にする。`add_manual_kill` も batch API があるとよい

6. **`inspect_rendered_media` の音声検査が両出力で失敗した**
   - video stream、duration、black/frozen frame は読めたが、audio は `MFCreateSourceReaderFromURL ... ネットワーク名が見つかりません (0x80070043)` だった
   - ffprobe/ffmpeg では AAC / mean -24.5 dB / max -0.7 dB と正常に読めたため、実体は無音ではない
   - 改善: Media Foundation 失敗時は ffmpeg/ffprobe fallback、または path の `\\?\` 正規化を外した reader を試す。`audio.error` でも streams 上の codec/channel/sampleRate は返す

7. **自動 ownKill 検出の精度が今回の素材では不足した**
   - `nov20` の 41.5 / 73.25 は黄色枠に見える部分があったが attacker は `自分` ではなく、false positive。逆に多くの真の自分キルは `killFeedLineCandidate` 止まりだった
   - killfeed 行検出自体はかなり拾えていたため、行の attacker 側アイコン/名前判定さえ改善すれば manual review は減りそうである
   - 改善: attacker 名 `自分` の OCR/テンプレート、キルメダル中心表示、kill sound との結合を ownKill 判定へ stronger evidence として入れる。証拠 crop には attacker 側を大きく出す

8. **`apply_style` は grade を省略すると既存 clip の意味に関係なく normal になる**
   - 今回は `clip-6` / `clip-11` を normal で一度適用し、その後 multi/final で再適用した。AI が 1 回目の適用で final 感を弱める危険がある
   - 改善: grade 省略時は既存 grade を保持するか、clip position/event から推定する。少なくとも response warning に `grade defaulted to normal` を出す

9. **workspace が今回の出力 root とずれていた**
   - サーバーは 1 回目の `mcp-devin\workspace` で起動されており、`mcp-devin-2` 直下へ exact path を書けない場面があった。最後に約 900MB をコピーした
   - 改善: サーバー起動 workspace を試験ごとの root に合わせるか、workspace 外への artifact copy を行う `export_artifacts` / `copy_to_output_root` を用意する

### 低

10. **`validate_editlist` の audioAlignment は解釈が難しい**
    - `align_clip_to_beat` では対象 clip が 0ms になったが、style が作る複数 impact は beat から 300–400ms ずれて見える行がある。kill event 自体なのか演出副次 impact なのかが混ざる
    - 改善: primary kill event、style primary impact、secondary impact を分けて報告する。AI が「直すべきずれ」と「演出意図のオフセット」を区別できるようにする

11. **9:16 の構図比較はやはり不足している**
    - cropCenter でアクションは残るが killfeed/minimap が切れる。fitOverBlur を選ぶべきかは、同じ代表時刻の比較がないと判断しにくい
    - 改善: 1 回目にも挙げた `preview_delivery_modes` を入れる。HUD 重要領域とキルメダル位置を使った auto reframe が最終形に近い

12. **MCP の返値はまだ大きい**
    - `validate_editlist` の beat/event alignment は非常に詳細で、CLI 表示では truncation された。draft preview も大きい
    - 改善: `summary` 既定にし、詳細は outputPath または paging へ逃がす。AI はまず clips、validation、density、最大ズレだけ必要である

## 1 回目との比較

1 回目と同じ試験として見ると、修正版では編集の根本部分は速くなったが、接続問題とレビュー semantics が新しいボトルネックになった。

### 良くなった点

- **BGM 生成が MCP だけで完結した**: 1 回目は Python/wave を外部で使ったが、今回は `synthesize_bgm` 1 回で WAV を作り、そのまま `analyze_media` / `add_audio_track` / beat marker に使えた
- **draft budget が効いた**: `targetDurationSeconds: 68`、`maxClips: 14`、`maxPerSource: 4`、`minEventGapSeconds: 2` を指定し、初回のように全候補を詰め込む 94 秒ではなく、最終 54.88 秒へ収められた
- **review の一括登録が効いた**: 76 件の更新を 5 回の atomic batch で入れられた。1 回目の 20 回前後の往復より明確に改善している
- **`list_analysis_events` が役に立った**: analysis JSON 全体を読まずに kind/killOnly で候補と証拠 path を取得できた
- **production export ができた**: 1 回目は 1920x1080/1080x1920 でも実質 4 Mbps proxy だった。今回は 2560x1440/60/実測 42.3 Mbps と 1080x1920/60/実測 21.4 Mbps を exact path へ同時 export でき、base EditList も 16:9 production output のまま残った
- **export progress/report が実用的**: jobId、variant ごとの frame 進捗、encoder `amf-transcoding-quality`、elapsed/realtime multiplier が返った
- **panic は構造化された**: `internal_panic` / `logPath` / `retryable` が返り、server process が残っていることが分かった。1 回目の不明な失敗より改善している
- **workflow 説明が効いた**: `draft_edit` / `render_export` の説明に最短手順があり、原則通り analyze → scaffold → BGM → preview → proxy → align → export へ進めた
- **Edit の完成度**: 1 回目 14 clips / 66.83 秒に対し、今回は 11 clips / 54.88 秒。連続キルを 1 clip にまとめられ、出力ビットレートも大きく上がった

### 残った・悪化した点

- **接続失敗は解消していない**。1 回目も断続的だったが、今回は host-level failure が 17 回見えた。direct stdio では initialize/tool call が通るため、AI からは余計に原因が分かりにくい
- **token-only adopt はまだ不安定**。server process をまたぐと token を引けず、今回は `set_editlist` へ逃げた
- **review semantics が逆に複雑になった**。`killFeedLineCandidate confirmed` だけでは draft 対象にならず、manualKill の追加が必要だった。一括登録は速いが、どの候補が own-kill として効くかは分かりにくい
- **自分キル自動検出は素材依存でまだ弱い**。今回の素材では自動 ownKill がほぼ使えず、目視レビュー時間は 1 回目より長くなった
- **所要時間は悪化した**。1 回目は MP4 完了まで約 22 分、今回は約 38 分。接続失敗、panic 切り分け、killfeed 目視、workspace コピーが主因
- **呼び出し回数は 79 → 83 とわずかに増えた**。数え方の差はあるが、batch/API が増えても接続失敗と manualKill 再送が相殺した
- **`inspect_rendered_media` は追加されたが音声検査で失敗した**。black/frozen frame 検査は使えたが、音量は結局 ffprobe/ffmpeg で確認した
- **9:16 crop の根本問題は残っている**。center action は成立するが killfeed/minimap が切れるのは 1 回目と同じである

## 総評

修正版 MCP は、道具説明だけを頼りに **解析 → scaffold → BGM 合成 → budget 付き自動 draft → batch review → proxy → style/beat 調整 → production export → rendered inspection** まで通せる状態に近づいた。特に `synthesize_bgm`、`set_kill_review_statuses`、`render_export`、export variant、summary/list 系 API は、1 回目の改善要求に対して実際に効いていた。

一方で、AI 利用者の体感を最も悪くしたのは、断続的な `Failed to connect`、process をまたげない previewToken、killfeed confirm と ownKill の semantic mismatch だった。次に優先するなら、(1) host/server error の診断可能性、(2) previewToken の永続化、(3) killfeed confirm から ownKill への明確な昇格、(4) `inspect_rendered_media` の音声 fallback、(5) 9:16 auto reframe の 5 点が効く。

## 対応（2026-12-01）

今回の修正では、高優先の 4 件を中心に 12 件へ対応した。

1. **接続失敗の切り分けと耐性**: 実際の MCP initialize/stdio 接続は短時間で成功しており、AI から見えた `Failed to connect` の多くは tool error `-32603`（workspace 外書き込み、draft panic、不足入力、Windows エラー文字化け）が host 側で接続失敗のように表示されたものだった。hl-mcp 側は panic を構造化して server process を残し、`get_frames` / `draft_edit` / `render_proxy_segment` / `inspect_rendered_media` を blocking worker へ逃がして stdio reader を止めないようにした。直接 stdio の通し試験では initialize 後に `list_styles` を 50 連続呼び出し、失敗 0 だった。Devin host の誤表示そのものは hl-mcp だけでは消せないため、今後も `-32603` を connection failure と混同しない診断が必要である。
2. **previewToken 永続化**: draft preview は `workspace/previews/drafts/<token>.json` へ schemaVersion/TTL 付きで保存する。server restart 後も token だけで adopt でき、不明・期限切れは `preview_token_not_found` を返す。stdio 統合試験と直接通し試験で server 再起動またぎ adopt を確認した。
3. **confirmed killfeed / own-kill semantics**: `set_kill_review_status` / `set_kill_review_statuses` に `markAsOwnKill` を追加し、confirmed と同時に trusted manual own-kill へ昇格できるようにした。一括 `add_manual_kills` も追加した。draft の no-usable-kill error には ownKillCandidate・`markAsOwnKill`・`add_manual_kills` の 3 つの解決策を含める。
4. **負 preroll**: `event.time < preSeconds` の採用候補を draft 前に弾き、`event_before_preroll`、event key/source/time/preSeconds/必要最小時刻を返す。panic や部分 draft は出さない。
5. **sidecar 書き込み**: process-local lock と Windows sharing violation (os error 5/32) の retry/backoff を入れ、失敗は ASCII-safe な構造化 `sidecar_write_failed` にした。`add_manual_kills` は全件検証後に 1 回だけ atomic write する。
6. **音声 inspect**: Media Foundation には `\?\` / `\?\UNC\` を外したパスを渡すようにした。MP4 sample entry から AAC codec/channel/sampleRate を読み、decode 失敗時でも stream metadata を返す。stdio 試験で export 済み MP4 の AAC/channels/sampleRate を確認した。
7. **ownKill 自動検出**: 規則凍結のため変更していない。
8. **apply_style grade**: grade 省略時は既存の effective grade を保持し、保持できない場合や推定時は warning/source を返す。省略再適用で `multi` が `normal` に戻らないことを stdio 試験で確認した。
9. **workspace 外 artifact**: render output と generated output は validated artifact path として workspace 外 absolute path を許可し、`copy_artifacts` で file/directory を collision 検査付きでコピーできるようにした。symlink はコピーしない。直接通し試験では workspace 外への render export 成功を確認した。
10. **validate の拍ずれ分類**: `validate_editlist` は inline では要約を返し、詳細 JSON を `detailsPath` へ書く。詳細では primary kill、style primary impact、secondary impact を区別する。
11. **delivery mode preview**: `preview_delivery_modes` を追加し、代表時刻について cropCenter / fitOverBlur の短い MP4、代表 PNG、左右比較 PNG（left=cropCenter/right=fitOverBlur）を生成する。
12. **大きな応答の要約**: `validate_editlist` / `draft_edit` は既定で詳細を inline に含めず、summary + detailsPath を返す。`includeDetails=true` で従来の詳細 JSON を得られる。

### 検証

- `powershell -File tools/rust-check.ps1`: build / clippy `-D warnings` / fmt / deslop / workspace tests を実行。最終ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-mcp-fix2\rustcheck-final.log`。
- stdio 統合試験を拡張し、tools/list、要約応答、grade 保持、delivery preview、音声 stream metadata、workspace 外 export/copy、`markAsOwnKill`、`add_manual_kills`、負 preroll、token-only adopt、server restart 後 adopt、unknown token error を確認した。
- 直接 stdio 通し試験（コピーした試験用 `hl-mcp-test.exe`）: analyze → manualKill → scaffold → audio track → draft preview → server restart → token-only adopt → workspace 外 render export → inspect → validate → `list_styles` 50 連続。結果は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-mcp-fix2\live\e2e-result.json` で `ok=true`、50 連続失敗 0。
- 現行 Devin セッションの `highlight` 接続は起動済みの旧 binary（新 tool `add_manual_kills` / `copy_artifacts` / `preview_delivery_modes` を持たない 29 tool 版）に接続されたままで、CLI 内から安全に再接続できなかった。このため「Devin 自身の MCP 接続で新 binary を使う通し試験」は今回は直接 stdio の同一ワークフローで代替した。恒久利用時は `%LOCALAPPDATA%\Programs\Highlight\hl-mcp.exe` を通常の更新手順で置き換えて Devin セッションを再起動する必要がある。

### 構造

`hl-mcp` 本体を `draft_tools` / `style_tools` / `validation_tools` / `artifact_tools` / `delivery_tools` / `draft_store` などへ分割し、`crates/hl-mcp/src/lib.rs` は約 2600 行から約 2090 行へ減らした。deslop の例外は増やしていない。

### 追加修正: tool 実行失敗を MCP tool error として返す（2026-12-01）

`Failed to connect to MCP server 'highlight'` に見えていた主因だった、tool 実行失敗の JSON-RPC `-32603` 化を直した。rmcp 3.12 では error 型が `IntoCallToolResult` を実装していれば `Err(...)` を JSON-RPC error ではなく `isError: true` の `CallToolResult` へ変換できるため、`tool_support.rs` に boxed `ToolError` と共通 `tool_error_result` を置き、全 tool の validation・ファイル・外部処理・spawn/panic 失敗をこの経路へ統一した。応答は短い人向けの 1 行目と `Next:` に続き、既存の構造化情報（`code` / `field` / `message` / `next` / `retryable`、panic では `logPath` などの追加情報）を pretty JSON でも返す。未知 tool 名など protocol として呼べないものだけが JSON-RPC error で、普通の実行失敗は connection failure に見せない。

stdio 統合試験では、workspace 外 artifact（`outside_workspace`）、負 preroll（`event_before_preroll`）、server restart 後の不明 preview token（`preview_token_not_found`）、対応音声トラックのない `musicAnalysisPath`（`missing_audio_track`）について、top-level JSON-RPC `error` がなく `result.isError=true` であること、構造化 field と人向け text の両方があることを確認した。`mcp_stdio` は 4/4 pass。

最終検証は `powershell -File tools/rust-check.ps1` をそのまま実行し、build / clippy `-D warnings` / fmt / deslop / workspace tests がすべて pass（exit 0）した。途中の 2 回は rustc の access violation と既存の synthetic video 並列 flake で失敗したが、変更とは無関係で、単独ではなく同一 rust-check の再実行で最終 pass した。ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-mcp-fix3\rustcheck-sixth.log`。

配布確認では、実行中だった `%LOCALAPPDATA%\Programs\Highlight\hl-mcp.exe` の 3 process を停止し、`powershell -File tools/publish-highlight.ps1 -InstallDirectory $env:LOCALAPPDATA\Programs\Highlight` で release binary を入れ直した。install 済み `hl-mcp.exe` と shared target の release `hl-mcp.exe` は同じ SHA-256 `78D1177B56945FFBB09C99FA5B5F61C210F48E73E12337FAF1187DA7FB27AEF2` だった。ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-mcp-fix3\publish-highlight.log`。

その後、新しい `devin -p` セッションから `highlight` の `draft_edit` を `{"write":true,"previewToken":"definitely-missing-token-for-hl-mcp-fix3"}` で 1 回だけ呼んだ。Devin には `Failed to connect to MCP server 'highlight'` ではなく、`MCP tool 'draft_edit' returned an error` として普通の tool error が表示され、本文に `preview_token_not_found`、`field=previewToken`、`message=previewToken was not found in this workspace`、`next=Generate a fresh draft_edit preview in this workspace, then adopt its new previewToken`、`retryable=false` が見えた。export は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-mcp-fix3\devin-mcp-verify-export.md`。
