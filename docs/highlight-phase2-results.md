# ハイライトエディタ Phase 2 結果（2026-11-27）

Phase 2 として、GPUI / Frost テーマの GUI crate `crates/hl-app` を実装した。EditList JSON を唯一の正として開く・編集する・原子的に保存し、タイムライン、波形、速度グラフ、合成プレビュー、非同期書き出しを 1 画面に置いた。対象機材は Phase 0/1 と同じ RX 9070 XT / Ryzen 9 9900X。

追記: Phase 1b（音声トラック・impact 演出・LUT）の master をこのブランチへ merge 済み。GUI はこれらのフィールドを開いた EditList から落とさず、書き出しと停止時プレビューは Phase 1b の renderer 経路を使う。ただし GUI から BGM/impact/LUT を新規編集する画面はまだ無い。

## 実装済み

### EditList 編集モデル（GPUI 非依存）

`crates/hl-app/src/model.rs` に画面へ依存しない編集モデルを置いた。

- EditList JSON の新規作成・開く・保存。保存は一時ファイルへ書いてから rename する
- 素材の追加（同じパスの二重追加を避ける）とクリップ追加
- クリップ削除・並べ替え・出力タイムライン秒での端トリム・再生位置での分割
- timeMap キーフレームの追加・移動・削除・ease 変更
- EditList 全体スナップショットによる undo/redo
- 再生位置、ズーム、スクロール範囲のクランプ
- 実効 fps（素材 fps × 速度）と、出力 fps の半分未満かの判定

GUI から EditList の内部へ直接触れず、編集はこのモデル経由に限定した。バックグラウンドワーカーへ渡すときも JSON スナップショットを経由する。

### GUI（`crates/hl-app`、GPUI / Frost）

- 素材ビン: フォルダーから新しい順に mp4 を読み、`cliptrim-media` / `hl-render` の MP4 読み取りで fps・解像度・尺を表示。クリップをタイムラインへ追加できる
- タイムライン: 連結クリップ、選択、端ドラッグのトリム、分割、左右ボタンとドラッグによる並べ替え、削除、ズーム、スクロール、再生位置
- 波形: ClipTrim と同じ symphonia 波形をクリップごとのソース範囲へ写す。timeMap があるクリップでは出力位置→ソース消費時間の写像を通して波形位置を合わせる
- オンセット/マーカー層: スキーマにマーカー型が無いため表示枠だけ
- 速度グラフ: 選択クリップの timeMap を対数目盛の折れ線で表示。キーフレーム追加・ドラッグ移動・削除・5 種類の ease 変更ができる
- 実効 fps: 再生位置の値を常時表示し、出力 fps の半分未満では「低い」を付ける。グラフでは閾値より下の速度帯を赤面で示す
- キーボード: Space 再生/停止、S 分割、Delete 削除、Ctrl+S 保存、Ctrl+Z / Ctrl+Y undo/redo、左右矢印 1 フレーム移動、+/- ズーム、0 全体表示
- 書き出し: `hl-render` をバックグラウンドスレッドで呼び、進捗バーと百分率を出す。UI スレッドは止めない。失敗/完了はステータス文字で示す
- 待機中は `request_animation_frame` を回さない。再生中だけ毎フレーム描画し、停止時は編集・シーク・裏仕事完了通知で再描画する

### プレビュー

停止時は `hl-render::render_preview_frame` をバックグラウンドで呼び、現在クリップの現在出力フレームだけを本物のパイプライン（デコード → temporal synthesis → Video Processor）で合成して表示する。GPUI の公開画像 API は外部 D3D11 テクスチャを受け取れないため、1 フレームだけ NV12 を CPU へ読み戻して BGRA の `RenderImage` にする。プレビュー画質を本番パイプラインと一致させることを優先し、テクスチャ共有は採用しなかった。

再生中は要件どおり簡易版で、alhazen が元素材を復号した最新フレームを GPUI へ描く。timeMap の速度を alhazen の再生速度へ随時反映するが、フレームブレンドや正確な合成結果の連続再生ではない。停止すれば合成プレビューへ戻る。

### `hl-render` への追加（既存型の破壊的変更なし）

GUI のために次を追加した。既存の `hl-editlist` 型は変更していない。

- `render_editlist_with_progress`: 出力フレーム完了数/予定総数を通知するコールバック付き書き出し。従来の `render_editlist` はこれへ委譲するだけ
- `render_preview_frame`: 1 フレーム合成プレビュー。Phase 1b との merge 後は clip/project LUT と impact transform も同じ renderer 経路で適用する
- `ClipFrameStream::slots_releasing`: ランダムアクセス気味のプレビューで、目的フレームより前の atlas slot をデコードしながら解放する

この最後の追加で、長 GOP 素材の後ろの時間を合成すると 64 slot のキャッシュが埋まり「decoder ran too far ahead」になった初期不具合を直した。GUI 実行では停止フレームの合成が実素材で表示されることを確認した。

Phase 1b merge では、master 側の音声フィーダ・LUT/impact 合成と GUI 側の進捗通知・プレビュー API が競合した。`render_clip` では 1 フレーム書き出しごとに進捗通知と音声書き出しの両方を行い、期待フレーム数は master 側の `clip_output_frame_count` 計算を共用する形へ統合した。

## 証拠

### rust-check

`powershell -File tools/rust-check.ps1` 成功。警告 0、clippy `-D warnings`、fmt、deslop、全テスト成功。

- ワークスペース全体（Phase 1b merge・preview 確認試験追加後）: 84 スイート、**843 passed / 0 failed / 1 ignored**（ignored は既存のベンチ用試験）
  - merge 前の Phase 2 単体では 81 スイート、824 passed / 0 failed / 1 ignored だった
- `hl-app`: 11 件（モデル 7 件 + テーマ 4 件）
  - クリップ追加と validation
  - timeMap 付き端トリムが出力秒として効くこと
  - 先頭トリムでソース終端を保つこと
  - 分割でソース尺と境界速度が連続すること
  - 並べ替え・削除・undo/redo
  - 速度キーの追加/移動/ease/削除/undo
  - JSON 保存・再読込
- `hl-render/tests/render_preview.rs`: 2 件。GUI が使う `render_preview_frame` で、clip LUT・project LUT が BGRA preview の色へ効くこと、impact punch が landmark の位置を動かすことを合成素材で確認した

rust-check 末尾:

```text
   Doc-tests hl_app

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests hl_editlist

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests hl_render

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s


OK: build / clippy / fmt / deslop / test all passed
```

### 実アプリ実行

読み取り専用の `D:\obs\sample-15.mp4`（HEVC 2560x1440 240fps）を使い、デモ EditList（等速クリップ、速度が 1.0x → 0.1x → 1.0x へ落ちて戻るクリップ、等速クリップ）を起動時に生成した。

スクリーンショット（Windows.Graphics.Capture、フォーカスを奪わない wincap）:

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase2\timeline.png` — タイムライン・クリップ・波形
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase2\speed-graph.png` — 速度グラフ、キーフレーム、実効 24.0fps の「低い」表示、低速帯の警告色
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase2\preview.png` — 停止時の hl-render 合成プレビュー
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase2\exporting.png` — 書き出し中 57% の進捗表示

書き出し検証用の成果物:

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase2\export-demo.mp4`（約 25.6 MB、GUI からの非同期書き出しが完了したもの）

### 待機 CPU

書き出し完了後の待機状態で 5 秒間測定:

- CPU 時間増分: 0.000 秒
- 論理プロセッサ: 24
- 平均待機 CPU: **0.000%**

停止時に毎フレーム再描画しない方針は少なくともこの測定では成立している。

## 未実装・制限（正直な一覧）

- BGM トラックの追加・削除・配置編集とその波形表示は GUI 未実装。Phase 1b のスキーマ/renderer は merge 済みで、既存の `audioTracks` は開いて保存しても落ちないが、画面からは編集できない
- オンセット/マーカー層は表示枠だけ。スキーマにマーカー型が無く、追加・削除・±1 フレーム移動はできない
- 再生中プレビューは元素材を流す簡易版。timeMap の速度は反映するが、フレームブレンド済みの正確な連続プレビューではない。停止時だけ本物の合成結果を表示する
- クリップ先頭トリムは timeMap の時間原点をずらす表現がスキーマに無いため、先頭速度による近似。等速・浅いカーブでは正確だが、先頭近傍に急な速度変化があると厳密なソース位置ではない
- 素材ビンはフォルダー走査（新しい順 12 件）中心。個別ファイル追加ダイアログは無い
- タイムラインのドラッグ並べ替えは 1 クリップずつの入れ替え。確実な操作として左右ボタンも置いた
- ルーラーは目盛り線中心で、時間数字の表示はまだ少ない
- マウスホイール横スクロールは横/Shift ホイール、縦ホイールはズーム。トラックパッド細部の扱いは未検証
- 出力設定（解像度・fps・bitrate）の GUI 編集は無い。EditList の値を使う
- LUT・impact effects・`audioPolicy=keep` の編集 UI は無い。既存の値は EditList 内に残り、書き出しと停止時プレビューでは renderer が適用する。impact の `at` は clip-local なので、GUI でクリップを分割したとき後半側の演出時刻を自動で引き直す調整はまだ無い

## 次へ

Phase 2 の画面骨格と編集モデルは成立し、Phase 1b の音声・impact・LUT renderer とも統合できた。次は BGM/音声トラック、マーカー、impact/LUT の編集 UI を同じモデル層へ足すこと。プレビューのランダムアクセスは 1 フレーム合成で実用確認できたが、長 GOP 素材では初回デコード待ちが残るため、先読みキャッシュまたはプロキシは引き続き必要。

## Phase 2b: 音声・マーカー・演出・LUT・出力設定 GUI（2026-11-27）

### 実装

- `EditorModel` に GPUI 非依存の編集操作を追加した。音声床の追加/削除/移動/両端トリム/音量/フェード/ダッキング、マーカーの追加/複数選択/一括移動/±1 フレーム移動/種類変更/削除、impact の追加/移動/強さ変更/削除、clip/project LUT、出力設定はすべて undo/redo 対象で単体試験できる
- EditList には additive な変更だけを足した。root `markers[]`（`id`/`at`/`kind`/`weight`）と `audioTracks[].duration`（省略時は従来どおり）を追加し、schema version は 1 のまま。`docs/highlight-editlist.schema.json` も再生成した
- `hl-render` の音楽床ミックスは `audioTracks[].duration` を実効終端に使い、フェードアウトもその終端へ合わせる。映像・演出・LUT パイプラインへの変更は無い
- タイムラインに音声床 lane（波形・ducking 帯・trim ハンドル）と marker lane（オンセット候補・確定マーカー）を追加した。impact はクリップ内に黄色い菱形で表示する
- 右側 panel を音声・マーカー・演出・設定へ分けた。音声床の数値編集、マーカーずれの ms と色分け、impact 密度（10 秒あたり）、clip/project LUT 選択と強さ、解像度/fps/bitrate/HW/SW/audioPolicy を編集できる
- 素材ビンへ個別ファイルを追加できる。音声床もファイル dialog から追加し、probe で正確な尺・波形・オンセット候補をバックグラウンド取得する。probe 失敗は編集を止めない
- クリップ分割では impact の `at` を分割後の clip-local 時刻へ引き直す。後半へ移る演出は後半クリップへ移す

### rust-check

`powershell -File tools/rust-check.ps1` 成功。警告 0、clippy `-D warnings`、fmt、deslop、全テスト成功。

- ワークスペース全体: 84 スイート、**849 passed / 0 failed / 1 ignored**
- `hl-app`: 15 件（モデル 11 件 + テーマ 4 件）
  - 既存のクリップ・timeMap・undo・保存試験に加え、音声床/ダッキング、マーカー一括移動と色分け、impact と分割時の引き直し、LUT/出力設定を試験した
- `hl-render/tests/render_audio.rs`: 4 件。`music_track_duration_trims_the_effective_end` で 0.4 秒にトリムした音楽床が 0.4 秒後に止まり、0.5〜0.9 秒が無音になることを確認した

rust-check 末尾:

```text
   Doc-tests cliptrim_app

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests cliptrim_core

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests cliptrim_learn

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests cliptrim_media

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests cliptrim_pipeline

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests cliptrim_storage

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests hl_app

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests hl_editlist

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests hl_render

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s


OK: build / clippy / fmt / deslop / test all passed
```

### 実アプリ実行と証拠

読み取り専用の `D:\obs\sample-15.mp4` と、同梱した合成 WAV 音楽床を使う `phase2b-demo.json` を起動時に生成した。スクリーンショットはフォーカスを奪わない Windows.Graphics.Capture で採取した。

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase2b\audio.png` — 音声床 lane、BGM 波形、ducking 帯、音量・フェード・ダッキング編集
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase2b\markers.png` — marker lane、オンセット候補、複数選択 UI、ずれ `+209.1ms` の赤表示
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase2b\effects.png` — impact 編集、punch/shake/flash/intensity、密度表示、タイムライン上の impact マーカー
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase2b\settings.png` — clip/project LUT 選択と強さ、解像度・fps・bitrate・HW/SW・音声ポリシー
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase2b\preview-impact-lut.png` — 停止プレビュー 1.050 秒。impact の punch で minimap と HUD が画面端から欠けるほど拡大され、clip/project LUT の暖色が停止フレームへ反映されていることを目視確認した

待機 CPU は停止状態で 5 秒間測定し、CPU 時間増分 0.000 秒、論理プロセッサ 24、平均 **0.000%** だった。

### 残る制限

- オンセット候補は音声床 waveform peak からの簡易抽出で、Phase 3 側の本格 beat/onset 解析ではない
- 再生中プレビューは引き続き簡易版。停止時だけ LUT/impact を含む本物の合成フレームを表示する
- 音声床のトリムは編集精度として frame 単位ではなく秒スライダ/ドラッグ中心。waveform は表示用の 1200 bucket へ間引く
- 出力設定 UI は 1080p/1440p、30/60/120fps、12/24/48/80Mbps の選択式。schema validation は fps 24〜240 を許す
- マーカーずれの色分け基準は 60fps 換算の frame 幅を使う。出力 fps を変えても比較用の候補間隔は簡易 onset 抽出依存である


## 2026-11-27 再生中合成プレビュー

### 実装

再生中プレビューを alhazen の元素材再生から、`hl-render` と同じ合成パイプラインを使う専用経路へ置き換えた。`TimelinePreviewRenderer` は出力時刻ごとに timeMap・windowed frame synthesis・impact effect・clip/project LUT を評価し、D3D11 上で FP16 に合成する。GPUI の公開画像 API は CPU 画像ベースで、DirectX 共有テクスチャや内部 atlas をアプリ側から差し込む口がないため、再生表示だけは GPU 上で小さい BGRA に変換して staging texture から読み戻す。書き出し用 NV12 パイプラインは従来どおり D3D11 テクスチャのままである。

再生ワーカーは出力時刻基準で進行し、遅れたら圧縮フレームだけを読み進めて合成を飛ばす。decoder は source ごとに保持し、clip 境界では別 keyframe からの preroll を short-lived decoder に任せる。品質は `フル`（出力解像度、プレビュー負荷軽減のため最大 64 taps）と `1/2`（半解像度、最大 3 taps）を切り替えられる。これは再生プレビューだけの制限で、最終書き出しは 64 tap 超過を部分和 pass に分割する。`先読み` は 1/2 で最大 4 フレーム、フルで最大 3 フレームの小さい先読み窓を有効/無効化する。UI には 2 秒窓の実効 fps と累計ドロップ数を表示する。再生イベント到着時だけ再描画し、停止・待機中の連続 animation frame は行わない。

音声は CPAL 出力で、書き出しと同じ出力時刻のミックス規則を使う。timeMap の瞬時速度が 1.0 の範囲だけゲーム音を出し、速度変更区間は無音、音楽床はフェードと ducking を反映する。2026-11-30 追記以降はゲーム音/音楽床とも必要範囲だけを decode し、音声ミックスは video decoder 初期化と並行して始める。同期は CPAL playback timestamp から数値化できる。

### 自動試験

- `playback_preview_sequences_frames_and_applies_luts` — 出力順、skip、半解像度、clip LUT
- `playback_preview_windowed_slow_motion_differs_from_nearest_neighbor` — windowed synthesis が nearest neighbor と異なること
- `playback_preview_applies_impact_effects` — punch impact が再生合成へ乗ること
- `playback_preview_full_quality_matches_still_preview` — フル品質再生が静止プレビューと画質一致すること

`powershell -File tools/rust-check.ps1` は `CARGO_TARGET_DIR` 未設定で実行した。最終結果: build / clippy / fmt / deslop / test all passed、テスト **879 passed / 0 failed**。

### 実測

対象は読み取り専用 `D:/obs/sample-15.mp4`（2560x1440, 240fps）を使う 18 秒・1080p60 タイムライン。0.5x 区間、impact、clip/project LUT、音楽床、ducking を含む。実アプリ測定は `playback-composite/measure-playback.ps1` で 0.5 秒から約 14.5 秒まで行い、1/2 品質・先読みありで測った。

- CPU 時間増分 1.625 秒 / wall 7.231 秒 / 24 論理プロセッサ = 平均 **0.936%**（全コア合計利用率。約 0.22 コア）
- GPU utilization 平均 **14.60%** / 最大 **15.34%**
- GPU video engine 平均 **12.68%** / 最大 **13.20%**
- GPU 3D engine 平均 **1.92%** / 最大 **2.14%**
- 表示上の実効 fps 標本平均 **55.46fps**、終了時 **60.005fps**
- 累計ドロップ **81 frame**。開始直後と 6〜8 秒付近で瞬間低下があり、その後はおおむね 58〜60fps に戻った

UI/音声/schedule を外した `playback_bench` では、同じ 600 frame を連続合成して fast **268.67fps**（3.72ms/frame）、full **173.92fps**（5.75ms/frame）だった。合成器自体は 60fps を上回るため、実アプリ側の瞬間低下は主に再生 schedule・clip 切替・音声準備・UI 更新との直列化側に残っている。

したがって 1/2 品質では定常区間を 60fps へ追従できる一方、全時間完全な 60fps ではなかった。ドロップの集中箇所は decoder/preroll・音声ミックス準備・readback の直列依存が残る箇所と考えられるが、CPU/GPU 全体は飽和していない。完全な因果関係は未切り分けである。

### 実アプリ証拠

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\playback-composite\playback-slow.png` — 0.5x 区間の再生中。`合成再生` と実効 fps/ドロップ表示を含む
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\playback-composite\playback-effect.png` — impact 適用中の再生中
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\playback-composite\final2.mid.png` — 最終ビルドでの再生中。速度 1.0 区間で `58.0 fps・落 81`、画質 1/2・先読みありの UI を確認できる
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\playback-composite\final2.stats.csv` / `final2.stdout.txt` / `final2.stderr.txt` — 上記測定の生データ
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\playback-composite\rust-check-final.log` — 最終 rust-check ログ


## 2026-11-30 音声 ranged decode と同期計測

### 実装

`hl-render` の音声読み込みを range decode へ変えた。Media Foundation source reader は必要位置の 4 AAC access unit（約 85ms）前へ seek し、AAC overlap-add と seek rounding のための decoder context を読み捨てて、要求した `[start,end)` だけを返す。`prepare_audio` は game audio の clip source range と music bed の実効 output duration だけを canonical path 単位で union し、同じファイルを game/music 両方で使う場合でも重複 decode しない。長尺 source の未使用部を 0 詰めで持たないよう、PCM は absolute source frame offset 付きの sparse segment として保持する。書き出しと再生プレビューは同じ `prepare_audio` を使う。

再生ワーカーでは音声ミックス用スレッドを video decoder/shader 初期化より先に開始し、長尺音声 decode と video 側 startup を並行させる。video 側の最初の frame 準備が終わった時点で音声ミックスを待ち、CPAL stream を output timeline の開始位置で作る。最初の `OutputStreamTimestamp::playback` が示す device 再生予定時刻まで待ってから video clock を始めるため、音声ミックスや device queue の遅れは「再生後の無音」ではなく、測定できる startup latency になる。音声位置は最初の playback timestamp を anchor にして連続 stream として外挿する。WASAPI の buffer padding 変化を逐次 buffer へ適用すると、実際には連続している再生位置が callback 周期で前後に跳ぶためである。

video frame 側も、合成中に output clock が次 frame へ進んでしまったものは遅れて表示せず drop し、decoder を compressed input のまま追いつかせる。playback preview の decode cache は必要 frame へ届いた時点で decoder からの pull を止め、古い frame は time window の外で随時解放する。これにより fast quality の 16 slot cacheへ hardware decoder の出力 burst を無条件に溜め込まないようにした。

同期ログは opt-inで、`elapsed_seconds, video_position, audio_position, diff_seconds, diff_output_frames` を CSV に書く。`video_position` は出力した frame の output timeline 位置、`audio_position` は CPAL playback timestamp を anchor にした device 再生位置である。meta JSON には playback worker 開始から最初の frame 出力までの `playback_start_seconds`、video priming 後に音声 mix を待った `audio_mix_wait_seconds`、CPAL stream 開始から最初の audible sample までの `audio_device_start_seconds`、音声位置が video clock 開始からずれた `audio_startup_seconds`、最大ずれを書く。

### 測定

対象は読み取り専用 `D:/obs/sample-15.mp4`（約 179.8s、AAC 48kHz）を使い、2 箇所 2 秒ずつだけを使う既存の 10 秒 playback demo EditList。`audio_prepare_bench` で timeline 構築時間を測った。

- ranged decode 前: 5 回で **0.820〜0.879s**
- ranged decode 後（hot cache）: 8 回で **0.113〜0.124s**（中央値はおおよそ 7 倍高速）
- cold 側の最初の実行でも **0.098s** の標本があったが、OS cache/並行 build の影響が大きいので代表値は hot 系列を使う

ranged decode と全 decode の一致は合成 440Hz AAC で cross-correlation と PCM 差分を確認した。実測ログは `%LOCALAPPDATA%/ClipTrim-dev-artifacts/audio-range/before-prepare.txt`、`after-prepare-hot.txt` にある。

同期測定は `cargo run -p hl-app --example measure_preview_av_sync` が生成する 4 秒・60fps・440Hz の deterministic synthetic AV clip で行い、再生品質は GUI 初期値と同じ fast（1/2 解像度、最大 3 taps）を使った。修正前の非同期開始では `%LOCALAPPDATA%/ClipTrim-dev-artifacts/preview-av-sync/run-9888/` で audio position 2.498s から始まり、video との差は **0.275〜0.292s（最大 17.526 output frames）**、63 sample しか取れなかった。修正後の `%LOCALAPPDATA%/ClipTrim-dev-artifacts/preview-av-sync/run-16012/` では次の値だった。

- `samples`: **240/240**
- `max_abs_diff_output_frames`: **0.576**（±1 frame 以内）
- diff 平均 **-0.192 frame**、中央値 **-0.171 frame**（負は audio がわずかに先行）
- diff は **-0.0096〜-0.0014s**、frame 出力時刻の補正前 `elapsed - video` は中央値 1.49ms・最大 8.25ms
- `audio_startup_seconds`: **0.000010s**（video clock 開始時点で音声も開始）
- `playback_start_seconds`: **0.449538s**、うち `audio_mix_wait_seconds` は **0.000006s**、CPAL stream/device priming は **0.058744s**
- 同じ修正版を並行 build 中に実行した run-30316 では `playback_start_seconds` が 5.241s まで悪化したが、同期自体は **最大 0.523 frame** のままだった。startup 絶対時間はマシン負荷に強く依存する

この測定は playback worker が GPUI へ frame を渡す時刻と CPAL が予測する device playback position の比較である。GPUI present queue や scanout の遅延は含まない。一方、遅れて合成された frame を表示せず drop する制御そのものは実装済みで、測定でも全 frame が音声に対して 1 frame 以内へ収まった。

### 残作業

- 波形表示用の全長 decode は波形の用途上残っている。再生・書き出しの audio timeline は ranged decode になった
- clip 境界前から並行 preroll し、境界付近の残りドロップを減らす
- GPUI が外部 D3D11 共有テクスチャを受けられる拡張を用意できれば、BGRA readback をなくす
- GPUI present queue / scanout を含む end-to-end sync は未測定。外部 D3D11 共有テクスチャを受けられる拡張を用意できれば、BGRA readback と表示経路の遅延も測り直す

## 2026-11-30 プレビュー仕上げ: 波形・clip 境界・present 同期

### 実装

波形は全長 1200 bucket decode をやめ、5ms bucket・2 秒 chunk の sparse cache にした。見えている output 範囲（前後 25%）を source time へ逆写像し、必要な chunk だけを最大 2 本の裏スレッドで ranged decode する。音楽床も同じ cache を使い、簡易 onset fallback は読み込み済み bucket だけから作る。音声のみのファイル duration は Media Foundation presentation descriptor から decode なしで読む。

clip 境界では、現在 clip の残り 1 秒で次 clip の decoder/frame store/blender/converter を専用スレッドに作らせ、最初の 12 入力 frame まで compressed decode を進める。D3D11 device は multithread protected、COM オブジェクトは並行アクセスせず所有権だけを移す。境界で preroll が間に合わなかった場合は従来どおり同期 open し、遅れた worker の結果は捨てる。

GPUI の `on_next_frame` を present 時刻の proxy として使い、frame 番号・video output position・CPAL audio position を補間した present 時刻の差、`emit_to_present_ms` を `HL_PRESENT_AV_SYNC_LOG` の CSVへ書く。これは実 scanout 時刻ではなく、GPUI frame loop の次回コールバック時刻である。

### 測定

対象は `D:/obs/sample-15.mp4`（179.798 秒）。`measure_waveform_decode` で全長 decode は **1.250 秒**、最初の 10 秒ぶんの progressive decode は **0.291 秒**だった。実アプリでは可視 chunk だけを埋めるため、長い素材を開いた直後の初回表示は全長 decodeへ比例しなくなった。

clip 境界 bench は output 2 秒で 1.0x→0.5x へ切り替わる 2 clip EditListを実時間 pacing で再生した。prefetch なしでは境界 frame の render が **301.077ms**、境界後 13 frame 平均 **32.824ms**・1 frame 超過 1 件。prefetch ありでは境界 frame **6.363ms**、境界後 13 frame 平均 **5.855ms**・最大 **11.133ms**・1 frame 超過 0 件だった。

実アプリを `--background --play` で動かし、present proxy を記録した。補正なしでは 196 sample、音声に対する video のずれは平均 **-2.964 output frame**・中央値 **-2.916**・最大絶対値 **4.943 frame**、handoff→present proxy は平均 **47.267ms**・最大 **67.572ms** だった。±1 frame の目標には届かなかった。playback worker/CPAL 基準では従来どおり 1 frame 以内でも、GPUI 側の表示待ちが約 3 frame あることが示せた。固定 45ms 補正を試したが検証 run で再生開始できず、根因を切り分けられなかったためコミットには入れていない。

証拠は `%LOCALAPPDATA%/ClipTrim-dev-artifacts/preview-finishing/`。主なファイルは `waveform-measure.json`、`boundary-before.csv`、`boundary-after.csv`、`present-av-sync.csv`、`present-av-sync-summary.json`、`playback-stats.txt`。

## 2026-11-30 present 遅延の adaptive 補正

### 実装

fixed lead は採用せず、GPUI `on_next_frame` proxy で得た handoff→present 遅延を playback 開始 1 秒後から EMA(alpha 0.15)で推定するようにした。推定値は映像 clock を前倒しするのではなく、CPAL 側で timeline 参照位置を引く adjustable audio delay として適用する。これにより補正のために decoder/compositor を realtime より前へ走らせず、240fps 素材で decoder が恒久に追いつかなくなる問題を避ける。補正量は 0 から 6 秒かけて ramp-in し、6 秒後は present 時点の A/V error を小さい gain(0.03)で閉ループ補正する。100ms を超える handoff は steady latency ではなく UI frame starvation/backlog とみなし、推定へ入れない。映像 frame index は従来の floor ではなく nearest output frame へ丸め、frame quantization を ±0.5 frame へ寄せる。

### 測定

補正なしの既存測定は 196 sample で平均 **-2.964 output frame**・中央値 **-2.916**・最大絶対値 **4.943 frame**、handoff→present proxy 平均 **47.267ms** だった。adaptive audio delay 後は同じ 1.0x→0.5x boundary EditListで、`present-av-sync-final3.csv` の 6 秒以降 117 sample が平均 **+0.090 frame**・中央値 **+0.068**・最大絶対値 **1.245 frame**、7 秒以降 87 sample が平均 **+0.026 frame**・中央値 **+0.048**・最大絶対値 **1.188 frame** だった。handoff→present proxy 平均は 6 秒以降 **45.848ms**、audio delay 平均は **41.308ms**。大多数は ±1 frame へ入ったが、present cadence が 1–2 frame 飛んだ少数 sample（6 秒以降 7/117）が最大値を押し上げ、厳密な全 sample ±1 frame には届かなかった。

再生開始・速度変化・clip 境界を含む同じ run では、開始直後 60fps、2–3 秒付近の 240fps decode 負荷で一時 41fps へ落ち、その後 57–60fpsへ戻った。adaptive video lead で見られた恒久 stall はなくなった。`--seek 3 --play` でも 60fps 付近で開始し、8 秒 run で skipped は 1 frame だけだった。なお `on_next_frame` proxy 自体の starvation は補正できないため、生 CSV の最大値には present proxy のジッタが残る。

証拠は `present-av-sync-final3.csv`、`present-av-sync-final3-summary.json`、`playback-stats-final3.txt`、`present-av-sync-seek.csv`、`playback-stats-seek.txt`。

### 残作業

- present callback の phase jitter/starvation を抑える。固定または adaptive delay だけでは、handoff→present が 1–2 output frame 変動する sample を全て ±1 frame へ入れられない。scanout phase に emission を合わせるか、DComposition/DXGI present timestamp で実位相を測る必要がある
- `on_next_frame` は実 scanout ではない。DComposition/DXGI present timestamp または共有テクスチャ経路での end-to-end 計測が必要
- COM 非 Send の unsafe 所有権移転は multithread protected device と単一所有権を前提にしている。より厳密には dedicated MF apartment/thread 構成へ寄せる余地がある

## 2026-11-30 scanout 基準の AV sync 計測

### 実装

GPUI `on_next_frame` proxy をやめ、Windows の DirectComposition swap chain から scanout 時刻を取る計測へ置き換えた。`vendor/gpui-pre-windows` には DXGI 統計だけを読む最小 API を足し、`Present` ごとに `GetLastPresentCount` と QPC を記録する。別スレッドが `IDXGISwapChain::GetFrameStatistics` を読み、`SyncQPCTime + (PresentRefreshCount - SyncRefreshCount) * refresh_period` でその frame が scanout された QPC を計算する。音声側は cpal/WASAPI の `OutputStreamTimestamp.playback` を最初の callback で anchor し、同じ QPC 時間軸で scanout 時刻に audible だった output timeline 位置へ変換する。`HL_PRESENT_AV_SYNC_LOG` の列は scanout 基準へ変わり、`video_position - audio_position_at_scanout`、handoff→scanout、present→scanout、audio delay、present count を残す。

補正ループ自体は従来の adaptive audio delay を使い、diff だけを実 scanout 時刻基準へ置き換えた。描画需要の無い待機中に連続描画する経路は増やしていない。vendor 差分は `vendor/patches/gpui-pre-windows-scanout-stats.patch`、`vendor/README.md` に記録した。

### 測定

同じ 1.0x→0.5x boundary EditList（`D:/obs/sample-15.mp4`、output 60fps）を `--background --seek 0 --play` で再生した。代表 run（`scanout2.csv`, 272 sample）では scanout 基準のずれは 6 秒以降 110 sample で平均 **+0.165 output frame**・中央値 **+0.239**・最大絶対値 **1.196 frame**、7 秒以降 80 sample で平均 **+0.107**・中央値 **+0.201**・最大絶対値 **1.196 frame** だった。handoff→scanout は平均 **23.170ms**、present→scanout は平均 **10.273ms** で、旧 present proxy が見ていた約 46ms の大半ではなく、実 scanout までの steady latency は約 23ms だった。旧 present proxy 基準の 6 秒以降（平均 +0.090・中央値 +0.068・最大 1.245 frame）と比べ、実 scanout 基準でも平均は同程度だが、jitter の正体が handoff 側 backlog と scanout quantization へ分けて見えるようになった。

全 sample ±1 frame には届かなかった。代表 run でも 6 秒以降 3/110 sample が ±1 frame を外れ、最大は clip 終端付近の **-1.196 frame** だった。これらは present→scanout が 8–20ms と安定している一方、handoff→scanout が 34–46ms へ伸びた sample で、decoder/UI handoff backlog による遅れである。並行負荷が高い run（`scanout-idle1.csv`）では playback worker 自体が skipped frame を増やし、最大 **22.833 frame**、6 秒以降でも最大 **5.505 frame** まで悪化した。scanout 基準の計測は正しくても、adaptive audio delay は時間平均しか補正できず、遅れて queue に残った映像 frame を scanout へ間に合わせることはできない。

証拠は `%LOCALAPPDATA%/ClipTrim-dev-artifacts/av-scanout/` の `scanout2.csv`、`scanout-idle1.csv`、`scanout-summary.json`、対応する `*.stats.txt`。

### 残作業

- scanout period/位相を playback worker へ feedback し、audio delay だけでなく「次に表示される vblank に最も近い output frame」を選ぶ。これが残る ±0.5 frame quantization と一方的な handoff backlog を両方抑える本筋
- backlog 化した frame を UI handoff で破棄し、古い frame が scanout slot を消費しないようにする。ただし freeze した前 frame を計測から外れないよう、repeat scanout も同じ時間軸で評価する必要がある
- 並行負荷時の decode/composite 遅延そのものを減らす。240fps slow-motion 境界では scanout 位相選択だけでは decoder が供給できない

## 2026-11-30 scanout 位相選択・先読みリング

### 実装

再生合成を UI の frame event から外し、playback worker が 3 slot の完成済み BGRA ring（現在・先読み 2 frame）へ先に書き込むようにした。UI は再生中 `request_animation_frame` で scanout ごとに再描画し、paint 直前の QPC と scanout latency の EMA から予定 scanout 時刻を推定し、WASAPI clock 上その時刻に最も近い完成済み frame を選ぶだけにした。音声そのものは遅らせず、従来の adaptive audio delay は scanout latency 推定だけへ縮小した。flip-model present が drop された場合は同じ frame を再提出し、集計では最初に scanout へ届いたものだけをその video frame の標本として数える。

decoder 側は temporal window より 20 compressed frame 先まで producer の空き時間に forward decode し、frame cache を fast quality で 32 slot へ増やした。ring がいっぱいでも次の lookahead frame ができたら最古 slot を差し替え、output clock から 1 frame 以上古い frame は破棄する。

### 測定

同じ 1.0x→0.5x boundary EditList（`D:/obs/sample-15.mp4`、output 60fps）を `--background --seek 0 --play` で再生した。負荷なし run は `%LOCALAPPDATA%/ClipTrim-dev-artifacts/av-ring-q2/final-noload.csv`、負荷あり run は `final-load.csv`。前回値は同じ docs 上段の scanout 計測（b7a0e81）。

| 条件 | window | samples | mean | median | max abs | ±1 外 | ±1 内 | emit→scanout mean | present→scanout mean |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| b7a0e81 負荷なし | ≥6s | 110 | +0.165 frame | +0.239 | 1.196 frame | 3 | 97.27% | 23.170ms | 10.273ms |
| ring 負荷なし | ≥5s | 110 | +0.071 frame | +0.127 | **0.787 frame** | **0** | **100.00%** | 11.922ms | 9.969ms |
| ring 負荷なし | ≥6s | 87 | +0.073 frame | +0.136 | **0.787 frame** | **0** | **100.00%** | 11.922ms | 9.969ms |
| ring 負荷なし | ≥7s | 67 | +0.076 frame | +0.144 | **0.787 frame** | **0** | **100.00%** | 11.922ms | 9.969ms |
| ring 負荷あり | ≥6s | 79 | -0.033 frame | -0.064 | **1.123 frame** | 1 | 98.73% | 12.431ms | 10.217ms |
| ring 負荷あり | ≥7s | 62 | -0.026 frame | -0.071 | **1.123 frame** | 1 | 98.39% | 12.431ms | 10.217ms |

負荷なし 3 秒以降は 155/155、6 秒以降は 87/87 が ±1 frame 内で、最大も b7a0e81 の 1.196 frame から **0.787 frame** へ改善した。handoff→scanout も 23.170ms から 11.922ms へほぼ半減し、decoder/UI backlog ではなく 1 present 以内の選択遅延になった。5 秒以降ではちょうど 110 sample を取れ、その 110/110 が ±1 frame 内だった。ただし b7a0e81 と同じ 6 秒以降の窓では 87 sample しか残らず、110 sample 条件を同じ窓では確認できなかった。sample 数不足は AV ずれではなく、UI present がおおよそ 30Hz で video 60fps の半分程度しか scanout されないためである。負荷ありでも 6 秒以降の最大は 5.505 frame から **1.123 frame** へ大きく改善したが、1 sample が ±1 frame を外れた。

証拠は `%LOCALAPPDATA%/ClipTrim-dev-artifacts/av-ring-q2/` の `final-noload.csv`、`final-load.csv`、対応する `*.summary.json` と `*.stats.txt`。

### 残作業

- UI present 自体を 60fps へ近づけ、boundary EditList の 6 秒以降で 110 sample 以上を取る。現状は present 数が足りず、AV error ではなく表示刷新率が採用判定の bottleneck になっている
- startup 直後の decoder prime 中に ±1 frame を外れる sample が残る。定常部は 0.787 frame まで改善したが、全 sample 達成には初回 GOP walk/preroll をさらに隠す必要がある
- 負荷ありで残る 1.123 frame の外れ値を潰す。decode は 20 compressed frame 先読みでも並行負荷時に供給が遅れる

## 2026-11-27 GUI–解析接続

### 実装

`hl-app` から `hl-analysis` の公開 API を直接呼び、素材追加・editlist 読込・音声床追加のたびに解析ジョブを裏で実行するようにした。ジョブは GUI スレッドを止めず、進捗として解析中であることと経過時間を表示する。解析結果は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\gui-analysis\cache` に JSON でキャッシュし、キーには正規化した素材パス・サイズ・更新時刻・解析オプション・キャッシュ版を含める。書き込みは UUID 付き一時ファイルからの rename で行い、キャッシュ書込み失敗では解析結果の利用を止めない。今回は `hl-analysis` / `hl-mcp` 側の公開 API 追加は不要だった。

タイムラインには解析イベント層と拍/オンセット層を追加した。素材のキル候補とシーンチェンジは各クリップの timeMap を逆写像して出力位置へ置き、自分のキルは黄、その他のキル行は赤、シーンチェンジは低彩度で表示する。音声床の beat/downbeat/onset は音楽の出力位置へ表示し、`hl-analysis` の onset がない場合だけ従来の簡易 onset 抽出へ落ちる。

解析パネルにはキル候補一覧（自分/他人、confidence、配置済みなら出力時刻）と、前後余白の stepper を追加した。既定は前 3.0 秒・後 2.0 秒で、選択したキル候補から末尾へクリップを作れる。作成したクリップには解析 JSON への `analysisRef` を付け、既存クリップにも素材パスが一致するものへ参照を補う。`ここに impact` は選択キーが既存クリップ内ならその位置へ、未配置なら先にクリップを作ってから impact を置く。

音声床のビートは確定マーカーへ取り込める。重複は 25ms 以内で除く。選択キルと最寄り拍マーカーのずれを出力時刻で ms 表示し、フレーム幅に応じて緑/黄/赤で色分けする。`選択クリップを拍に` はクリップの配置を動かせない連結タイムラインの制約に合わせ、timeMap の全キー速度を同じ比でスケールしてイベントを最寄り拍へ合わせる。速度カーブの形は保たれるが、クリップ出力長と後続クリップの開始時刻は変わる。

### 自動試験

追加した試験では、イベントからのクリップ作成（前後余白と素材端クランプ）、`analysisRef`、impact の timeMap 逆写像、beat marker の重複排除、拍合わせ後のずれ 0ms と undo、Windows canonical path（`\\?\D:\...`）での素材一致を確認した。`powershell -File tools/rust-check.ps1` は `CARGO_TARGET_DIR` 未設定で実行し、最終結果は build / clippy / fmt / deslop / test all passed、テスト **899 passed / 0 failed**。

### 実アプリ証拠

読み取り専用の `D:\obs\sample-12.mp4`（2560x1440, 240fps, 179.57 秒）と、90 BPM の合成 WAV 床を使う `evidence-editlist.json` で実アプリを起動した。初回解析後はキャッシュ命中し、GUI 表示は `解析済み・cache・キル 20 件・シーン 31 件` だった。音声床側は 67 件の拍をマーカーへ取り込んだ。

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\gui-analysis\analysis-layers.png` — 解析イベント層（キル/シーン）と拍/オンセット層、解析済み cache 表示
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\gui-analysis\clip-from-kill.png` — キル 43.000 秒から前 3 秒・後 2 秒の 5 秒クリップを作成し、40〜45 秒へシークした状態
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\gui-analysis\impact-from-kill.png` — 同じキルへ impact を置いた状態
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\gui-analysis\beat-deviation.png` — 拍マーカー取込み後、キル 43.000 秒と拍 43.317 秒のずれ `-317.3ms` を赤表示
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\gui-analysis\beat-aligned.png` — timeMap 速度 0.90x で拍合わせ後、キル/拍とも 43.317 秒、ずれ `+0.0ms` を緑表示
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\gui-analysis\idle-cpu-15s.json` — 待機 CPU の生データ

待機 CPU は解析完了・再生停止の状態で 15.008 秒間測定し、CPU 時間増分は計測分解能内で 0.000 秒、24 論理プロセッサでの平均 **0.000%**（0 コア相当）だった。作業セットは約 143MB だった。

### 残作業

- `hl-analysis` には進捗コールバックとキャンセル API がないため、GUI の進捗は経過時間表示のみで、ジョブ中断もできない。長い素材の初回解析では解析スレッドの完了を待つ
- 拍合わせは timeMap の速度スケールで行うため、イベントを拍へ合わせる代わりにクリップ出力長が変わる。固定長を保つ配置調整は連結タイムラインの編集モデル側の拡張が必要
- 再生中プレビュー品質の残作業（clip 境界 preroll、D3D11 共有テクスチャ、scanout を含む end-to-end sync）は前節のまま残る

## 2026-11-28 再生終了後の画像保持削減

再生が自然終了した時点で、3-slot playback ring・選択済み frame 追跡・retired image を、停止画面フォールバックの最新 1 枚だけ残して破棄するようにした。静止画プレビューが届いた後はそのフォールバックも破棄する。fast preview（960x540 BGRA 約 2.1MiB/枚）では retired 上限 16 枚と ring 3 枚分、論理上 35MiB 程度の CPU 画像を終了直後に手放せる。process 計測では allocator/OS の high-water と hl-render の NV12 FrameStore が支配的なため、48 秒測定の Private/WS/GPU dedicated には有意差が出なかった。2560x1440 ソースでは FrameStore 32 slot の atlas が約 200MiB で、cache_slots と compressed predecode 深さを外から調整可能にするのが次の削減候補である。AV sync は既存の軽量 boundary 例で max_abs_diff_output_frames: 0.578232、within_one_output_frame: true を維持した。再構成した 4 秒 sample では before/after とも最大約 2.47 frame で、従来からの未達が残るが変更差はなかった。

## 2026-11-29 FrameStore 枠数の用途別最小化

### 実装

`hl-render` の `FrameStore` 確保を固定 slot 数から用途別の必要数へ変えた。書き出しは全 output frame の tap index を走査し、forward-only decode で解放される前の最小 index から現 output window の最大 index までが同時に残ることを使って live span の最大値を取る。B-frame/open-GOP で presentation が decode 順より前に出る可能性がある入力だけ、その最大前倒し幅を margin として足す。固定 32 frame margin は廃止した。240fps 入力を 60fps・等速・windowed blur 1.0 で書き出す典型では 41 slot ではなく 9 slot になる。

再生は temporal window 幅に、playback ring が実際に要求する先読み output frame 数を入力 frame 数へ換算した分だけを足す。`hl-app` は prefetch ありなら ring lookahead 2 frame、なしなら 0 を renderer へ渡す。固定 20 compressed frame の先読みは廃止した。clip 境界 warm は store の容量内にクランプする。上記典型では window 5 + lookahead 8 で 13 slot、prefetch off では 5 slot になる。one-frame preview も `wanted.len() + 32` ではなく tap span + reorder margin にした。

atlas も slot 1 枚ごとの固定列ではなく、16384px 制限内で余り texel が最小になる列/行を選ぶ。2560 幅では従来 6 列固定で 32 slot が 6x6=36 枠分だったが、13 slot なら 2x7=14 枠分、9 slot なら 3x3=9 枠分になる。

alhazen 側はアプリの依存 revision を変えず、fork 向けの変更案だけ `docs/alhazen-frame-buffer-sizing.md` にまとめた。`PlayerConfig` から frame pool 保持数と MF conversion/staging ring 数を optional で渡し、既定は現行 8/6 のままにする案である。processor staging 数と video pending ring は同じ値から作る必要がある。

### 測定

同一素材 `D:/obs/sample-15.mp4`（2560x1440, 240fps）、同一 60 秒・60fps・windowed blur 1.0・音声 mute の EditList を使った。書き出しは AMF hardware、再生は `hl-app --background --play`、fast preview/prefetch ありの既定値で 12 秒サンプルした。証拠は `%LOCALAPPDATA%/ClipTrim-dev-artifacts/framestore-memory/`。

| 対象 | Private peak | WS peak | GPU dedicated peak | GPU shared peak | 速度/備考 |
|---|---:|---:|---:|---:|---|
| export before | 430.3 MiB | 117.4 MiB | 390.4 MiB | 49.8 MiB | 23.041 s / 2.604x |
| export after | **252.3 MiB** | 117.0 MiB | **213.4 MiB** | 49.8 MiB | **22.470 s / 2.670x** |
| playback before | 485.3 MiB | 218.1 MiB | 336.8 MiB | 19.3 MiB | 12.1 s 観測 |
| playback after | **421.7 MiB** | **180.6 MiB** | **221.5 MiB** | 19.3 MiB | 12.2 s 観測 |

export の GPU dedicated は **-177.0MiB**、playback は **-115.3MiB** 減った。書き出し速度は 2.604x → **2.670x** で悪化していない。Private は export で -178.0MiB、playback で -63.6MiB 減った。GPU shared はどちらも変わらなかった。

AV sync は既存の軽量 `measure_preview_av_sync`（320x192/60fps/4 秒、fast、prefetch off）で同じ手法を前後比較した。before は max abs **0.397450 output frame** / within ±1 true、after は max abs **0.462338 output frame** / within ±1 true で、±1 frame 条件を維持した。60fps scanout 計測ではなく、同じ軽量測定系同士の比較である。

### 試験

`render.rs` に 240→60fps・blur 1.0 で export 9 slot（reorder margin 2 のとき 11）、playback 13 slot / decode-ahead 8 input frame、prefetch off 5 slot / decode-ahead 0 を固定する単体試験を追加した。`framestore.rs` には atlas 形状が最小 texel 矩形と row 制限を守る試験を追加した。

### 残作業

- alhazen patch 案は未適用。fork に適用したうえで ring 1/2/6、frame pool 4/8 の速度・seek・EOF drain・resize を別途測る必要がある
- playback の clip 境界では現行 clip と prefetch 中の次 clip の FrameStore が短期間共存する。今回の計算は各 store の必要数を減らしたが、2 系統分の同時存在自体は残る
- scanout 基準の full-size AV sync については、従来の 60fps present 数不足と startup sample の課題は今回の変更とは独立に残る
