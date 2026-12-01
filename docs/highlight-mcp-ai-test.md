# ハイライトエディタ MCP を AI 利用者として使った試験

2026-12-01。開発者ではなく AI の利用者として、MCP `highlight` の道具説明と返値だけを頼りに Valorant リプレイから Edit を作った。コードは読まず・変更していない。ただし `draft_edit` が接続エラーで進まなくなった時点で、原因確認のため次の docs だけを読んだ: `docs/highlight-dogfood-2.md`、`docs/highlight-editor-design.md`、`docs/implementation-notes.md` の MCP / delivery 関連節。

## 素材と成果物

素材は `D:\obs` の読み取り専用リプレイ 4 本。いずれも 2560x1440 / 240fps / HEVC / 約 180 秒。

- `Replay 2026-11-29 10-34-28.mp4`
- `sample-17.mp4`
- `sample-14.mp4`
- `sample-13.mp4`

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\mcp-devin\final\` に集めた。

- `valorant-ai-test-16x9.mp4` — 1920x1080 / 60fps / 66.83 秒 / 35,242,786 bytes
- `valorant-ai-test-9x16.mp4` — 1080x1920 / 60fps / 66.83 秒 / 35,208,717 bytes
- `valorant-ai-test.editlist.json` — 採用後 EditList。最後に 9:16 へ切り替えたまま
- `valorant-ai-test-16x9.segment.editlist.json` / `valorant-ai-test-9x16.segment.editlist.json` — 各書き出しで使われた segment EditList
- `valorant-ai-test.draft.json` — 採用前の最終下書き
- `contact-sheet-16x9.png` / `contact-sheet-9x16.png` / `contact-sheet-16x9-hires.png` / `contact-sheet-9x16-hires.png`
- `synthetic-128bpm-72s.wav` — この試験用に合成した 128 BPM / 72 秒のオリジナル BGM

生の途中ファイルは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\mcp-devin\workspace\` 以下にも残っている。

## 使った道具の順番と回数

回数は並列呼び出しを 1 回ずつ数え、接続失敗も含む。合計 **79 回**。

| 順番 | 道具 | 回数 | 用途 |
| --- | --- | ---: | --- |
| 1 | `get_frames` | 7 | 素材選定。最初の 2 回は `Failed to connect`、その後は候補動画の代表フレーム取得 |
| 2 | `list_styles` | 2 | 演出の型の確認。2 回目は `draft_edit` 失敗後の疎通確認 |
| 3 | `analyze_media_batch` | 1 | 4 本の解析を開始 |
| 4 | `get_analysis_batch_status` | 4 | 解析進捗の確認 |
| 5 | `analyze_media` | 2 | 合成 BGM の解析、および event id 確認のための cache 再読み |
| 6 | `get_frames` | 8 | キル候補・手動追加候補の目視確認 |
| 7 | `get_kill_review` | 4 | 初期の review sidecar 確認 |
| 8 | `set_kill_review_status` | 1 | 最初の confirm 動作確認 |
| 9 | `scaffold_editlist` | 1 | 4 ソースの EditList 雛形 |
| 10 | `add_audio_track` | 1 | 合成 BGM の追加 |
| 11 | `draft_edit` | 4 | 音声トラック未追加時などの失敗。すべて `Failed to connect` |
| 12 | `draft_edit` | 3 | 初回 18 clips、レビュー反映後 14 clips、演出 override 後 14 clips の preview |
| 13 | `add_manual_kill` | 1 | 検出漏れの 162.0 秒キルを追加 |
| 14 | `set_kill_review_status` | 19 | confirm / reject / correctedTime の登録 |
| 15 | `get_kill_review` | 4 | review 登録結果の読み戻し |
| 16 | `render_proxy_segment` | 1 | 採用前 draft 全体の proxy render |
| 17 | `get_rendered_frames` | 1 | draft proxy の contact sheet |
| 18 | `draft_edit` | 3 | adopt 2 回失敗、同じ入力を全部渡して 1 回成功 |
| 19 | `inspect_editlist` | 1 | 採用後 EditList の読み戻し |
| 20 | `validate_editlist` | 1 | validation・effect density・音合わせ指標の確認 |
| 21 | `align_clip_to_beat` | 2 | `clip-2` と最終 `clip-14` の拍合わせ確認 |
| 22 | `set_project_output` | 2 | 16:9 と 9:16 の出力設定 |
| 23 | `render_proxy_segment` | 2 | 1920x1080/60 と 1080x1920/60 の全編集書き出し |
| 24 | `get_rendered_frames` | 4 | 最終 16:9 / 9:16 の通常・高解像度 contact sheet |

使わなかった道具: `create_clip_from_kill_event`、`import_beat_markers`、`apply_style`、`set_editlist`、`set_lut`。`draft_edit` がクリップ作成・型適用・marker 導入・拍合わせをまとめて行ったためである。

## 所要時間

- 全体: 11:50:25 開始、12:10:01 に両形式の MP4 完了、12:12 時点で検証用 contact sheet まで完了。書き出し確認まで約 **22 分**
- 素材選定・道具一覧の確認: 約 3 分
- 4 本の解析 batch: 約 2 分強。`nov29-1034` は shared cache hit、残り 3 本は cold analysis
- 合成 BGM 作成: 生成そのものは 30 秒以内。ただし MCP に合成道具がないため Python / wave を外部で使った
- 候補レビューと手動追加: 約 7 分。個別 frame 確認と 20 回の review 書き込みが主な時間
- draft proxy render: **36.781 秒**（640x360/30）
- 16:9 書き出し: **40.231 秒**（1920x1080/60、1.661x realtime）
- 9:16 書き出し: **37.369 秒**（1080x1920/60、1.788x realtime）

## キル候補レビューと最終 Edit

初回 draft は検出できた自分キルほぼ全部を採用し、18 clips / 約 94 秒だった。証拠フレームと周辺フレームを見て、次を行った。

- `nov29-1038` 56.75 秒: killfeed はあるが自分キルの中心表示が見えず、誤検出として **reject**
- `nov25-0720` 126.0 秒: 126.25 秒候補と同じキルの重複として **reject**
- `nov25-0720` 126.25 秒: 実際のキル表示と kill sound から **125.6 秒へ correctedTime**
- `nov29-1034` 162.0 秒: 検出器が own と拾えなかったが、162.5 秒前後のフレームに中心のキル表示があることを確認し、**manualKill として追加・confirm**
- 上記以外の採用候補は confirm。`nov26-2051` 54.0/64.25、`nov25-0720` 10.75/17.5 は真のキルだが、編集のペース優先で `excludedClusterKeys` に入れた

最終 draft / Edit は **14 clips / 66.819 秒**。4 本すべてが入り、イベント順はおおむね次の通り。

1. `nov29-1034` 148.75 — `cross-impact`
2. `nov29-1034` 162.00（manual）— `radial-drop`
3. `nov29-1038` 144.75 / 154.75 / 159.75 / 166.00
4. `nov26-2051` 153.00 / 156.75 / 164.00 / 169.00
5. `nov25-0720` 120.50 / 125.60 / 131.00 / 162.75
6. 最終 clip は `final-flash`。最後の映像には ACE 表示が入る

BGM は著作権の心配がない自作合成音にした。キック四つ打ち、スネア、ハット、ベース、簡単なプラック/パッドを 128 BPM で生成し、`analyze_media` → `add_audio_track` → `draft_edit` の beat marker に使った。`clip-2` と `clip-14` に `align_clip_to_beat` を実行したが、どちらもずれ 0.0002–0.0003 秒未満で、draft 時点ですでに拍へ合っていた。

## できた Edit の評価

### 成立している点

- **キルが入っている**: 16:9 / 9:16 両方の抽出フレームで、中心のキルメダルや skull 表示が繰り返し確認できる。最後は ACE 表示で締まる
- **繋ぎ**: 先頭の `cross-impact` は次クリップへの重なりとフラッシュが出ている。全体的に単調な硬いカットより、ゲーム実況編集らしい畳み方になっている
- **演出**: `radial-drop` では色収差・放射ブラーがフレームから読み取れる。`final-flash` は最終キルだけ強くなり、ACE と重なって効いている
- **拍合わせ**: draft の `targetBeatTime` と `align_clip_to_beat` の読み戻しでは、少なくとも確認した clip-2 / clip-14 は 1ms 未満。BGM は両出力に入っている
- **音**: `ffprobe` 上、両 MP4 に AAC audio がある。`ffmpeg volumedetect` は両方とも mean -18.5 dB / max -0.2 dB で、無音ではない
- **9:16**: cropCenter でも照準まわりの敵・中心メダルは残る。縦型として見られる

### 弱い点

- **出力ビットレートは 4 Mbps に固定されている**。EditList では 20 Mbps を指定したが、`render_proxy_segment` が作る segment EditList は 4 Mbps になり、report の AMF stats も target/peak 4 Mbps だった。静止フレームでは破綻していないが、配信用の最終品質とは言えない
- **9:16 cropCenter は右上 killfeed を切る**。中心メダルが残るため Edit としては成立するが、killfeed の文脈は読めない。`fitOverBlur` との比較または被写体/キル位置ベースの reframe が欲しい
- **BGM の max -0.2 dB はやや熱い**。bassDrop/whoosh SFX と重なる場面で余裕が少ない。音割れの有無までは波形だけでは判断していない
- 14 clips / 67 秒はテンポよく見えるが、同じような撃ち合いが続く後半はやや長い。公開用なら 10–12 clips / 50 秒台に絞る編集判断もあり得る

総合では、**キル中心の Valorant highlight Edit として成立している**。16:9 はそのまま見られる品質、9:16 もアクション中心では成立するが、最終配信ではビットレートと縦型構図の改善が必要である。

## つまずきと改善案

重要度: 高 = 進行不能または誤判断を招く、中 = 往復・時間・品質へ大きく効く、低 = 分かりにくいが回避できる。

### 高

1. **`draft_edit` が音声トラック未追加時に構造化エラーではなく `Failed to connect` になった**
   - 実際には BGM を `add_audio_track` へ入れる必要があったが、エラーは次の手を教えない。docs を読むまで詰まった
   - 改善: MCP process を落とさず、code `MISSING_AUDIO_TRACK`、field `musicAnalysisPath`、next `add_audio_track`、retryable false を返す。tool 説明にも「music bed は先に audio track へ入れる」と明記する

2. **adopt も最小引数だと `Failed to connect` になり、preview と完全に同じ入力を再送して初めて通った**
   - `previewToken` だけでは adopt に必要な生成条件を引けないように見える。エラー理由も分からない
   - 改善: token へ server-side draft id を持たせて最小引数で adopt できるようにする。無理なら不足 key ごとの typed error を返し、docs に完全な成功例を載せる

3. **最終書き出し tool がない**
   - あるのは `render_proxy_segment` だけで、full resolution / fps を指定しても bitrate は 4 Mbps proxy へ固定される。20 Mbps 指定が効かない
   - 改善: `render_export` または `export_editlist` を追加し、project.output の bitrate/encoder を尊重する。進捗 poll、cancel、16:9/9:16 variant 同時出力、正確な outputPath を持たせる

4. **`validate_editlist` の audioAlignment が cross-impact 後の clip で 189ms ずれているように見える**
   - draft と `align_clip_to_beat` は marker に一致しているのに、validate は transition 0.28 秒分を二重計上したような `nearestBeatDeltaMs` を返す。AI が正しい編集を壊して再調整する危険がある
   - 改善: transition overlap を引いた実効 output time で validate し、`align_clip_to_beat` と同じ共有算法・fixture を使う。報告には local time / overlapped output time の両方を出す

5. **analysis JSON ファイルには `id` / `eventIndex` が保存されない**
   - tool 説明では event に stable id があると読めるが、`outputPath` の JSON にはなく、`analyze_media` response にだけある。batch だけで進めると `create_clip_from_kill_event` に必要な id を後から取りにくい
   - 改善: analysis JSON へ id を永続化するか、`list_analysis_events` を追加する。少なくとも説明を「response のみ」へ修正する

### 中

6. **`analyze_media` が巨大な JSON を全部 inline で返す**
   - 音声 envelope / rms を含む応答が 1MB 級になり、MCP 表示が truncation される。必要なのは path・event 数・beats 数・representative events であることが多い
   - 改善: `includeAnalysis: false` または `summary` モードを既定にし、full analysis は `outputPath` 参照にする。event id / confidence / evidence path だけの compact list を返す

7. **初期 `get_kill_review` が空で、検出候補が review 対象として出ない**
   - analysis には `ownKillCandidate` があるのに sidecar は空。最初に `set_kill_review_status` して初めて候補が見える。AI は候補を発見済みか未登録か区別しにくい
   - 改善: `get_kill_review` は検出候補を `unreviewed` として返す。または `prime_kill_review` tool / 説明の注記を追加する

8. **`kind` / `status` の値が schema 上ただの string で、正解が分からない**
   - `ownKillCandidate`、`manualKill`、`confirmed`、`rejected` を試して初めて進んだ
   - 改善: schema enum、description 内の例、`correctedTime` の時間単位と対象 event kind の表を返す。エラー時は許可値を出す

9. **review を一括登録できず、20 回の往復になった**
   - 同一 analysis を並列更新すると read-modify-write の競合が心配なため、事実上直列/小さな批次に分けた
   - 改善: `set_kill_review_statuses`（複数 candidate を原子的に登録）か、draft へ review decisions を渡せる一括 API を追加する

10. **初回 draft は全候補を採用しすぎる**
    - 18 clips / 94 秒。編集者としては strongest N per source、最大尺、event 間隔、マルチキル優先などの budget を先に決めたい
    - 改善: `maxClips`、`maxPerSource`、`targetDurationSeconds`、`minEventGapSeconds`、`preferClusters` を options に出す。除外理由に「確認済みだが尺で見送り」と「誤検出 reject」を分ける

11. **16:9 / 9:16 出力が同じ EditList を破壊的に切り替える**
    - 16:9 → 9:16 と設定を変えたため、最後の master EditList は 9:16 のまま。二形式を両方出しても、開き直した時の状態が一方に寄る
    - 改善: export-time variant/profile を EditList 本体から分離する。`render_export` は base EditList を変えずに variant だけを受け取る

12. **BGM 合成・音量検査の道具がない**
    - BGM は Python で自作し、音声確認も `ffprobe` / `ffmpeg volumedetect` に頼った。MCP だけでは「無音でない」ことさえ直接判定できない
    - 改善: `synthesize_bgm`（BPM/長さ/強度だけの著作権安全な生成）、`inspect_rendered_media`（streams、duration、mean/max volume、black/frozen frame）を追加する

13. **接続失敗が断続的に出て、リトライ可能か server 状態か分からない**
    - 最初の `get_frames` 2 回、`draft_edit` 複数回が同じ `Failed to connect`。実際には後続の軽い tool は動くので、tool 内部クラッシュか timeout か区別できない
    - 改善: server logs の path、process restart 要否、retryable、失敗前の入力 validation を error data に入れる。MCP host へ接続が残る typed error にする

### 低

14. **`render_proxy_segment` の名前と挙動が分かりにくい**
    - full width/height/fps を指定できるが bitrate は proxy、outputPath には transaction id が自動で付く。指定したファイル名へ正確に書けない
    - 改善: `quality: proxy|full` を明示し、full なら project bitrate を使う。`overwrite` / exact path オプションか、rename 用の返値だけにする

15. **9:16 の構図判断材料が不足する**
    - cropCenter は killfeed を切る。fitOverBlur との比較を別途 render しないと分からない
    - 改善: `preview_delivery_modes` が代表キル時刻の contact sheet を cropCenter / fitOverBlur で同時に返す。将来的にはキル位置・ HUD 重要領域を使った reframe

16. **tool 説明だけでは典型的な成功手順が分かりにくい**
    - 道具名は分かるが、`analyze → scaffold → add_audio_track → draft_edit(preview) → render_proxy_segment → draft_edit(write) → align → output/render` という依存順は失敗して初めて見えた
    - 改善: `draft_edit` と `scaffold_editlist` の description に 5 行の minimum workflow を書く。machine-readable な `workflow_hint` を返してもよい

17. **docs / 実装の tool 数・仕様が古い箇所がある**
    - design docs は 15 tools と書いているが、実際の list は audio/output/LUT/review/manual/draft 追加済みだった。利用者は tool list を正本にできるが、docs 調査時は混乱する
    - 改善: docs の tool 一覧は generated snippet にするか、最終更新日と対象 commit を書く

## 総評

MCP だけで、素材選定以外の編集判断・確認・BGM 配置・拍合わせ・proxy プレビュー・二形式らしき出力まで到達できた。特に `draft_edit` の previewToken、review sidecar、style override、evidence frame、transaction receipt は AI が反復しやすい方向にできている。

一方で、AI 利用者が最もつまずくのは「接続失敗に見える致命的エラー」「最終 export がない」「巨大返値」「review の初期状態と enum が分からない」ことだった。優先するなら、まず `draft_edit` の typed error / adopt 安定化、`render_export`、analysis summary mode、validate の transition-aware 化の 4 点が効く。

## 対応（hl-mcp-fix）

2026-07 のつまずきに対して、MCP 中心に次を実装した。対象はこのブランチの `hl-mcp-fix` コミットであり、道具の正本は実行時の `tools/list` と `crates/hl-mcp/src` の tool 定義に揃えた。

- 1/2/13: `draft_edit` は panic を catch し、MCP プロセスを落とさず `internal_panic`・`logPath`・`retryable` を持つ構造化エラーを返す。音声トラック不足は `missing_audio_track` と次操作を返す。preview 時の plan/base hash/draft hash を server 内に保持し、adopt は `write=true` と `previewToken` だけで通る。base EditList が変わった場合は `preview_base_hash_mismatch` を返す。
- 3/11/14: `render_export` / `get_render_export_status` / `cancel_render_export` を追加した。`project.output` を既定に使い、variant ごとの size/fps/bitrate/encoder/delivery を in-memory clone へだけ適用するため EditList 本体は変わらない。jobId 進捗、frame 境界の協調 cancel、exact output paths、overwrite 確認を返す。`render_proxy_segment` は「確認用の低解像度 proxy で最終 export ではない」説明へ変更した。
- 4: `validate_editlist` の拍ずれ計算は `hl_editlist::clip_start_times` を使い、transition overlap を引いた output timeline で評価する。`align_clip_to_beat` が使う共有の output-time 算法と同じ起点に揃えた。
- 5/6: analysis JSON へ stable `id`/`eventIndex` を保存し、`list_analysis_events` を追加した。`analyze_media` の既定応答は `summary`（mediaPath、duration、event/beat 件数、representative events）に変更し、full JSON は `includeAnalysis=true` か `outputPath` 参照にした。batch item にも summary を返す。
- 7/8/9: `get_kill_review` は検出候補を初期状態 `unreviewed` として合成して返し、許可 kind/status も返す。`set_kill_review_statuses` は全件 validation 後に sidecar へ 1 回だけ書く atomic batch API。kind/status の説明とエラー内 allowed values を追加した（schema 自体の enum 化は既存クライアント互換のため今回は文字列のまま）。
- 10: `AutoDraftOptions` に `maxClips` / `maxPerSource` / `targetDurationSeconds` / `minEventGapSeconds` / `preferClusters` を追加した。budget で外れた候補は `skippedDurationBudget`、誤検出 reject は従来どおり `skippedRejected` に分かれる。
- 12: `synthesize_bgm`（BPM・長さ・強度だけの procedural WAV、既存ファイルは既定で上書きしない）と `inspect_rendered_media`（streams、duration、mean/max volume、black/frozen frame sampling）を追加した。
- 16/17: `draft_edit` と `render_export` の説明に analyze → scaffold → add_audio_track → draft preview → proxy → token-only adopt → align → export の最短手順を書いた。tool 数は stdio 統合試験が `tools/list` から固定する。

15（cropCenter/fitOverBlur の構図比較 contact sheet）は今回の範囲では未対応。低 14 の exact-path 化は proxy の非破壊性を優先し、最終出力の exact path は `render_export` に分離する形で対応した。
