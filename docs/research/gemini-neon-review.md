# ClipTrim・ハイライトエディタ 次の一手レビュー（Gemini Neon）

- 対象コミット: `9e035d7`（`pity-zxcv/review-neon`、2026-11-29 時点）
- 対象範囲: `crates/hl-*`、`crates/cliptrim-*`、設計書・ドッグフード結果・Phase 3〜5 結果・Edit 調査（`docs/research/edit/*`）・先行レビュー 2 本（`codex-improvement-review.md` / `codex-astra-review.md`）
- 役割: レビューと設計提案のみ（実装・ビルド未実行）

---

## 1. 現況整理と先行レビューの消化状況

現在の `9e035d7` 時点で、先行レビュー 2 本の優先事項はほぼ実装済みである。

- **`codex-improvement-review.md`（基準 `db224e3`）**: 上位 10 件は `hl-r1`〜`hl-r4`・`hl-s1`〜`hl-s3` で取り込み済み（AMF 直接 MP4 mux、クレジット待機と障害注入試験、排他一時出力と上書き禁止、型付き render 入口・相対パス張り替え、ClipTrim の実体キー承認・削除計画世代管理、キル監査・試聴、波形チャンク共有、フォルダー監視など）。
- **`codex-astra-review.md`（基準 `7ac9556`）**: 上位 10 件は `hl-t1`〜`hl-t4` で取り込み済み（実再生確認ゲート、複数範囲の学習除外と台帳保持、未保存変更確認、EditList 排他一時保存、MCP プロキシ張り替え・tx-id 証跡、`TimeMap::outputOffset` 厳密カット、解決済み `media_key` 波形、ドラッグ Undo 単位化、累積スパン＆定速 O(1) `invert`）。さらに `hl-u1`〜`hl-u11` で学習効果指標（`learning/metrics/`）・保存後自動解析・AMF 品質/速度プリセット・書き出し前プリフライトまで到達している。

一方で、**現行 `9e035d7` のコードを読むと、次の主力機能（特に自動下書き・演出拡充・AI 協業・実データ検証）の足元を直接すくう実害バグや未整理の前提**が複数残っている。本レビューでは、先行レビューで未消化の残件（`MFStartup` 解放漏れ、`alhazen-core` ローカルパッチ、GUI/MCP 同時編集時の外部更新検知など）を再評価しつつ、重複を避けて新しいコード根拠に基づく提案をまとめる。

---

## 2. コーディネーター候補 5 案の評価と設計要点

### 候補 1: 素材から「キル前後クリップ → 拍合わせ → 演出の型」まで 1 回で作る自動下書き（プレビューで採用）

| 観点 | 評価 |
| --- | --- |
| **効果** | **最高**。ドッグフード（`docs/highlight-dogfood.md`）で 4 キル 17 秒の Edit に 97 クリック・約 40 分かかった本質原因は「キル選定 → クリップ化 → 型当て → 拍合わせ → 確認」の手動反復。これを 1 回の下書き生成へ畳めれば、アプリの体験価値が一段跳ねる。 |
| **難しさ** | **中**。部品（`place_event_clip`・`import_beat_markers`・`align_clip_event_to_output_time`・`apply_style_to_editlist`・`effect_density`）は揃っているが、現行コードでは**型当てと拍合わせが互いに壊し合う**ため、そのまま直列に繋ぐだけでは破綻する。 |
| **リスク** | ① 見た目と音のズレ（型当て後の拍合わせで `Impact.at` とスロー頂点が置き去りになり、`AudioPolicy::Keep` も無音化する）、② 連キル（2k/3k/Ace）の細切れ化、③ 全クリップに同じ型を当てて単調・過剰演出になる、④ 黒箱化による「勝手に編集された感」。 |
| **前提条件** | ① 追加案 #1（Style × 拍合わせの同時解決）、② 追加案 #3（GUI/ClipTrim の解析を 2fps→4fps へ統一）、③ 追加案 #4（拍合わせ・スロー時のゲーム音扱い決定）。 |

#### やるならの具体的な設計要点
1. **純粋な計画器を `hl-editlist` に置き、GUI と MCP で共有する**
   - `build_auto_draft(sources, analysis_docs, beat_markers, options) -> AutoDraftPlan` のような純粋関数にし、生成結果も既存の `EditList` JSON のみに落とす（専用フォーマットを増やさない）。
2. **連キルクラスタ統合と主キル選定**
   - 同一ソース内で間隔 `<= 2.5〜3.5s` の連続自キルは 1 クリップに束ね、最終キル（または高確信・最大インパクト）を主アンカーとして強拍（`Downbeat` / 高 weight マーカー）へ割り当てる。前段キルには軽い `Standard`、クラスタ終端や最良キルだけに `Finisher`（`final-flash`）を割り当てて緩急を作る。
3. **「型当て」と「拍合わせ」を 2 段階直列ではなく同時解決する**
   - キル時刻の `slow_speed` 谷・`hold`・`Impact.at` をターゲット拍へ固定したまま、前の拍との尺差は **① クリップ開始トリムの微調整（例: ±0.35s のソース余白）→ ② 足りない分だけアプローチ区間（`0..brake_start`）の速度伸縮** で吸収する。これにより全キー均等スケールによる `Impact.at` ズレとスロー速度の崩れを防ぐ。
4. **演出予算（`effect_density`）を計画段階で守る**
   - 既存の `hl-editlist/src/style.rs::effect_density` を下書き生成時の制約として使い、過密区間では `Impact` の重なりや強いフラッシュを間引く。
5. **プレビュー採用・1 手 Undo・透明な差し替え口**
   - 不変条件どおり自動保存・自動書き出しはしない。生成直後は「下書きを適用（1 Undo で丸ごと戻せる）」＋サイドパネルに「採用したキルと当てた拍 / 見送ったキル候補」を一覧表示し、1 クリックでキルの入れ替え・型の変更ができる形にする。

---

### 候補 2: キル検出の取りこぼし削減

| 観点 | 評価 |
| --- | --- |
| **効果** | **中（ただし 2fps バグ修正だけは即効・高効果）**。4fps 基準では既に 6 本合計で自キル P0.966 / R0.933（TP 28 / FP 1 / FN 2）まで来ており、実用下限を超えている。一方、**本番 GUI と ClipTrim 保存後解析は現在 2fps で動いており**（追加案 #3）、そこを 4fps へ戻すだけでも即座に取りこぼしと 0.5〜1.0s 遅延が解消する。 |
| **難しさ** | **小〜中**（4fps 統一・トラッカ修正・ROI 高解像度化は小〜中。真の汎化精度向上は多様な録画データ収集が律速）。 |
| **リスク** | **6 本の録画への過学習が最大リスク**。現状の取りこぼし 2 件（FN=2）だけを見て閾値を緩めると、味方キル・フラッシュ・UI 差異で誤検出（FP）が増え、候補 1（自動下書き）に不要クリップが混ざる方が体験を悪化させる。 |
| **前提条件** | ① `AnalyzeOptions::highlight_video()` の 4fps 統一（追加案 #3）、② 現行 6 本以外の条件（別マップ、フラッシュ直撃、スモーク/キルバナー被り、色覚設定違い、試合終了直前）を含む **20〜30 本規模のラベル付き評価セット**。 |

#### やるならの具体的な設計要点
1. **音声検出での再現率追いはしない**
   - Phase 3c で音声ヒット/キル音は LOO P0.500 / R0.526 の物理上限が確認済み。主戦場は視覚（キルフィード＋画面下部キルバナー）のままにする。
2. **GPU 側でキルフィード ROI を直接クロップする（追加案 #7）**
   - 現行 `hl-analysis/src/scaler.rs::AnalysisScaler` は 2560×1440 全体を 480×270 へ 5.33 倍縮小してから readback しており、キルフィード 1 行が約 9.4px しかない。1〜2px の自キル黄枠や武器・ヘッドショットアイコンが潰れているため、縮小全体（160×90）＋右上 ROI の 1/2 スケール（約 435×158）の 2 バッファ出力に変えれば、転送量を増やさず視認性を 2.5〜5 倍に上げられる。
3. **トラッカの構造的な取りこぼし 2 箇所を潰す**
   - `crates/hl-analysis/src/killfeed.rs::track_rows` (L293) の `if matched_existing_below { continue; }` は、下段に既存行があると上段の新規出現行を丸ごと飛ばすため、連キル時の行シフトで取りこぼしうる。
   - クリップ終端・ラウンド終了直前のキルは `confirm_frames = ceil(0.75 / frame_delta)` を満たす前に画面が切り替わるため、動画終端 0.75s 以内や画面暗転直前だけ高スコア条件で救済する。
4. **UI 側の低確信度サルベージと併用する**
   - 自動下書きへ入れるのは高確信自キルのみとし、中確信度候補をキル一覧に「要確認」として残して 1 クリック昇格できるようにすれば、Precision を壊さず取りこぼし体験を減らせる。

---

### 候補 3: 書き出しの高速化（VCN 共有の詰め）

| 観点 | 評価 |
| --- | --- |
| **効果** | **低〜限定的**。1440p60 単発 60 秒で既に 2.50〜2.67x（1080p60 で 2.88x）、比較対象の Vegas 0.33〜0.41x の約 6〜7 倍を達成済み。17〜30 秒の Valorant Edit なら書き出しは十数秒で終わる段階に入っており、ユーザー体験の律速ではない。 |
| **難しさ** | **高**。RX 9070 XT の単一 VCN 5.0 を 240fps HEVC デコード（単独でも VCN 94% 占有・4.20x）と 60fps H.264 エンコードで共有しており、物理上限に近い。iGPU 異種アダプタは `DXGI_ERROR_DEVICE_REMOVED` で断念済み、並列子プロセスはデコード重複で 1.93x へ逆効果だった。 |
| **リスク** | ドライバ依存の不安定化、コード複雑化、品質妥協（フレーム合成の `Nearest` 化によるブラー喪失など）。 |
| **前提条件** | まず Phase 5（`docs/highlight-phase5-results.md` の `hl-u11`）で観測された **実 Edit 4 クリップ時の速度低下（AMF speed 1.41x / quality 1.01x）を release ビルドで再計測し、VCN 律速かクリップ再初期化律速かを切り分けること**。 |

#### やるならの具体的な設計要点
1. **今は VCN 共有ハックを掘らず、多クリップ時の無駄コストを消すのが先（追加案 #9）**
   - `hl-render/src/render.rs::render_clip` (L978–1017) はクリップごとに `FrameStore` 確保、`Blender`/`Nv12Converter` の HLSL 再コンパイル、`ClipFrameStream`（MF デコーダ）再生成を行っている。複数クリップからなる実 Edit で 1.41x まで落ちる要因を消す方が、安全で効果が高い。
2. **3x 超を狙う唯一の現実解は「将来録画向けオプション」に留める**
   - `docs/research/gpu-3x-codex.md` 案 2 の **OBS 録画側 HEVC 時間スケーラビリティ（`HevcMaxNumOfTemporalLayers=3`）＋1x 区間の上位レイヤスキップ** は理論上 3.2〜3.5x が狙えるが、既存録画には効かず `Windowed` モーションブラーとも両立しない。やるとしても検証用フラグ止まりが妥当。
3. **書き出し周りで今優先すべきは速度より互換性（追加案 #5）**
   - 本番 AMF が `IDR_PERIOD = 1_000_000` のまま放置されている問題の方が、YouTube 投稿・Discord 共有・シーク性・フラッシュ後画質への実害が大きい。

---

### 候補 4: 調査で挙がった流行り演出の未実装分の追加

| 観点 | 評価 |
| --- | --- |
| **効果** | **高**。`docs/research/edit/techniques.md`・`valorant-scene.md` と実装を照合すると、現状は「単クリップ内の速度カーブ＋`punch`/`shake`/`flash`＋LUT」止まりで、現代の Valorant Edit らしさを決める **カット跨ぎの繋ぎ・ラジアルブラー／色収差・9:16 縦型出力・キル時の音演出** が抜けている。 |
| **難しさ** | **中**。既存 `blend.rs` コンピュートシェーダーと `EditList.delivery`（予約済みフィールド）の延長で作れるものが大半。 |
| **リスク** | **汎用 NLE 化（スコープ膨張）**。テキストアニメ、3D カメラ、AI 切り抜き、RIFE 補間、CapCut テンプレ量産へ手を広げると保守不能になり製品思想から外れる。 |
| **前提条件** | ① `blend.rs` のアトラス境界にじみ修正（追加案 #2 — 強いシェイクや RGB スプリットを入れると隣接フレーム漏れが悪化する）、② 速度カーブ時の音設計整理（追加案 #4）。 |

#### やるならの具体的な設計要点（汎用 NLE 化せず ROI が高い 4 点に厳選）
1. **カット跨ぎトランジション（`Transition`）**: ハードカットしか無い現状に、まずは **クロスフェード** と **カット跨ぎの調整レイヤ的インパクト（前クリップ末尾〜次クリップ先頭へ掛かるフラッシュ／ズーム／シェイク）** を足す（`techniques.md` §5.1「カット跨ぎ 1〜2 種で Edit 感の 8 割が出る」）。
2. **`blend.rs` への 2 プリミティブ追加**: **ラジアル（ズーム）ブラー** と **色収差（RGB スプリット）**＋**ミラーエッジ／自動オーバースキャン**。既存の単一コンピュートパスへ低コストで載せられ、既存の `Impact` と組み合わせるだけで平坦な拡大・揺れが一気に Edit らしくなる。
3. **9:16 縦型書き出し（`EditList.delivery` 実装）**: Shorts / TikTok が現在の主戦場（`valorant-scene.md` §1, §2.7）。`crop-center` と `fit-over-blur`（背景ぼかし＋中央 16:9）の 2 モード＋プレビュー上のセーフエリア表示だけに絞る。
4. **音演出の強化**: 速度カーブ・拍合わせ時でもキル瞬間の銃声・キル音を失わない設計＋ビート／キルへ同期できる軽量ワンショット SFX（ベースドロップ、ウーシュ）。
- **明確な非目標（今はやらない）**: RIFE 等の AI フレーム補間（240fps 素材＋`Windowed` で十分）、3D トラッキング／被写界深度、自動テロップ・テンプレ市場化。

---

### 候補 5: ClipTrim の学習の当たり具合の検証（データ待ち）

| 観点 | 評価 |
| --- | --- |
| **効果** | **中（データ蓄積後に高）**。ClipTrim の中核価値（リプレイ末尾の切り方が使うほど自分に寄る）を実証・改善する要だが、実データ（提案 5 本 / 下書き 15 本 / キュー 30 本）が貯まる前にモデル構造を弄っても検証にならない。 |
| **難しさ** | **小〜中**。記録基盤（`learning/metrics/`、UI ポップオーバー集計、`cliptrim learn eval` の録画単位交差検証）は既に実装済み。 |
| **リスク** | **現行の計測・再学習バグ（追加案 #8）を残したまま実データを貯めると、モデル更新漏れや秒数誤差が混入し、いざ 30 本貯まったときに正しく評価できない**。 |
| **前提条件** | ① 追加案 #8（保存→特徴抽出→再学習の非同期レースと 15360 固定タイムスケール）を先に修正する、② その状態で通常運用データを 15〜30 本以上貯める。 |

#### やるならの具体的な設計要点
1. **データ待ちの今すぐやる小改修（準備）**
   - 追加案 #8 を直し、保存 1 本ごとに特徴量保存→再学習→正確な秒数指標が抜かりなく記録される状態にする。
2. **「最強の素朴ベースライン（末尾 30 秒 / 60 秒固定）」との比較を `cliptrim learn eval` に追加**
   - 現行の `crates/cliptrim-cli/src/learn.rs::eval` (L539–670) は「層 A（位置事前分布）のみ」との比較は出すが、ユーザーが実際にワンクリックで押せる **「末尾 30 秒 / 60 秒固定プリセット」** との差が出ない。学習モデル（層 B: IRLS / GBDT）が固定プリセットを再現率・境界誤差中央値・無修正採用率で本当に上回っているかを同じ交差検証上で比較できるようにする。
3. **時系列メトリクスのオフライン集計コマンド追加**
   - `learning/metrics/` をモデル世代別・期間別に集計し、「採用率」「端点修正量中央値」「プリセット使用率」「対象外比率」を 1 コマンドで JSON/テキスト出力できるようにしておけば、15 本・30 本到達時に即座に総括・チューニング判断ができる。

---

## 3. 追加の改善案（優先度順・10 件）

すべて現行 HEAD `9e035d7` のコード確認に基づく。

### #1 [重大バグ / 機能・使い勝手] 演出の型適用と拍合わせの相互破壊を解消する
- **コード根拠**:
  - `crates/hl-editlist/src/operations.rs::align_clip_event_to_output_time` (L346–450, 特に L431–433)
  - `crates/hl-editlist/src/style.rs::apply_to_clip` / `aligned_time_map`
  - `crates/hl-app/src/app/analysis/ops.rs::align_all_placed_kills_to_nearest_beats` (L810–838)・`apply_highlight_style` (L840–917)
- **問題**:
  - `apply_to_clip` はキル時刻をスローの谷に置いた `time_map` と、その出力時刻に固定された `Effect::Impact { at }` を書き込む。
  - その後に `align_clip_event_to_output_time` を実行すると、`clip.time_map.keyframes` の **`speed` だけを均等スケールし、`key.t`（出力時刻）も `clip.effects[i].at` も一切更新しない**（L431–433）。その結果、キル映像は拍へ移動するのに、パンチ・シェイク・フラッシュとスローの谷は旧出力時刻に置き去りになり、演出が数十フレーム単位でズレる。
  - 逆に「拍合わせ → 型適用」の順で操作すると、`apply_to_clip` が `time_map` を上書きするため、先に合わせた拍が壊れる。ドッグフードと同じ操作順で確実に踏むバグであり、候補 1（自動下書き）の最大のブロッカー。
- **改善案**:
  - `align_clip_event_to_output_time` で変更前後の `map_output_time` / `invert` を使って各 `Effect::Impact.at`（および必要なら `key.t`）を新出力時刻へ追従させる。さらに `apply_style_to_clip` 側に任意の `target_output_time` を渡して「型と拍を同時に解く」モードを追加する。

### #2 [重大品質バグ / 描画] `blend.rs` のテクスチャアトラス境界にじみ修正＋ミラーエッジ／自動オーバースキャン
- **コード根拠**:
  - `crates/hl-render/src/blend.rs::sample_rgb` (L117–122)・`transformed_point` (L124–136)
  - `crates/hl-render/src/framestore.rs::FrameStore`
  - `crates/hl-editlist/assets/default-styles.json`（`final-flash`: `punch` 7 フレーム = `0.117s` に対し `shake` は `amplitudePx: 18`, `decaySeconds: 0.46`, `rotation: 0.2`）
- **問題**:
  - `FrameStore` は複数フレームをガター（余白）なしで 1 枚の NV12/P010 テクスチャアトラスに詰めている。
  - しかし `transformed_point` は `source_pixel / dimensions` を `[0, 1]` へクランプせず、`sample_rgb` が `origin + p * frame_scale` をそのまま線形サンプルしている。
  - `final-flash` のようにパンチ終了（0.12s）後もシェイク・回転（〜0.46s）が続く場合、`scale == 1.0` のまま座標が画面外へ飛び出し、**隣接スロットに格納された別時刻フレームや未初期化 VRAM の画素が画面端へ映り込む**。通常フレームでも端 0.5px で隣接スロットと線形補間が起きる。
- **改善案**:
  - `sample_rgb` 内でスロット内 UV を `[half_texel, 1 - half_texel]` へミラー折り返し（またはクランプ）する処理を入れる。あわせてシェイク振幅・回転角から必要な最小ズーム率を自動加算するオーバースキャンオプションを足せば、黒縁や端引き伸ばしもなくなり、候補 4 の RGB スプリット・ラジアルブラーの安全な土台になる。

### #3 [重大バグ・保守性] `AnalyzeOptions::highlight_video()` の 2fps 固定と GUI / ClipTrim / MCP 間のキャッシュ断絶を統一する
- **コード根拠**:
  - `crates/hl-analysis/src/model.rs::AnalyzeOptions::highlight_video` (L208–216: `sample_fps: 2.0`, `source_type: Some("replayPov")`) vs `AnalyzeOptions::default` (L219–228: `sample_fps: 4.0`, `source_type: None`)
  - `crates/hl-analysis/src/cache.rs::default_cache_dir` (L32–43: `ClipTrim-dev-artifacts\gui-analysis\cache`)・`cache_key` (L62–82)
  - `crates/hl-app/src/app/analysis/ops.rs::spawn_analysis_worker`、`crates/cliptrim-app/src/real/preanalysis.rs`、`crates/hl-mcp/src/lib.rs::analyze_work_item`
- **問題**:
  - Phase 3d/3f で P0.966 / R0.933 と連キル遅延解消を達成したのは **4fps** だが、本番 GUI と ClipTrim 保存後解析は `highlight_video()` 経由で **2fps** のまま動作しており、本来より低い精度・遅延で動いている。
  - `cache_key` に `sample_fps` と `source_type` が入るため、ClipTrim 保存後解析／GUI のキャッシュと MCP の解析キャッシュが**一切共有されず二重解析**になる。
  - `cache_key` に `evidence_dir` が含まれないため、ClipTrim が `evidence_dir: None` でキャッシュを作った後に MCP が証跡付きで呼ぶと、証跡 PNG が 1 枚も書かれないままキャッシュヒットする。
  - 本番既定のキャッシュ先が `%LOCALAPPDATA%\ClipTrim-dev-artifacts\gui-analysis\cache` と開発用ディレクトリ名のまま。
- **改善案**:
  - 既定を 4fps に統一し、キャッシュ先を本番パス（例: `%LOCALAPPDATA%\ClipTrim\cache\analysis`）へ移行、`CACHE_VERSION` を整理する。証跡 PNG が要求されたときはキャッシュヒット時でも不足分だけ抽出して補完する（または証跡有無を分離管理する）。

### #4 [重大品質バグ / 音声] 拍合わせ・速度カーブ時のゲーム音完全無音化とダッキングのポップノイズを解消する
- **コード根拠**:
  - `crates/hl-render/src/audio.rs::build_audio_timeline_impl` (L540–570, 特に L555 `(speed - 1.0).abs() > 1e-9`)
  - `crates/hl-render/src/audio.rs::time_map_can_hit_unit_speed` (L832–850)
  - `crates/hl-render/src/audio.rs::mix_music_track` (L634–640)
- **問題**:
  - `AudioPolicy::Keep` でも瞬時速度が `1.0` から `1e-9` 外れた瞬間に無音化する設計のため、**拍合わせ（例: 1.03x 伸縮）したクリップは全区間が完全無音**になり、演出の型（キル瞬間 0.25x）を当てたクリップでも Valorant の気持ちよさの核である銃声・キル音が丸ごと消える。また 1.0x 境界でフェード無しにオン/オフされるためクリック音が出る。
  - BGM の `ducking` も `if t >= start && t < end { gain *= duck.gain; }` の完全な矩形ステップになっており、開始・終了の瞬間に耳に付くポップノイズが発生する。
- **改善案**:
  - 即効修正として、ダッキング（例: attack 20ms / release 80ms）とゲーム音オン/オフ境界（10〜20ms）へスムーズランプを入れる。
  - 中核改善として、微小伸縮（例: 0.85x〜1.15x の拍合わせ）では線形/sinc リサンプル（または軽量 WSOLA）でゲーム音を維持し、強スロー時にもキル瞬間の原音ワンショット（銃声・キル音）を出力イベント時刻へ同期重ねする選択肢を用意する。

### #5 [重大互換・品質バグ / 書き出し] AMF 本番書き出しの `IDR_PERIOD = 1_000_000` を是正する
- **コード根拠**:
  - `crates/hl-render/src/pipeline/amf.rs::configure` (L786–791: `set_i64(component, AMF_VIDEO_ENCODER_IDR_PERIOD, 1_000_000)`)
  - `docs/highlight-phase5-results.md`（フラッシュ境界で VMAF min が 69.98 / 84.08 まで低下）
- **問題**:
  - Phase 0 の MF ベンチマークと GOP 条件を揃えるために入れた `IDR_PERIOD = 1_000_000`（60fps で約 4.6 時間に 1 回しかキーフレームが入らない設定）が本番書き出しにそのまま残っている。
  - プレイヤー・ブラウザ・Discord での高速シーク不能、YouTube 推奨の閉 GOP（0.5〜2 秒 = 30〜120 フレーム）違反、さらにフラッシュやハードカット直後にキーフレームが入らず画質回復が遅れる原因になっている。
- **改善案**:
  - 本番既定を 2 秒 GOP（`output_fps.round() * 2`、60fps なら 120）へ変更し、比較ベンチマークで MF と同一 GOP が必要なときだけ明示的な試験オプションで上書きする。余裕があればカット境界・強いフラッシュ直後に明示的 IDR 挿入も検討する。

### #6 [高バグ / AI 協業・安全性] `hl-mcp` の `validation_details` 2 バグ修正と GUI/MCP 同時編集時の外部更新検知
- **コード根拠**:
  - `crates/hl-mcp/src/tool_support.rs::validation_details` (L555: `event.kind.contains("kill")`、L605–627: `audioAlignment` で `e.time - output_time` および `analysis.audio.beats` を使用)
  - `crates/hl-app/src/model/persistence.rs::EditorModel::open` / `save_to` (L54–118: 開いた後の外部変更検知なし)
- **問題**:
  - ① `event.kind.contains("kill")` が大文字小文字を区別するため、自キル候補 `"ownKillCandidate"`（大文字 `K`）が `beatEventAlignment` から全件脱落している。
  - ② `audioAlignment` が「出力タイムライン時刻 `output_time`（例: 2.3s）」から「元動画の絶対時刻 `e.time`（例: 150.4s）」および「BGM ではなく素材ゲーム音の拍 `analysis.audio.beats`」を直接減算しており、AI エージェントへ桁違いの誤数値（十数万 ms）を返している。
  - ③ `codex-astra-review` #4 で排他 `.tmp` 書き込みは直ったが、GUI で開いた EditList を MCP が更新した後に GUI で保存すると、警告なしで MCP の変更を上書き消去してしまう。
- **改善案**:
  - `validation_details` は `to_ascii_lowercase()`（または構造化種別判定）へ改め、`audioAlignment` も全イベントを `time_map.invert` 済みの出力時刻へ変換し、拍比較先を `edit.markers`（BGM 拍）に統一する。
  - `EditorModel` に読み込み・保存時点のファイル指紋（サイズ・mtime・ハッシュ）を保持させ、保存時にディスク側が変わっていれば「外部変更あり：再読み込み / 上書き / 別名保存」を確認する。

### #7 [高速化・精度向上 / 解析] GPU キルフィード ROI 直接クロップ化と `extract_video_frames` の長区間シーク対応
- **コード根拠**:
  - `crates/hl-analysis/src/scaler.rs::AnalysisScaler`
  - `crates/hl-analysis/src/video.rs::extract_video_frames_with_cancel_and_progress` (L127–138 の無制限 `NOTACCEPTING` ループ、および全要求時刻の最小〜最大間を連続全フレームデコード)
  - `crates/hl-analysis/src/killfeed.rs::track_rows` (L293: `if matched_existing_below { continue; }`)
- **問題**:
  - 2560×1440 を 480×270 へ縮小して readback しており、キルフィードが 5.33 倍に潰れて精度を落とす一方、画面の大部分を占める不要領域の画素を転送している。
  - `extract_video_frames` は離れた 2 時刻（例: MCP の `get_frames([10.0, 170.0])`）でも途中の約 38,400 フレームを全てデコードし、数十秒ブロックする。また `NOTACCEPTING` 内部ループにキャンセル判定と上限がない。
- **改善案**:
  - `AnalysisScaler` を「全体 160×90（シーン変化・動き用）」＋「右上キルフィード ROI 1/2 スケール（約 435×158）」の 2 出力に分割する（合計画素数は 480×270 の約 64% に減り、軽量化と精度向上を両立）。
  - `extract_video_frames` で次ターゲットまで一定距離（例: 次のキーフレームより先、あるいは 4 秒以上）離れていれば `key_decode` で再シークし、`NOTACCEPTING` ループにキャンセルチェックと反復上限を入れる。

### #8 [中〜高バグ / ClipTrim 学習] 保存→特徴抽出→再学習の非同期レースと指標タイムスケール 15360 固定の修正
- **コード根拠**:
  - `crates/cliptrim-learn/src/recorder.rs::record_commit` (L361–368) と `schedule_feature_extraction` (L565–664)
  - `crates/cliptrim-learn/src/trainer.rs::train_core` (L205–213)
  - `crates/cliptrim-storage/src/learning_metrics_store.rs::METRICS_TIME_BASE_DENOMINATOR` (L24–29)
  - `crates/cliptrim-learn/src/metrics.rs::infer_preset_used` (L162)・`endpoint_corrections` (L183–187)
- **問題**:
  - `record_commit` は非同期の `schedule_feature_extraction` を投げた**直後**に `retrain_listeners` を呼び出すが、`train_core` は特徴未保存の学習例を無視する。特徴保存が完了した `schedule_feature_extraction` 側（L635–655）からは `retrain_listeners` を呼ばないため、ウォームアップ未完の保存ではモデル更新が毎回 1 本分遅れる（または次保存まで走らない）。
  - `learning_metrics_store.rs` の `pts_delta_seconds` がタイムスケール `15360.0` をハードコードしているため、59.94fps（60000）・144fps（18432）・90kHz remux 素材では `correction_seconds` と「末尾 30s/60s プリセット推定」が数倍ずれる（`suggestion.rs` 側は正しく `signals.header.video_time_base` を参照しているのに指標側だけ固定）。
- **改善案**:
  - `schedule_feature_extraction` で特徴量保存・`refine_outcome_shifts` が完了した後に `retrain_listeners` を通知する。
  - `metric_entry_of` と `endpoint_corrections` / `infer_preset_used` に実際の `video_time_base`（不明時のみ 15360 フォールバック）を渡して記録精度を揃える。

### #9 [高速化・品質 / 描画] マルチクリップ書き出しの毎クリップ再構築廃止と `preview_playback` の 10-bit/HDR 対応
- **コード根拠**:
  - `crates/hl-render/src/render.rs::render_clip` (L978–1017: クリップ毎に `FrameStore::new_with_format`、`Blender::new_with_color`、`Nv12Converter::new_with_format`、`ClipFrameStream::new` を再生成)
  - `crates/hl-render/src/render/preview_playback.rs::build_clip_playback` (L773: `FrameStore::new` NV12 固定、L780: `Blender::new` SDR 固定)
- **問題**:
  - 多クリップ（実 Edit は 4〜15 クリップ）書き出しのたびに HLSL シェーダー再コンパイル・VRAM アトラス再確保・MF デコーダ再生成と GOP プリロールが発生する。Phase 5（`hl-u11`）で実 Edit 4 クリップの AMF 速度が単発 2.50x から 1.41x（quality は 1.01x）まで落ちた要因の一つになりうる。
  - リアルタイム再生プレビュー `build_clip_playback` が 8-bit NV12 / SDR ハードコードのまま取り残されており、10-bit/HDR 素材を再生するときだけ静止プレビューや書き出しと不整合になる。
- **改善案**:
  - コンパイル済みシェーダー（または `Blender`/`Nv12Converter` パイプライン）と `FrameStore` を解像度・形式が同じクリップ間で再利用し、同一ソース・昇順シークの連続クリップは `ClipFrameStream` を維持して不要なデコーダ再起動を避ける。
  - `build_clip_playback` も `render_clip` と同じ `YuvPixelFormat::for_bit_depth` / `effective_colorimetry` 共通経路へ揃える。

### #10 [軽量化・保守性 / リソース衛生] `MFStartup` 対応解放・波形チャンク読込のリーダー再利用・`alhazen-core` パッチの固定化
- **コード根拠**:
  - `crates/hl-render/src/audio.rs::ensure_media_foundation`（`open_pcm_reader` ごとに `MFStartup` を呼ぶが `MFShutdown` なし）
  - `crates/hl-app/src/app/preview/waveform_job.rs`（BGM 全体を 2 秒チャンクごとに `open_pcm_reader` 呼び直し）
  - `crates/hl-render/src/gpu.rs::Gpu::create_with_adapter`（`CoInitializeEx`/`MFStartup` のみで解放なし）
  - `docs/highlight-phase5-results.md`（`alhazen-core` の変換リング枠数修正が `%LOCALAPPDATA%\ClipTrim-dev-artifacts\alhazen-fork\` のローカルパッチ止まり、起動時メモリ 285MB / 待機時 Private メモリの内訳未解消）
- **問題**:
  - 先行レビューからの残件でもあり、長時間利用時に MF 参照カウントと COM 初期化が漏れ続ける。特に波形生成は 3 分の BGM で約 90 回ファイルオープン＋シーク＋`MFStartup` を繰り返している。
  - GPU 再生安定化に効いた `alhazen-core` の枠数パッチがローカルの `ClipTrim-dev-artifacts` 配下に浮いたままだと、クリーン環境や別マシンで再現ビルドが壊れるリスクがある。
- **改善案**:
  - MF/COM 初期化をプロセス（またはワーカー）単位の RAII ガードへ一本化し、波形ジョブは 1 つの `IMFSourceReader` を順次読み進めながら 2 秒単位で進捗配信する形に変える。`alhazen-core` のローカルパッチも管理下ブランチ／依存へ早急に固定化する。

---

## 4. 総合おすすめ順トップ 5 と理由

候補 5 案と追加 10 案を、**依存関係・ユーザー体験への効き・手戻り防止・費用対効果**で統合した実行順。

### 1 位: 基盤バグ 3 点の一括是正（追加案 #1・#2・#3）
- **内容**: Style × 拍合わせの非整合修正、`blend.rs` アトラス境界にじみ修正＋ミラーエッジ、解析の 2fps→4fps 統一＆ClipTrim/GUI/MCP キャッシュ整合。
- **理由**: いずれも現行の本番機能で確実に踏むバグであり、かつ **候補 1（自動下書き）・候補 2（キル検出）・候補 4（流行り演出）すべての前提条件**。ここを先に片付ければ、後続の実装で設計の手戻りが起きず、今のユーザー体験（型＋拍合わせ、シェイク画質、GUI キル検出精度）も即座に底上げされる。

### 2 位: 候補 1「自動下書き（キル抽出 → 拍合わせ → 演出の型）」＋ 音まわり最小是正（追加案 #4）
- **内容**: 1 回の操作で連キル統合・拍割り当て・型×拍同時解決・演出密度制限を満たす下書き EditList を生成（プレビュー確認＆1 手 Undo）。あわせて拍合わせ・スロー時のゲーム音完全無音化とダッキングのポップ音を解消する。
- **理由**: ハイライトエディタ最大のボトルネックである「97 クリック・40 分の初期組み上げ」を一気に短縮でき、かつ Valorant Edit の気持ちよさに直結する「銃声・キル音が消えない音設計」が同時に揃う。製品としての手応えが最も大きく変わる一手。

### 3 位: 書き出し品質・実 Edit 速度・AI 協業の信頼性底上げ（追加案 #5・#9・#6）
- **内容**: AMF 本番の `IDR_PERIOD = 1_000_000` 是正、`render_clip` の毎クリップ再構築廃止（＋`preview_playback` 10-bit/HDR 対応）、`hl-mcp` の `validation_details` 2 バグ修正＆GUI/MCP 外部更新検知。
- **理由**: 候補 3（VCN 共有の限界突破）に踏み込むよりはるかに低リスク・高リターン。YouTube/Discord 共有時のシーク・フラッシュ画質を守り、多クリップ実 Edit の書き出し速度を単発並みへ引き戻し、AI エージェント併用時の誤診断と上書き事故も同時に防げる。

### 4 位: 候補 4「流行り演出の厳選追加（カット跨ぎ・ラジアルブラー／色収差・9:16 縦型出力）」
- **内容**: ハードカットのみの現状へ「クロスフェード＋カット跨ぎインパクト」「`blend.rs` ラジアルブラー＆RGB スプリット」「`EditList.delivery` の 9:16 縦型書き出し（`crop-center` / `fit-over-blur`）」を追加。
- **理由**: 2 位で「速く下書きが作れる」ようになった次に最も効くのは「そのまま Shorts / TikTok / YouTube に出せる現代の Valorant Edit 品質」。1 位（アトラス安全化）と 2 位（音）が済んでいれば既存シェーダーと予約スキーマの延長で無理なく載せられ、汎用 NLE 化も避けられる。

### 5 位: 候補 5 の前処理（追加案 #8）＋ 候補 2 の次段階準備（追加案 #7・評価セット拡充）
- **内容**: ClipTrim 学習の再学習レースと 15360 固定タイムスケールを今のうちに直してクリーンに実データを蓄積しつつ（15〜30 本到達後に `learn eval` の末尾 30s/60s ベースライン比較で本格検証）、キル検出は 20〜30 本規模の多様な評価セット整備と GPU ROI 直接クロップへ進む。
- **理由**: ClipTrim の学習検証はデータ待ちが本質なので、今は小さな 2 バグを潰して正確なデータを貯めるのが最短ルート。キル検出も 1 位の 4fps 統一で即効改善した後に、過学習を避けつつ次の精度向上（ROI 高解像度化＋トラッカ修正）へ繋げるのが最も堅実。

> **候補 3（VCN 共有の詰め）をトップ 5 外とした理由**: 単発書き出しは既に Vegas の 6〜7 倍（2.50〜2.88x）かつ RX 9070 XT 単一 VCN の物理上限付近にあり、さらなる VCN ハックは費用対効果が低い。まずは 3 位の「多クリップ再構築の廃止」で実 Edit の速度を回収し、3x 超は将来録画向けの OBS 時間スケーラビリティ実験として温存するのが合理的である。
