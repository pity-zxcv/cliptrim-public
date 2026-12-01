# ハイライトエディタ MCP を AI 利用者として使った試験（3 回目）

2026-12-01。1・2 回目のつまずきを直した版の MCP `highlight` を、開発者ではなく AI の利用者として使い、Valorant リプレイから Edit を作った。作業中は道具説明・schema・返値・エラーだけを頼りにし、コードと 1・2 回目の記録は読まなかった。`docs/highlight-mcp-ai-test.md` と `docs/highlight-mcp-ai-test-2.md` は、出力と検証が終わった後の比較作成時にだけ読んだ。

## 素材と成果物

素材は `D:\obs` の読み取り専用リプレイ 4 本。1・2 回目とは別のファイルを選んだ。いずれも 2560x1440 / 240fps / HEVC / 約 180 秒。

- `sample-09.mp4`（`nov22-2338`）
- `sample-10.mp4`（`nov23-0335`）
- `sample-11.mp4`（`nov23-2135`）
- `sample-12.mp4`（`nov25-0624`）

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\mcp-devin-3\` に集めた。代表ファイルは `final\` 以下にある。

- `valorant-ai-test-3-16x9.mp4` — 1920x1080 / 60fps / 49.05 秒 / 131,938,628 bytes / H.264 / 実測約 21.5 Mbps
- `valorant-ai-test-3-9x16.mp4` — 1080x1920 / 60fps / 49.05 秒 / 130,724,096 bytes / H.264 / 実測約 21.3 Mbps
- `valorant-ai-test-3.editlist.json` — 最終 EditList
- `valorant-ai-test-3.draft.json` — 採用前の自動下書き
- `valorant-ai-test-3.vertical-preview.editlist.json` — `preview_delivery_modes` 用に複製して 9:16 化した EditList
- `bgm-128bpm-75s.wav` — `synthesize_bgm` で生成した 128 BPM / 75 秒 / intensity 0.75 の procedural BGM
- `delivery-mode-comparison.png` — 左 cropCenter / 右 fitOverBlur の比較画像
- `final-16x9\contact-sheet.png` / `final-9x16\contact-sheet.png` — 最終出力の確認フレーム

途中ファイルは `analysis\`、`bgm\`、`render\`、`render-frames\`、`review-frames\`、`delivery-preview\` 以下にも残っている。MCP サーバーの workspace は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\mcp-devin\workspace` に固定されていたため、EditList は一度そこへ書かれ、最後に `copy_artifacts` で `mcp-devin-3\final` へ集約した。

## 使った道具の順番と回数

回数は MCP tool 呼び出しを 1 回ずつ数えた。`tools/list` 自体、shell、画像確認は数えていない。失敗した tool 呼び出しも含む。合計 **57 回**。

| 順番 | 道具 | 回数 | 用途 |
| --- | --- | ---: | --- |
| 1 | `analyze_media_batch` | 1 | 4 本の解析開始 |
| 2 | `get_analysis_batch_status` | 2 | 解析進捗と完了確認 |
| 3 | `list_analysis_events` | 8 | キル候補全体と ownKill 候補の確認 |
| 4 | `get_frames` | 8 | ownKill 候補、killfeed 行、manualKill 候補の目視確認 |
| 5 | `get_kill_review` | 4 | 4 動画の review sidecar 初期確認 |
| 6 | `add_manual_kills` | 1 | 検出漏れの自分キルを batch 追加 |
| 7 | `set_kill_review_statuses` | 4 | confirm / reject / `markAsOwnKill` の atomic batch 登録 |
| 8 | `scaffold_editlist` | 4 | 雛形生成。absolute path 2 回失敗、無 path 確認 1 回、relative path 成功 1 回 |
| 9 | `synthesize_bgm` | 1 | 128 BPM / 75 秒 BGM の生成 |
| 10 | `analyze_media` | 1 | BGM の beat/downbeat 解析 |
| 11 | `add_audio_track` | 1 | BGM を EditList へ追加 |
| 12 | `draft_edit` | 2 | budget 付き preview、server 再起動後の token-only adopt |
| 13 | `render_proxy_segment` | 1 | 採用前 draft 全体の proxy render |
| 14 | `get_rendered_frames` | 5 | draft proxy 3 回（失敗 2・成功 1）、最終 16:9/9:16 各 1 回 |
| 15 | `inspect_editlist` | 1 | 採用後 EditList と clip id の確認 |
| 16 | `list_styles` | 1 | 内蔵演出の確認 |
| 17 | `apply_style` | 1 | 最終 clip へ `radial-drop` / final grade を適用 |
| 18 | `align_clip_to_beat` | 1 | 最終 clip の拍合わせ |
| 19 | `validate_editlist` | 1 | validation、density、拍ずれ要約の確認 |
| 20 | `set_project_output` | 1 | delivery preview 用複製 EditList の 9:16 化 |
| 21 | `preview_delivery_modes` | 2 | 水平 EditList で失敗 1 回、垂直複製で比較成功 1 回 |
| 22 | `render_export` | 1 | 16:9 / 9:16 の 2 variant production export |
| 23 | `get_render_export_status` | 2 | export 進捗と完了 report |
| 24 | `inspect_rendered_media` | 2 | 両 MP4 の stream、音声、black/frozen frame 検査 |
| 25 | `copy_artifacts` | 1 | 最終成果物 29 ファイルの集約 |

成功 52 回、tool error 5 回。host 側の `Failed to connect to MCP server 'highlight'` は今回 **0 回**だった。5 回の error は `scaffold_editlist` の workspace 外 path 2 回、`get_rendered_frames` の欠損 presentation index 2 回、水平 EditList に対する `preview_delivery_modes` 1 回である。

## 所要時間

- 全体: **16:23:09 開始、16:57:09 に両形式の MP4 完了**。書き出しまで約 **34 分**
- 4 本の解析 batch: 約 4 分。4/4 成功。`nov22-2338` は cold analysis、残り 3 本は shared cache hit だった。過去回と別ファイルだが、cache の効率比較は公平ではない
- キル候補の目視確認と review 登録: 16:28–16:43 頃。crop 証拠と大きめ frame の確認が主な時間
- scaffold / BGM / draft preview: 16:43–16:46 頃
- draft proxy render: **41.711 秒**（640x360/15、1.184x realtime）
- server 再起動またぎ token adopt: server process を停止した後、`previewToken` だけで adopt 成功。旧 PID 49724、新 PID 52088 を確認
- production export: 2 variant 並列で、16:9 は **112.081 秒**（0.438x realtime）、9:16 は **109.274 秒**（0.449x realtime）
- `inspect_rendered_media`・contact sheet・`copy_artifacts`: 16:57–17:00 頃

## キル候補レビューと最終 Edit

今回の 4 本では自動 `ownKillCandidate` がそれなりに出た。証拠 crop と 1280px frame を見て、黄色い attacker 側ハイライトと `自分` の表示を確認した。

- `nov22-2338`: 141.00 / 141.50 / 150.25 / 151.75 秒を confirm
- `nov23-0335`: 122.75 / 144.25 / 154.75 / 156.25 秒を confirm。34.25 / 56.75 / 139.50 秒は attacker が `自分` ではない誤検出として reject。152.75 秒は検出漏れの自分キルだったため、killfeed 行を confirm しつつ **`markAsOwnKill=true`** で trusted manual own-kill へ昇格した
- `nov23-2135`: 73.50 / 160.75 秒を confirm。141.50 秒は誤検出として reject
- `nov25-0624`: 142.25 / 149.75 / 150.00 / 158.00 / 159.75 秒を confirm。145.75 秒は自動 ownKill にならなかったが、killfeed 上は明確に `自分` のキルだったため **`add_manual_kills`** で追加して confirm した

確認した自分キルは合計 17 件。最終的には 15 件が編集内に入り、`nov25-0624` 149.75/150.00 秒の cluster は尺 budget により外れた。review 登録は 4 回の atomic batch で完了し、2 回目に出た Windows os error 5 は出なかった。

`draft_edit` には `targetDurationSeconds: 60`、`maxClips: 10`、`maxPerSource: 3`、`minEventGapSeconds: 1`、`preferClusters: true` を指定した。採用前 draft は **10 clips / 49.42 秒**。ソース内訳は `nov22-2338` 2 clips、`nov23-0335` 3 clips、`nov23-2135` 2 clips、`nov25-0624` 3 clips。`nov23-0335` の 152.75–156.25 秒は multi-kill cluster として 1 clip に入り、`nov25-0624` の 158.00/159.75 秒も最終 multi-kill clip に入った。

演出は draft 時点で `final-flash` / `clean-impact` / `cinematic-push` / `frost-velocity` が使われていた。その上で、最終 `clip-10` に `radial-drop` を final grade で明示適用した。`align_clip_to_beat` は `clip-10` に実行し、before deviation **-308.63ms**、after deviation **0.0ms**、speed_scale 0.893 だった。最終 validation は errors/warnings なし。duration 49.03 秒、impact 6、shake 6、flash 3、speed changes 20、impact+shake 1.22/10秒。primary kill の最大拍ずれは 17.99ms（60fps で約 1.08 frame）だった。

## できた Edit の評価

### 成立している点

- **キルが入っている**: 16:9 / 9:16 両方の抽出フレームで、撃ち合い、中心のキルメダル、killfeed、最終ラウンド方向の畳み掛けが確認できる。黒フレーム・凍結フレームは検出されなかった
- **尺とテンポ**: 60 秒の予算に対し 49.03 秒。2 回目の 54.88 秒より短く、連続キルは cluster へまとまっている。単調な全件列挙にはなっていない
- **4 本の素材が使われている**: すべてのソースから 2–3 clips ずつ入り、1 本のリプレイの繰り返しではない
- **演出**: 速度変化、windowed/blend2 synthesis、中央 impact、最終 clip の `radial-drop` がフレームから読み取れる。flash/shake は多すぎず、最後だけ強い構成になっている
- **拍合わせ**: draft 時点でほぼ合っており、style 変更でずれた最終 clip も `align_clip_to_beat` で 0ms へ戻せた。BGM の beat marker が EditList に入っている
- **本番品質の video**: 16:9 は 1920x1080/60/実測 21.5 Mbps、9:16 は 1080x1920/60/実測 21.3 Mbps。target 20 Mbps / hardware quality / exact output path で書けた。`render_export` は base EditList を変更せず、`editlistMutated: false` だった
- **音声検査が動いた**: 両 MP4 で AAC / 48kHz / stereo / 49.07 秒を `inspect_rendered_media` が返した。2 回目の Media Foundation 失敗は再現しなかった
- **9:16 の判断材料ができた**: `preview_delivery_modes` の比較では、cropCenter は迫力があるが minimap/killfeed/handcam を切り、fitOverBlur は小さい代わりに HUD 全体を残すことが一目で分かった。今回は情報保全を優先して fitOverBlur を選んだ

### 弱い点

- **音声 peak が max 0.0 dBFS まで達している**。mean -26.1 dB で無音ではないが、銃声・BGM・SFX が重なる瞬間の headroom がない。配信前には loudness normalization か limiter が欲しい
- **fitOverBlur の中央映像は小さい**。HUD と handcam は残るが、Shorts としての迫力は cropCenter に劣る。キル位置・HUD 重要領域を使った auto reframe が依然として必要である
- **ownKill 検出は改善しているが完全ではない**。高 confidence の候補はかなり正確だった一方、`自分` でない誤検出と、明確な自分キルの検出漏れが両方あった。素材依存の可能性は残る
- **ソースの性能 overlay や handcam もそのまま映る**。これは素材由来であり Edit の不良ではないが、配信用途では映り込みを意識する必要がある

総合では、**キル中心の Valorant highlight Edit として成立し、video 品質は本番出力と呼べる水準**だった。16:9 はそのまま見られる。9:16 も fitOverBlur で情報は読めるが、映像の主役が小さくなる trade-off は残る。

## つまずきと改善案

重要度: 高 = 進行不能または誤判断を招く、中 = 往復・時間・品質へ大きく効く、低 = 分かりにくいが回避できる。

### 高

1. **なし**
   - 今回は進行不能なつまずき、host-level 接続失敗、panic、previewToken 喪失はなかった

### 中

1. **workspace が今回の出力 root とずれている**
   - server は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\mcp-devin\workspace` で起動しており、`mcp-devin-3` や repo 内 absolute path を `scaffold_editlist` に渡すと `write path is outside the workspace` になった。relative path では書けるが、物理的には 1 回目の workspace へ置かれる
   - `copy_artifacts` で最終集約はできたため進行は速かったが、AI は最初に workspace root を知る術がない
   - 改善: tool 説明または error に現在の workspace root を出す。`scaffold_editlist` の応答へ workspace root を含める。session ごとの output root を server 起動引数へ正しく渡す

2. **`preview_delivery_modes` は水平 EditList のままでは使えない**
   - 1920x1080 の EditList に対して実行すると、9:16 delivery には 1080x1920 または 1440x2560 が必要という構造化 error が返った。error 自体は分かりやすいが、tool description からはこの前提が読めない
   - 今回は EditList を複製し、`set_project_output` で 9:16 化して成功した
   - 改善: `preview_delivery_modes` が export-time variant と同じく width/height/aspect を一時指定できるようにする。少なくとも description に「project.output は delivery aspect に合わせておく」と明記する

3. **`get_rendered_frames` が proxy の特定 presentation index を decode できなかった**
   - draft proxy で 10 枚中 7 枚だけ decode でき、`missing presentation indices [120, 210, 630]` が 2 回出た。時刻を 0.02 秒ずらしても同じ index に丸められて失敗した。0.2 秒ずらすと成功した
   - 改善: 欠損時は nearest decodable frame へ fallback するか、部分的な出力を返す。error に「どの時刻をずらせばよいか」を出す

4. **manualKill と元 killfeed 行の関係が少し分かりにくい**
   - `nov25-0624` 145.75 秒は killfeed 行として存在したが、ownKill にならなかったため `add_manual_kills` で追加した。review 上は killfeed 行と manualKill の 2 行が並ぶ。draft では manualKill が効いたが、後から見ると重複に見える
   - `markAsOwnKill` はこの重複を避けられる良い仕組みだった。今回は両方の新 tool を試すため片方を manual add にした
   - 改善: 同一時刻の killfeed 行がある場合、`add_manual_kills` が「markAsOwnKill を推奨」または自動昇格可否を返す。review 表示では manual 昇格元と関連付ける

### 低

5. **音声 peak の余裕がない**
   - `inspect_rendered_media` は正しく mean/max を返すが、max 0.0 dBFS だった。BGM volume 0.7、source audio keep、style SFX の mix では頭打ちになりやすい
   - 改善: export 時の loudness target、true peak limiter、または music ducking を tool 化する。`inspect_rendered_media` に clipping sample count / loudness も返す

6. **validate の style impact 行は解釈が必要**
   - primary kill は最大 17.99ms だが、style primary impact は最大 105.53ms、secondary impact はさらに大きく見える。分類されたおかげで「kill 自体は合っている」と判断できたが、初見では直すべきずれに見える
   - 改善: 2 回目の改善どおり分類は効いている。さらに「演出意図のオフセットとして許容」「要調整」の判定基準を返すとよい

7. **同じ outputDir へ複数回 `get_frames` すると frame index が衝突しやすい**
   - manual check で同じ outputDir を使い回したところ、`frame-000-...` の命名になり、先に出した frame が分かりにくくなった。用途ごとに別 dir を使えば避けられる
   - 改善: outputDir 内で source/video 名または既存ファイルを考慮した連番にする。collision 時は overwrite か skip を応答へ出す

## 1・2 回目との比較

### 良くなった点

- **host-level の接続失敗が消えた**: 1 回目も 2 回目も `Failed to connect` が編集の主な障害だったが、今回は 0 回だった。失敗はすべて tool error として中身が読めた
- **previewToken が server 再起動をまたいだ**: 2 回目は process をまたぐと token-only adopt に失敗し、`set_editlist` へ逃げた。今回は server process を実際に停止し、新 PID で `write=true` + `previewToken` だけの adopt が成功した。これは今回の最も重要な改善確認である
- **killfeed confirm と own-kill の semantic mismatch が解消された**: `markAsOwnKill=true` で confirmed killfeed 行を trusted manual own-kill に昇格できた。`set_editlist` や手作業の JSON 適用は不要だった
- **manualKill 追加が安定した**: 2 回目は `add_manual_kill` 17 回、うち 2 回 os error 5 だった。今回は `add_manual_kills` の batch が 1 回で成功し、sidecar write error は出なかった
- **review の一括登録がさらに使いやすくなった**: 4 動画 × 4 回の atomic batch で confirm/reject/昇格を登録できた。76 件を個別に扱う必要はなかった
- **ownKill 自動検出が今回の素材では実用的だった**: 2 回目はほぼ manual 頼みだったが、今回は高 confidence の ownKill 候補が多く、manual 追加は 2 件で済んだ。誤検出・検出漏れは残るが、レビュー量は減った
- **`inspect_rendered_media` の音声検査が直っている**: 2 回目は MF エラーで ffprobe fallback が必要だった。今回は両 MP4 の AAC / channels / sampleRate / mean / max を MCP だけで確認できた
- **production export が exact path / variant / non-destructive のまま安定した**: 2 回目で導入された利点をそのまま使えた。base EditList は変わらず、16:9 と 9:16 を 1 job で出した
- **`preview_delivery_modes` が追加された**: 1・2 回目で課題だった cropCenter の HUD 欠落を、同じ代表時刻の左右比較で判断できた。今回は fitOverBlur を選ぶ根拠になった
- **`copy_artifacts` が workspace mismatch を実用上解消した**: workspace は依然 1 回目の場所だが、EditList・MP4・BGM・比較画像・contact sheet 29 ファイル / 約 289MB を 1 回で `mcp-devin-3\final` へ集約できた
- **呼び出し回数が減った**: 79 / 83 回から **57 回**へ減った。接続失敗の再送、個別 manual add、adopt fallback が消えたことが大きい
- **2 回目より短時間で production export まで進んだ**: MP4 完了まで 38 分 → **34 分**。ただし今回は 4 本中 3 本が shared cache hit で、解像度/codec も違うため厳密な性能比較ではない

### 残った・新しく見えた点

- **workspace root の固定・不透明さは残っている**。`copy_artifacts` で出口は解決したが、EditList 作成開始時の absolute path は 2 回失敗した
- **preview_delivery_modes の前提は description だけでは分からない**。水平 EditList のまま試すのが自然なので、垂直 project が必要なら tool 側で一時 variant 化してほしい
- **get_rendered_frames の decode 欠損は残っている**。最終 MP4 では出なかったが、draft proxy の確認で 2 回失敗した
- **ownKill 検出の false positive / false negative は残っている**。attacker `自分` の表示確認と yellow border を組み合わせた精度改善はまだ必要
- **音声 headroom は改善していない**。max は 1 回目 -0.2 dB、2 回目 -0.7 dB、今回 0.0 dBFS。検査はできるようになったが、mix 側の安全機構はない
- **9:16 の根本的な構図問題は残っている**。fitOverBlur で情報は残るが中央映像が小さい。cropCenter は迫力があるが HUD を切る。auto reframe は未解決である

## 総評

3 回目の MCP は、道具説明とエラーだけを頼りに **解析 → batch review → scaffold → BGM 合成 → budget 付き draft → proxy 確認 → server 再起動またぎ token adopt → style/beat 調整 → delivery preview → 16:9/9:16 production export → rendered inspection → artifact copy** まで、大きな破綻なく通せた。

特に、2 回目の最大課題だった previewToken の再起動喪失、killfeed confirm の semantics、manualKill の連続書き込み、音声 inspect は実際に改善を確認できた。tool 呼び出し回数も減り、AI 利用者としての操作はかなり滑らかになっている。残る優先課題は、(1) workspace root の提示と試験ごとの分離、(2) delivery preview の一時 variant 化、(3) rendered frame decode の fallback、(4) loudness/headroom 管理、(5) 9:16 auto reframe、(6) ownKill 判定精度である。

## 対応（hl-mcp-fix4）

「つまずきと改善案」の中・低 1〜7 と弱い点への対応。変更は `crates/hl-mcp` と音声のみ `crates/hl-render`（`hl-render/src/audio_mastering.rs` 新設）。hl-app には触れていないが、GUI 書き出しは同じ render pipeline を通るため同じ音声処理が効く。

### 1. workspace の不透明さ → `get_workspace` 追加とエラー改善

- 新 tool `get_workspace`（全 33 tool）が `workspacePath`・パス規則（相対パスは workspace 基準、read は内外の絶対パス可、EditList 書き込みは workspace 内のみ、生成 artifact は内外どちらも可）・具体例を返す
- `scaffold_editlist` などの workspace 外書き込みエラーに workspace のパスと許可される書き方（相対または workspace 内絶対パス）を本文へ入れた。`scaffold_editlist` の応答にも `workspacePath` を含める
- 統合試験: workspace 外絶対パスの scaffold が workspace 言及付きで失敗することを確認

### 2. `preview_delivery_modes` の一時 variant 化

- 水平 1920x1080 の authored EditList のままでも 9:16 比較が出せるようにした。segment 化した一時 variant の output を schema 上有効な 1080x1920（または 1920x1080）に合わせ、delivery aspect と矛盾しない状態で描く。authored EditList は不変で、応答に `temporaryVariant: true` / `authoredEditlistUnchanged: true` を出す
- 統合試験: 水平 EditList で preview 実行 → authored ファイルのバイト一致（不変）を確認

### 3. proxy の presentation index decode 欠損 → 再現と fallback

- 再現: 3 回目の draft proxy（H.264 15fps、キーフレーム 30 間隔）で presentation index がちょうど非先頭 IDR キーフレーム（30/60/120/210/630…）のとき 0 枚 decode になることを確認した。±1 フレームは decode できる。MF デコーダがストリーム先頭以外の IDR 単独入力を drain しても出力しないのが直接因で、デコード器自体は `hl-analysis`/`hl-render` 側の共有実装のため、今回はスコープ内の hl-mcp 側で吸収した
- 修正: batch 抽出が `missing presentation indices` で失敗したとき、各時刻を独立に retry し、±1〜±4 フレームの nearest decodable frame へ fallback する。応答の `frameDetails` に requestedTime/actualTime/presentationIndex/fallbackFrameOffset を記録し、沈黙の置き換えにはしない。decode 不能な時刻だけ `missingTimes` に列挙する部分成功も返す
- 実アーティファクト検証: 失敗していた index 120/210/630（8/14/42 秒）がすべて +1 フレーム fallback で 3/3 枚出力され、contact sheet も生成された（`%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-mcp-fix4\repro-fixed`）

### 4. manualKill の昇格元 lineage

- `set_kill_review_status` / `set_kill_review_statuses` の応答に `promotionLineage`（promotedFrom: time/kind/manual）を追加。`markAsOwnKill` 時にどの行から昇格したかが即座に分かる
- `get_kill_review` の manual 候補に、同一時刻（±80ms）の最も近い検出行を `promotedFrom` として付記する。sidecar モデル（hl-analysis）は変えられないため再構成ベースであり、`inferred: true` と注記を明示した
- 統合試験: 昇格後の review で manualKill 0.82 秒に `promotedFrom.kind == ownKillCandidate` が付くことを確認

### 5. 音声リミッター・ラウドネス（hl-render 音声書き出し）

- `audio_mastering.rs` を新設: BS.1770 系 K-weighting（48kHz shelf + high-pass）の integrated LUFS 測定、4x cubic oversampling の true peak 推定、lookahead 5ms / release 50ms のリミッター
- 最終 mix 段（i16 変換の直前）に適用: -14 LUFS 目標でゲイン調整（ブースト上限 +12dB）、-1 dBTP 天井でリミット。GUI・CLI・MCP はすべて同じ `RenderOptions` 既定で有効。`RenderOptions.audio_mastering.enabled = false`、または MCP `render_export` の `audioMastering: {"enabled": false}` で無効化でき、target/ceiling も変更できる
- `inspect_rendered_media` の audio に `integratedLoudnessLufs` / `loudnessRangeLu` / `truePeakDbtp` / `samplePeakDbfs` / `clippingSampleCount` を追加
- 実測試験: 実レンダリング AAC 出力の true peak が -1 dBTP 以下であることを stdio 統合試験で assert。unit 試験で 0.95 全開 mix が -1 dBTP 以下に下がること・disabled で無変更であることを確認
- 注: true peak は cubic 4x 補間の推定であり、厳密な BS.1770 アップサンプリングフィルタではない。リミッター側に 0.25dB のマージンを持たせて AAC の intersample overshoot を吸収する設計

### 6. validate の拍ずれ要約の短縮

- `beatAlignmentSummary` の各 role から冗長な `worst` 行全体を取り除き、`count` と `maxAbsDeltaMs` だけにした。新たに `fixToleranceMs`（1.5 フレーム相当）・`needsFixCount`・`needsFix` を返す
- `needsFix` には直すべきものだけ: primary kill が tolerance 超過、または style primary impact が「イベント上に乗っているのに拍から外れている」場合。副 impact は演出意図のリズムオフセットなので情報扱い（max のみ）で列挙しない。詳細行は従来どおり detailsPath に残る

### 7. `get_frames` の一意な接頭辞

- 呼び出しごとに `frames-{8hex}` の batch 接頭辞を全出力（各 frame・contact sheet）へ付け、応答に `batchId` を返す。同じ outputDir に何度出しても衝突しない
- 統合試験: 同一 outputDir へ 2 回呼び出し、全パスが一意で両セットが共存することを確認

### 9:16 auto reframe の設計案（実装は今回のスコープ外）

- 入力: キル/ヒットイベント（analysisRef）・killfeed 行の画面上位置・HUD アンカー（クロスヘア中心・ヘルス/アビリティバー・キルフィード領域）
- アプローチ: (1) replay POV のクロスヘア中心は固定なので、kill 発生時の照準位置ではなく「被弾/撃破対象が画面内で動く方向」を optical flow またはキルフィード行のタイミング列から推定し、1080 幅の切り出し窓の x を output 時間で補間する。(2) HUD 保護: Valorant 等の HUD 安全領域プリセットを sourceType ごとに持ち、窓が HUD 帯を切らないよう制約として課す。(3) EditList 表現: `delivery` に `reframe: {mode: "auto", keyframes: [{t, centerX, ease}]}` を追加し、レンダラは cropCenter の拡張として時間変動 crop を行う。MCP には `preview_delivery_modes` と同じ一時 variant で auto reframe 版の比較プレビューを返す tool を足し、AI が cropCenter/fitOverBlur/autoReframe の 3 択を実画像で選べるようにする
- 段階: まず手動 keyframes（centerX の時間変化）を schema とレンダラに入れ、auto 推定は後段とするとリスクが小さい

### 検証

- `powershell -File tools/rust-check.ps1`（build 警告 0 / clippy -D warnings / fmt / deslop / workspace test）を完走
- 生成物・再現証拠は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-mcp-fix4\` 以下
