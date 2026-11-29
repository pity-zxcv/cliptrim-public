# キル検出の次の一手と編集工程の改善

**推奨は、既定のキル検出を据え置き、見落としを映像から拾って下書きへ戻せる確認導線を先に作ること。** 確認中の訂正は任意でローカルに記録する。修正にかかる時間が実作業で依然大きい場合に限り、小型モデルの比較試験に進む。完全に隠れた黄色枠は高解像度入力でも復元できないため、今後の録画では性能表示がフィードに重ならない設定を試す価値もある。

2026-11-30 の静的レビュー。コードは作業ブランチの `1f38da7`、w6 の結果と fixture は分岐後の `8425a33`（`master` のマージ `7a87c3c`）を参照した。両基準間で既定検出器の差分はない。製品の主経路は ClipTrim の末尾トリム・無劣化保存からハイライトの確認・編集・投稿用書き出しまで。レンダリングの判断基準は 1440p60・AMF 直結で実時間 2.5 倍。以下の工数と速度は見積もりで、ビルドや追加実測は行っていない。[設計書の状態欄](../highlight-editor-design.md) · [Phase 5 の結果](../highlight-phase5-results.md)

## 1. キル検出の進め方

### 評価で分かったこと

| 記録 | 既定経路の自キル TP / FP / FN | 自キル P / R | 判断 |
| --- | ---: | ---: | --- |
| w2・調整に使った 6 本 | 30 / 0 / 0 | 1.000 / 1.000 | 同じ素材での回帰確認に使える |
| w4・当時未使用の 6 本 | 27 / 3 / 2 | 0.900 / 0.931 | 行 F1 は 0.936。黄色枠の帰属と行の追跡で落ちる |
| w6・最後まで未使用だった 4 本 | 8 / 2 / 4 | 0.800 / 0.667 | 実験版も自キルは同じ。行は旧 37 / 8 / 3、新 37 / 9 / 3 |

w6 は w4 の 6 本も開発に取り込み、修正後のラベルで開発 12 本の自キル 60 / 0 / 0 を達成した。ラベル自体も訂正されたため、w4 の旧ラベルによる値との差は検出器だけに帰属できない。w6 の同一ラベルでの対照比較では 11-01 の誤検出が 1 件増え、採用を見送った。11-01 は同じ 1440p/240fps の録画で、長い名前と連続キルによる最大 5 行が性能表示に重なった。自キルは新旧とも 1 / 2 / 2。4 本のうち 1 本は行ゼロで、全体では `uncertain` 8 行と近傍予測が採点から外れている。少数のイベントと特定録画に結果が左右される。[v6・w2・w4 の評価](../highlight-phase5-results.md) · [評価の実装 `evaluate_killfeed`](../../crates/hl-analysis/src/eval.rs)

v6 は 480px 全画面の legacy と GPU 高解像度 ROI を、同じデコード済みフレームで切り分けた。旧来の黄色判定を ROI に載せた経路は自キルを一件も拾えず、ROI 用に黄色判定を変えた経路も全体では既定を下回った。候補行の観測、時間方向の同一行追跡、自キルの帰属を別々に評価すべき根拠になる。`AnalyzeOptions::highlight_video` と `detect_killfeed` の既定は 480px/4fps の `LegacyFullFrame`。`observe_lane`、`align_tracks`、`LaneTrack::is_own_kill` がそれぞれの比較点になる。[既定オプション](../../crates/hl-analysis/src/model.rs) · [legacy 検出と追跡](../../crates/hl-analysis/src/killfeed_legacy.rs) · [4 経路の比較ツール](../../crates/hl-analysis/examples/hl_killfeed_ablate.rs)

### Windows・RX 9070 XT・ローカル実行での比較

| 選択肢 | 期待する効果 | 必要データの目安 | 工数・リスク | 推論・処理速度の見込み |
| --- | --- | --- | --- | --- |
| 案 1・小型 CNN へ置き換え | ROI 全体から複数行の新規出現と自分の攻撃側／被害側を推定。読める弱い枠や断片化に改善余地 | まず独立した 10–20 録画から数百の異なる正負の時間窓で実験。置換判断には目安として計 30–50 録画の開発データと別の未使用 test。実数は学習曲線で判断 | 大。現行ラベルは時刻・種別中心で行位置や遮蔽を追加確認する必要。長名や連続行の例不足、HUD 変更、完全遮蔽が残る | 固定形状・少数フレームのバッチなら GPU 向き。解像度増やコピーも含め実測が必要 |
| 案 2・現行精度で区切る | 新規依存なしで他の工程に投資できる。手直し可能な用途と整合 | 追加なし | 小。11-01 型の見落としを探しに行く負担が残る | 現行どおり。v6 の参考値は 180 秒素材で 49–61 秒程度の全工程。現行版の再計測値ではない |
| **既定を維持し、確認・訂正を改善する** | 見落とし、重複、誤帰属を素材ごとに補える。普段の作業が次の比較用データにもなる | 追加なしで開始。同じ素材を 2 回の操作比較に使用。収集への参加は任意 | 小〜中。候補が多いと人の手が増える。時刻だけの同一視に注意 | リストは既存データで即時。必要箇所だけ画像／短い再生を追加 |
| 音・別位置の映像との融合 | 自キル音や中央のキル通知で、右上が隠れた区間でも確認先を提示できる | 見落としと同程度以上の背景負例を含む数十〜数百窓。武器スキン、連キル段階、ミックス、観戦の差を含める | 中。銃声・命中音だけでは帰属できず、連キルの近傍に複数行がある | 既存音解析を再利用。単独音候補の近傍だけ短い映像を追加抽出する方式なら密な再解析を避けられる |
| OCR | 読める名前の一致を追跡・帰属の補助にできる | 学習なしで試せる。日本語・記号・匿名表示を含む数十の行で辞書照合と誤読を確認 | 中。文字だけでは行の開始／消失が分からず、遮蔽や長名で不安定。利用言語・配布条件を確認 | フレームごとの全面 OCR は避け、曖昧な行から最も鮮明な画像を 1 枚選ぶ。[Windows OCR](https://learn.microsoft.com/en-us/uwp/api/windows.media.ocr.ocrengine) |
| 視覚テンプレート照合 | 固定アイコンや枠／角の形状で、色だけより安定する可能性 | 各 UI スケールと描画状態を含む数十例＋負例 | 小〜中。試作の対照に向く。アイコン更新、フェードや遮蔽で閾値の再調整が要る | ROI の限られた領域なら CPU でも軽い見込み。GPU に置く効果は計測して判断 |
| 事前学習済み視覚モデル | DINOv2 等の凍結特徴＋軽い分類器で、小型 CNN と少量データ時の性能を比較できる | 小型 CNN と同じ試験窓から開始。特徴を学習済みでも実素材で行数と帰属の目視が必要 | 中〜大。一般画像の特徴が HUD の細い枠・複数行に有効か不明。モデル容量と配布条件が増える | 1 窓あたりの計算とメモリは小型 CNN より大きくなりやすい。開発時に特徴をキャッシュして比較。[DINOv2](https://github.com/facebookresearch/dinov2) |
| ゲーム側の情報源 | 公式リプレイのキル／デス目印や試合中のブックマークを、人がラベル付けする補助に使える | 同じ試合の公式リプレイと OBS の対応点。開始オフセット、ラウンド、視点、時刻のずれを確認 | 手作業は小、統合は大。公式資料で OBS へのイベント書き出し口は確認できなかった。VAL-MATCH API はネット接続が要り、Riot は非公開の個人専用アプリを承認対象外としている | 構造化データを取得できる場合、処理自体は軽い。現条件では目視による照合が候補。[リプレイ仕様](https://playvalorant.com/en-us/news/dev/replays-everything-you-need-to-know/) · [ブックマーク](https://playvalorant.com/en-US/news/game-updates/valorant-patch-notes-13-10/) · [Riot Developer Portal](https://developer.riotgames.com/docs/valorant) |

音の融合は既に一部ある。`detect_guided_kill_sounds` は映像時刻を手がかりにテンプレートで音を探し、`add_kill_confirmation_events` は映像行から `killConfirmed` を作って近傍の音で補強する。次に検証する差分は、映像行が立たなかった時間帯を別位置の映像や独立した音候補から拾い、「要確認」へだけ追加すること。初期は自キルとして自動採用せず、確認での新規発見数と余計な閲覧数を測る。[音テンプレート](../../crates/hl-analysis/src/audio.rs) · [音・映像の結合](../../crates/hl-analysis/src/lib.rs) · [音の公開評価記録](../highlight-editor-design.md)

### 確認導線と、モデルを再検討する条件

1. **素材ごとの時刻順で確認する。** `render_analysis_panel` には低確信度の要確認帯があり、`select_kill_candidate`、`toggle_kill_audition`、`add_manual_kill_at_playhead` もある。下書きの採用／見送り理由から同じ素材・時刻の画面に移り、前後数秒の再生、行の拡大、未提案のキル追加、断片の統合を行って下書きに戻る。候補間をショートカットで移動し、連続キルは近い時刻でも個別行として扱う。操作後は下書きを再生成し、改めてプレビューしてから採用する。dogfood 2 で追加済みの素材名とスクロールは利用する。[解析パネル](../../crates/hl-app/src/app/view/panels/analysis.rs) · [確認操作](../../crates/hl-app/src/app/analysis/ops.rs) · [下書きと採用](../../crates/hl-app/src/app/analysis/draft.rs) · [Dogfood 2](../highlight-dogfood-2.md)
2. **日常の訂正と独立評価用のラベルを扱う。** 日常側は明示操作で、録画実体（パス・サイズ・更新時刻）、PTS または時刻窓、行位置、種別、初出／遮蔽／曖昧さ、検出器版を保存する。未確認行の一括採用を教師データに流用すると検出器の癖を再生産するため、代表録画には人が全時間を見る。提示候補の修正、意図的なハード負例、行ゼロ録画を開発に含める。22 本は依頼時点の総数として扱い、w6 の named set で確認できたのは 6＋6＋4 本。追加分の媒体、由来、重複、採点条件は実験前に台帳で確認する。同一試合や重複 OBS リプレイは同じ分割へ入れ、過去に結果を見た w4/w6 は回帰用にする。次の test は未使用の試合／日付で固定し、候補を見ずに目視ラベルを作る。録画、名前が写る画像、ラベル作業の証跡はローカルに置く。[評価セット定義](../../crates/hl-analysis/tests/fixtures/killfeed-eval-sets.json) · [セット評価](../../crates/hl-analysis/examples/hl_killfeed_eval_set.rs)
3. **確認時間が依然ボトルネックなら小型 CNN をオフラインで比較する。** まず高解像度 ROI の短い窓で、行の出現候補と自キル／自デス／その他／遮蔽を推定し、同じ時間窓で単純なテンプレートおよび旧版と比較する。固定位置の「既存行の自キル分類」だけでは行消失や断片化を救えないため、その切り分け値も取りつつ、ROI 全体の複数行候補からイベント列まで評価する。公式スコアは ±0.5 秒と確定ラベルを維持し、補助として時刻誤差、近接行の分離・重複数、遮蔽別結果、誤候補／録画、確認・訂正時間を出す。少数例なので録画別 TP/FP/FN を公開し、同条件で行の質を落とさず自キル再現率と確認時間が改善した場合にだけ既定変更を検討する。見落とし補完候補を試す段階でも確認ゲートを通す。[`evaluate_killfeed` と `match_metric`](../../crates/hl-analysis/src/eval.rs)

### GPU 実験の進め方

モデルは固定形状の小さい ONNX（例として横長 ROI の短いフレーム列）から始め、RX 9070 XT を指定した ONNX Runtime + DirectML と ORT CPU を同じ入出力で計測する。DirectML EP は保守モード。長期配布では Windows ML の AMD 向け EP も候補になるが、Windows・ドライバー・実機対応とオフライン配布を確認してから選ぶ。初回のセッション生成、対応しない演算の CPU への割当、FP32/FP16 の精度差、ランタイム容量も測る。配布する場合はモデルとランタイムを版管理し、推論初期化やモデル読込に失敗したら既定検出へ戻す。録画や切り出し画像の送信は要らない。[ORT DirectML](https://onnxruntime.ai/docs/execution-providers/DirectML-ExecutionProvider.html) · [Windows ML の EP](https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/accelerate-ai-models) · [配布](https://learn.microsoft.com/en-us/windows/ai/new-windows-ml/distributing-your-app)

`AnalysisScaler::scale_frames` には既に D3D11 の ROI 生成があるが、現状の `read_output_plane` は CPU に読み戻す。DirectML は D3D12 を使うため、最初の試作では既存の小さな ROI をバッチで渡す。CPU と GPU で、デコード、ROI/readback、前処理・転送、推論、追跡を分けて測る。4fps なら 180 秒で約 720 窓なので、**推論と転送の合計 5 秒以内（平均約 7 ms/窓）**を試験時の仮予算に置く。初回／温存時、180 秒全工程の wall time、GPU の compute と video decode、VRAM、プレビューとの競合を取る。重い区間を特定した後でのみ、同一アダプターでの GPU 間転送の設計を検討する。v6 の疎抽出（4 点 0.855 秒、密な 4fps 46.629 秒）は候補の確認に使える一方、全時間から候補を発見する処理の高速化を表す値ではない。[ROI と readback](../../crates/hl-analysis/src/scaler.rs) · [疎／密抽出 `plan_extraction_segments`](../../crates/hl-analysis/src/video.rs) · [v6 実測](../highlight-phase5-results.md)

## 2. 検出器以外の改善（優先度順）

先行レビューの 4fps 統一、ROI 実験、拍合わせ付き自動下書き、演出 v5、MCP の区間プロキシへの遷移反映、同一 Edit の 2 形式書き出しは現状を出発点にした。v5 当初の「再生時に overlap を簡易表示」は w1 で実合成済み。dogfood 2 の「実行中も書き出しボタンを押せる」は w5 で対応済み。以下は残る操作と故障条件に絞る。[第 1 レビュー](codex-improvement-review.md) · [第 2 レビュー](codex-astra-review.md) · [Gemini レビュー](gemini-neon-review.md) · [Dogfood 1](../highlight-dogfood.md) · [Dogfood 2](../highlight-dogfood-2.md) · [v5 と w1](../highlight-v5-results.md)

1. **下書きの採用を、今の編集と確認した下書きに結び付ける（中）。** `preview_auto_draft` は再生要求を出し、`handle_work_event` は `PlaybackRingReady` 受信時に画像が得られたかと独立に `previewed = true` を立てる。採用側の `adopt_auto_draft` が見るのはフラグだけで、モデル側は EditList 全体を差し替える。下書き作成・再生を同一の編集世代と下書き ID に結び、プロジェクトを開く操作や採用に影響する編集で無効化する。確認は全候補を対象にし、フレーム取得失敗、途中停止、BGM 変更、別プロジェクトへの移動で旧下書きの採用が開かないことを試す。これは先行レビューの未保存プロンプトとは別の採用経路。MCP の `draft_edit` にある `previewToken` が元編集の変更を検出する考え方は参考になる。[GUI 下書き](../../crates/hl-app/src/app/analysis/draft.rs) · [再生イベント](../../crates/hl-app/src/app/runtime/events.rs) · [編集中の EditList 置換](../../crates/hl-app/src/model/draft.rs) · [プロジェクトを開く `open_editlist`](../../crates/hl-app/src/app/project/dialogs.rs) · [MCP `draft_edit`](../../crates/hl-mcp/src/lib.rs)

2. **2 形式書き出しの片方だけ失敗したときに、成功分と再試行先を示す（小〜中）。** `start_export` は成功した `RenderReport` をためるが、後続の失敗で結果を `Err` に畳む。`handle_work_event` は全体の失敗文だけを出すため、先に確定したファイルの場所が通知から消える。形式別に完了パスと失敗理由を返し、失敗分だけを既存 preflight 経由で再試行する。1 本目の確定後に 2 本目の出力先が占有される試験で、確定済み MP4 を維持し、同名上書きを防いだまま残りを出せることを確認する。[書き出し `start_export`](../../crates/hl-app/src/app/export/ops.rs) · [完了表示 `handle_work_event`](../../crates/hl-app/src/app/runtime/events.rs) · [形式別出力 `plan_export_jobs`](../../crates/hl-app/src/app/export/plan.rs)

3. **前景操作の間はハイライトの解析を譲らせる（中）。** GUI の `prioritize_analysis_path` は待ち行列を並べ替え、実行中の別素材は `spawn_analysis_worker` の完了まで解析枠を占有する。ClipTrim 側の `set_confirmation_playback_active` と `run` には取消・再キューの実例がある。GUI でも選択素材の確認と再生を優先し、低優先仕事は待機または取消に回す。頻繁な選択変更でフル再解析を繰り返さないよう、前景が落ち着くまで再始動を待つ。素材を入れ替えた際は旧ジョブの結果を適用しない。dogfood 2 の 4 素材を使い、解析の総時間、選択から初回表示の p95、再生中の取りこぼし、取消によるやり直し秒数を確認する。[GUI 解析キュー](../../crates/hl-app/src/app/analysis/ops.rs) · [ClipTrim の取消・再キュー](../../crates/cliptrim-app/src/real/preanalysis.rs) · [Dogfood 2 の cold/warm](../highlight-dogfood-2.md)

4. **実素材で残る描画コストを測ってから、ラジアル＋色収差のサンプリングを絞る（中）。** v5/w1 は overlap 外の bypass とラジアル単独の 9→3 サンプル化を実装した。`sample_post_effects_rgb` の同時適用分岐には各ラジアル位置で RGB の別サンプルが残る。GPU が空いた時間に `render_serial_inner` を使用する 1440p240→60 の実 Edit で同条件を交互に測り、サンプル共有や GPU 上の同一タップ統合を試す。実時間比と GPU 時間を採り、端、強いシェイク、暗部、遷移中央のフレームを照合する。共有 GPU で逆転した過去の値から改善幅を推定せず、最終書き出しで時間方向の品質を維持する。[シェーダー](../../crates/hl-render/src/blend.rs) · [直列描画](../../crates/hl-render/src/render.rs) · [v5 の実測と制約](../highlight-v5-results.md)

5. **ClipTrim の事前解析とハイライトの同時 cache miss を合流する（中〜大、重複を観測してから）。** `PreanalysisRunner::production` は ClipTrim 保存後に共有キャッシュを使う。`analyze_cached_with_cancel_and_progress` は既存ファイルを読んでからデコードと書込に進むので、同一実体と設定で同時に miss すると、各プロセスが同じ解析を実行できる。実体・解析オプション単位で処理を合流し、前景側が待つ場合は進捗を示す。一方だけの取消で残る利用者を巻き込まず、所有側が消えたら待機側が再試行できる形にする。解析途中に素材が変われば旧実体キーの結果を前景へ渡さない。事前解析の失敗や待機は編集・保存の可否に影響させない。ClipTrim で保存した直後に同じ出力を GUI／MCP で開き、実際のデコード回数を数える。既定設定の統一と証拠画像の補完は実装済み。[事前解析を登録する `finish_export`](../../crates/cliptrim-app/src/real/save.rs) · [事前解析 runner](../../crates/cliptrim-app/src/real/preanalysis.rs) · [キーとキャッシュ読み書き](../../crates/hl-analysis/src/cache.rs)

6. **縦型を確定する前に、自キルの HUD が映る構図を確認する（小で開始）。** `FrameCompositor::composite` の `sample_cover_sharp` は中央を切り出す。横長素材の右上キルフィードは中心クロップの外になりやすく、`sample_layer` の `fitOverBlur` なら元の全幅を表示できる。出力形式選択からキル時刻の代表フレームを同じ compositor で出し、中央クロップと全幅のどちらが意図に合うかを確かめられるようにする。被写体追尾や汎用レイアウトを追加する前に、縦型の選び直しと二重出力の回数で価値を測る。[compositor](../../crates/hl-render/src/composite.rs) · [形式選択 `set_pending_export_format`](../../crates/hl-app/src/app/export/ops.rs) · [縦型のモード](../highlight-v5-results.md)

7. **ClipTrim 学習の実用差を、未来の録画に対する修正量で測る（小、データ待ち）。** `cliptrim learn eval` の `eval` は学習例と特徴を突き合わせ、末尾 30／60 秒と比較できる。先行レビューの候補を再評価し、これに通常入口の `SuggestionService::suggest` と利用者の最終保存範囲の前向き比較を足す。確認開始前の予測と、通常の確認後に保存した単一範囲の開始点を記録し、試合／日付をまたぐ評価で開始点の絶対差、安全境界への吸着後の手直し秒数、修正なし率を比較する。録画実体キーで紐付け、除外・複数範囲は学習に使わない。機能の採否は保存フローを変えずに判断できる。[Rust CLI `eval`](../../crates/cliptrim-cli/src/learn.rs) · [通常の提案 `suggest`](../../crates/cliptrim-learn/src/suggestion.rs) · [保存例 `record_example`](../../crates/cliptrim-learn/src/recorder.rs)

## 3. 総合おすすめ順

| 順位 | 取り組み | この順にする理由 |
| ---: | --- | --- |
| 1 | 下書き採用を編集世代と確認結果に結び付ける（§2-1） | 確認より後に編集を差し替え得る。候補が増える前に採用ゲートを固める |
| 2 | 既定検出を維持し、素材ごとの確認・訂正を短くする（§1） | 未使用録画の見落としに今の素材から対処できる。同じ操作でモデル比較に必要な訂正例も集められる |
| 3 | 2 形式書き出しで成功分を表示し、失敗分だけ再試行する（§2-2） | 完了したレンダーを探したり繰り返したりする手間を小さい変更で減らせる |
| 4 | 前景に解析を譲らせる（§2-3） | 秒単位の UI 操作と数十秒の cold 解析が競合する。まず実作業の待ち時間で効果を確かめる |
| 5 | 複合エフェクトの描画を計測し、残る GPU コストを削る（§2-4） | 基準を下回った実 Edit があり、速度改善が投稿用の全出力に効く。再計測で支配項目を確認してから触れる |
