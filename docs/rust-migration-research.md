# Rust 全面移行の調査レポート

作成日: 2026-11-24 / 対象: ClipTrim（C# / .NET 10 / WinUI 3 → Rust + GPUI）
性質: 調査と設計の記録。コードは変更しない。採用は差分試験と既存検証ゲートの合格を条件とする。

## 0. 前提と不変条件（移行で壊せないもの）

docs/technical-spec.md・docs/auto-cut-learning-plan.md から抜粋。

- **無劣化**: `-c copy` 相当。選択した映像・音声パケットの payload・順序・時刻関係を維持。再エンコードに逃がさない。
- **AAC**: 区間に重なる access unit 全保持＋可能なら先行 1 パケット。先行分は MP4 編集情報（elst/roll）で非提示。元の gap/priming/padding を尊重。`hev1` を保持（hvc1 へ自動変更しない）。
- **検証**: 全パケット照合・時刻・設定・境界復号＝通常保存の必須条件。強検証（全復号・再照合）＋ユーザー確認なしに元動画を消さない（fail-closed）。
- **索引**: パケットの ordinal・PTS・DTS・duration・file offset・size・flags・安全境界の根拠（NAL type 20＋VPS/SPS/PPS の存在）が必要。安全境界外を含む範囲は保存計画に入れない。
- **学習**: fail-open。`learning/` は cache/ に置かない。録画の実体キー = パス＋サイズ＋更新時刻。
- **原子的永続化**: 一時 JSON→flush→置換。receipt を rename より先に記録。journal はプロセス間排他。
- **整数時刻**: PTS/DTS/duration は i64、time_base は分子/分母。交差乗算は分子込み。中間演算は多倍長可。JSON の i64 は文字列。

現行構成: Core 8.5k 行 / Media 12.3k 行 / Storage 4.9k 行 / Cli 1.9k 行（計 ≈27.6k）＋ WinUI/Desktop 23k 行（置き換え対象）。
外部依存は ffmpeg.exe / ffprobe.exe / mpv.exe の 3 子プロセスのみで、**C# 側の NuGet 依存は Windows App SDK だけ**という点は移植の追い風。試作（`prototypes/gpui`、gpui-kit 0.9.1 + gpui-pre 0.3.12、mpv.exe `--wid` 埋め込み＋名前付きパイプ IPC）は子 HWND 方式が GPUI で成立することを確認済み。

---

## 1. MP4 解析（ffprobe / パケット索引の代替）

要求仕様: ストリームごとの全サンプルについて「ordinal・DTS・duration・file offset・size・キーフレーム旗・composition offset」、time_base、codec config（hvcC / esds / AudioSpecificConfig）、edit list、境界根拠の NAL レベル確認。

| crate | 版 / 更新 | ライセンス | 適合度 |
| --- | --- | --- | --- |
| **shiguredo_mp4** | 2026.5.0 / 2026-10（canary 2026.6.0） | Apache-2.0 | **第一候補**。demux `Sample` が `timestamp(DTS)` `duration` `data_offset` `data_size` `keyframe` `composition_time_offset(Option<i64>)` を持ち PacketEntry と 1:1 対応。`bitstream::h265`（NAL 解析・SPS 解析・VPS/SPS/PPS 抽出）で安全境界の NAL 根拠も確認できる。EdtsBox/ElstBox/EsdsBox/Hev1Box/Hvc1Box/HvccBox を decode+encode。ゼロ依存・sans-io・`#![forbid]` 系の安全性・100% ドキュメント。Hisui で製品実績（H.265 MP4 の読み書き）。|
| re_mp4 | 0.5.1 / 2026-11 | MIT | 読み取り専用。`Sample{is_sync,size,offset,timescale,decode_timestamp,composition_timestamp,duration}` は揃うが **先頭 CTS=0 に正規化される**（編集情報の適用込み）ため、ファイル上の生 PTS/DTS と一致させたい索引・照合用途には向かない。mux 機能なし。|
| mp4-atom | 0.17.1 / 2026-11 | MIT OR Apache-2.0 | ボックス単位の encode/decode（「解釈は利用側」）。sample table の展開・elst 適用など中間層を自分で書く必要があり、やるなら既存 C# の `Mp4SampleTableReader` 移植と同等の仕事量になる。kixelated（MoQ/hang）が活発に開発中。|
| mp4parse | 0.17.0 / 2023-05 | MPL-2.0 | Mozilla 製・成熟だが実質メンテナンス停滞。公開 API は限定的（Gecko 向け）。採用実績は大きいが生のサンプル位置情報の取得には不向き。|
| mp4 (alfg/mp4-rust) | 0.14.0 / 2023-08 | MIT | 読み書き両対応だが 3 年未更新。HEVC 書き込み・elst の扱いは未検証。|
| symphonia-format-isomp4 | 0.6.1 / 2026-08 | MPL-2.0 | 音声向けストリーミング demux。パケットの file offset/size・キーフレーム旗が公開 API になく索引用途には使えない。AAC デコード側には使える（§3）。|

**判断**: 索引・適格性確認・保存側の読み取りは **shiguredo_mp4 を第一候補**とし、ffprobe 子プロセスは差分試験のオラクル＋非対応入力のフォールバックとして残す。sans-io なので 2.4 GB 級の入力は `memmap2` または `RequiredInput` に従う分割供給で対処する設計にする（`Mp4FileDemuxer` は incremental に必要量を要求する）。残検証: stss 不在ファイル（all-sync 扱い）、co64、ctts v1 の負 offset、断片的/書き込み中ファイルの扱い、elst 付き入力の sample 対応付け。

出典:
- https://crates.io/crates/shiguredo_mp4 / https://github.com/shiguredo/mp4-rs / https://docs.rs/shiguredo_mp4/latest/shiguredo_mp4/demux/struct.Sample.html
- https://crates.io/crates/re_mp4 / https://docs.rs/re_mp4/latest/re_mp4/struct.Sample.html
- https://crates.io/crates/mp4-atom / https://github.com/kixelated/mp4-atom
- https://crates.io/crates/mp4parse / https://crates.io/crates/mp4
- https://docs.rs/symphonia-format-isomp4/latest/symphonia_format_isomp4/

---

## 2. 無劣化 remux（ffmpeg -c copy の代替）

これが全体で最大のリスク。書き出し側が作るべきもの: 正しい stts/stsc/stco(or co64)/stsz/ctts/stss、mvhd/tkhd/mdhd/hdlr（media_timescale 保持）、stsd（`hev1`+hvcC、`mp4a`+esds の写し）、色・geometry・言語、**AAC priming 用の edts/elst**、interleave 順。

| 選択肢 | 版 / 更新 | 評価 |
| --- | --- | --- |
| **ffmpeg.exe 子プロセス維持** | — | 現行契約が実素材で合格済み。Rust 化の初期段階はこれが正解。`ProcessRunner`＋Job Object 相当は試作で再現済み。|
| **shiguredo_mp4 mux** | 2026.5.0 | `Mp4FileMuxer` が `Sample{keyframe,timescale,duration,composition_time_offset,data_offset,data_size}` を受けて `FinalizedBoxes`（`moov_box()` で `&MoovBox` 参照、`Clone` 可、`offset_and_bytes_pairs()` で書き込みバイト列）を返す sans-io 構成。`TrakBox::edts_box` は公開フィールドなので **muxer が elst を吐かなくても、moov を Clone→`EdtsBox`/`ElstBox` を挿入→`Encode` で書き出す**経路が取れる（Encode trait は公開）。要検証: muxer 自体の elst 出力可否、hvcC/esds の写し方（sample_entry を入力側からそのまま渡せるか）、timescale 選択の自由度。|
| ffmpeg-next | 9.1.0 / 2026-11 | WTFPL。全 libav の安全ラッパー（141 依存元、gyroflow のメンテナが共同 owner で活発化）。`av_read_frame`（`AVPacket.pos` で byte offset も取れる）→ サンプル選択 → `av_write_frame` で**技術仕様 §3 が予備案にしていた「libavformat remux worker」を Rust でそのまま実装できる**。課題: ffmpeg-sys-next のリンク（vcpkg/プリビルト DLL 同梱）、LGPL の動的リンク条件の整理、unsafe 境界。|
| rsmpeg | 0.18.0+ffmpeg.8.0 / 2025-08 | MIT。larksuite 製。ffmpeg-next より薄く FFmpeg の設計に忠実。同等の用途に使えるが依存実績は少ない。|
| muxide | 0.5.0 / 2026-10 | MIT/Apache。**mux 専用・demux なし**。H.265/AAC/Opus 対応・faststart 出力・fMP4 対応を謳うが、elst・codec config の外部持ち込み（既存 hvcC/esds の写し）への対応は未確認。個人プロジェクトで新しい（0.5.0）。様子見。|
| mp4 (alfg) | 0.14.0 | 書き込み対応だが未更新 3 年。不採用寄り。|

**推奨の進め方（段階的）**:
1. **移植初期は ffmpeg.exe 子プロセス維持**。Rust 側の `FfmpegExportService` 相当は C# 版と同じ引数・同じ検証を通す。ここは無劣化契約の心臓部なので、確立済みの経路を最後まで残す。
2. 並行して **shiguredo_mp4 mux のスパイク**（実素材で sample 列→remux→現行 OutputVerifier 相当の全項目検証）。elst 注入・`hev1` 維持・codec config 写しが通れば、ffmpeg.exe 同梱を将来的に外せる候補になる。
3. 中間案として **ffmpeg-next の remux worker**（CLI 経由では拾えないサンプル制御が必要になった時点で）。「CLI で契約を満たせない場合は libavformat worker」という既存の設計分岐そのまま。
4. どの経路でも最終判定は **既存の検証ゲート（payload 照合・時刻・境界復号）が正解**。Rust mux は検証を通過したときだけ採用する（fail-closed 側の変更なので慎重さ上限で進める）。

出典:
- https://docs.rs/shiguredo_mp4/latest/shiguredo_mp4/mux/struct.Mp4FileMuxer.html / struct.FinalizedBoxes.html
- https://crates.io/crates/ffmpeg-next / https://github.com/zmwangx/rust-ffmpeg
- https://crates.io/crates/rsmpeg / https://crates.io/crates/muxide / https://docs.rs/muxide/latest/muxide/

---

## 3. デコード系（サムネイル・検証・音声特徴）

| 用途 | 候補 | 版 / 更新 | 評価 |
| --- | --- | --- | --- |
| サムネイル（HEVC） | **ffmpeg.exe 維持** | — | 現行 `-skip_frame nokey` 経路が実績あり（試作でも ~120ms/19枚）。 |
| 〃 | **rust_h265** | 0.4.1 / 2026-11、MIT/Apache | **純 Rust HEVC デコーダーが 2026 年に実用域に到達**。JCT-VC HEVC_v1 全 147 ベクトル合格・FFmpeg と byte-exact・Main/Main10・4 スレッドで 2.5〜3.8 倍。単スレッドは FFmpeg の約 1.5〜1.6 倍遅いと公称。IDR 単独デコードなら十分実用的。新しい crate なので実素材での差分検証は必須。|
| 〃 | rusty_h265 | 0.7.2 / 2026-11、Apache | 同種（HM 参照デコーダー準拠、conformance 147/147、`#![forbid(unsafe)]`）。0.7 系で活発。第二候補。|
| 〃 | heifer-hevc-dec | 0.5.1 / 2026-11 | HEIF 向けだが P/B フレーム対応。映像連続デコード用途は薄い。|
| 〃 | ffmpeg-next | 9.1.0 | libavcodec のハードウェアデコード（d3d11va）を in-process で使える。リンク・ライセンスの整理が必要。|
| 〃 | **Windows Media Foundation** | windows-rs 経由 | `Win32_Media_MediaFoundation` 機能で SourceReader/MFT が使え、D3D11 ハードウェア HEVC デコード→テクスチャが原理的に可能（alhazen-gpui が Windows で採用している方式）。外部 exe ゼロの魅力はあるが、MFT の組み立て（mfplat/mfreadwrite/mfuuid）と D3D11 共有の実装量は中〜大。 |
| 強検証の全復号 | ffmpeg.exe 維持 | — | 43k フレーム全復号は速度勝負。ハードウェアデコードの ffmpeg を外すと rust_h265 のソフトウェア復号で大幅に遅くなる見込み。**当面は維持が結論**。|
| AAC デコード（波形・特徴） | **symphonia-codec-aac** | 0.6.1 / 2026-08、MPL-2.0 | AAC-LC をデコード可能。索引から取った AU を直接渡せるので ffmpeg の PCM 化プロセスを丸ごと置き換えられる。priming/roll の扱いは自前のサンプル選択で制御できるため、symphonia 側の mp4 demux（elst 未対応）を使わない設計にすれば問題ない。`AudioFrameAnalyzer`（RMS/ピーク/ZCR/帯域/フラックス、窓1024・ホップ800・ハン窓・radix-2 FFT）は数値移植。|

出典:
- https://docs.rs/rust_h265/latest/rust_h265/ / https://crates.io/crates/rust_h265
- https://crates.io/crates/rusty_h265 / https://crates.io/crates/heifer-hevc-dec
- https://crates.io/crates/symphonia-codec-aac
- https://github.com/alhazen-rs/alhazen-gpui（MF による Windows GPU デコードの実例）

---

## 4. 再生（mpv）

| 方式 | 状態 | 評価 |
| --- | --- | --- |
| **mpv.exe `--wid` 子 HWND＋JSON IPC（維持）** | 試作済み | **推奨**。GPUI 側が `raw_window_handle` で HWND を取れ、その下に `WS_CHILD|WS_CLIPSIBLINGS|WS_DISABLED` のホスト HWND を作って mpv を `--wid` 埋め込み。名前付きパイプは `\\.\pipe\` を `std::fs::OpenOptions` で開くだけで足りる（追加 crate 不要）。Job Object（KILL_ON_JOB_CLOSE）で孤児化も防止済み。crash 分離・D3D11VA・現行 `MpvLaunchOptions` の引数をそのまま使える。**airspace 制約**: gpui-pre-windows は DComp ターゲットを `CreateTargetForHwnd(hwnd, topmost=false)` で張るため子 HWND は常に GPUI 描画より手前 → ポップアップ/ツールチップは動画の上に出せない（ui-spec §0-5 と整合）。|
| libmpv2（kohsine/libmpv-rs の維持フォーク） | 7.0.1 / 2026-11、LGPL-2.1 | 維持されている。`render` feature はあるが safe wrapper の `RenderParamApiType` は **OpenGL のみ**。|
| mpv 0.42.0 の D3D11 render API | 2026-11-05 リリース | `MPV_RENDER_API_TYPE_D3D11`（render_d3d11.h）が**つい先日追加**。アプリ側 D3D11 デバイスに mpv が直接描けるため、子 HWND をやめて GPUI の D3D11 合成に載せ＝airspace 問題の解消＋オーバーレイ描画が原理的に可能になる。ただし libmpv2 側 wrapper 未対応（`libmpv2-sys` の生 FFI で `mpv_render_param` を組み立てれば使えるはず）、libmpv-2.dll 同梱が必要、crash がアプリを巻き込む、という差分がある。**将来候補として記録、初版は mpv.exe 維持**。|
| alhazen-gpui | 0.7.2 / 2026-11、Apache | GPUI 要素として動く動画プレイヤー（Windows は MF ベースの GPU デコード）。airspace なし・外部 exe なしが魅力だが 184 ダウンロードの新参で、コマ送り・索引照合・世代管理など ClipTrim の要求する精密制御に合うかは未検証。 |
| GStreamer 系（gpui-video-player 等） | — | 外部ランタイム必須。不採用。 |

出典:
- https://github.com/mpv-player/mpv/blob/master/include/mpv/render.h / https://github.com/mpv-player/mpv/releases/tag/v0.42.0 / https://github.com/mpv-player/mpv/pull/17764
- https://crates.io/crates/libmpv2 / https://docs.rs/libmpv2/latest/libmpv2/render/struct.RenderContext.html
- https://crates.io/crates/alhazen-gpui / https://github.com/everpcpc/syncplay-gpui（gpui-kit + mpv JSON IPC の実例）

---

## 5. 基盤ライブラリ（Storage・プロセス・IPC・時刻）

| 用途 | crate | 版 / 更新 | 補足 |
| --- | --- | --- | --- |
| JSON | serde / serde_json | 1.0.229 / 1.0.154 | 既定。**i64→文字列の規約**はカスタムシリアライズで厳密に再現（読みは数値・文字列両対応）。schemaVersion を各型に残す。|
| 原子置換 | atomic-write-file | 0.3.1 / 2026-08、BSD-3 | 専用 crate。flush→置換の保証を確認のうえ採用可。もっとも `AtomicJsonFile`（temp→FlushFileBuffers→置換 retry＋読み取り側の delete 共有）は windows-rs で 100 行強の直接移植でもよい。atomicwrites(0.4.4) でも可。|
| SHA-256 | sha2 | 0.11.1 / 2026-10 | RustCrypto。ストリーミングで全ファイル指紋。|
| ファイル実体 | windows | 0.62.2 / 2025-10 | `GetFileInformationByHandle`（volume serial＋file index）、`CreateFileW` の共有モード（DELETE 共有）、`ReplaceFile`/`MoveFileExW`、`FlushFileBuffers`、Job Object、`IFileOpenDialog`、DPI awareness、MF まで全部網羅。試作は 0.61 使用済み。|
| 名前付きパイプ | **標準ライブラリのみ** | — | mpv IPC はクライアント側だけなので `\\.\pipe\name` を `OpenOptions` で開く（試作で実証）。サーバー側が必要になったら tokio `named_pipe` or interprocess 2.4.9（同期・非同期両対応）。|
| プロセス | std::process + windows-sys | — | `Command`（引数配列・`CREATE_NO_WINDOW`）＋Job Object。duct/command-group は不要。|
| 非同期 | **GPUI の executor ＋ std thread** | — | GPUI は smol 系（async-task 4.7.1）の executor を内蔵し `cx.spawn`/`background_executor` がある。**tokio を入れない**のが試作と同じ方針（IPC は専用スレッド、バックグラウンド生成は thread＋`crossbeam-channel` 0.5.17）。ランタイムの二重化を避ける。|
| 有理数時刻 | num-rational / num-bigint | 0.1.43 / 0.4.8 | time_base 交差乗算の多倍長対応。`num-bigint::BigInt` で C# BigInteger と同じ範囲を担保。|
| 日時 | jiff | 1.0.3 / 2026-11 | receipt/learning の RFC3339 風タイムスタンプに。chrono でも可だが新規なら jiff。|
| ログ | tracing + tracing-subscriber | 0.1.44 / 0.3.23 | ローテーションは小さく自前 or `tracing-appender`。 |
| CLI | clap | 4.6.9 / 2026-11 | `probe/index/export/verify/learn` のコマンド体系を C# 版と 1:1 で揃える（差分試験のため必須）。|
| パス・アプリフォルダー | dirs / known-folders | 7.0.0 / 1.4.2 | `%LOCALAPPDATA%` 解決。known-folders は Windows API 直。|
| ファイル列挙・監視 | notify（任意） | 9.0.0 | フォルダー内の前後録画・書き込み中検出に使うなら。 |
| ファイルダイアログ | windows-rs IFileOpenDialog | — | rfd でもよいが、OS ネイティブ＋依存ゼロ方針なら windows-rs で十分。 |
| 画像 | png / image / fast_image_resize | 0.18 / 0.25.10 / 6.2.0 | サムネイル縮小・キャッシュ PNG。 |
| メモリーマップ | memmap2 | 0.9.12 | 2.4 GB 入力の索引構築・remux 読み取りに。 |

---

## 6. 学習（IRLS・GBDT・Viterbi・特徴量）

**結論: 手書き移植一択。** 理由:

- 現行実装は `ClipTrim.Core/Learning` に依存ゼロで書かれた自前実装（IRLS ロジスティック回帰・深さ 3 ヒストグラム GBDT・Viterbi 復号・録画内頑健正規化・Platt 較正・録画単位 CV・champion/challenger）。**決定性（固定 seed で同じモデル）をテストで固定している**ため、外部 ML ライブラリに換えると係数・木・採用判定の一致が壊れ、既存回帰テスト（Core 287 件の大部分）をオラクルにできなくなる。
- 既存モデルファイル（`learning/models/*.json`）を Rust 側で**そのまま読んで推論できる必要がある**（ユーザーの学習済みデータを捨てない）。モデル JSON のデシリアライズ互換が必須で、これは手移植しかない。

一応の代替リスト: linfa 0.9.0（2026-11、活発。linfa-logistic は L-BFGS 系ロジスティック回帰）、smartcore 0.7.0（汎用 ML、決定性の制御は弱い）、gbdt 0.1.3（2024-01 で停滞）。**いずれも推奨しない**（学習は fail-open で包む設計はそのまま）。

---

## 7. テスト基盤

| 用途 | crate | 版 |
| --- | --- | --- |
| プロパティテスト | proptest | 1.12.0 |
| スナップショット | insta | 1.49.0（JSON 出力のゴールデン比較に最適） |
| ベンチ | criterion | 0.8.2 |
| 差分試験ハーネス | 自前（CLI 同士を呼ぶ） | §9 参照 |

---

## 8. 参考になる Rust 製 OSS

| プロジェクト | スタック | 参考点 | URL |
| --- | --- | --- | --- |
| **votrim** | Rust + libmpv preview + ffmpeg | **ClipTrim に最も近い類似品**。I/O キーで区間マーク・キーフレーム吸着・複数区間・速度プリセット（stream copy 時に境界が吸着される挙動を UI 表示）。GPL-3.0。 | github.com/dowoge/votrim |
| video-trimmer | GTK4 + ffmpeg spawn | 「無劣化カットに特化した Rust アプリ」の定番。GPL-3.0、現役（26.03.1）。 | gitlab.gnome.org/YaLTeR/video-trimmer |
| fast-cutvid | egui + ffmpeg/ffprobe | ネイティブ Rust カッターの別例。Windows ビルドあり。 | github.com/modecir/fast-cutvid |
| ninve | TUI + mpv + ffmpeg | 最小の mpv+ffmpeg 制御例。MIT。 | github.com/Niedzwiedzw/ninve |
| **syncplay-gpui** | **gpui-kit + mpv JSON IPC** | **試作と同じスタックの実動作アプリ**（mpv 起動・パイプ IPC・GPUI UI の実装参照）。 | github.com/everpcpc/syncplay-gpui |
| Gyroflow | Rust + ffmpeg-next + wgpu | ffmpeg-next の最大規模ユーザー（作者が ffmpeg-next の共同 owner）。FFmpeg ラッパー運用の実例。 | github.com/gyroflow/gyroflow |
| **Hisui** | Rust + shiguredo_mp4 | **shiguredo_mp4 を製品で使う録画合成ツール**。H.265/hev1+hvc1 の MP4 読み書きが製品品質で鍛えられている。 | github.com/shiguredo/hisui |
| hang / moq | Rust + mp4-atom | mp4-atom の作者自身による利用例。 | github.com/moq-dev/moq |
| moonfire-nvr / retina | Rust（独自 mp4 writer） | **純 Rust で MP4 を書く NVR**。retina は RTSP→MP4 の実績があり、C# の Mp4SampleTableReader 移植や mux 自前化の参照実装になる。 | github.com/scottlamb/moonfire-nvr / crates.io/crates/retina |
| alhazen-gpui | GPUI + MF/pure-Rust decoders | GPUI 要素のまま動画再生（airspace なし）の新参実例。 | github.com/alhazen-rs/alhazen-gpui |
| lumiere | Slint + libmpv render API | libmpv render API で UI 下に描くパターンの実例（OpenGL 経路）。 | github.com/vgarleanu/lumiere |
| rustmedia | pure Rust remux/trim | ffprobe を正解にした差分検証を歌う新参ツールキット。GitHub のみ・未発表 crate。アプローチだけ参考。 | github.com/arbazkhan971/rustmedia |
| ffmpeg-sidecar | ffmpeg プロセス管理 | 進行状況パース付き ffmpeg 実行ラッパー。自前 ProcessRunner で十分だが、子プロセス運用の参考に。 | github.com/nathanbabcock/ffmpeg-sidecar |

「LosslessCut の完全 Rust 相当品」は存在しない。近い系統は上記 votrim / video-trimmer / fast-cutvid の **外部 ffmpeg に依存するカッター**で、純 Rust demux/mux + 検証までやる例は moonfire-nvr・Hisui の実績が支えになる。

---

## 9. 結論と設計案

### 9.1 モジュール別の方針

| C# 側 | Rust 方針 | 判定 |
| --- | --- | --- |
| Core（範囲・時刻・保存計画・学習） | **手書き移植**（serde, num-rational/bigint のみ）。決定性テストをそのまま移植 | 確定 |
| Probe・適格性（FfprobeProbe/Document/EligibilityValidator） | **shiguredo_mp4 demux/boxes でネイティブ化**＋ffprobe.exe をオラクル/フォールバック | 確定（要差分試験） |
| パケット索引（FfprobePacketIndexer/Mp4SampleTableReader） | **shiguredo_mp4 demux::Sample → PacketEntry**。NAL 根拠は `bitstream::h265` | 確定（要差分試験） |
| Codec config（hvcC/esds） | shiguredo_mp4 boxes（`HvccBox`/`EsdsBox`/`Mp4aBox`）で読み取り・写し | 確定 |
| Export（FfmpegExportService/ExportPackets） | **初期: ffmpeg.exe 維持**。次期: shiguredo_mp4 mux（elst 挿入は moov Clone→encode）or ffmpeg-next remux worker | 段階的 |
| 検証（OutputVerifier/StrongVerification） | パケット照合・時刻・設定は Rust ネイティブ化。**境界/全復号は ffmpeg.exe 維持**（hwaccel）。rust_h265 は境界単発デコードのみ候補 | 段階的 |
| サムネイル | **初期: ffmpeg.exe 維持**。代替: rust_h265（IDR 単独）or MF D3D11 | 段階的 |
| 波形・音声特徴 | **symphonia-codec-aac**＋`AudioFrameAnalyzer` 数値移植 | 確定（比較的容易） |
| mpv 再生 | **mpv.exe `--wid` + IPC 維持**（試作コードの延長）。libmpv2+D3D11 render API は将来候補 | 確定 |
| Storage（session/receipt/learning/原子置換/journal） | **手書き移植**。serde + atomic-write-file or windows-rs 直接実装。Windows 共有モード・journal mutex の再現に注意 | 確定 |
| CLI | clap で同じコマンド・同じ JSON スキーマ（**差分試験の要**） | 確定 |
| UI（WinUI/Desktop 23k） | **GPUI + gpui-kit 新規構築**（試作の延長）。XAML は移植しない | 確定（最大工数） |

### 9.2 Cargo workspace 構成案

```text
cliptrim/
  Cargo.toml            # workspace
  crates/
    cliptrim-core       # 時刻(Rational/BigInt)・範囲・ExportPlan・学習全般。依存: serde, num-*, thiserror のみ（C# の「依存ゼロ」規約を踏襲）
    cliptrim-media      # mp4 読み取り(shiguredo_mp4)・索引・適格性・export/verify・mpv IPC・thumbnail/waveform/audio feature
                        #   feature: "tools-cli"（既定, ffmpeg/ffprobe/mpv 子プロセス）
                        #   feature: "rust-mux"（shiguredo_mp4 mux 経路・実験）
                        #   feature: "rust-hevc"（rust_h265 デコード・実験）
    cliptrim-storage    # 原子 JSON・session/receipt/learning store・cache 管理・journal（windows-rs 依存許可）
    cliptrim-cli        # cliptrim probe|index|export|verify|learn — C# 版と同じ引数・同じ JSON スキーマ
    cliptrim-app        # gpui + gpui-kit + windows-rs（子HWND・Job Object・ダイアログ・DPI）
  tests/
    fixtures/           # 既存テスト素材の参照（リポジトリの out/ や CLIPTRIM_MEDIA_TESTS 素材と共有）
    differential/       # C# CLI との突き合わせハーネス
```

原則: `cliptrim-core` は UI・メディア・OS に依存しない（現行と同じ境界）。`cliptrim-media` のプロセスアダプタは `probe/index/export/verify` の同じ trait 契約（現行の process adapter 設計を継承）。

### 9.3 移植順序（おおよその依存順）

1. **Workspace 骨組み + cliptrim-core 全移植**（範囲・時刻・計画・selector・learning 系ロジック＋Core 287 テスト相当の移植）。~2-3 週。
2. **cliptrim-storage**（原子 JSON・session/receipt/learning 永続化・cache/journal）。~1-2 週。**既存 C# が書いた JSON を読めること**が合格条件。
3. **cliptrim-media 読み取り側**（mp4 demux・索引・probe・適格性）＋ `cliptrim-cli probe/index`。**C# CLI と同素材で JSON 突き合わせ**。~2-3 週。
4. **cliptrim-media 書き込み側**（export via ffmpeg.exe・verify のネイティブ化・強検証）。`cliptrim-cli export/verify` を C# 版と突き合わせ＋既存 IntegrationTests 相当。~3-5 週（**最大の不確実性**。mux スパイクはここ）。
5. **再生・サムネイル・波形・音声特徴**（mpv IPC は試作済み・symphonia AAC）。~2-3 週。
6. **cliptrim-app（GPUI）**（試作から本体機能へ: クリップ一覧・確認フロー・録画キュー・削除確認・学習パネル）。~4-8 週（23k 行の UI 再実装が最大工数。UiHarness 相当の headless 検査は早期に作る）。
7. **結合・配布・受け入れ**（x64 配布物・実機受け入れ試験・削除ゲートの実機確認）。~2-3 週。

概算合計: **15-26 週**（1 人換算・フルタイム相当）。4・6 が分散の主因。

### 9.4 既存 C# テストを回帰の正解にする方法

- **CLI オラクル差分試験（最重要）**: C# 版 `cliptrim probe|index|export|verify` を残したまま、Rust 版同名コマンドと**同じ素材・同じ引数で実行し、出力 JSON をキー単位で突き合わせる**（insta でゴールデン化）。probe/index は全フィールド一致、export は**出力の検証レポート内容一致**（sample 列・時刻・config・境界）、verify は verdict 一致。差分試験は既存の実録画（2.38 GB・172 境界）と `CLIPTRIM_MEDIA_TESTS` 系素材を使う。MP4 書き出し物は管理情報の正規化差が出てよいので**「検証レポートが一致」**を合格基準にする（ファイルバイト一致ではない）。
- **ユニット移植**: Core/Storage のテストは 1:1 移植（決定性・fail-open・削除ゲート条件・JSON スキーマ互換）。Media は ffprobe 依存部分を差分試験に変換。
- **プロパティ層**: ランダムな (Rin, Rout) と安全境界集合で「計画が安全境界外を含まない」「希望位置を欠かさない」等の不変条件を proptest で網羅。C# で生成したランダムケース JSON を Rust 側でも食わせられるよう、テスト入力は JSON 化して共有する。
- **統合**: 既存 IntegrationTests のシナリオ（全 172 境界・前後 1 フレーム・GOP 単位・日本語パス・複数音声・無音・中断・容量不足）を Rust 側で同じ素材に対して実行。**削除ゲートの fail-closed は C# 版・Rust 版の双方で同じ拒否ケースを通す**。

### 9.5 危険箇所（上位 5 つ）

1. **純 Rust mux の無劣化適合** — elst（AAC priming 非提示）・`hev1` 維持・codec config/geometry/言語の写し・interleave を shiguredo_mp4 で実現できるかは未検証。最悪でも ffmpeg.exe 維持で逃げられる設計にすること（feature flag 経由）。
2. **shiguredo_mp4 demux と ffprobe の意味差** — stss 不在、ctts v1 負 offset、elst 付き入力、壊れかけ・書き込み中の MP4 で索引が食い違うと安全境界の判定が変わる。差分試験で潰しきるまで ffprobe を併用。
3. **全復号検証の速度** — rust_h265 系はソフトウェア復号（FFmpeg 単スレッドの約 1.5-1.6 倍遅）。43k フレームの強検証を hwaccel ffmpeg から外すと体感が悪化し得る。**強検証は当面 ffmpeg.exe 前提**で設計。
4. **Windows まわりの細かい意味差** — `ReplaceFile` vs `MoveFileEx`、DELETE 共有での読み取り、削除直前の handle 取り直し、ハードリンク/reparse の実体判定、長いパス・UNC、DPI/モニター移動。いずれも「同じ Win32 API を呼べる」だけでなく「同じ共有・順序・再試行」を再現する必要があり、削除ゲートは fail-closed 側の回帰試験を厚く。
5. **GPUI エコシステムの移り変わり** — longbridge フォーク（gpui-pre 0.3.14 / gpui-kit 0.11.0、試作は 0.3.12 / 0.9.1 ピン）と upstream Zed の差分・IME・airspace・描画バックエンドの未検証領域。バージョン固定と試作での事前潰し（IME・エアスペース・高リフレッシュ）が前提。

（次点）**FFmpeg/mpv のライセンスと同梱形態**: ffmpeg-next/libmpv2 の in-process 化は LGPL の動的リンク管理（dll 同梱・再リンク可能性）をプロセス内へ持ち込む。exe 子プロセス維持は現在のライセンス整理をそのまま保全する利点でもある。

### 9.6 補足: 移行をまたぐ互換性

- セッション/receipt/learning は **C# 版が書いた既存 JSON を Rust 版が読める**こと（schemaVersion を生かす）。i64→文字列規約・日時フォーマット・`FAKEVOL` 等の識別子も含めて。
- 録画の実体キー（パス＋サイズ＋更新時刻）は `LearningSignalCache.KeyOf` と同じ式で。
- 削除対象は元動画 1 件のみ・ハードリンク/reparse 判定は `Win32FileIdentity` 相当を windows-rs で再現。
- OneDrive 配下のリポジトリ問題（learning-plan A7）は Rust でも同じ（target/ の同期・ロック）。

---

## 付録 A: 採用候補一覧（2026-11-24 時点の確認値）

| crate | version | 最終更新 | ライセンス | 主な役割 |
| --- | --- | --- | --- | --- |
| shiguredo_mp4 | 2026.5.0 (canary 2026.6.0) | 2026-10 | Apache-2.0 | MP4 demux/mux・hvcC/esds/elst・h265 NAL |
| symphonia-codec-aac | 0.6.1 | 2026-08 | MPL-2.0 | AAC-LC デコード |
| rust_h265 | 0.4.1 | 2026-11 | MIT/Apache | 純 Rust HEVC デコード（実験枠） |
| mpv.exe（外部） | 0.42.0 | 2026-11 | GPL-2.0/LGPL | 再生（`--wid` + IPC）。D3D11 render API 追加 |
| libmpv2 | 7.0.1 | 2026-11 | LGPL-2.1 | libmpv バインド（将来候補） |
| ffmpeg-next | 9.1.0 | 2026-11 | WTFPL | libav バインド（remux worker 候補） |
| windows / windows-sys | 0.62.2 / 0.61.2 | 2025-10 | MIT/Apache | Win32/COM/MF/D3D11/Job Object/ファイル実体 |
| serde / serde_json | 1.0.229 / 1.0.154 | 2026 | MIT/Apache | 永続化・IPC |
| sha2 | 0.11.1 | 2026-10 | MIT/Apache | 指紋・payload 照合 |
| num-rational / num-bigint | 0.1.43 / 0.4.8 | 2025-01 / 2026-07 | MIT/Apache | 有理数時刻・多倍長 |
| atomic-write-file | 0.3.1 | 2026-08 | BSD-3 | 原子置換（または自前） |
| memmap2 | 0.9.12 | 2026-10 | MIT/Apache | 大容量入力 |
| rayon / crossbeam-channel | 1.12.0 / 0.5.17 | 2026 | MIT/Apache | 並列・スレッド間 |
| clap | 4.6.9 | 2026-11 | MIT/Apache | CLI |
| tracing(-subscriber) | 0.1.44 / 0.3.23 | 2025-12/2026-03 | MIT | ログ |
| jiff | 1.0.3 | 2026-11 | MIT/Unlicense | 日時 |
| proptest / insta / criterion | 1.12.0 / 1.49.0 / 0.8.2 | 2026 | MIT/Apache | テスト |
| gpui-pre / gpui-kit | 0.3.14 / 0.11.0 | 2026-11 | Apache-2.0 | UI（試作は 0.3.12 / 0.9.1 ピン） |
| thiserror / anyhow / smallvec / bitflags / hex / indexmap | 最新安定 | 2026 | — | 基本 |

不採用・保留: mp4（未更新）、mp4parse（停滞・API 不足）、re_mp4（正規化・read only）、mp4-atom（低レイヤー）、muxide（demux なし・elst 未確認・新参）、symphonia-format-isomp4（索引情報が取れない）、gbdt（停滞）、linfa/smartcore（決定性互換を失う）、tokio（GPUI executor と二重化）、GStreamer 系（外部ランタイム）、alhazen-gpui（新参・制御粒度が未検証）。
