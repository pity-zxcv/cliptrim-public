# ハイライトエディタ Phase 4 結果（2026-11-30）

Phase 4 として、キーフレーム境界限定のスマートレンダリング（パケットコピー）と、HW + MF software H.264 を使う書き出し並列化を `crates/hl-render` / `crates/hl-editlist` に実装した。ClipTrim 本体の crate の振る舞いは変えていない。対象機材は Phase 0 と同じ RX 9070 XT / Ryzen 9 9900X。

## 実装済み

### 1. `smartRender: "auto" / "off"`

- ルートの `smartRender` を実装した。省略時は `off`
- `hl_editlist::evaluate_smart_render` は Windows や MP4 parser に依存しない純粋関数で、probe 済みの `SmartRenderSourceInfo` を受け取り、クリップごとの `copy` と不可理由 `blocks[]` を返す。結果は serde JSON にでき、renderer の report JSONにも入る。GUI/MCP は同じ関数を使える
- 判定条件は次のとおり:
  - `frameSynthesis=nearest`、timeMap の速度が全キーフレームでちょうど 1.0、effects / interpolate / clip LUT / project LUT なし
  - 素材と出力の fps・解像度・コーデック・プロファイルが一致し、素材色が renderer 出力の BT.709 limited と一致する
  - B フレーム並べ替えがなく、開始・終了がソースフレーム境界かつキーフレーム境界に乗っている
- プロファイルは platform encoder で 1 フレームだけ実際に書いて probe し、推測ではなく出力側の実値を使う。profile idc と level を混同しないよう、ここでは profile を比較し、混在出力では後述の SPS/PPS 完全一致を別途要求する
- スキーマ文書と `docs/highlight-editlist.schema.json` を更新した

### 2. パケットコピーと混在時の安全側フォールバック

- `hl-render::packetmux` に複数入力・複数 sample description 対応の非 fragmented MP4 packet concatenation を実装した
  - 映像/音声 sample table を LCM timescale に rescale する
  - video `stts/ctts/stss/stsc/stsz/stco/co64`、音声 `stts`、AAC roll recovery の `sgpd/sbgp` を構築する
  - `ctts` v0/v1、audio interleave、複数 H.264 sample description に対応する
  - 非キーフレーム開始、非 no-op edit list、開かれた presentation range などは fail-closed に拒否する
- 全区間がコピー可なら再エンコードせずに連結する。混在時は再エンコード区間だけ通常 renderer で書き、コピー区間と packet concatenation する
- 混在時はまず platform encoder の H.264 SPS/PPS を probe し、コピー元の avcC と完全一致しない場合は **全体を通常の全再エンコードへ自動で落とす**。検証なしにコピーとは呼ばない
- 連結後は ffprobe で video packet 数・duration・音声ストリーム有無を検査する。複数 sample description は MP4 として有効だが、ClipTrim の `sample_table` は無劣化検証を fail-closed にするため複数 `stsd` entry を拒否する。その制限を緩めず、hl-render 側では ffprobe による検査に分けた

### 3. HW + CPU エンコードの並列化

- `--parallel-encode --parallel-segments N` を追加した。hl-render CLI では既定 OFF（`--parallel-encode` で有効、2 segment）。埋め込み用の `RenderOptions::default()` は複数 sample description の再入力制限があるため conservative に OFF のままにした
- 対応するのは speed が一定で、time-dependent effects / interpolation / 追加音声床を含まないタイムライン。それ以外は通常の serial renderer へフォールバックする
- 分割は出力フレーム単位で行い、60fps では AAC 1024 sample / 48kHz と整合する 32 フレーム境界へ丸める。偶数 segment を HW、奇数 segment を MF software H.264 に割り当て、scoped thread で同時に書き出す
- 各 segment を同じ解像度・fps・bitrateで独立にエンコードし、最後は packet level で連結する。独立 encoder の segment 先頭にはその segment の SPS/PPS を挿入する。HW/SW の parameter set は一致しないため、現状は 2 つの video sample description を持つ合法な MP4 になる
- windowed/blend2 が人工分割境界をまたいでクランプされないよう、分割後も元クリップの true edit boundary を保持し、必要な lookback だけデコード起点を前へ広げる。これを直す前は windowed 区間の先頭数フレームだけ時間窓が欠けていた
- `smartRender: "auto"` は圧縮バイトを保持する高価値パスなので、parallel encode より優先する。smartRender を指定した EditList は serial smart/full-reencode path を使う

## 自動試験

`hl-render` / `hl-editlist` で追加した主な試験:

### smart render（5 件）

1. キーフレーム境界の無加工クリップ全区間コピーで、120 個の video packet payload が元と byte-for-byte 一致
2. 全区間コピーで AAC packet 数・各 payload が元と byte-for-byte 一致
3. copy + reencode 混在で、先頭 30 packet が元と一致し、後段が再エンコードされる
4. 240fps 素材を 60fps 出力すると `outputFpsMismatch` でコピーしない
5. x264 baseline 素材と MF encoder の SPS/PPS が一致しない混在では smart render を止め、全再エンコードへ落ちる

### packet mux（3 件）

1. whole-file copy で video/audio packet の size・duration・key flag・payload が一致
2. 2 ファイル連結で segment ごとの payload が一致し、video timestamp の不連続が 1 tick 以下
3. 非キーフレーム開始を拒否

### parallel encode（統合 1 件 + 分割ユニット試験）

- 2 segment の parallel 出力が 300 frame すべて正しい順番でデコードできる
- AAC packet 数が video 尺を覆い、audio timestamp gap が 1 tick 以下
- 60fps の音声整合境界が 32 frame、分割が狭義単調、人工分割でも元クリップの temporal tap boundary が保たれる

## 実素材でのスマートレンダリング判定

`D:\obs\Replay 2026-11-20 20-35-00.mp4`（HEVC 2560x1440 240fps）の先頭 2 秒を 1440p60 H.264 / `smartRender:auto` / nearest で書いた。結果は意図どおりコピーなしの全再エンコードで、判定理由は:

- `outputFpsMismatch`: 240fps → 60fps
- `codecMismatch`: HEVC → H.264
- `profileMismatch`
- `endNotKeyframe`

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase4\real-240fps-smart.json` / `.mp4` / `.stdout.txt`。古い 120fps/1080p 素材も probe したが HEVC Main であり、H.264 出力ではコピー対象にならない。したがって実素材で「正しくコピーしない」ことは確認できた一方、実素材での H.264 copy デモは現有素材だけでは作れず、byte-for-byte の positive proof は MF/H.264 で生成した合成素材で行った。

## 性能測定

Phase 0 と同じ `Replay 2026-11-20 20-35-00.mp4` 先頭 60 秒、240fps → 60fps windowed(equal, blurAmount=1)、CBR 36Mbps、mute。`parallel` は 2 segment（HW + MF SW）。`realtime` は renderer report の値、wall はプロセス起動を含む PowerShell 計測、CPU は 1 コア=100% 換算の全実行平均（プロセス総 CPU time / wall time）、unified video engine と 3D は GPU Engine counter の平均/最大（3D は平均のみ）。

| 条件 | realtime | wall | CPU avg | unified video avg/max | 3D avg | frames |
|---|---:|---:|---:|---:|---:|---:|
| hw-1440p60 | 2.09x | 28.96s | 23.3% | 89.1% / 98.6% | 7.3% | 3600 |
| sw-1440p60 | 2.02x | 29.87s | 271.6% | 70.0% / 82.9% | 9.5% | 3600 |
| parallel-1440p60 | **2.52x** | **25.33s** | 188.2% | 84.0% / 98.7% | 10.0% | 3600 |
| hw-1080p60 | 2.46x | 24.78s | 26.6% | 84.7% / 98.4% | 7.1% | 3600 |
| sw-1080p60 | 2.14x | 29.36s | 187.2% | 70.6% / 83.3% | 7.8% | 3600 |
| parallel-1080p60 | **2.81x** | **22.99s** | 145.3% | 81.4% / 98.9% | 9.2% | 3600 |

parallel は HW 単独比で **1440p +20.6%、1080p +14.2%**、SW 単独比では **+24.8% / +31.3%**。CPU は SW 単独より少なく、1440p では HW 単独より 1.6 コア程度増えるが 24 コア機では全体利用率としては小さい。unified video engine は parallel でも 81–84% 平均で、Phase 0 どおり decode/encode 共有エンジンが主要ボトルネックである。encoder を半分 CPU へ逃がすだけで engine 自体は空かないため、2 倍ではなく 1.14–1.21 倍の改善に留まった。

この結果から一度は hl-render CLI の parallel encode を既定 ON にしたが、指揮役のレビューで **既定 OFF（`--parallel-encode` で opt-in）** に戻した。理由: 改善は 14〜21% に留まる一方、まれな native access violation の原因が未解明で、HW/SW の区間で量子化の癖も変わるため。ただし `smartRender:auto` の EditList では無劣化コピーを優先し parallel は使わない。serial が必要な場合は `--no-parallel-encode` を使う。埋め込み側は parallel 出力の複数 sample description を ClipTrim `sample_table` が再入力できない制限を考慮し、`RenderOptions::default()` では OFF のままにした

## 出力検証と成果物

- 6 出力とも ffprobe で H.264 / 3600 frame / 60.000s / 想定解像度を確認した
- parallel 出力の連結境界は 32 frame 単位へ丸められ、2 segment では frame 1792 が境界。`parallel-1440p60-seam-f1791.png` / `f1792.png` / `f1793.png` と 1080p 版を保存し、frame 1792 前後で黒画面・色破壊・明瞭な接続破綻がないことを目視確認した
- parallel report では `video_sample_descriptions=2`、`mux_video_samples=3600`。これは HW/SW encoder の avcC が異なるためで、複数 sample description として MP4 に保持した
- 測定 JSON・CSV・stdout/stderr・EditList・seam PNG は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase4\` にある

## 残作業・制限

- HW/SW encoder の SPS/PPS を一致させる方法は見つけられていない。現状は複数 sample description の合法な MP4 にしている。ClipTrim の fail-closed `sample_table` は複数 `stsd` entry を読めないため、parallel 出力を再入力する workflow が必要なら別途対応が必要
- parallel は一定速度かつ追加音声床なしに限る。speed curve、time-dependent effects、interpolation、複雑な音声床は serial fallback
- parallel の画質は HW/SW encoder が区間ごとに切り替わる。同じ bitrate だが quantization の癖は同一ではない。seam PNG と再生可能性は確認したが、PSNR/VMAF などの定量画質比較は未実施
- parallel encode の統合試験・測定中に AMD/MF 側と思われる native access violation が稀に発生した。再実行では pass し最終 rust-check も通ったが、頻度と根本原因の切り分けは残課題である。指揮役が rust-check を 5 回回したところ `render_parallel` が 1〜2 回 `STATUS_ACCESS_VIOLATION`（0xc0000005）で落ちたため、この結合試験は `#[ignore]` にして合格判定から外した（手動: `cargo test -p hl-render --test render_parallel -- --ignored`）
- smart render はキーフレーム境界限定で、GOP 途中の部分再エンコードは未実装。B フレーム並べ替え素材もコピーしない
- smart render の音声は packet copy だが、混在時の無音/フェードをまたぐ高度な音声編集は対象外。追加音声床は parallel fallback と同様に制限される
- 実素材の現行録画は HEVC 240fps で、H.264 60fps 出力では smart copy は構造的に効かない。60fps H.264 素材を 60fps H.264 で出す場合に効く
