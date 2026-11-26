# ハイライトエディタ Phase 1 結果（2026-11-27）

Phase 1 として、EditList の純粋な JSON スキーマ crate `crates/hl-editlist` と、Windows / D3D11 / Media Foundation のヘッドレス書き出し crate `crates/hl-render` を実装した。対象機材は Phase 0 と同じ RX 9070 XT / Ryzen 9 9900X。

## 実装済み

### `hl-editlist`

- serde JSON の EditList 型。`schemaVersion=1`、時刻は OTIO RationalTime 相当の `{value,rate}`
- プロジェクト設定、素材、ビデオトラック、クリップのトリム範囲
- `timeMap`: 速度キーフレーム `{t,speed,ease}`、区分ごとの積分、逆写像、クリップ出力尺の計算。`hold` / `linear` / `smooth` / `easeIn` / `easeOut`
- `frameSynthesis`: `nearest` / `blend2` / `windowed{blurAmount,weighting}`
- f0e/blur 互換の窓計算（`frame_gap=int(in/out)`、`blur_frames=int(frame_gap*blurAmount)`、偶数なら +1）と `equal` / `vegas` / `pyramid` / `gaussianSym` / `custom` の正規化重み
- `audioPolicy`: `mute` / `keep`（`keep` はスキーマのみ。renderer は未実装エラー）
- `effects` / `delivery` / `interpolate` / `smartRender` / `analysisRef` / LUT を予約型として置き、使用時に JSON パス付きで未対応エラー
- timeMap の単調性、速度 0.05〜10、素材範囲はみ出し、実効 fps が出力 fps の半分未満になる警告などの validation
- スキーマ文書: [highlight-editlist-schema.md](highlight-editlist-schema.md)
- JSON Schema: [highlight-editlist.schema.json](highlight-editlist.schema.json)（`cargo run -p hl-editlist --example export_schema` で再生成）

### `hl-render`

- CLI: `hl-render <editlist.json> -o <out.mp4> [--frames-png <dir> --every N]`
- 複数素材・複数クリップの連結、トリム、timeMap による速度変化
- `nearest` / `blend2` / `windowed` の GPU 合成。windowed は実効入力 fps（素材 fps × 速度）に応じて窓幅を変える
- H.264 1080p60 / 1440p60、HW / SW エンコーダ選択。実測デモは HW
- 音声 `mute`（video-only MP4）
- 前進のみのデコード。クリップ頭は直前キーフレームからデコードし、クリップより前のフレームはキャッシュしない
- AMD ドライバの NV12 texture array / multi-slice SRV 制限を避けるため、デコードキャッシュは単一 NV12 アトラスに GPU コピーする
- 合成は `R16G16B16A16_FLOAT`、Video Processor で NV12 に変換し、テクスチャのまま SinkWriter に渡す。CPU 読み戻しは PNG のみ
- 出力は一時ファイルに書き、完了後に名前変更する。途中失敗では完成品側を残さない
- `--frames-png` で NV12 から RGB に戻した PNG を書く

## 自動試験

合計 20 件。

### `hl-editlist`（13 件）

- EditList JSON の往復と camelCase 名
- timeMap の定数速度・区分線形・smooth easing の積分と逆写像、hold のジャンプ
- f0e/blur の窓数式、重みの正規化、pyramid / vegas の形状
- 正常 EditList、timeMap 不正、素材範囲はみ出し、予約機能使用、低実効 fps 警告

### `hl-render`（7 件）

ユニット試験 3 件:

- `nearest` / `blend2` の tap 選択と端クランプ
- windowed が速度に応じて窓幅を変えること
- windowed が 64 tap を超えたときにエラーになること

合成素材の統合試験 4 件。試験動画は実行時に MF/H.264 で生成し、上位 1/4 に 8bit のフレーム番号バーコードを焼き込む:

1. `nearest`、速度 0.5 / 2.0 で出力フレーム数・尺・各出力フレームのソースフレーム番号を検査
2. 区分線形 timeMap で出力フレーム数と尺が理論値どおりであることを検査
3. 240fps 入力の `windowed(equal,blurAmount=1)` が 5 tap の時間平均になっていることを、同じ変換系を通した `nearest` 出力でキャリブレーションして許容誤差内で検査
4. 2 素材・トリム・連結で出力順とフレーム番号を検査

試験中に、MF SinkWriter が入力を非同期に保持し、NV12 表面を再利用するとキュー済みフレームまで書き替わる問題を確認した。renderer はフレームごとの新しい NV12 表面を使い、参照は MF 側の sample/buffer に保持させる。合成試験生成も GPU surface 更新ではなくメモリバッファ入力に変え、AMD ドライバでの断続的なアクセス違反を回避した。

## 実素材デモ

読み取り専用の `D:\obs\sample-15.mp4`（HEVC 2560x1440 240fps、179.8 秒）を使い、3 クリップを連結した。

1. 等速 2 秒
2. 1 秒かけて 1.0x から 0.25x へ smooth に落とし、その後 0.25x を維持する 3 秒分のスロー区間
3. 等速 2 秒

すべて `windowed(equal, blurAmount=1.0)` で 2560x1440 60fps H.264（HW、24 Mbps）に書き出した。

成果物:

- EditList: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1\demo-editlist.json`
- 出力: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1\demo-1440p60.mp4`
- ログ: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1\render-log.txt`
- probe: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1\probe.json`
- PNG: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase1\png\frame000000.png` ほか 120 フレームごと 8 枚

結果:

- 出力フレーム数: 870
- 出力尺: 14.500 秒
- 所要時間: 6.496 秒
- 実時間倍率: **2.23x**
- probe: H.264 / 2560x1440 / 60fps / 870 frames / 14.500s / yuv420p / tv range
- PNG はゲーム画面として明るさ・色相ともおおむね正常だった

## 残作業・制限（正直な一覧）

- `audioPolicy=keep` は未実装。速度 1.0 区間の音声を残す設計はスキーマに入っているが、Phase 1 renderer は `mute` のみ書き出す。MF の音声デコード・再タイムスタンプ・AAC エンコードと、速度区間外の無音生成が必要
- 予約型（effects / delivery / interpolate / smartRender / analysisRef / LUT）は validation までで、レンダリングしない
- 出力コーデックは H.264 のみ。HEVC 出力は未対応
- 色は事実上 BT.709 limited を仮定している。BT.2020 / full range の変換は未実装
- AMD Video Processor の FP16→NV12 変換は理想的な BT.709 往復と一致しない挙動がある。見た目は Phase 0 同様おおむね正常だが、数値キャリブレーションを入れた色精度検証は次の課題
- windowed は最大 64 tap。それを超える高 fps・高 blurAmount・低速組み合わせはエラーにする
- デコードは前進のみで、クリップ頭はキーフレームから読む。長 GOP 素材ではクリップ開始までのデコード時間が残る
- CPU/SW エンコード経路はあるが、Phase 1 の性能検証は HW 中心。ソフトウェア 240fps 入力生成は MF ソフトウェアエンコーダが受け付けず、合成素材生成には HW を使った
- エンコーダ名の取得が AMF で `unknown encoder` になる。書き出し自体は成功している
