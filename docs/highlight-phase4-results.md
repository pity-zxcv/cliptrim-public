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
- 分割は出力フレーム単位で行い、60fps では AAC 1024 sample / 48kHz と整合する 32 フレーム境界へ丸める。偶数 segment を HW、奇数 segment を MF software H.264 に割り当て、独立した `hl-render` 子プロセスで同時に書き出す（後述の AMD ドライバ crash 対策で、当初の scoped thread から変更）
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

parallel は HW 単独比で **1440p +20.6%、1080p +14.2%**、SW 単独比では **+24.8% / +31.3%**。CPU は SW 単独より少なく、1440p では HW 単独より 1.6 コア程度増えるが 24 コア機では全体利用率としては小さい。unified video engine は parallel でも 81–84% 平均で、Phase 0 どおり decode/encode 共有エンジンが主要ボトルネックである。encoder を半分 CPU へ逃がすだけで engine 自体は空かないため、2 倍ではなく 1.14–1.21 倍の改善に留まった。なおこの表は当初の scoped thread 実装で測った値で、後述の子プロセス化後に長尺ベンチマークは取り直していない。子プロセス起動の固定成本は増えるが、エンコード本体系の並列構成は同じである。

この結果から一度は hl-render CLI の parallel encode を既定 ON にしたが、指揮役のレビューで **既定 OFF（`--parallel-encode` で opt-in）** に戻した。理由: 改善は 14〜21% に留まり、HW/SW の区間で量子化の癖も変わり、parallel 出力は複数 sample description を持つため。なお当時未解明だった native access violation は後述の調査で原因を特定し、プロセス分離で修正した。ただし `smartRender:auto` の EditList では無劣化コピーを優先し parallel は使わない。serial が必要な場合は `--no-parallel-encode` を使う。埋め込み側は parallel 出力の複数 sample description を ClipTrim `sample_table` が再入力できない制限を考慮し、`RenderOptions::default()` では OFF のままにした

## 2026-11-27 追記: parallel encode の access violation 調査と修正

### 再現率

- 指揮役が修正前の rust-check を 5 回実行したとき、`render_parallel` は 1〜2 回 `STATUS_ACCESS_VIOLATION`（0xc0000005）で落ちた
- こちらの修正前測定では、単一プロセスを直列で 30 回実行しただけでは 0/30 だった。ただし 4 プロセスの負荷ループを同時に回すと 100 回中 6 回（6%）が exit `-1073741819` / 0xc0000005 だった
- 修正後は `#[ignore]` を外した結合試験を単一プロセス直列で 30/30 成功、さらに 4 プロセス × 25 回の強制競合でも 100/100 成功（クラッシュ 0）だった

### 原因

4 個の crash dump はすべて `amdxx64.dll` 32.0.32029.2010 の同じ offset `+0xde06c3` で read access violation だった。アプリ側のクラッシュ経路は `render_clip` → `Nv12Converter::convert` → `ID3D11VideoContext::VideoProcessorBlt` で、SinkWriter finalize や sample 解放のフレームではない。レジスタは毎回 `rdx=0`、fault address が `rax*4` で、命令は `movss (%rdx,%rax,4)`。直前に `rdx` は AMD driver 内の global（module RVA `0x2c185e0`）から読まれ、別の初期化/破棄経路がその global を書き換えていた。したがって直接原因は、アプリの表面寿命ではなく、独立した D3D11 video processor を同じプロセス内で並行に生成・使用・破棄したときに AMD user-mode driver の process-global な video processor 状態が競合し、null になった float table を index する driver 側 race と判断した。

仮説の切り分けでは、各 segment が別々の D3D11 device/context/encoder/surface を持ち、アプリ側で 1 枚の NV12 surface を共有していないこと、`SetMultithreadProtected(true)` は device ごとの保護であって process-global driver state は保護しないこと、COM は MTA、MF sample は毎フレーム新規に作られることを確認した。`VideoProcessorBlt` の呼び出しだけを lock しても、別 thread の processor 生成/破棄との race は残るため、in-process lock では安全な境界を作れないと判断した。

### 修正

parallel encode の各 segment を scoped thread ではなく独立した `hl-render` 子プロセスで実行する構成に変えた。親プロセスは segment ごとの EditList と serialized `RenderOptions` を作り、子プロセスを並行起動して report JSON を回収し、従来どおり packet level で連結する。AMD driver の壊れる状態は process-global なので、1 プロセス内に複数の独立 video processor pipeline を同居させない。この構成でも HW/SW encode 自体は並行に進む。CLI の `--parallel-encode` は引き続き opt-in で、`RenderOptions::default()` も OFF のままである。

## 出力検証と成果物

- 6 出力とも ffprobe で H.264 / 3600 frame / 60.000s / 想定解像度を確認した
- parallel 出力の連結境界は 32 frame 単位へ丸められ、2 segment では frame 1792 が境界。`parallel-1440p60-seam-f1791.png` / `f1792.png` / `f1793.png` と 1080p 版を保存し、frame 1792 前後で黒画面・色破壊・明瞭な接続破綻がないことを目視確認した
- parallel report では `video_sample_descriptions=2`、`mux_video_samples=3600`。これは HW/SW encoder の avcC が異なるためで、複数 sample description として MP4 に保持した
- 測定 JSON・CSV・stdout/stderr・EditList・seam PNG は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\phase4\` にある

## 残作業・制限

- HW/SW encoder の SPS/PPS を一致させる方法は見つけられていない。現状は複数 sample description の合法な MP4 にしている。ClipTrim の fail-closed `sample_table` は複数 `stsd` entry を読めないため、parallel 出力を再入力する workflow が必要なら別途対応が必要
- parallel は一定速度かつ追加音声床なしに限る。speed curve、time-dependent effects、interpolation、複雑な音声床は serial fallback
- parallel の画質は HW/SW encoder が区間ごとに切り替わる。同じ bitrate だが quantization の癖は同一ではない。seam PNG と再生可能性は確認したが、PSNR/VMAF などの定量画質比較は未実施
- parallel encode の AMD driver crash は上記のとおり子プロセス化で回避し、結合試験の `#[ignore]` は外した。ドライバ本体の race そのものは AMD 側の不具合であり、アプリ側は process isolation で回避している。子プロセス化後の実測では parallel は 240fps 単一素材で serial より低速だった（下の 2026-11-27 追記）。なお本タスクで VideoProcessorBlt 自体を使わない deterministic NV12 converter に置き換えたため、当時の crash 経路は production render から消えている
- smart render はキーフレーム境界限定で、GOP 途中の部分再エンコードは未実装。B フレーム並べ替え素材もコピーしない
- smart render の音声は packet copy だが、混在時の無音/フェードをまたぐ高度な音声編集は対象外。追加音声床は parallel fallback と同様に制限される
- 実素材の現行録画は HEVC 240fps で、H.264 60fps 出力では smart copy は構造的に効かない。60fps H.264 素材を 60fps H.264 で出す場合に効く

## 2026-11-27 追記: 子プロセス parallel encode の再測定

Phase 0/4 と同じ `Replay 2026-11-20 20-35-00.mp4`、240fps→60fps windowed(equal, blurAmount=1)、1440p60 H.264 CBR 36Mbps、mute で測り直した。converter は AMD Video Processor ではなく compute shader の deterministic NV12 変換。`wall` は PowerShell プロセス計測、`realtime` は renderer report。GPU counter は子 PID も拾う拡張を入れたが、CPU counter は親プロセスのみなので parallel の CPU 値は使わない。

| 条件 | realtime | wall | unified video avg/max | GPU total avg |
|---|---:|---:|---:|---:|
| 60s serial HW | **2.042x** | **30.82s** | 86.8% / 98.7% | 92.0% |
| 60s parallel 2seg | 1.290x | 50.04s | 59.8% / 98.9% | 64.9% |
| 60s parallel 4seg | 1.088x | 55.87s | 40.6% / 98.9% | 44.3% |
| full 179.683s serial HW | **2.154x** | **85.06s** | 90.8% / 99.6% | 95.4% |
| full 179.683s parallel 2seg | 1.931x | 95.25s | 74.7% / 98.5% | 81.6% |

full parallel の report 内訳は HW segment 1.736x、MF software segment 1.009x、10781 video samples、2 video sample descriptions。60s でも full でも parallel は serial を上回らず、現時点で既定化する根拠はない。原因は encode 以上に decode が支配的なことにある: 240fps 素材を各子プロセスが独立に HW decode するため、segment 数だけ unified video engine の decode 需要が増える。HW encoder の仕事を software へ逃がしても、serial ですでに 90% 前後へ達している decode/encode 共有エンジンに重複 decode を追加する構造では効かない。並列化が有効になるには decode の共有、または低 fps/軽い decode 素材といった条件が必要である。

測定中に full source end で parallel split の sourceRange が丸め誤差により 0.000333s だけ素材長を超えて validation に落ちる不具合を見つけ、最終 segment の端点を元クリップの exact rational end に揃える修正と regression test を追加した。

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\color-hevc-parallel\` の `serial-60s*`、`parallel2-60s*`、`parallel4-60s*`、`serial-full*`、`parallel2-full*`。`measure-one.ps1` は子 PID を GPU counter に含めるよう複製・拡張したもので、CPU は親プロセスのみという caveat が残る。

