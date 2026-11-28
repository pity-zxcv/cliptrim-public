# ハイライトエディタ Phase 4 結果（2026-11-30）

Phase 4 として、キーフレーム境界限定のスマートレンダリング（パケットコピー）と、HW + MF software H.264 を使う書き出し並列化を `crates/hl-render` / `crates/hl-editlist` に実装した。ClipTrim 本体の crate の振る舞いは変えていない。対象機材は Phase 0 と同じ RX 9070 XT / Ryzen 9 9900X。

## 実装済み

### 1. `smartRender: "auto" / "off"`

- ルートの `smartRender` を実装した。省略時は `off`
- `hl_editlist::evaluate_smart_render` は Windows や MP4 parser に依存しない純粋関数で、probe 済みの `SmartRenderSourceInfo` を受け取り、クリップごとの `copy` と不可理由 `blocks[]` を返す。結果は serde JSON にでき、renderer の report JSONにも入る。GUI/MCP は同じ関数を使える
- 判定条件は次のとおり:
  - `frameSynthesis=nearest`、timeMap の速度が全キーフレームでちょうど 1.0、effects / interpolate / clip LUT / project LUT なし
  - 素材と出力の fps・解像度・コーデックが一致し、素材色が renderer 出力の BT.709 limited と一致する。プロファイル/SPS/PPS の差は後述の複数 sample description で表現する
  - 開始・終了がソースフレーム境界かつ copy-safe 境界に乗っている。B フレーム並べ替え素材では後述の aligned boundary を使い、B フレームなし素材では従来どおりキーフレーム境界を使う
- プロファイルは platform encoder で 1 フレームだけ実際に書いて probe し、推測ではなく出力側の実値を使う。profile idc と level を混同しないよう、ここでは profile を比較し、混在出力では後述の SPS/PPS 完全一致を別途要求する
- スキーマ文書と `docs/highlight-editlist.schema.json` を更新した

### 2. パケットコピーと混在時の安全側フォールバック

- `hl-render::packetmux` に複数入力・複数 sample description 対応の非 fragmented MP4 packet concatenation を実装した
  - 映像/音声 sample table を LCM timescale に rescale する
  - video `stts/ctts/stss/stsc/stsz/stco/co64`、音声 `stts`、AAC roll recovery の `sgpd/sbgp` を構築する
  - `ctts` v0/v1、audio interleave、複数 H.264 sample description に対応する
  - 非キーフレーム開始、非 no-op edit list、開かれた presentation range などは fail-closed に拒否する
- 全区間がコピー可なら再エンコードせずに連結する。混在時は再エンコード区間だけ通常 renderer で書き、コピー区間と packet concatenation する
- 混在時は smart render 用の MF platform encoder の H.264/HEVC parameter set を probe し、コピー元と一致しない場合でも **複数 sample description と independent segment 先頭への parameter set 挿入**で表現する。mux・全デコード検証に失敗した場合だけ、全体を通常の全再エンコードへ自動で落とす。2026-11-28 以降、smart render の再エンコード piece に AMF 直結は使わない（末尾の追記）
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
5. x264 baseline 素材と MF encoder の SPS/PPS が一致しない混在でも、複数 sample description の smart render として連結できる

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
- GOP bridge は実装済み（下の 2026-11-30 追記）。B フレーム並べ替え素材の copy/bridge も同日追記で実装済み
- smart render の音声は、キーフレーム境界のみの単純連結では packet copy、GOP bridge では出力時間に連続した 1 本の AAC を再エンコードする。無音/フェードをまたぐ高度な音声編集は対象外。追加音声床は parallel fallback と同様に制限される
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



## 2026-11-30 追記: GOP bridge 部分再エンコード

GOP の途中で始まる/終わる無加工カットについて、両端の partial GOP だけを再エンコードし、中央の complete GOP span を packet copy する GOP bridge を `hl-render` に実装した。例えば keyframe が 0/60/120/180 にある素材の source frames `[20,170)` なら、head `[20,60)`、copy `[60,120)`、tail `[120,170)` に分ける。copy span が 1 GOP も取れないほど短い range では bridge を作らず、そのクリップは従来どおり通常 renderer に落とす。

### 実装

- `hl-editlist` の smart-render 判定 JSON に `bridgePossible` と `bridgeReencodeSeconds` を追加した。`bridgeReencodeSeconds` は両端 GOP で再エンコードされる source-duration 秒数で、完全にキーフレーム境界へ乗る clip は bridge 不要として false/0 を返す
- `SmartRenderEvaluation` は従来どおり codec/fps/size/color/effects/speed/frame alignment/B-frame reordering を純粋関数で判定し、StartNotKeyframe/EndNotKeyframe だけが残る場合に bridge 計画を許可する
- `packetmux` の video segment と audio segment を独立させ、video を bridge/copy/bridge に分けながら audio は別 input・別 packet range から 1 本連続で供給できるようにした
- GOP bridge の音声は、当初は video boundary で AAC packet を切らず、`prepare_audio` が作る出力時間全体の PCM を standalone MF AAC encoder で 1 本の AAC stream として書き、それを packetmux へ copy していた。これにより AAC frame boundary/priming を境界ごとに合成せず、priming は通常の単一エンコード stream だけになった。後述の同日追記で、条件を満たす copy/bridge-only timeline では source AAC packet copy へ置き換えた。music bed や混在再エンコードを含む fallback ではこの連続 AAC を今も使う
- AMD HW encoder と MF software encoder の両方を 1 フレーム probe し、source と parameter set key が一致する方を優先する。一致しなくても複数 sample description にし、独立エンコード piece の先頭 packet にはその piece の VPS/SPS/PPS または SPS/PPS を length-prefixed bitstream として挿入する
- HEVC では OBS 実素材が `hev1`、MF 出力が `hvc1` だった。ffmpeg の MOV demuxer は `hev1`/`hvc1` が交互する複数 sample description の packet を正しく expose しなかったため、non-empty `hvcC` を持つ `hev1` entry は出力内で構造的に同一な `hvc1` へ正規化した。これは parameter set を out-of-band に持つ合法な表現で、ffmpeg/ffprobe は 480/480 packet を読めるようになった
- profile/SPS/PPS が一致しないこと自体は hard block にしない。複数 sample description で表現できるためで、mux か full-decode validation が失敗した場合のみ全再エンコードへ fallback する。HW/SW encoder の SPS/PPS を source と一致させる手段は見つからなかった
- packetmux 後の validation は `ffprobe -count_packets -count_frames` による全デコードで packet 数・decoded frame 数・video/audio duration を検査する。ClipTrim の fail-closed `sample_table` は複数 `stsd` entry を拒否する設計のままなので、複数 description を持つ出力の強検証は ffmpeg 系で行う

### 合成素材試験

`render_smart` は 9 件になり、次を検証した。

1. keyframe-aligned copy は従来どおり video/audio packet が byte-for-byte 一致する
2. copy/reencode 混在で x264 source と MF output の SPS/PPS が違っても複数 sample description で出力できる
3. 60fps H.264・GOP 60 の合成素材で `[20,170)` を切ると head 40 frame + copy 60 frame + tail 50 frame になり、copy 60 packet が全て byte-for-byte 一致する
4. 同じ出力を ffmpeg rawvideo decode し、焼き込んだ frame number barcode が全 150 frame で source frame 20..169 と一致する
5. AAC 付き GOP bridge で audio stream が切れず、video/audio duration がそろう
6. MF software H.264 encoder でも GOP bridge が動く
7. HEVC でも VPS/SPS/PPS 抽出・複数 description・packet copy・frame number が正しい

`hl-editlist` 側には `bridgePossible` / `bridgeReencodeSeconds` の JSON serialization test を追加した。

### 実素材比較（D:\obs）

`D:\obs\sample-15.mp4`（HEVC Main 8bit、2560x1440、240fps、GOP 250、AAC 48kHz、BT.709）を 240fps HEVC のまま使った。出力とログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\gop-bridge\` にある。

代表条件は source frames `[240,1010)`（770 frame = 3.208333s）で、head 10 frame + copy 750 frame + tail 10 frame。smart render の `bridgeReencodeSeconds` は 0.083333s（20/240fps）だった。

- copy 対象 750/750 packet が source と byte-for-byte 一致し、28,740,075 byte は再エンコードされていない（無劣化）
- 出力は video 770 frame / 3.208000s、audio 3.221000s、両方 start 0 で、ffprobe の全デコード validation を通った
- smart 出力 29,804,810 byte、full re-encode 出力 32,172,137 byte
- 計測は smart 7.492s、full 6.512s（どちらも `audioPolicy=keep`、debug build、同一マシン）。この短い条件では smart の方が遅かった。理由は GOP bridge が独立 piece renderer 起動・packet copy・全デコード validation を行い、さらに音声タイムライン構築が source 全体の AAC decode を伴うためで、encode 省略益より固定/検証コストが大きい。画質面では copy span は bitstream レベルで無劣化であり、速度ではなく品質保証が主たる利点という結果になった
- 短い `[240,510)`（270 frame）では warm rerun で smart 3.460s / full 3.232s。最初の cold run は smart 62.107s / full 9.233s と外れ値が大きく、cache/ディスク状態の影響が残る。代表値としては同一条件の warm rerun と長い 770 frame 条件を残す
- MF software HEVC encoder はこの環境では `SetInputMediaType` が 0xC00D36B4 で失敗した。実機では AMD HW HEVC を使い、software probe 失敗は warning に残る。H.264 software は合成素材試験どおり動く

### 残作業・制限（GOP bridge）

- B-frame reordering のある source の copy/bridge は下の同日追記で実装した。残る制限は reference picture list を parse していない保守的判定と、nonzero `media_time` video edit list の拒否である
- 音声は 2026-11-30 追記の条件では AAC packet copy になった。music bed や混在再エンコードを含む場合は連続 AAC 再エンコードへ fallback する
- `prepare_audio` は 2026-11-30 追記で必要範囲だけ decode する。連続 AAC fallback を使う混在条件でも全長 decode はしない
- 複数 `stsd` entry を ClipTrim `sample_table` が読めない制限自体は残る。ただし MF 素材へ MF bridge を使う既定経路では単一 description になり再入力できる。x264 など parameter set が一致しない入力や parallel 出力では複数 description になるため、ffmpeg 系の全デコードを強検証代わりにしている


## 2026-11-30 追記: GOP bridge 音声の AAC packet copy

### 実装

`PacketAudioCopySegment` に input audio timescale 基準の `presentation_start_ticks` / `presentation_duration_ticks` を追加し、packetmux が audio edit list entries を書けるようにした。物理 media には AAC decoder context となる先行 access unit や境界をまたぐ access unit も残し、edit list の `media_time` で提示開始位置だけをずらす。これにより AAC frame boundary が video frame boundary と一致しない cut でも、encoder priming を新たに合成せず source AAC access unit を保持する。

smart render では、全 clip が packet copy または GOP bridge で構成でき、追加 music bed がなく、`audioPolicy=keep` の場合に独立 audio copy plan を作る。各 clip について cut 内に重なる最初の AAC access unit の 1 つ前から copy し、cut 終端を覆う最後の access unit までを contiguous range として渡す。先頭の隠し packet は MDCT overlap-add の context で、edit list が正確な source start/end を提示する。複数 clip 境界では context packet が重複して物理 stream に残ることがあるが、提示面では連続した無音なしの range になる。

`render_smart` の AAC 付き GOP bridge 試験を強化し、出力 AAC payload 列が source の連続 packet range の byte-for-byte subsequence であること、audio edit list が boundary context を隠す nonzero `media_time` を持つことを確認する。video/audio duration がそろう従来試験も残る。全区間 copy の従来試験でも AAC packet 数と各 payload が source と一致する。

### 制限

- 追加 music bed がある場合は mixing が必要なため、GOP bridge では従来どおり連続 AAC 再エンコードへ fallback する
- copy/bridge で構成できない clip（速度変化・Blend など）が混ざる場合も、現状は連続 AAC を使う。copy span と再エンコード span を audio sample 単位で継ぐ混合構成は未実装
- 入力 audio track に非 trivial edit list がある場合は packet copy しない。packetmux が自分で書いた range copy 出力を再入力するネスト用途は対象外
- AAC decoder priming そのものを消すのではなく、必要な context packet を残して提示から除外する方式である。再生側が edit list を無視すると先頭/境界がずれて聞こえる

### 残作業・制限（GOP bridge、更新）

- 追加 music bed や speed/Blend を含む混在タイムラインでは音声を再エンコードする。copy span と reencode span を継ぐ audio junction は未実装
- 複数 `stsd` entry を ClipTrim `sample_table` が読めない制限自体は残る。ただし MF 素材へ MF bridge を使う既定経路では単一 description になり再入力できる。x264 など parameter set が一致しない入力や parallel 出力では複数 description になるため、ffmpeg 系の全デコードを強検証代わりにしている

## 2026-11-30 追記: B フレーム並べ替え素材の packet copy

B フレームで presentation order と decode order がずれる素材について、copy 可能な presentation 境界を timestamp permutation から計算し、GOP bridge 中央部と copy-only clip の両方で compressed packet を保持するようにした。オープン GOP の leading picture は copy span に入れず、bridge の再エンコード側へ寄せる。

### 実装

- `SmartRenderSourceInfo` に `copyStartKeyframes` / `copyEndBoundaries` を追加した。renderer は presentation ordinal → decode ordinal の permutation について prefix-max/suffix-min を取り、ある boundary より前の presentation frame がすべて boundary 以降の packet より decode order で前にある aligned boundary を end 候補にする。B フレームなし素材では従来どおり keyframe 境界だけを使う
- copy start は sync sample とする。オープン GOP の random-access point では、keyframe より presentation time が早く decode order では後ろに来る leading picture を copy list から外し、その分を head bridge が受け持つ。copy end がオープン GOP の keyframe presentation position にちょうど乗る場合は aligned boundary ではないため、leading picture 分だけ tail bridge が広がる
- `SmartRenderClipDecision` / report JSON に `hasBFrames`、`bridgeExpansionFrames`、`bridgeExpansionSeconds` を追加した。`BFrameReordering` は hard block ではなくなり、copy-safe boundary だけで判定する
- `copy_segment_for_frames` は presentation ordinal 範囲を decode ordinal へ写像し、decode order に並べ直した explicit packet list を作る。`PacketCopySegment` は `video_indices` で非連続 decode ordinal を保持でき、packetmux は strict increasing・先頭 keyframe・closed presentation range を検査してから `ctts` v0/v1 を書く。出力 DTS は連続した decode timeline に張り直し、composition offset で元の presentation順を保持する
- オープン GOP leading picture を bridge で再エンコードするときは、decode order で最も近い次 GOP keyframe から始めると参照が欠ける。clip decode stream は presentation order で見た直近 keyframe からデコードし、不要な先行 frame を捨てるようにした

### 合成素材試験

MF の HW/software encoder には B フレーム数やオープン GOP を指定する経路がなく、Media Foundation 既定出力は PTS=DTS だった。そのため B フレーム素材は ffmpeg libx264/libx265 で生成した。320x192/60fps/150 frame、`-bf 2`、adaptive B 無効、`open-gop=1`、`negative_cts_offsets` の barcode 素材で、keyframe は presentation 0/60/120、2 つ目以降の keyframe は decode order 58/118 にあり、presentation 118/119 がオープン GOP leading picture になる。

`render_smart` の H.264/HEVC 2 件で次を確認した。

1. source frames `[20,120)` は head 40 frame + copy `[60,118)` + tail 2 frame になる。copy の 58 packet はソース packet と byte-for-byte 一致し、explicit decode ordinal list には leading picture を落とした hole が残る
2. smart 判定は `hasBFrames=true`、`bridgeReencodeSeconds=42/60`、`bridgeExpansionFrames=2`、`bridgeExpansionSeconds=2/60` を返す
3. bridge 出力は 100 frame で、decode-order DTS が狭義単調、presentation-order PTS が等間隔かつ単調、copy span 内では decode-order PTS の下降（B フレーム並べ替え）が保持される
4. copy-only の `[60,118)` も `smart-copy` になり、58 packet すべてが byte-for-byte 一致する
5. 両出力とも ffmpeg で全デコードでき、焼き込んだ frame number barcode が H.264/HEVC とも全 frame 正しい

成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\bframe-smart\test-x264-open-*.mp4` と `test-x265-open-*.mp4` に保存した。

### 制限

- 実ビットストリームの reference picture list は parse していない。copy end の安全性は stss/sync sample と timestamp permutation の aligned boundary による保守的判定で、valid な H.264/HEVC の decode-order 参照規則を前提にする
- ffmpeg が通常書く nonzero `media_time` の video edit list は引き続き packet copy 入力として拒否する。試験は `negative_cts_offsets` で no-op edit list の素材を作り、ctts v1 の負 offset を通した
- MF encoder 側の出力 GOP は従来どおり B フレームなしなので、bridge piece は B フレームを含まない。無劣化で保持されるのは source から copy した span だけである


## 2026-11-28 追記: smart render の再エンコード片は MF に戻す

### 原因と決定

81e3164 で全体書き出しの H.264 既定を AMF 直結（`--encoder auto`）にしたとき、smart render の子レンダーも同じ `RenderOptions::video_encoder_backend` を引き継いでいた。そのため GOP bridge や copy 区間と連結される再エンコード piece が AMF で書かれ、MF で作られた素材と SPS/PPS が合わず、出力が複数 sample description になった。MP4 としては合法でも、ClipTrim の fail-closed `sample_table` は複数 `stsd` entry を読めないため、その出力を再入力できなかった。従来の試験は smart render 側だけ MF に固定していたため、実動作との差を見逃していた。

利用者の決定は次のとおり: **全体を再エンコードする書き出しは AMF（auto）のまま、smart render の bridge / copy 区間と連結される再エンコード片は MF を既定にする**。現時点では smart render 側に override はない。利用者が明示的に `--encoder amf` を指定した場合も smart render 内の piece だけは MF に固定し、`smart render re-encode pieces use Media Foundation...` の警告をレポートへ残す。全体再エンコードへの fallback や `smartRender` を使わない書き出しでは、指定どおり AMF を使う。

### 実装と試験

- `render_child_edit` では、smart render 用の子 `RenderOptions` を作る時点で `video_encoder_backend` を `Mf` に差し替える。MF hardware / MF software のどちらを使うかは従来どおりで、1 フレーム probe した parameter set が素材と一致する方を優先する。一致しない場合は複数 sample description を許す従来の安全側 fallback も残る
- `render_smart` の試験用 MF 固定を外し、`RenderOptions::default()`（全体 encoder は `auto`）のままにした。MF 合成素材の copy+reencode と GOP bridge では、出力 video track の `stsd` entry が 1 件で、ClipTrim `sample_table::try_read` が成功することを確認する
- `--encoder amf` 相当の `VideoEncoderBackend::Amf` を指定した場合でも smart render piece が MF に固定され、警告が出ることを確認する試験を追加した
- 全体再エンコードでは `render_amf` の既存試験どおり、既定 `auto` で AMF `transcoding-speed` が選ばれる。今回の変更は smart render の子レンダーだけに限定し、parallel encode と全体再エンコードの backend 選択は変えていない


## 2026-11-28 追記: hl-app 配布物と両アプリの軽量化

### 実装

- `tools/publish-highlight.ps1` を追加した。`cargo build --release --locked -p hl-app`、`hl-app.exe`、VC ランタイムの app-local 配置、Rust 依存ライセンス一覧、`build-info.json`、`README-FIRST.txt`、`Highlight-win-x64.zip` を `out/dist-highlight/Highlight` に作る。ffmpeg/mpv は同梱しない。AMF は従来どおり AMD ドライバー側の `amfrt64.dll` を動的に使う
- `tools/publish-rust.ps1` は従来どおり ClipTrim を `out/dist-rust/ClipTrim` に出す。mpv を同梱する場合に license 出力先を作る前の変数を参照していた問題を直した
- `gpui-kit` は既定 feature (`component` + `assets`) を外し、両アプリが実際に使う `h_flex` / `v_flex` と client-decorated frame だけをローカル実装へ置き換えた。`gpui-component` の通知・tooltip・menu・touch overlay・markdown/html 系依存を起動時初期化から外し、埋め込み Lucide フォントもリンクしない
- hl-app から legacy player spike 専用だった `alhazen-core` 依存を外した。ClipTrim は alhazen が既定プレビュー再生エンジンのため残す
- `tools/measure-footprint.ps1` を追加し、`--startup-report` による process start→main→first paint、空画面でアイドル化した後の Working Set / Private / CPU を複数回測る。ClipTrim は isolated `CLIPTRIM_DATA_DIR` を使う
- release profile は `opt-level=3, lto="thin", codegen-units=16, strip=true` のままにした。`panic="abort"` は学習・media の `catch_unwind` と相性が悪く、static CRT は C# 版との数値差分試験へ影響するため採用しない
- この環境では `embed-resource` が Windows SDK の `rc.exe` 探索中に `0xc0000005` で落ちた。publish/rust-check では見つかった最新 Windows 10 SDK の `rc.exe` を `RC` に設定して回避する（`CARGO_TARGET_DIR` は従来どおりスクリプト内の固定 shared target。外側では設定しない）

### 測定条件

Windows x64、同一マシン、空画面、5–7 回起動の中央値。first paint は process start から最初の frame paint まで。Working Set / Private は起動報告後にアイドル化したプロセスの終了前値。CPU はアイドル 4 秒の全論理コア平均。したがって OS のファイルキャッシュが効いた warm start に近く、初回 cold run は中央値から外れる傾向がある。測定 JSON は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-q1-distaseline*`, `after-controlled`, `after-hl-controlled2`、依存 DLL 一覧は同じ場所の `*-dependents.txt`。

### 配布物サイズ

| アプリ | 指標 | 変更前 | 変更後 | 増減 |
|---|---:|---:|---:|---:|
| hl-app | 配布フォルダー | 25.599 MiB / 15 files | 17.187 MiB / 15 files | **-32.9%** |
| hl-app | zip | 9.273 MiB | 6.467 MiB | **-30.3%** |
| hl-app | exe | 23.831 MiB | 15.428 MiB | **-35.3%** |
| hl-app | Rust 依存ライセンス行数 | 627 行 | 356 行 | -43.2% |
| ClipTrim | 配布フォルダー | 46.609 MiB / 15 files | 38.202 MiB / 16 files | **-18.0%** |
| ClipTrim | zip | 15.952 MiB | 13.145 MiB | **-17.6%** |
| ClipTrim | cliptrim-app.exe | 39.910 MiB | 31.505 MiB | **-21.1%** |

変更後 ClipTrim では `cliptrim.exe` 用 manifest が増えたため 16 files だが、総サイズは減っている。

### 起動・アイドル時フットプリント

| アプリ | 指標 | 変更前 | 変更後 | 増減 |
|---|---:|---:|---:|---:|
| hl-app | first paint 中央値 | 188.505 ms | 207.874 ms | +10.2%（差は run 内ばらつき程度） |
| hl-app | Working Set | 58.543 MiB | 55.770 MiB | **-4.7%** |
| hl-app | Private | 84.980 MiB | 84.715 MiB | -0.3% |
| hl-app | idle CPU | 0.00% | 0.00% | 変化なし |
| ClipTrim | first paint 中央値 | 294.303 ms | 239.581 ms | **-18.6%** |
| ClipTrim | Working Set | 57.164 MiB | 54.422 MiB | **-4.8%** |
| ClipTrim | Private | 91.840 MiB | 91.504 MiB | -0.4% |
| ClipTrim | idle CPU | 0.00% | 0.00% | 変化なし |

first paint は同条件でも 150–650 ms に散る run があった。hl-app の all-run 中央値は悪化して見えるが、初回を除く warm run では変更前 168–273 ms、変更後 155–226 ms で、明確な退行とは断定できない。少なくとも ClipTrim では中央値が改善した。CPU は変更前から測定下限の 0.00% で、これ以上削れる値ではなかった。

### VC ランタイム未導入前提の確認

`dumpbin /dependents` では hl-app の CRT 依存は `VCRUNTIME140.dll` と Windows 10/11 既定の UCRT / OS DLL のみで、MSVCP 系の直接依存はなかった。配布フォルダーには `vcruntime140.dll`/`vcruntime140_1.dll`/`vcruntime140_threads.dll` と MSVCP/ConcRT 一式を exe と同じ場所へ置く。Windows の DLL search order では exe 隣接が優先されるため、VC redistributable 未導入でも OS 標準 UCRT だけで起動できる前提になる。実際に配布フォルダーの exe を孤立データディレクトリーで 5–7 回起動し、first paint まで到達した。

### 残作業・制限

- 起動時間の差は測定ばらつきが大きく、hl-app については有意な改善としては扱わない。比較するなら reboot 後 cold start と warm start を分け、交互起動で測り直す
- アイドル Private memory の改善は小さい。GPUI 本体・font/text/layout 系が支配的なので、さらに減らすには GPUI 側の画像/テキスト/アクセシビリティ初期化を調べる必要がある
- `gpui-component` の Root を外したため、将来 component UI を使う場合は必要な plugin/overlay だけを個別に戻す。現行画面の client border、edge resize、titlebar drag、dark/light palette はローカル frame/palette で維持している

## 波形ピークの chunk 共有（2026-11-28）

`WaveformPeaks::with_chunk` は従来、2 秒 chunk 1 件を足すたびに全尺分の `peaks` / `loaded` を複製していた。1 時間なら 720k bucket・約 3.6MB を chunk ごとに複製し、UI が途中世代を保持するとメモリも線形に残った。`WaveformPeaks` は chunk ごとの `Arc` 配列に変え、変更した chunk だけを新しく作り、未変更 chunk は共有するようにした。

回帰試験は、未変更 chunk の `Arc` が共有されること、chunk 境界をまたぐ `peak_range`、疎な chunk だけを使う従来の onset fallback を確認する。

### 時間・メモリ比較

条件: 3600 秒・1800 chunk・20 chunk ごとの 90 世代を保持・5 回の中央値。測定は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-r4-perf\wave_copy_bench.rs` を変更前後の `hl-app` rlibへリンクしたもの。生 JSON は同じ場所の `baseline-wave-copy.json` / `after-wave-copy.json`。

| 指標 | 変更前 | 変更後 | 増減 |
|---|---:|---:|---:|
| 1800 chunk の充填時間 | 317.912 ms | 14.106 ms | **-95.6%（22.5 倍速）** |
| 新規作成時間 | 0.017 ms | 0.005 ms | -70.6% |
| chunk クエリ時間 | 1.144 ms | 1.178 ms | +3.0%（誤差程度） |
| peak private memory | 317.742 MiB | 5.219 MiB | **-98.4%** |
| peak working set | 320.535 MiB | 8.641 MiB | **-97.3%** |
| checksum | 900.0 | 900.0 | 同一 |
## 2026-11-28 書き出し安全性（レビュー上位 1・6・8）

### 一時ファイルと出力確定

- レンダージョブごとに出力先ディレクトリへ `.hl-render-job-<pid>-<counter>-<time>` 形の排他ディレクトリを `create_dir` で作り、完成前 MP4、smart-render probe、parallel workdir、AMF 音声 companion / donor をその配下へ閉じ込めた。`create_dir` が成功した時点で既存ディレクトリではないことが保証されるため、終了時の recursive cleanup はジョブ所有物だけを対象にできる。smart render の PID 固定 probe ディレクトリと parallel の PID 固定 workdir は廃止した
- 完成・検査・色タグ付け後の commit は Windows `MoveFileExW`（replace フラグなし）に変え、宛先が既存なら失敗する。失敗しても一時ファイルはジョブディレクトリ内に残り、Drop で回収される
- 回帰試験: `render.rs` unit test で commit 成功、既存宛先の保持、宛先が使えない場合の失敗、32 回の並行 commit で常に winner が 1 件だけであることを確認。`render_amf` では従来の予測可能な `out-amf.tmp.mp4` に sentinel bytes を置き、レンダー後もバイト一致で残ることを確認

### AMF の ffmpeg 依存除去

- AMF Annex-B access unit を `pipeline/avcmux.rs` で直接 MP4 sample へ変換する。SPS/PPS から avcC / `avc1` sample entry を作り、VCL NAL を 4-byte length prefix に変換し、PTS=DTS・固定 frame duration・keyframe 表を `shiguredo_mp4` の muxer へ登録する。B frame は現行 AMF 設定で無効（readback `b_pic_pattern=0`, `max_consecutive_b_pictures=0`）なので composition offset は 0 とする
- AMF 経路から elementary stream、ffmpeg donor MP4、ffmpeg 子プロセスを除去した。音声ありでも companion AAC は Media Foundation で作り、最後に既存 packetmux で結合する
- 回帰試験: `avcmux` unit test で Annex-B→length-prefix、sample table、timescale/duration/keyframe、SPS/PPS 不在時の fail-closed を確認。`render_amf` では音声付き Auto/AMF output の codec・frame count・単調 PTS/DTS・音声 span・BT.709 limited を確認し、PATH に ffmpeg/ffprobe が無い子プロセスで Auto と明示 AMF の両方が完了することを確認

### AMF 入力待ちと終了順序

- `Arc<Mutex<SharedState>>` に `Condvar` を足し、output worker が access unit を 1 つ確定するたびに input credit 解放を通知する。入力側は出力エラー、worker の早期終了、10 秒間の進捗停止を待機中に確認する。cross-adapter 経路も同じ credit wait を使う
- 終了順序を `DrainRequested -> WorkerJoined -> OutputFinalized` に分けた。drain 要求は shared state へ記録して通知し、worker join は 10 秒を超えたら component terminate を要求する。それでも終わらない異常系では join せずエラーにして呼び出し側を固めない。MP4 mux finalize は output worker 内で drain 完了後に行い、入力側は pending input / frame count / output error を検査してから色タグを確定する
- 速度比較（2560x1440, 60 fps, 3600 frames, 36 Mbps, queue depth 8, transcoding-speed, RX 9070 XT）: 変更前 9.8167 s / 366.72 fps / 6.112x、変更後 9.1669 s / 392.72 fps / 6.545x。direct mux 化と通知化で低下はなく、この run では約 7.1% 高速だった

### 残る制限

- drain / InputFull / 書込エラーの fault injection は、amffi の concrete component を差し替える encoder trait が無いため今回は実機異常系と状態検査の実装に留まった。模擬 worker による網羅試験には component abstraction の切り出しが必要（後述の 2026-11-28 AMF fault injection 追記で解消）
- 直接 MP4 化は現在の SDR 8-bit H.264・B frame なし AMF 設定を前提にしている。将来 B frame を有効化する場合は DTS/CTS offset を access unit 単位で構成する必要がある

### 2026-11-28 追記: AMF fault injection 用の静的抽象化

- `pipeline/amf.rs` の submit/query/drain/output 書込みを `AmfComponentIo`・`AmfInputContext`・`AmfOutputData`・`AmfOutputWriter` に分け、本番は従来どおり amffi と `H264Mp4Muxer` を使う `FfiAmfComponent` / `FfiAmfInputContext` / `Mp4OutputWriter` を使う。公開 API は `AmfH264Encoder` の薄い wrapper として残し、encoder core は generic な静的ディスパッチなので hot path に trait object を置いていない
- pending input は D3D11 texture と AMF surface の所有権 token のまま output PTS 対応で解放する。drain 要求前の `EOF` は正常終端ではなくエラーにし、output worker が先に止まった待機・drain 失敗・output 変換/書込失敗でも呼び出し側を固めない
- 模擬 component/context/writer/output による回帰試験は `pipeline/amf_tests.rs`。`premature output EOF`、持続する `InputFull`、output cast 失敗、null/empty host buffer、output write 失敗、drain 失敗、finalize 前 drop/cancel の 7 系統で、いずれもエラーまたは drop で終端し、component/context/pending surface/texture の生存カウンタが 0 に戻り、component/context terminate が呼ばれることを確認した。rust-check では `hl-render` unit test 44 件すべて成功
- 測定条件は従来どおり RX 9070 XT、2560x1440 60fps、3,600 frame、36 Mbps CBR、AMF transcoding-speed、queue depth 8。encode-only は合成 NV12 texture、全体測定は `Replay 2026-11-20 20-35-00.mp4` 先頭 60 秒を 240fps→60fps `windowed(equal, blurAmount=1)`、mute、serial encode。全体測定の after は baseline と同じ EditList/CLI 引数で 2 回行った。成果物は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-amf-injection\` の `before-encode2` / `before-full` / `after-encode1` / `after-encode2` / `after-full` / `after-full2`

| 測定 | 指標 | 変更前 | 変更後 | 差 |
|---|---|---:|---:|---:|
| encode-only | elapsed | 8.7275 s | 8.7866 s / 9.0475 s | 1 回目 +0.7%、平均 +2.2% |
| encode-only | encode fps / realtime | 412.49 fps / 6.875x | 409.72 fps / 6.829x、397.90 fps / 6.632x | run ばらつきを含む |
| encode-only | queue blocked / empty polls / max in-flight | 8.260 s / 5,736 / 8 | 7.974 s / 5,641 / 8、8.150 s / 5,478 / 8 | hot path の待ちは悪化なし |
| 全体 60 秒 | wall / renderer elapsed | 26.316 s / 24.843 s | 25.763 s / 25.725 s、23.903 s / 23.829 s | renderer elapsed 平均 -0.3% |
| 全体 60 秒 | realtime / frames | 2.415x / 3,600 | 2.332x / 3,600、2.518x / 3,600 | 平均 2.425x（+0.4%） |

encode-only の 2 回目は起動・finalize を含む total elapsed で数%の run ばらつきが出たが、1 回目は -0.7% 差で、submit 側の queue blocked / empty polls / max in-flight は両 run とも悪化しなかった。baseline と同じ EditList/CLI 引数で行った全体 60 秒測定は 2 回平均で realtime が +0.4%、renderer elapsed が -0.3% で、正常時の速度低下は見られない。どちらも AMF readback は usage transcoding・Speed・CBR 36 Mbps・Baseline・B frame なし・IDR 1,000,000 で一致した。

## 2026-11-28: 相対パス共通入口・素材走査/解析順・停止画・書き出し前診断

- GUI/CLI の書き出しを `render_typed_editlist` に寄せた。型付き EditList・基準ディレクトリー・出力先を受け取り、相対の映像・BGM・LUT・解析参照を基準ディレクトリーから一度だけ絶対化する。GUI は `%TEMP%` へ EditList を書かず、別フォルダーへの保存では `hl-editlist::rebase_editlist_paths` が undo/redo 履歴を含めて相対パスを張り替える
- フォルダー走査は探索世代つきイベントになり、古い走査の probe を破棄する。probe 済み素材の追加で利用者の選択を動かさず、選択素材は解析 FIFO の先頭へ寄せる。初回 12 件の残りは「さらに読む」で 12 件ずつ取得する
- 停止画プレビューは worker 1 本＋最新待ち 1 件の `PreviewQueue` にし、キーへプロジェクト世代を入れた。成功・失敗・ワーカー異常終了のいずれでも active/waiting を必ず終端処理し、旧プロジェクトの結果は表示しない
- 書き出し前に素材・BGM・LUT の解決、出力衝突、MF/AMF の可用性を確認ダイアログへ出す。AMF は r2 の直接 MP4 mux なので ffmpeg は前提にしない。実行中は準備・合成・エンコード・mux・検査を表示し、完了時は実出力・フレーム数・時間・速度・実エンコーダー・fallback warning を表示する
- 任意項目のうち、追加済みキル候補の行を開いたときは対応する output クリップへ seek する。確認/保留と一枠試聴は未対応

回帰試験: `hl-editlist` のパス張り替え/絶対化、`hl-app` の Save As・解析優先 queue・preview queue・scan page/世代・preflight、`hl-render/tests/render_typed_paths.rs`（相対の映像・WAV BGM・`.cube` LUT を typed/file の両入口で描画し、フレーム数・時間・encoder・warning が一致し、stage が準備→合成→エンコード→mux→検査の順で届く）。実アプリ screenshot は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-r3\highlight.png`。

検証: `powershell -File tools/rust-check.ps1` が build / clippy / fmt / deslop / test まで完走し、`OK: build / clippy / fmt / deslop / test all passed` で終了した。

## 2026-11-28: hl-r2 安全性と hl-r3 共通入口の統合

- typed/file どちらの render entry も同じ `finish_atomic_render_result` で色タグ付けと no-overwrite commit を行い、完成前 MP4 は出力先にある job 固有の排他ディレクトリへ置く。typed 共通入口からも r2 の一時領域・上書き禁止が効く
- preflight の出力衝突は引き続き開始不可の Error で、表示は「既存ファイルがあります・上書きはできません」にそろえた。事前に既存ファイルがある場合は書き出しを始めず、開始後に別プロセスが先に確定した競合だけ no-overwrite commit が失敗として検出する

統合後の検証: 最新 `tools/rust-check.ps1`（mutex と `Sync-SharedTargetCheckout` 入り）を完走し、末尾は `OK: build / clippy / fmt / deslop / test all passed`。`render_typed_paths` は typed/file 出力一致に加えて、旧来の予測可能な temp path が触られず job 固有ディレクトリが残らないことを確認した。

## 2026-11-28: キル候補レビューと一枠試聴（hl-s1）

- キル候補に `未確認 / 確認済み / 保留 / 却下` を追加し、解析キャッシュ本体ではなく `analysis-*.user.json` sidecar に fail-open で保存する。却下候補は既定で一覧から隠し、「却下も表示」で確認できる。
- 候補選択で、前 3.0 秒・後 2.0 秒（stepper で変更可）だけを合成済みプレビューとしてループ試聴する。未配置候補は末尾へ仮クリップを足した一時 EditList、配置済み候補は現在の編集を使い、試聴用 EditList では `audioPolicy: keep` にして素材音声も確認する。
- 「クリップを作る」「ここに impact」は試聴中の候補から直接実行でき、成功時に候補を確認済みへ記録する。近い候補は 5 秒以内の切れ目でクラスタ化し、先頭の前余白から末尾の後余白までを 1 クリップにできる。再生位置を手動キル候補として同じ一覧へ追加できる。
- 実アプリ証拠: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-s1-review\analysis-review.png`（`evidence-editlist.json`、cache 付き 20 件の候補一覧。状態・配置が文字で見える）。
- 回帰試験: `hl-app` 単体 20 件と `model_tests` 19 件を含む workspace test が通過。追加した試験は、出力時刻→素材時刻、結合クリップ範囲、未配置/配置済み試聴 EditList、5 秒クラスタ、状態遷移、sidecar 保存/破損 fail-open を覆う。
- 検証: `powershell -File tools/rust-check.ps1` が build / clippy / fmt / deslop / test まで完走し、`OK: build / clippy / fmt / deslop / test all passed` で終了した。

## 2026-11-28: astra レビュー上位 2・5・6・7・8（hl-t2）

- **未保存編集の保護**: 新規作成・別 EditList を開く操作とウィンドウ close を同じ確認経路に寄せ、dirty なら「保存して続ける / 破棄して続ける / キャンセル」を出す。保存に失敗した場合も Save As を取消した場合も遷移せず、現在のモデルと `file_path` を保つ。保存成功後だけ新規作成・open dialog・close へ進む。`EditorModel` は最後に開いた/保存した EditList を保持し、Undo が保存済み状態へ戻ったときは dirty を落とす。
- **EditList 保存の排他一時ファイル**: 固定 `.tmp` をやめ、`<name>.<pid>.<uuid>.tmp` を `create_new` で排他生成し、書き込みと flush 後に Windows `MoveFileExW`（replace あり）で確定する。置換失敗時は自分の一時ファイルだけを回収する。事前に置いた壊れた `editlist.json.tmp` は読まず、2 並列保存後も対象はどちらか一方の完全な JSON になる。
- **波形・拍の素材実体キー**: 解決済みパスを lexical normalize し、サイズと更新時刻を含む `media_key` で waveform・audio bed・解析結果を引く。同じ実体の `./sub/../media.wav` のような表記は同じキーになり、A/B プロジェクトの同名 `music.wav` は別キーになる。波形 chunk と audio bed 完了には job id を付け、現在の active job と一致しない遅延完了は破棄する。表示側はプロジェクトごとの resolved-path→entity-key 対応を使うので、描画 frame ごとに disk metadata を読まない。
- **ドラッグ Undo**: マーカー・音声・クリップ端・speed key の押下では Undo を取らず、`DragUndoRecorder` がドラッグ中の最初の mutation 直前に 1 回だけ記録する。選択だけのクリックで redo を消さず、100 movement event も 1 Undo にまとまる。
- **タイムライン layout**: `clip_spans` が前方累積で全クリップの start/duration を 1 走査で返し、描画データ作成と可視 waveform 要求は同じ span 配列を共有する。hit test と clip reorder も累積配列を使う。`TimeMap::invert` はキーなし/定速 1 キーを直接除算し、従来の 90 回二分探索と毎回の key clone/sort を避ける。

回帰試験: `hl-editlist` の定速 inverse 完全一致、`hl-app` の媒体キー（同一実体の相対表記共有・A/B 同名と内容変更で別キー）、stale waveform job 破棄、排他 temp と 2 並列保存、保存失敗時の dirty/path 保持、保存済み状態への Undo、選択だけの drag で redo 不変、100 移動で Undo 1 回、累積 span と従来 per-clip span の一致。

### 100 クリップ layout 測定

`crates/hl-app/examples/measure_timeline_layout.rs` を実行。従来経路は paint-data pass と visible-waveform pass の 2 pass で、各 `clip_span` が前方尺を再集計し、逆写像 90 回二分探索を再現した。after は 1 回の累積走査と定速直接除算。生 JSON: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\highlight-astra-rank8-timeline.json`。

| 指標 | before | after |
|---|---:|---:|
| 100 clips layout p95 | 53.961700 ms | 0.064200 ms |
| 逆写像呼出回数（paint + waveform の 1 frame 相当） | 10,100 | 100 |
| 全 clip boundary 最大差 | 0 s | 0 s |
