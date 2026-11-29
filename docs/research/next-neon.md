# 次期改善レビュー: キル検出の方向性とその他 10 件の提案

- 作成日: 2026-11-30
- 対象: `pity-zxcv/ask-neon`（`1f38da7`）および `master`（`7a87c3c`、`hl-w6` キル検出評価まで確認）
- 性質: レビュー・提案のみ（コード変更・ビルド実行なし）
- 前提環境: Windows 11 / AMD Radeon RX 9070 XT（GPU 優先・ローカル専用）
- 守る不変条件: 元動画・クリップは自動削除しない / 自動下書き・提案は必ずプレビュー経由 / 学習は fail-open / 汎用動画編集ソフト化しない
- 過去レビューとの重複整理: `codex-improvement-review.md`・`codex-astra-review.md`・`gemini-neon-review.md` のうち、実装済みとなった項目（演出の型×拍合わせ、`blend.rs` アトラス境界・自動 overscan、4fps 統一＋本番キャッシュ経路、`hl-render` 音声リサンプル/one-shot/ducking、AMF 2s 強制 IDR＋SPS/PPS、MCP `validation_details`・外部更新検知・構造化ツール、`ClipPipeline` の `render_clip` 再利用、ClipTrim 再学習レース解消・実 `time_base`・`fixedBaselines`・`cliptrim learn metrics`・`cliptrim-media` の `MFStartup` RAII 等）は除外し、**未着手の繰越のみ最新コード上で再評価**した。

---

## 1. キル検出の方向性

### 1.1 現状の実測と構造的な限界

現行の既定検出器（`crates/hl-analysis/src/killfeed_legacy.rs`、`detect_killfeed`）は 480×270 へ縮小した全画面フレーム（4fps）の右上固定 5 レーン（1 レーンあたり約 164×9px）に対し、4 色（シアン/緑・赤・黄・白）の画素規則と 32-bin L1 フィンガープリント＋順序付き DP 追跡を当てている。検証の推移は次のとおりである。

| 段階 | 評価対象 | 行 P / R / F1 | 自キル P / R / F1 | 所見 |
|---|---|---:|---:|---|
| w2 | validation 6 本（調整対象） | 0.962 / 0.980 / 0.971 | **1.000 / 1.000 / 1.000** (30/0/0) | 8 秒寿命上限＋最下段遅延付与で調整セットに完全適合 |
| w4 | holdout 6 本（初回未見） | 0.913 / 0.960 / 0.936 | **0.900 / 0.931 / 0.915** (27/3/2) | 未見録画で自キル P -0.100 / R -0.069 の過学習が顕在化 |
| w6 実験前 | blind test 4 本（完全未見） | 0.822 / 0.925 / 0.871 | **0.800 / 0.667 / 0.727** (8/2/4) | `11-01-0326`（自キル 1/2/2）に誤差が集中。0 行録画は FP 0 |
| w6 調整後 | 同 blind test 4 本 | 0.804 / 0.925 / 0.860 | 0.800 / 0.667 / 0.727 (8/2/4) | 12 本で自キル 60/0/0 に詰めた調整が未見では悪化→差し戻し |

`11-01-0326` の破綻要因は解像度・色覚設定・HUD スケール差ではなく、同一条件（2560×1440 / 240fps / BT.709 / シアン・赤）の中で次の 4 要因が複合したことにある。

1. **情報量不足**: 480×270 縮小後の 1 レーン高さ約 9px では、自キル黄枠・エージェント髪/アイコンの黄色・背景の明暗が 1〜2px 単位で混ざる。
2. **右上性能テレメトリの重なり**: `Client FPS` / `Network RTT` / `Shooting Error` の表示が下段レーンの右端や黄枠を遮蔽し、手書きの右端率・黄枠条件を崩す。
3. **半透明エフェクト（ピンクスモーク・フラッシュ）**: 固定 RGB 距離（`GREEN` / `RED` / `YELLOW`）の前提が壊れ、色相ドリフトで検出漏れや誤結合が起きる。
4. **5 段連続キル＋長い名前での追跡破綻**: 高密度な段移動＋部分遮蔽で 32-bin 色ヒストグラムの L1 距離が跳ね、行の断片化・重複と出現タイミング遅延（±0.5s 超過）を生む。

なお、`hl-v6` で既に GPU 直接クロップ（`KILL_FEED_ROI` → 434×158 RGB、`crates/hl-analysis/src/scaler.rs`）と疎再シーク抽出（`RESEEK_GAP_SECONDS = 4.0`）は実装済みだが、規則ベースの画素閾値が高解像度入力に耐えず既定 OFF のままになっている。

### 1.2 コーディネーター案（案 1・案 2）の評価

- **案 1（キルフィード行を読む小型学習モデルへの切替）**
  - **強み**: 固定 RGB 閾値と 9px 縮小という構造ボトルネックを唯一根本から突破できる。テレメトリ遮蔽やスモーク透過に対しても、高解像度パッチ上の空間パターン（文字輪郭・枠の直線性・武器アイコン形状・左右の帯構造）を学習できる。
  - **落とし穴**: 「録画 22 本から動画全体やフルフレームで学習する」設計にすると、自キル実例は約 80〜100 件にとどまり容易に過学習する。**GPU ROI から 5 レーンを 1 行ずつ切り出したパッチ単位＋合成データ拡張**へ問題を分解しないと 22 本では足りない。
- **案 2（今の精度で止めて他の改善へ進む）**
  - **強み**: **「これ以上のルール閾値調整を即座に止める」判断は 100% 正しい**。w6 の差し戻しが示すとおり、規則の追加は保守負債と過学習を増やすだけである。また自動下書きは必ずプレビュー経由であり、後述する UI・描画・書き出し面の課題のほうが現時点の体感品質に直結している。
  - **落とし穴**: 現状は **未配置素材から手動キルを追加できない（第 2 部 #3）** ため、「取りこぼしは手で足せる」という案 2 の前提自体が UI 上で完結していない。また放置すると将来の学習データも増えない。

### 1.3 その他の現実的な選択肢の評価（RX 9070 XT・ローカル専用・Windows 前提）

| 選択肢 | 概要 | 効果（未見自キル F1 見込み） | 必要データ量 | 工数 | 主なリスク | RX 9070 XT 推論速度（180s 動画） | 配布サイズ増分 |
|---|---|---|---|---|---|---|---|
| **現状凍結のみ（純・案 2）** | 検出器を触らず他領域へ | 現状維持（0.73〜0.92） | 追加 0 | 0 | 連続キル・テレメトリ重なり録画で取りこぼし継続 | 既存のまま | 0 MB |
| **A. ゲーム側情報源** | メモリ読取 / Overwolf GEP / リプレイ bookmark | （取得できれば ~0.99） | 0 | 中〜大 | **Vanguard 違反**（メモリ）/ 別常駐アプリ必須（GEP）/ **既存 OBS 録画・リプレイ MP4 に後掛け不可** | 0 ms | 常駐依存 |
| **B. 音声融合（強化）** | 既存 killConfirm/hit 相関や小型音声 CNN で補完 | 低（+0.02〜0.05 止まり） | 多（スキン別） | 中 | Phase 3g–3j で LOO 自キル P0.50/R0.53・hit R0.20 実測済み。スキン差・銃声マスクで主検出器不可 | <100 ms | 0〜数 MB |
| **C. UI 救済導線＋半自動ラベル回収** | 未配置素材の手動追加＋`KillReviewStore` から正解 JSON 自動蓄積 | 運用上の取りこぼし **実効 0%** 化 | 0（逆にデータが貯まる） | **小（2〜3 日）** | 自動精度自体は上がらない（次段の燃料になる） | 0 ms | 0 MB |
| **D. Windows 標準 OCR（`Windows.Media.Ocr`）** | 高解像度 ROI から自分の Riot ID を左/右で照合 | 中〜高（名前視認時 0.90〜0.96） | 0（ユーザー名設定 1 行） | 小〜中 | 配信者モード・非公開名・低解像度・日本語/記号フォント・ブラーに弱い。全 720f 実行は遅い | 疎実行（検出行のみ）で 0.3〜1s / 全 720f で 5〜15s | **0 MB**（OS 内蔵） |
| **E. 下部中央キルバナー（未活用 HUD）＋照合** | 自キル時のみ下部中央に出るドクロ/ピップを GPU クロップで併用 | **高（補助信号として強力）** | 小〜中（スキン多様性） | 中 | `BOTTOM_HUD_ROI` は現在メタ出力のみで未使用。実バナーはその直上（`x≈0.42..0.58, y≈0.70..0.87`）。スキン差・フリーカメラ差あり | <10 ms（GPU 追加クロップ） | 0〜0.5 MB |
| **F. GPU ROI 1 レーン極小 CNN（ONNX/DirectML または D3D11 CS）** | 434×158 ROI を 5 レーン（~224×32）に分割し、4 クラス分類＋32〜64 次元追跡埋め込みを推論＋合成拡張 | **最高（0.94〜0.98 目標）** | **22 本（約 8 万レーンクロップ）＋合成拡張で着手可**、実データ 50 本で盤石 | 中（1〜2 週） | 学習パイプラインの別管理（Python）。DirectML 版は DLL 増、D3D11 CS 移植なら 0 MB | **10〜40 ms**（3,600 枚バッチ推論・VCN 45s の 0.1% 未満） | DirectML: 15〜30 MB / D3D11 CS: **<1 MB** |
| **G. 事前学習済み視覚モデル（YOLO / X-CLIP / VLM）** | YOLOv8n 検出 / X-CLIP（192MB INT8）/ ローカル VLM | 中〜高（YOLO は微調整必須） | YOLO: 中〜大 / VLM: 0 | 中〜大 | 固定 2D HUD に汎用検出器・VLM は過剰。配布サイズ・VRAM・推論時間が不釣り合い | YOLO: 0.3〜1s / VLM: 数十秒〜数分 | 15〜200+ MB |

各選択肢の補足判断:

- **ゲーム側情報源は不採用**: ClipTrim で OBS リプレイ末尾を切り出し、後からハイライト化する本製品の根幹フローと相容れない。Overwolf GEP は録画時常駐＋別アプリ依存になり、既存 MP4 やゲーム内リプレイ録画へ一切効かない。
- **音声融合は主役にしない**: 既に Phase 3g–3j で実証済みの限界がある。残す価値があるのは「視覚で検出した自キルの ±0.15s 近傍だけピーク探索して拍合わせ精度を上げる」用途のみ。
- **画面下部中央のキルバナーは最も見落とされている高価値シグナル**: `crates/hl-analysis/src/video.rs:31-36` には `BOTTOM_HUD_ROI`（`x=0.25, y=0.87, w=0.50, h=0.12`）が定義されているが、同 `659` 行で `RoiSummary` に書き出されるだけで検出には一切使われていない。Valorant の自キルバナー（ドクロ＋キル数ピップ）はその直上の画面下部中央（`x≈0.42..0.58, y≈0.70..0.87`）に出現し、**(1) 自キル（POV プレイヤーのキル）でしか出ない、(2) 右上の性能テレメトリと絶対に重ならない、(3) 5 段連続キルで押し流されない**という右上キルフィードと完全直交の性質を持つ。武器スキンごとの意匠差があるため単純な固定テンプレート照合単独ではなく、1 レーン CNN への補助スコア（または同一軽量 CNN の 2 ブランチ入力）として組み合わせるのが最も効く。
- **1 レーン極小 CNN が 22 本から成立する理由**: 22 本 × 720 フレーム × 5 レーン ≒ **約 79,000 レーンクロップ**（陽性行も 1 キルあたり約 5 秒 × 4fps ≒ 20 フレーム映るため、自キル ~90 件 → ~1,800 陽性クロップ、他キル ~350 件 → ~7,000 クロップ）を既存の `killfeed-eval-sets.json`＋`hl_dump_killfeed_frames` からそのまま切り出せる。さらに学習時に **合成データ拡張**（右端への半透明テレメトリ文字・グラフ重畳、ピンク/白スモーク・フラッシュのアルファ合成、左右シフト、JPEG/H.264 ブロックノイズ、輝度/色相微変動）を加えれば、`11-01-0326` 型の未知劣化を擬似的に大量生成できる。
- **追跡（断片化・重複）もモデル側で解く**: 分類ヘッド `[empty, other_row, own_kill, own_death]` に加え、同じ小型バックボーンから **32〜64 次元の L2 正規化埋め込みベクトル**を出せば、段移動時の同一行マッチングを 32-bin 色ヒストグラム L1 からコサイン類似度へ置き換えられる。文字・アイコン・色配置の全体表現になるため、テレメトリ遮蔽やスモーク越しでも同一行が切れにくい。
- **RX 9070 XT での推論実装の選び方**: まず Python（PyTorch）で学習→ONNX 出力し、`ort` + DirectML Execution Provider で RX 9070 XT 上の推論・精度検証を最小工数で回す。モデル規模は Depthwise-Separable Conv 4〜5 層（~150K–300K パラメータ、FP16 で **0.5〜1 MB**）で十分であり、3,600 パッチの一括推論は RX 9070 XT で **10〜40 ms/動画** に収まる（VCN デコード約 45 秒に対して測定誤差未満）。もし配布バイナリの DLL 増（`onnxruntime.dll` + `DirectML.dll` 約 15–30 MB）を避けたい場合は、精度確定後にこの 4〜5 層固定グラフだけを既存の `hl-render` 内 **D3D11 Compute Shader（HLSL）＋埋め込み FP16 重み**へ移植すれば、外部 DLL 0 MB・起動遅延ゼロで完結できる。
- **Windows 標準 OCR（`Windows.Media.Ocr`）の位置づけ**: 全面採用ではなく「ユーザーが任意で Riot ID を登録したときの疎な第 2 検証器」または「半自動ラベル付け時の自キル自動候補提示」に限定すると、ゼロ依存の利点だけを活かせる。

### 1.4 推奨する 1 つの方向性

**推奨: 段階的ハイブリッド案 —「ルール調整は今すぐ完全凍結し、Phase A で手動救済 UI ＋ `KillReviewStore` 半自動ラベル蓄積を先に整備、Phase B で案 1 を "GPU ROI 1 レーン極小 CNN（合成劣化拡張＋下部キルバナー補助、ONNX/DirectML 検証）" として導入する」**

理由は 3 点ある。

1. **規則ベース調整の ROI は既にマイナス**: w6 の blind test 悪化で上限が実証された。これ以上 `killfeed_legacy.rs` に条件分岐を足すべきではない。
2. **Phase A は即効性があり、Phase B の成否にかかわらず無駄にならない**: 未配置素材からの手動キル追加と `KillReviewStore` からのラベル書き出しは小工数で現在の運用ストレスを即解消し、同時に普段の編集操作から自然に 50〜100 本規模のラベルデータ（特に見落とし＝FN と誤検出＝FP のハードサンプル）を集められる。
3. **Phase B は GPU 資産を最大限活かしつつ最小サイズで構造課題を解く**: 既存の `AnalysisScaler::new_with_killfeed_roi` をそのまま入口にし、1 レーン分類＋埋め込み追跡＋下部キルバナー補助＋合成テレメトリ/スモーク拡張により、22 本（＋Phase A で増えた実録画）から高汎化な検出器を RX 9070 XT 上 10〜40 ms/動画で動かせる。

**Phase B の採用ゲート（厳守）**:
- 録画単位で `train / val / blind-test` を厳格に分離し（同一試合・同一セッションを跨がない）、未見 blind-test（8〜10 本以上に拡張）で **自キル F1 ≥ 0.95、行 F1 ≥ 0.93、0 行録画 FP = 0、処理時間増 ≤ +0.5s/動画** を満たした場合のみ既定経路を切り替える。未達なら `killfeed_legacy` を維持したままデータを追加する（fail-open・既存キャッシュ version 上げで安全切替）。

---

## 2. キル検出以外の改善案（優先度順・最大 10 件）

### 1. [バグ・軽量化 / hl-app] 待機中 CPU 0% 原則を壊す `ExternalWatchTick` の毎秒全ファイル読込＋無条件 `cx.notify()`

- **コード上の根拠**:
  - `crates/hl-app/src/app/runtime/lifecycle.rs:139-150`（`HlAppView::new`）
  - `crates/hl-app/src/app/runtime/events.rs:6-15, 334-335`（`HlAppView::handle_work_event`）
  - `crates/hl-app/src/model/mod.rs:98-114`（`FileFingerprint::read`）
- **問題**: `HlAppView::new` が起動した常駐スレッドが 1 秒ごとに `WorkEvent::ExternalWatchTick` を送り、`handle_work_event` が UI スレッド上で毎回 `std::fs::read(path)`＋全バイト FNV-1a ハッシュを実行している。さらに致命的なのは `events.rs:335` で全イベント末尾に無条件で `cx.notify()` を呼んでいる点である。外部変更が起きていない完全アイドル状態でも毎秒 GPUI のレイアウト・描画・D3D11 present が起床し、`vendor/gpui-pre` に入れた待機中 vsync 停止パッチの恩恵を自ら潰している。
- **改善案**:
  1. `ExternalWatchTick` で変化がなければ `return;` して末尾の `cx.notify()` をスキップする（最小即時修正）。
  2. 1 秒ポーリングをやめ、ClipTrim の `WatchControl` と同様に OS のディレクトリ変更通知（`ReadDirectoryChangesW` / `notify`）または「ウィンドウ再フォーカス時＋保存直前」の `(len, mtime)` 確認→変化時のみバイトハッシュ照合へ置き換える。

### 2. [バグ・使い勝手 / hl-app] 自動下書きレビューの 3 つの実害不具合（プレビュー中編集の停止漏れ・除外 5 件目以降の復元不能・見送り候補の素材名欠落）

- **コード上の根拠**:
  - `crates/hl-app/src/app/analysis/draft.rs:79-163`（`rebuild_auto_draft_with_mods`, `preview_auto_draft`）
  - `crates/hl-app/src/app/runtime/events.rs:270-272`（`WorkEvent::PlaybackFrame`）
  - `crates/hl-app/src/app/view/panels/draft.rs:204-257`（`render_auto_draft_section`）
- **問題**:
  1. **プレビュー中の下書き編集で採用が詰まる**: 下書きプレビュー再生中に「除外」「型切替」「主役切替」「強制追加」を押すと、`rebuild_auto_draft_with_mods` が `self.stop_playback()` を呼ばずに `previewed: false, previewing: false` へ書き換える。直後に「プレビュー」を押すと `preview_auto_draft:146` の `if self.playing { self.stop_playback(); return; }` に入って止まるだけで再生が始まらず、「採用」が無効のまま残る（`highlight-dogfood-fix-results.md` で確認された不具合の再発経路）。また下書きプレビュー中は `playback_audition` が `None` のため、`events.rs:270-272` が本体タイムラインの `self.model.seek(position)` を動かしてしまう。
  2. **除外 5 件目以降が復元不能**: `panels/draft.rs:204-228` は除外済みクラスタを `.take(4)` で打ち切り、ラベルもすべて固定文字列 `"除外中のクリップ"` としている。dogfood-2 では実際に 5 クリップを除外しており、5 件目は戻せず、どれがどの録画・何秒かも判別できない。
  3. **見送り候補に素材名がない**: `panels/draft.rs:251-256` は `"候補 {}・{:.2}・{}"` しか出さず、複数録画を混ぜたときにどの録画の候補か分からない（採用クリップ側だけ `hl-w3` で素材名が付いた）。
- **改善案**:
  - `rebuild_auto_draft_with_mods` 冒頭で下書きプレビュー再生中なら `self.stop_playback()` を呼ぶ。下書きプレビュー時は本体 `self.model.seek` を抑止するフラグを分ける。
  - 除外一覧の `.take(4)` を外して見送り候補と同じスクロールリストへ統合し、除外クリップ・見送り候補の両方に `draft_source_label`（ファイル名 stem）とソース時刻を表示する。

### 3. [使い勝手 / hl-app] 未配置素材から手動キルを追加できない導線欠損（＋半自動ラベル蓄積の土台）

- **コード上の根拠**:
  - `crates/hl-app/src/app/analysis/ops.rs:456-480`（`add_manual_kill_at_playhead`）
  - `crates/hl-app/src/kill_review.rs:43-98`（`KillReviewStore`）
- **問題**: `add_manual_kill_at_playhead` は `self.model.output_time_to_source(self.model.playhead())` に依存しており、タイムライン上にクリップを配置していないと `"再生位置がクリップにありません"` で失敗する。しかし `hl-w3` 以降の推奨フローでは素材ビンから自動下書きを作るため、初期状態のタイムラインは空である。結果として、キル検出が取りこぼした録画に対して「見落としを手で 1 件足してから自動下書きを作る」ことができず、一度フル尺クリップを仮置きして消す手間を強いている。
- **改善案**:
  1. 素材ビンの選択中録画を直接プレビュー／シークできる軽量なソース確認モード（既存の `playback_audition` 経路を拡張）を用意し、タイムライン未配置でも `add_manual_kill_at_source_time(source_index, source_time)` を 1 キーで打てるようにする。
  2. `KillReviewStore` の操作結果（`Confirmed` / `Rejected` / `manual` 追加）を、既存の `killfeed-eval-sets.json` と同じスキーマでローカルの学習用ディレクトリへ任意エクスポート（または自動追記・fail-open）できるコマンドを足し、第 1 部 Phase B のデータ収集へ直結させる。

### 4. [速度・使い勝手 / hl-render・hl-app] `render_composited_timeline` の毎クリップ再構築、v5 演出 0.47x ボトルネック、書き出しキャンセル＆`Both` 二重デコード

- **コード上の根拠**:
  - `crates/hl-render/src/render.rs:321-327`（`render_serial_inner`）
  - `crates/hl-render/src/render.rs:1228-1248, 1349-1425`（`render_composited_timeline`, `open_active_clip`）
  - `crates/hl-render/src/blend.rs:158-179`（`sample_post_effects_rgb`）
  - `crates/hl-app/src/app/export/ops.rs:61-129`（`start_export`）
  - `crates/hl-app/src/app/export/plan.rs:20-34, 90-100`（`wide_edit`, `plan_export_jobs`）
  - `crates/hl-app/src/app/export/preflight.rs:86-202`（`build_export_preflight_multi`）
- **問題**:
  1. **`render_composited_timeline` で `ClipPipeline` が再利用されない**: `hl-v2` で `render_clip` は `ClipPipeline` 再利用を獲得したが、**トランジションが 1 つでもある、または 9:16 `delivery` を使う全 EditList** は `render_composited_timeline` に入り、`open_active_clip` がクリップごとに `ClipPipeline::new` を呼ぶ。結果、クリップ切り替えのたびに HLSL シェーダ再コンパイル・VRAM `FrameStore` 再確保・MF デコーダ再生成が走る。
  2. **未使用ソースまで全件オープン**: `render_serial_inner:321-327` が `edit.sources` 全件に `VideoInput::open`（MP4 サンプルテーブル全解析）を掛けており、ビンに 10 本以上登録したプロジェクトで書き出し準備が遅くなる。
  3. **v5 演出 worst-case 0.47x のシェーダ過剰サンプル**: `blend.rs:170-179` は `radial_px` と `chroma_px` の両方が有効な `radial-drop` / `cross-impact` 時に、1 時間タップあたり 3×3 = 9 回（NV12 で 18 テクスチャフェッチ）×最大 15 タップ＝最大 270 フェッチ/画素を行っている（`highlight-v5-results.md` で 0.47x まで低下した主因）。
  4. **書き出しキャンセル不可・`Both` 二重処理・preflight/解像度ズレ**: `RenderOptions` と `start_export` に `CancelToken` がなく、長尺や `Both`（16:9＋9:16）書き出しを途中で止められない。また `Both` は同一タイムラインのデコード・ブレンド・音声ミックスを丸ごと 2 回実行する。さらに `build_export_preflight_multi` は計画後の `job.edit` ではなく `model.output_settings()` を検査しており、`wide_edit` は 1440p プロジェクトを一度 1080×1920 にした後だと 1920×1080 へ縮小してしまう。
- **改善案**:
  - `render_composited_timeline` に `ClipPipeline` プール（最大 2 スロット、同一 `ClipPipelineKey` 再利用＋完了スロットの返却）を導入し、使用中 `source_id` のみ `VideoInput::open` する。
  - `blend.rs` の放射ブラー＋色収差は、時間ブレンド済みの中間フレームに対して後段 1 パスで掛けるか、同一直線上の 5 サンプル共有に落としてテクスチャフェッチを 5〜10 分の 1 に削減する。
  - `RenderOptions` へ `CancelToken` を追加して GUI にキャンセルボタンを置き、preflight は実際の `ExportJobPlan` ごとに検証する。`Both` は将来的に同一ブレンド結果から 16:9 / 9:16 の 2 エンコーダへ分岐する 1 パス化も視野に入れる。

### 5. [速度・軽量化 / hl-analysis・hl-app] 1 本 45–53 秒の解析を削る（MP4 3 重オープン・CPU ブルートフォース音声相関・映像/音声の直列実行・キャッシュ上限欠如）

- **コード上の根拠**:
  - `crates/hl-analysis/src/lib.rs:77, 88-102, 107, 132`（`analyze_media_with_cancel_and_progress`）
  - `crates/hl-analysis/src/video.rs:173, 188`（`extract_frames_impl`）
  - `crates/hl-analysis/src/audio.rs:650-701`（`kill_template_correlation`, `max_template_correlation`）
  - `crates/hl-analysis/src/cache.rs:33-90`（`default_cache_dir`, `cache_key`）
  - `crates/hl-app/src/app/analysis/ops.rs:41-60`（`pump_analysis_queue`）
- **問題**:
  1. **同一 MP4 を 3 回オープン＆フルパース**: `lib.rs:77`（`VideoInput::open`）、`lib.rs:107`（`NativeProbe::probe_document`）、`video.rs:173`（再度 `VideoInput::open`）と、240fps・約 43,000 サンプルの `moov` を 1 回の解析で 3 回読み直している。さらに解析ごとに `Gpu::create()` と HLSL コンパイルも毎回やり直す。
  2. **自動下書きで使わない音声テンプレート相関の CPU ブルートフォース**: `audio.rs:650-701` は、音声オンセットごとに 15 テンプレート × 51 ラグ × 12,000 サンプル（約 920 万 MACs/オンセット）を時間領域の素朴ループで走らせている。3 分録画で数百オンセットあると数十億回の積和演算が CPU 単一スレッドで回り、`hl-v1` 計測で「2fps でも 53 秒、4fps でも 45 秒（音声と前処理が支配的）」となった大きな要因になっている。しかも `audio.rs` には FFT ベースの相関機構が既にある上、自動下書きは音声 killConfirm を採用していない。
  3. **映像と音声の直列実行**: `lib.rs:88-149` は音声デコード＋`analyze_pcm` が完全に終わってから VCN 映像デコードを開始しており、CPU（音声）と RX 9070 XT VCN（映像）を並列稼働できていない。
  4. **キャッシュ上限・掃除なし**: `%LOCALAPPDATA%\ClipTrim\cache\analysis`（`cache.rs:40`）に LRU や容量上限がなく、過去の `cacheVersion` や削除済み録画の JSON・証跡 PNG が無限に溜まる。
- **改善案**:
  - `VideoInput` と `Gpu` / `AnalysisScaler` を共有・引き回しし、MP4 パースを 1 回に集約する。
  - 映像解析と音声解析を `std::thread::scope` で並列化し、映像解析モードでは未使用の高コストな `kill_template_correlation` をスキップ（または FFT 化＋視覚キル近傍の遅延実行）する。これだけで解析の体感時間を大幅に短縮できる。
  - `cache.rs` に総容量上限（例: 200 MB または古い version ファイルの自動掃除）を追加する。

### 6. [軽量化・安定性 / hl-render・hl-app・cliptrim-app・cliptrim-storage] `MFStartup` 解放漏れ・波形チャンク毎リーダー再オープン・`alhazen-core` パッチ未統合・`atomic_json` 無制限マップ（過去レビュー未着手の再評価）

- **コード上の根拠**:
  - `crates/hl-render/src/gpu.rs:122-125`（`Gpu::create_with_adapter`）
  - `crates/hl-render/src/audio.rs:163-180`（`ensure_media_foundation`, `open_pcm_reader`）
  - `crates/hl-app/src/app/media_state.rs:266-298`（`pump_waveform_jobs`）
  - `crates/hl-app/src/media/media.rs:209-222`（`decode_waveform_chunk`）
  - `crates/cliptrim-app/Cargo.toml:39`（`alhazen-core` rev `8d86305`）
  - `crates/cliptrim-storage/src/atomic_json.rs:55-66`（`gates`, `gate_for`）
- **問題**: `cliptrim-media` 側には `MFStartup` の RAII ガードが入ったが、**`hl-render` 側には `MFShutdown` / `CoUninitialize` が 1 箇所も存在しない**。特に `pump_waveform_jobs` → `decode_waveform_chunk` → `open_pcm_reader` は、2 秒チャンクごとに OS スレッドを新規起動し、毎回 `CoInitializeEx`＋`MFStartup`＋`MFCreateSourceReaderFromURL`＋シークを繰り返す。3 分 BGM 1 曲だけで約 90 回のリーダー生成と参照カウントリークが発生し、長時間編集でハンドル数・常駐メモリをじわじわ押し上げる。加えて、ClipTrim 側は `hl-u11` で効果が確認された `alhazen-core` のフレームプール/リング枠数削減パッチ（720p/1080p で約 25〜55 MiB 削減）がローカルの dev-artifacts に残ったまま `Cargo.toml` が旧 `rev = "8d86305"` を参照しており、`atomic_json::gates` のグローバル `HashMap` も削除済みパスを含め永久解放されない。
- **改善案**:
  - `hl-render` にプロセス共有の `OnceLock` または RAII ガードで `MFStartup`/`MFShutdown` を対にし、波形デコードはファイル単位の専用ワーカー（1 リーダー使い回し＋逐次またはキュー処理）へ改める。
  - `alhazen-core` パッチをフォークへ反映して `rev` を固定化し、`atomic_json::gates` を `HashMap<String, Weak<Mutex<()>>>`（または定期 GC）へ変えてリークを断つ。

### 7. [保守性・整合性 / リポジトリ全体・hl-mcp] 未解決マージコンフリクト残置、MCP `draft_edit` と GUI のキル統合乖離、`amf_runtime_available` 無キャッシュ呼出

- **コード上の根拠**:
  - `docs/highlight-phase5-results.md:119-232`、`docs/implementation-notes.md:3796-3856`（`<<<<<<< HEAD` / `=======` / `>>>>>>>` がコミット済み）
  - `crates/hl-mcp/src/lib.rs:1444-1498`（`draft_edit`） vs `crates/hl-app/src/app/analysis/draft.rs:4-47`（`auto_draft_analyses`）
  - `crates/hl-render/src/render.rs:42-44`（`amf_runtime_available`）＋ `crates/hl-app/src/app/export/preflight.rs:176`
- **問題**:
  1. **正本ドキュメント 2 本に未解決マージコンフリクトが残置**されており、履歴・計測値の参照を誤らせる。
  2. **GUI と MCP の自動下書き入力が乖離**: GUI の `auto_draft_analyses` は `kill_rows_for_source` 経由で `KillReviewStore`（手動キル・却下・確認済み）と `killConfirmed.details.ownKill` を反映するが、MCP の `draft_edit:1492` は `own_kill: event.kind == "ownKillCandidate"` かつ `manual: false, rejected: false` 固定で、`KillReviewStore` サイドカーを一切読まない。そのため GUI で修正・却下した後に MCP から `draft_edit` を呼ぶと却下済み誤検出が復活し手動キルが消える。
  3. **UI スレッドでの無キャッシュ `amf_init()`**: `amf_runtime_available()` が毎回 `amffi::amf_init()` を呼び、書き出しダイアログの形式切替のたびに UI スレッドで AMF DLL 初期化が走る。
- **改善案**:
  - 2 本のドキュメントのコンフリクトを解消し、CI（`tools/rust-check.ps1` 等）にコンフリクトマーカー検査を 1 行追加する。
  - `KillReviewStore` の読み取りと `summarize_kill_events` を `hl-analysis` または `hl-editlist` 側の共有ヘルパーへ寄せ、GUI と MCP の `draft_edit` が完全同一の候補列を使うようにする。
  - `amf_runtime_available()` を `OnceLock<bool>` でキャッシュする。

### 8. [ClipTrim 側 / 速度・使い勝手・保守性] `Ledger::get` O(N×M) 線形走査、`HighlightPreanalysis` の不可視と VCN 競合、`native_mux` のサンプル単位シーク I/O（過去レビュー未着手の再評価を含む）

- **コード上の根拠**:
  - `crates/cliptrim-app/src/real/ledger.rs:181-202`（`Ledger::get`, `get_by_path`）＋ `crates/cliptrim-app/src/real/media.rs:341-348`（`items`）
  - `crates/cliptrim-app/src/real/preanalysis.rs:165-203`（`run`, `next_job`）
  - `crates/cliptrim-media/src/export/native_mux.rs:567-613`（`write_file`）
- **問題**:
  1. **`Ledger` の線形走査**: `media.rs:341-348` の一覧生成ループ内で録画ごとに `s.ledger.get(...)` を呼び、`Ledger::get` は毎回ロック取得＋全 `Vec<SavedRecord>` 線形探索＋`clone()` を行う。録画フォルダと保存履歴が数百〜数千件になると O(N×M) で一覧更新が重くなる（`codex-astra-review` 未着手項目）。
  2. **`HighlightPreanalysis` のサイレント失敗と無調停**: 保存後バックグラウンド解析（`preanalysis.rs:165-203`）は失敗時に `eprintln!` するだけで ClipTrim UI 上に進行・完了・失敗が一切出ず、ClipTrim と `hl-app` を同時起動している場合に同一 RX 9070 XT VCN とキャッシュ書込を無調停で競合させる。
  3. **`native_mux` のサンプル単位シーク**: `native_mux.rs:567-613` は無劣化カット書き出し時に 1 サンプルずつ `source.seek` → `read_exact` → `write_all` を実行している（240fps・30 秒で 7,200 回超のシステムコール）。連続領域の結合読み書き（`codex-improvement-review` §3 未着手項目）と、`hl-render/src/pipeline/packetmux.rs` との MP4 box 組み立て重複が残っている。
- **改善案**:
  - `Ledger` 内部に小文字正規化パスをキーにした `HashMap<String, usize>` 索引を持ち、`items` 構築時は一括スナップショット参照にする。
  - `native_mux::write_file` で同一ソース上の隣接サンプルを最大 1–4 MiB の連続読み出しへ結合する。
  - `HighlightPreanalysis` に軽量な状態（待機/解析中/済）を UI の控えめなステータスへ出し、同一キャッシュキーに対するロックファイル（または `atomic_json` 相当の原子的置換＋重複実行スキップ）を入れる。

### 9. [再生・書き出し品質 / hl-app・hl-render] 再生プレビュー品質の一方向劣化（回復なし）・60Hz 未達、および MF SinkWriter vs AMF 品質の決着

- **コード上の根拠**:
  - `crates/hl-app/src/app/playback/worker.rs:170-187`（`degrade_quality_after_skips`）
  - `docs/highlight-editor-design.md:292`（Phase 2 残課題）
  - `docs/highlight-phase5-results.md:48-73`（`hl-u11` 品質比較）
- **問題**:
  1. **プレビュー画質が一度落ちると永遠に戻らない**: `degrade_quality_after_skips` はスキップ発生時に解像度・タップ数を段階的に落とすが、重い `Impact` やトランジション区間を通過した後に元の画質へ復帰するロジックがない。冒頭の 1 瞬のスパイクだけで残りの再生全体が低解像度のまま固定される。また Phase 2 計測の「UI present ~30Hz（60Hz scanout 未達）・起動初回/高負荷時の外れ値」も残っている。
  2. **AMF と MF SinkWriter の品質・VRAM 特性が未決着**: `hl-u11` 実測で AMF `speed` と `balanced` がビット完全一致する異常があり、AMF `quality` は 1.01x まで低下、一方 MF SinkWriter は平均 VMAF が高く（96.56 vs 95.44）速度も上（1.17x）だが VRAM が 600 MiB に跳ねフラッシュ境界の最小 VMAF が 72.12 まで落ちた。
- **改善案**:
  - `playback/worker.rs` に「N 秒間スキップ 0 かつフレーム予算の 70% 以内なら 1 段復帰（ヒステリシス付き）」を追加し、60Hz 提示のボトルネック（`PlaybackRing` → GPUI `RenderImage` 転送）を計測・改善する。
  - AMF の `balanced` が `speed` と同値になるパラメータ設定（プリセット/B-frame/GOP 適用順）を 1 回切り分け、既定エンコーダ設定の画質・速度・VRAM バランスを確定させる。

### 10. [機能・使い勝手 / hl-app・hl-editlist] 9:16 縦型仕上げの不足（クリップ別パン・HUD 切り落とし警告）と Transition / SFX の直接編集 UI 欠如

- **コード上の根拠**:
  - `crates/hl-app/src/app/view/panels/effects.rs:4-120`（`render_effects_panel`）
  - `crates/hl-app/src/app/export/plan.rs:36-50`（`vertical_edit`）
  - `docs/highlight-editor-design.md:201-205`（縦型ショート仕様）
- **問題**:
  1. `hl-w5` で 9:16 書き出しと「両方」一括書き出しは通ったが、縦型仕上げは全面固定の `CropCenter` / `BlurFill` のみで、設計書（`highlight-editor-design.md:201-205`）にある **クリップ別の水平パン調整** や **キルフィード/ミニマップがセーフエリア外に切れる旨の軽量通知** がまだない。Valorant の 16:9 画面を中央固定クロップすると、右上のキルフィードが常に切れるため、プレイヤーによってはわずかに寄せたい・ブラー帯に逃がしたい場面がある。
  2. `panels/effects.rs` は `Effect::Impact` と Style プリセット適用しか編集できず、`EditList` と `hl-render` が既に対応済みの `TransitionEdge`（crossfade / impact 切替・長さ調整）や `SfxEvent`（bassDrop / whoosh の有無・音量）を GUI から直接調整・削除する最小コントロールがない（プリセット任せになる）。
- **改善案**: 汎用 NLE 化せず最小限にとどめ、(a) 9:16 プレビュー時のセーフエリアガイド表示＋クリップ単位の横オフセットスライダ（1 値のみ、キーフレームは不要でも実用的）、(b) 選択クリップ直後のトランジション種別（なし / crossfade / impact）と SFX ON/OFF の 2 行だけを演出パネルに追加する。

---

## 3. 総合のおすすめ順トップ 5 と理由

第 1 部（キル検出の方向性）と第 2 部（その他 10 件）を統合し、**実使用時の手戻り防止・依存関係・投資対効果**で並べた推奨着手順を示す。

| 順位 | テーマ | 該当項目 | 推奨理由 |
|---:|---|---|---|
| **1** | **hl-app の実害バグ・アイドル負荷・文書競合の一掃** | 第 2 部 #1 + #2 + #7（コンフリクト解消 & `amf_runtime_available` キャッシュ） | 工数が最も小さくリスクも低いのに、効果は即座に出る。待機中 CPU 0% 原則の回復、下書きプレビュー中の操作詰まり解消、除外 5 件目以降の復元不能修正は、次のドッグフード前に必ず片付けておくべき土台。 |
| **2** | **未配置素材からの手動キル追加 UI ＋ `KillReviewStore` 半自動ラベル蓄積** | 第 2 部 #3 ＋ 第 1 部 Phase A | キル検出のルール調整を凍結した上で「取りこぼしは手で足せる」前提を本当の意味で完成させる。同時に、日常の編集フィードバック（確認/却下/手動追加）が自動的に次段 CNN 用の高品質ラベル（ハードサンプル）として貯まり始め、第 4 位の前提条件をゼロ労力で満たす。 |
| **3** | **書き出し＆解析の 2 大速度ボトルネック解消** | 第 2 部 #4 + #5 | 実運用で最も待ち時間を生む「解析 45–53 秒/本」と「トランジション/縦型/v5 演出の書き出し（worst-case 0.47x＋毎クリップ再構築＋キャンセル不可）」を同時に詰める。MP4 3 重オープン廃止・未使用の音声ブルートフォース相関の整理・映像/音声並列化・`ClipPipeline` 再利用・`blend.rs` フェッチ削減はすべて手堅い構造改善であり、ユーザー体感の伸びが最大。 |
| **4** | **GPU ROI 1 レーン極小 CNN ＋ 下部キルバナー補助によるキル検出刷新** | 第 1 部 Phase B | 第 2 位で導線とラベル蓄積が回り、第 3 位で解析基盤（GPU ROI 抽出の高速化）が整ったタイミングで着手するのが最も効率的。22 本＋追加蓄積データと合成テレメトリ/スモーク拡張により、RX 9070 XT 上 10〜40 ms/動画で未見自キル F1 ≥ 0.95 を狙える。blind-test 合格ゲートを満たして初めて既定切替するため失敗リスクも限定できる。 |
| **5** | **リソース衛生と ClipTrim 側の足腰強化** | 第 2 部 #6 + #8 | `hl-render` の `MFStartup` 解放漏れ・波形チャンク毎リーダー生成の根絶、`alhazen-core` のメモリ削減パッチ固定化、`Ledger` の O(1) 化、`native_mux` の連続領域 I/O 結合、`HighlightPreanalysis` の状態可視化により、長時間起動や録画数百本規模での劣化を潰し、ClipTrim〜Highlight Editor 一貫の安定性を仕上げる。 |

> 補足: 第 2 部 #9（プレビュー品質復帰・60Hz・AMF/MF 品質決着）と #10（9:16 パン/セーフエリア・Transition/SFX 最小 UI）は、上記トップ 5 の後に「仕上げ・画質磨き込みフェーズ」として取り組むのが適切である。
