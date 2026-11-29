# ハイライトエディタ(仮称)設計書

クリップ編集専用のRust製ビデオエディタ。Vegas Proのレンダリングに着想を得た、
ハイライト動画制作のための自作アプリの設計方針書。
2026-11-27 設計議論の記録。

> **状態: 継続（2026-11-28、利用者の決定で撤退を取り消し）**
> 一度は Phase 0 の撤退基準「エンドツーエンドで実時間 3 倍以上」に届かず撤退した（MF エンコードで 1440p60 2.04〜2.15x）。
> その後、エンコードを Media Foundation から **AMF の直接呼び出し**（TRANSCODING+SPEED）に替えると、
> 240fps 1440p HEVC → 60fps windowed ブレンド → H.264 の書き出し全体が **1440p60 2.50x・1080p60 2.88x** になった
> （エンコード単体は MF の約 2.1 倍速、画質差は PSNR 約 39dB・SSIM 0.98 前後）。利用者が「1440p60 で 2.5 倍なら十分」と判断し、
> **基準を「1440p60 で実時間 2.5 倍以上（AMF 直結）」に改めて再開**した。参考: Vegas Pro 2026 は同条件で 0.33〜0.41x。
> 頭打ちは RX 9070 XT の映像エンジン（VCN 5.0 が 1 基、デコードとエンコードで共有）。さらに速くする候補は
> `docs/research/gpu-3x-codex.md` の案 2（録画に HEVC の時間階層）と案 3（iGPU の VCN でエンコード）。案 3 は 2026-11-28 の encode-only 実測で iGPU 1440p60 H.264 が平均 187.6fps（3 run 180.4–193.2fps）だった。利用者方針で cross-adapter encode を試作し、単体 probe では D3D12 `SHARED_CROSS_ADAPTER` buffer/fence の round trip が成立したが、production render では最初の copy で `DXGI_ERROR_DEVICE_REMOVED` になり end-to-end 出力を得られなかった。したがって案 3 は 2026-11-28 に打ち切り、`--encoder-adapter igpu` は experimental opt-in のまま既定化しない。詳細は highlight-phase0-results.md の SHARED_CROSS_ADAPTER probe と打ち切り判定節。
> 撤退中に未完だった細目: 再生プレビューの AV 同期の最大値（scanout 基準で最大 1.2 frame）、命中音の再現率（P0.63/R0.24）。
> 実験ブランチ: `pity-zxcv/hl-z3`（iGPU）、`pity-zxcv/hl-z1`（scanout 計測）。
> 2026-11-29: 演出の型（style JSON）・MCP の型適用・AMF 品質優先を追加。測定と制約は `docs/highlight-phase5-results.md`。
> 2026-11-30: legacy full-frame キルフィード検出の修正実験は 12 本開発集合で改善したが、未使用 4 本 blind test で旧 detector の rows F1 0.871 に対し 0.860 と上回らず却下した。既定 detector は旧挙動のまま。比較と残件は `docs/highlight-phase5-results.md` hl-w6 節。

## 背景・目的

ワークフロー全体像:

```
OBSのインスタントリプレイ(1本数分・大容量)
  → ClipTrim(既存): 学習した切り方で末尾を自動トリムし、無劣化(パケットコピー)で保存
  → 本アプリ(新規): ハイライト集の編集(カット・音楽・演出)
  → 完成動画(投稿用)
```

### なぜ自作するか

- Vegas ProはレンダリングパイプラインがCPU中心で遅い(実測: CPU 74%張り付き、GPU Compute 0%)
- 素材は全て自分のOBS録画 = コーデック・解像度・fpsが統一されている。
  汎用NLEが抱えるフォーマット地獄が最初から存在しない
- 自分専用なので、必要な機能だけを正確に実装できる

### スコープの鉄則

**汎用NLE化 = 死。** ハイライト集専用。スコープを広げないことが完成の絶対条件。

## アーキテクチャ

3層構成。タイムラインはJSON EditListとして表現され、これが唯一の正(source of truth)。

```
人間 → GUI(カット編集・音楽配置)   ┐
                                  ├→ 共通タイムラインドキュメント(JSON EditList)
AI   → MCPサーバー(かっこいいEdit) ┘            ↓
                                  ヘッドレスレンダリングエンジン
```

- エンジンはヘッドレスファースト。GUI無しで全機能が動くこと
- GUIとMCPは同じデータを編集する2つのフロントエンドに過ぎない
- これにより「人間が土台を作りAIに仕上げさせる」「AIの成果をGUIで手直し」が摩擦ゼロで可能

### EditList の第一級の型

OTIO(OpenTimelineIO)の時間・構造の概念(RationalTime・TimeRange・Clip/Track/Gap/Marker)は借りるが、
OTIO は速度カーブとエフェクトを表せないので**正本は独自スキーマ**。OTIO 等は書き出し形式として後付けする。
最初から次を型として持つ(実装が後の段階でも型は予約する):

- **`timeMap`**: 出力時刻→ソース時刻の単調増加写像。UIは速度グラフで見せるが、正は積分済みの `T(t)`。
  ビート位置(出力時刻)とキル時刻(ソース時刻)を結ぶ制約を置ける。速度は映像だけに効き、音声は `audioPolicy`(mute / keep / pitch-preserve)で別指定
- **`frameSynthesis`**: 区間ごとの `blend`(blend2 / windowed + 重み)・`interpolate`(off / mv / rife)・`nearest`
- **`effects`**: キルイベントに束ねたプリセット(`impact(punch, shake, flash, intensity)`)。内部でキーフレームに展開する
- **素材の属性**: `sourceType`(ライブ録画 / リプレイ POV / リプレイ自由カメラ)、色空間(BT.709/2020・limited/full)、fps・GOP 長
- **`smartRender`**: 区間がパケットコピー可能か(無加工・キーフレーム境界)
- **`analysisRef`**: 解析結果(イベント列・ビート)への参照
- **`delivery`**: 出力レイアウト(16:9 / 9:16)。タイムラインとは分ける(後述)

### 基盤の再利用

ClipTrimのRustクレート群を土台として転用する。ClipTrimのRust移行完了が本アプリの基盤作りを兼ねる。
ClipTrimは2026-11-25時点でffmpeg/ffprobeを配布物から外し、すべてプロセス内で動いている。
流用できるのは次のとおり(外部プロセスに戻る設計にしない):

| 用途 | ClipTrimの実装 |
|---|---|
| MP4読み取り・索引・安全境界(キーフレーム) | `cliptrim-media`(shiguredo_mp4) |
| 無劣化書き出し | `cliptrim-media` の自前mux(ボックス直接構築) |
| 検証・強検証 | sample_table + rust_h265(GOP並列の全復号) |
| サムネイル・HWデコード | Media Foundation(NV12/P010、BT.709/BT.2020) |
| 波形・音声特徴 | symphonia-codec-aac |
| プレビュー再生 | `hl-render` の再生プレビュー。D3D11 で合成し、GPUI 用に小さい BGRA フレームだけ読み戻す |
| GUI基盤 | GPUI(vendor: 待機中vsync停止パッチ・GPU backdrop-filter)、Frostテーマ |

## レンダリングパイプライン

```
素材(OBS録画: Phase 0 で確認済み = HEVC Main 8bit NV12・2560×1440・240fps・BT.709・GOP 250・約 80〜90Mbps・AAC 48kHz)
  → HWデコード(Media Foundation / D3D11 テクスチャ)
  → GPU合成・エフェクト(D3D11 コンピュートシェーダー)
  → HWエンコード(既定は AMF 直接呼び出し。非対応形式や初期化失敗では Media Foundation へ自動 fallback)
```

**GPUはD3D11にそろえる。** MFのHWデコード出力とAMF/MFのHWエンコーダーはD3D11テクスチャのまま流す。
wgpu(DX12)を挟まないことで、D3D11↔DX12の相互運用という難所そのものが消える。
2026-11-27のプレビュー実装では、GPUI の公開 `RenderImage` が CPU 画像入力で、アプリ側から DirectX 共有テクスチャや内部 atlas を差し込めないことを確認した。そのため再生プレビューだけは合成済み FP16 を GPU 上で小さい BGRA へ変換し、staging 経由で読み戻す。書き出しパイプラインは従来どおりテクスチャのまま HW エンコードへ渡す。
ffmpegのAMF encoderは使わない。AMF 直結経路では ffmpeg を elementary stream の donor MP4 化だけに使い、最終 MP4 は自前 packet mux が書く。

**既定エンコーダー(2026-11-28)**: 8-bit SDR H.264 の hardware encoder 出力は `auto` 既定で AMF `TRANSCODING+SPEED`・queue depth 8 を直接使う。`amfrt64.dll` が無い・初期化に失敗する・HEVC/10bit/HDR/software encoder など非対応の組み合わせでは MF へ fail-open で切り替わり、警告をレポートに残す。CLI は `--encoder mf|amf|auto`（既定 `auto`）。この選択は全体を再エンコードする書き出しと parallel encode に適用する。音声つき H.264 では映像 AMF・音声 MF AAC companion を packet mux で結合する。smart render の bridge/reencode piece は copy 区間と連結されるため全体の `--encoder` とは切り離し、MF を既定にする。現時点では smart render 側に override はなく、利用者が `--encoder amf` を明示しても piece だけは MF に固定し、その旨の警告をレポートに残す。AMF の SPS/PPS は MF 素材と一致せず、複数 sample description になると ClipTrim `sample_table` が再入力を拒否するためである。

**Phase 0 で分かったボトルネック**: GPU の映像エンジン(AMD はデコードとエンコードが同じエンジン)。
240fps 素材は等速区間でも毎秒 240 枚のデコードが要り、デコードだけでエンジンが 94% に達する。
ブレンド(3D エンジン 5% 前後)や合成は軽い。CPU への読み戻しは最悪(1.35x)なので、テクスチャのまま流す方針は正しい。
速くする余地は「エンコードを CPU と分け合う」(MF software H.264 は low-latency 解除で 2.0〜2.2x、映像エンジンを 73% に下げる)。
HW エンコードと CPU エンコードにタイムラインを区間で振り分けて並列に書く構成は未検証で、次に試す価値がある。

### スマートレンダリング(本アプリの独自優位性)

Vegasは無条件に全フレーム再エンコードするが、本アプリの素材はClipTrim由来で均一なため:

- **ハードカットのみの無加工区間 → 再エンコードせずパケットコピー**
- 加工区間(トランジション・速度変更・エフェクト)のみGPUレンダリング

これにより画質劣化ゼロ+実時間の何十倍もの速度が理論上可能。
**商用エディタに存在しない構造的優位**であり、Vegas互換ではなくVegas以上たりうる部分。
半分はClipTrimに既にある(キーフレーム単位の無劣化カット・自前mux・強検証)。
本当に難しいのは**GOPの途中で切ったときにその部分だけ再エンコードしてつなぐ**こと
(HWエンコーダーの出力のSPS/PPSを元の録画にそろえるのが難しい)。そこで段階を分ける:

1. まず全再エンコードで動くものを作る
2. 無加工区間は**キーフレーム位置でのみ切れる**という制約つきでパケットコピー(ClipTrimの安全境界をそのまま使う)。
   UI で「このカットをキーフレームに吸着すれば再エンコードを避けられる」と示す
3. GOP途中の部分再エンコードは最後

SPS/PPS・extradata・音声サンプル・タイムスタンプをバイト単位の試験素材で検証し、
失敗したら全再エンコードへ自動で落とす(検証なしに「パケットコピー」と呼ばない)。

**注意(Phase 0 で判明)**: パケットコピーは**素材と出力の fps・解像度・コーデックが同じとき**しか使えない。
現在の録画は 240fps で、出力は 60fps(フレームブレンドでモーションブラーを付ける)なので、
**ブレンドして 60fps で出す作品ではスマートレンダリングはほぼ効かない**(全区間が再エンコードになる)。
効くのは「60fps で録った素材を 60fps のまま出す」場合や、240fps のまま書き出す素材用の中間ファイルに限られる。
このため優先度は下げ(Phase 4 のまま)、速さの柱は「GPU で全再エンコード」の側に置く。

### GPU間連携の現実的方針

上記のとおりD3D11にそろえれば、デコード→合成→エンコードはテクスチャのまま渡せる。
CPUへの読み戻しが要るのは解析(MCPのフレーム抽出)と波形だけ。

## 必須機能

### フレームブレンディング(最重要・ユーザー愛用機能)

Vegas Proのフレームブレンディング相当。スロー再生時に隣接フレームをブレンドして滑らかにする。

```
出力時刻t → ソース時刻t'(timeMapで変換)
→ [足りなければ補間で中間フレームを作る]
→ 時間窓に入るフレームを重み付き平均(GPUシェーダー)
```

- 実装コストの本体は**ベロシティエンベロープ**(timeMap とキーフレーム編集)
- デコードは逐次前進のみで済む(ランダムアクセス不要)。リングバッファで窓の分のフレームを供給

**2 つのモード**(調査: [research/edit/techniques.md](research/edit/techniques.md))

1. **blend2**(Vegas 相当の最小実装): t' を挟む前後 2 フレームを線形補間。軽く、速度カーブと相性がよい
2. **windowed**(f0e/blur 互換): 時間窓の N フレームを加重平均。
   `frame_gap = in_fps / out_fps`、`window = 奇数に丸める(frame_gap × blur_amount)`、重みは正規化。
   重み関数: equal / vegas 風(全 1 または両端半分。公開の再現実装からの推定で Vegas 公式の式ではない) / pyramid / gaussian_sym / custom

- ブラー量は `blur_amount` に加えて**シャッター角**でも表示する(180° 自然・270° 強め・360° 残像)
- 区間ごとに `nearest` に切り替えられる(キルの瞬間の二重像を避ける)
- 合成は `R16G16B16A16_FLOAT` で行いバンディングを避ける。既定はガンマ空間の平均、設定で linear-light

**実効 fps の表示**: 速度カーブを付けたら、素材 fps × 速度 = 実効 fps を常に表示する
(60fps 素材の 0.5x = 30fps、0.25x = 15fps / 120fps 素材の 0.5x = 60fps)。
実効 fps が出力 fps の半分を下回る区間は警告し、補間を提案する。

**足りないフレームは補間で作り、そのあとでブレンドする**(f0e/blur の標準の流れ。例: 60fps を 5 倍に補間してから窓で混ぜて 60fps へ)。
補間で崩れた 1 枚も前後と平均されるので目立たない。補間したフレームをそのまま見せる方式(Twixtor 型)より破綻に強い。
Valorant で補間が苦手な場面と対策:

| 苦手な場面 | 対策 |
|---|---|
| クロスヘア・キルログ・HUD の歪み | 静止領域をマスクし、そこは元フレームを使う。HUD は位置が固定なのでテンプレートを持てる |
| カットの境目・フラッシュ・スモーク | シーン切り替わりと急な輝度変化を検出し、前後は補間を切って単純ブレンドに戻す |
| 重い | 実効 fps がしきい値を下回る区間だけ自動で補間する |

補間の段階: (1) ブロック単位の動き推定(SVP/mvtools と同じ考え方)を D3D11 コンピュートシェーダーで実装。プレビューでも使える速さで、依存も D3D12 との受け渡しも増えない。
(2) 最終書き出し専用で任意に RIFE(ONNX Runtime + DirectML = D3D12 なのでテクスチャ共有が要る)。
補間は「足りない分を目立たなく埋める」役で、素材に写っていない一瞬の動きは作れない。スローの質の本命は録画 fps(120fps 以上を推奨)。

### その他の編集プリミティブ

- カット/トリム/分割/並べ替え(基盤)
- トランジション: まずハードカット+クロスフェードのみ(これで十分かっこいいものは作れる)
- **デジタルズーム/パンチイン**: transformキーフレーム(x/y/scale/rotation・crop 中心・イージング)で実現。3 種類に分ける:
  - Impact Punch: キル確定に合わせて数フレームで寄って戻す(例: 100→112→100%、3+4 フレーム)
  - Track Punch: 照準や敵へ crop 中心を追従させながら寄る(縦型の reframe にも使う)。追従に失敗したら中央ズームへ
  - Cinematic Push: 0.5〜1.5 秒かけてゆっくり寄る
- **シェイク**: seed・振幅・周波数・減衰・x/y/rotation の個別係数を持つ生成器(例: 20px・12Hz・0.4〜0.6 秒で減衰)。
  変形は時間窓の各サンプル時刻で評価してから平均するので、ズームやシェイクにも本物のモーションブラーが付く
- **フラッシュ**: 1〜2 フレームの露出パルス。頻度に上限
- **エフェクト予算**: キルの格(通常 / マルチ / クラッチ / 最終)で演出の強さを変える。区間ごとの密度
  (10 秒あたりのシェイク・フラッシュ・速度変化の数)を計算し、AI にも「うるさすぎ」を検査させる
- テキスト/字幕オーバーレイ
- LUTカラコレクション: `intensity` 0〜1 を必ず持つ(既定 50〜70%。HUD と敵の視認性を壊さない)。clip 単位と全体の両方に掛けられる
- 音声: BGM+ゲーム音のミックス、ダッキング、フェード(非圧縮ドメインの単純計算、CPUで十分)
- **縦型(9:16)は切り抜きではなく配置の問題**として扱う。16:9 のタイムラインと出力レイアウト(`delivery`)を分け、
  crop-center / 背景ぼかしの上に全体を置く の 2 モード、クリップごとの pan キーフレーム、
  キルログやミニマップが切れることの表示、プラットフォームの UI と重なる下部・右端の安全領域を持つ
  (1080p を高さいっぱいで切ると幅は約 608px でキルログが消える)

### 音合わせ(ビート同期)

BPM の格子ではなく**実際のアタック(オンセット)**に合わせる。合わせる先もクリップの頭ではなく、
キル確定・命中音・大きなカメラ移動の確定フレーム。強拍はカット、弱拍はパンチイン/シェイクに使い分ける。

- 表示は 3 層: 波形 / オンセット候補 / 確定したマーカー(種類と重み: downbeat / snare / bass drop / manual)
- ±1 フレームの微調整(複数マーカーの一括移動)と、ずれの ms 表示。60fps で ±2 フレーム以内を緑、±3〜4 を黄、それ以上を赤
- ビート検出は Ellis の動的計画法(librosa 系)を自前か寛容ライセンスの crate で。
  aubio(GPLv3)・Essentia(AGPLv3)・madmom のモデル(CC BY-NC-SA)は直接組み込まない

## MCPサーバー設計(AI自動編集)

「かっこいいEdit」をAI(Claude等)に自動で作らせるためのMCPツール群。

### 設計思想

「かっこいい」の判断力はAIモデルの仕事。エンジンは**表現のプリミティブを漏れなく正確に提供する**ことに集中。

### ツール群

AIの仕事は一発生成ではなく、**解析 → 構造化イベント → 少数フレームでの判断 → プロキシ書き出しで確認** の反復
(研究: EditDuet・LAVE・AVT も反復評価が効くことを示す。調査: [research/edit/automation-ai-oss.md](research/edit/automation-ai-oss.md))。
全フレームをVLMに渡す設計はコストと遅延が大きいので取らない。

**1. 解析系(最重要 — AIは見えないものを編集できない)**
- 任意時刻のフレーム抽出(個別フレームと低解像度のコンタクトシート)
- **イベント列(`AnalysisDocument`)**: キル候補を段階ごとに別イベントとして出す
  (発射: 弾数の減少・マズルフラッシュ / 命中: ヒットマーカー・ダメージ音 / 確定: キルログの行の出現 / 文脈: ラウンド・スコア・残り時間・1vX・設置/解除)。
  検出は Valorant 専用の固定 ROI + テンプレート/YOLO + 時系列の平滑化(Vanguard があるのでメモリ読み取りはしない)。
  各イベントに confidence と根拠のフレームを付ける。リプレイ素材(HUD 非表示・自由カメラ)では confidence が下がることを示す
- 音楽解析: オンセット・downbeat・セクション・エネルギー
- シーンチェンジ検出

**2. 編集構築系**
- EditListの全操作(配置・トリム・速度カーブ・トランジション・テキスト・音声)。演出はプリセット単位(`impact(...)`)で置く
- 検査: エフェクト密度・音合わせのずれ・実効 fps の警告を返す

**3. フィードバックループ系(キラー機能)**
- 「この区間だけプロキシレンダリング→フレームを返す」。AIが時刻・解像度・fpsを指定できる
- AIが編集結果を自分で見て直すループ。人間の編集者の「プレビュー確認→調整」そのもの

**道具は少なく、変更は必ず読み戻す。** 数百の道具を並べた既存の Premiere/Resolve 向け MCP は実機で動かない例が多い。現在の道具は 15 個:
`inspect_editlist` `analyze_media` `analyze_media_batch` `get_analysis_batch_status` `scaffold_editlist` `create_clip_from_kill_event` `import_beat_markers` `align_clip_to_beat` `get_frames` `set_editlist` `validate_editlist` `render_proxy_segment` `get_rendered_frames` `list_styles` `apply_style`。
すべての変更は取引 ID を返し、入力・EditList のハッシュ・書き出し設定・検証結果を記録する。読み戻しで確認できない変更は失敗扱い。
生の ffmpeg コマンドを AI に自由に実行させる形は取らない。

AI 向けの使い方は、まず `analyze_media_batch` で複数素材を投げ、`get_analysis_batch_status` で進捗と item ごとの構造化 error を読む。解析は hl-analysis の共有 cache を使い、同じ path+size+mtime+options は 2 回目以降すぐ返る。`analyze_media` / batch response の event には `id` と `eventIndex` を付ける。`scaffold_editlist` が media metadata から width/height/fps/duration/colorSpace/sourceType を埋めた EditList を作り、`create_clip_from_kill_event` が event id から sourceId/sourceTime を内部解決してクリップを作る。音合わせは `import_beat_markers` → `align_clip_to_beat` で、変換と timeMap 調整は GUI と同じ `hl-analysis` / `hl-editlist` の共有算法を使う。`render_proxy_segment` は start/end を省略するとタイムライン全体を 640x360/30fps 相当の低品質 proxy で出す。tool error の `data` には `code`・`field`・`message`・`next`・`retryable` を入れ、AI が次の入力修正を機械的に選べるようにする。

## GUI設計

人間用は「カット編集+音楽入れ+プレビュー」にスコープを絞る。

1. タイムラインウィジェット(クリップ並べ・トリム・分割)— 自作、最大の工事
2. **波形表示** — 音楽に合わせたカットに必須。ClipTrimの波形機能の資産を流用。波形・ビートの格子・イベントマーカーを同じ時間座標で重ねる
3. プレビュー+シーク(実効 fps と警告を常時表示)。複雑な区間はプロキシ/プリレンダーを第一級の機能にする
4. 音楽トラック(音量・フェード程度でまず十分)

UIツールキット: **GPUI**。ClipTrim・VALTRACK・Device HUBで資産があり(待機中vsync停止・GPUすりガラス・
Frostテーマ・波形とタイムライン)、描画がD3D11なので上記のGPUパイプラインとテクスチャを共有できる。
eguiは毎フレーム描き直す即時モードで、待機中の軽さで劣るため採らない。

## 技術的な難所(認識済み)

| 難所 | 対策 |
|---|---|
| プレビューのシーク | レンダリングより難しい可能性。OBS録画はキーフレーム間隔が大きくシークが重い。ClipTrimのalhazen(シーク完了の追跡込み)を起点に、プロキシ生成か先読みキャッシュ |
| タイムスタンプ/A-V同期 | クリップ継ぎ目で誰もがハマる。ClipTrimの検証ロジックの知見を活かす |
| GPU相互運用 | D3D11にそろえて回避(wgpuを使わない) |
| スコープクリープ | 汎用NLE化しない。機能追加のたびに「ハイライト集に必要か?」を問う |

## フェーズ計画

- **Phase 0**: 実素材(実際のOBS設定の録画)でMedia FoundationのHWデコード→D3D11→HWエンコードの
  スループット実測。録画のコーデック・ビット深度(8bit/10bit)・解像度・fpsを記録してから測る。
  数倍の実時間倍速が出なければ撤退判断。ここが全ての前提検証。実測結果: [highlight-phase0-results.md](highlight-phase0-results.md)
  **結果(2026-11-27、RX 9070 XT / Ryzen 9 9900X)**: 240fps→60fps ブレンド + HW エンコードで
  1080p60 2.58x・1440p60 2.15x(60 秒窓)。「数倍(3x 以上)」の基準には届かない一方、
  同じ 60 秒を Vegas Pro 2026(Smart Resample・H.264)で書き出すと 0.33〜0.41x で、**1440p 同士で約 5.2〜5.9 倍、1080p で約 7 倍速い**。
  **判定(2026-11-28 利用者の決定)**: MF エンコードでは 3 倍に届かず一度撤退。AMF 直結で 1440p60 2.50x / 1080p60 2.88x となり、
  利用者が「1440p60 で 2.5 倍なら十分」として基準を改め、継続。詳細は冒頭の状態欄と highlight-phase0-results.md の「AMF 直結」節。
  ボトルネックは映像エンジンの共有なので、HW と CPU のエンコード並列化は Phase 1 の性能作業で試す。2026-11-28 の再測では copy engine 0–2%・3D 数%に対し video engine が支配的で、decoder output copy や NV12 変換 surface 確保の削減は end-to-end の高速化に効かないことを確認した
- **Phase 1**: まず **EditList の JSON スキーマ**を決める(GUIとMCPが同じデータを編集する構造の要)。
  その上でヘッドレスレンダリングエンジン(JSON EditList→動画)。timeMap+フレームブレンディング(blend2 → windowed)含む。
  補間(動き推定)は Phase 1 の後半か Phase 2 と並行。
  実測結果: [highlight-phase1-results.md](highlight-phase1-results.md)。現状: スキーマとヘッドレス書き出し・合成素材試験・実素材デモは完了。Phase 1b で `audioPolicy=keep`、BGM/ducking、impact（punch/shake/flash）、clip/project LUT も完了。音声 range decode は 2026-11-30 に完了。BT.2020/full range SDR の入力変換と HEVC 出力、BT.2020 HDR transfer/10bit、64 tap 超過の書き出しも 2026-11-27 追記で完了
- **Phase 2**: GUI(タイムライン・波形・プレビュー・音楽)
  実測結果: [highlight-phase2-results.md](highlight-phase2-results.md)。現状: GPUI/Frost の `hl-app`、タイムライン・波形・速度グラフ・停止時合成プレビュー・非同期書き出しは完了。Phase 2b で音声トラック・BGM 波形・マーカー(±1 フレーム・ずれの色分け)・impact/LUT・出力設定・個別ファイル追加の編集 UI も完了。Phase 2c で hl-analysis との接続（キル/シーン/オンセット層、キルからのクリップ作成、ビートマーカー/拍合わせ）も完了。音声 range decode、波形の progressive decode、clip 境界プリロール、再生中 A/V sync 計測は 2026-11-30 に完了。playback worker/CPAL 基準では最大 0.576 frame。2026-11-30 に DXGI frame statistics から実 scanout QPC を取り、WASAPI playback timestamp と同じ QPC 時間軸で比べる計測へ置き換えた。scanout 基準の代表 run は 6 秒以降 平均 +0.165 frame・中央値 +0.239・最大 1.196 frame で、全 sample ±1 frame には未達。scanout 位相選択・3 frame ring・20 compressed frame decode-ahead を入れ、負荷なし 6 秒以降は最大 0.787 frame・87/87 sample が ±1 frame 内。残作業は UI present を 60fps へ近づけて 110 sample 条件を満たすこと、startup prime 中の外れ値、並行負荷時に残る 1.123 frame の外れ値など(結果文書の一覧)
- **Phase 3**: MCPサーバー+解析ツール群
  実測結果: [highlight-phase3-results.md](highlight-phase3-results.md)。現状: `hl-analysis`（メディア情報・音声オンセット/ビート・シーンチェンジ・動き量・Valorant イベント候補）と `hl-mcp`（stdio、7 ツール、validation、取引 receipt、proxy render）が動く。`analysisRef` は実装済み。Phase 3d で手付けラベル 5 本・4fps 解析・実音オンセット特徴・timeMap 出力時刻の音合わせ差分を作り、全行 F1 0.963、自分のキル precision 0.905 / recall 0.864。Phase 3f で 6 本集計 own kill precision 0.966 / recall 0.933、既存 5 本 rows F1 0.964 / own F1 0.955。残作業は 11/25 07:20 の 123–126 秒クラスタと 155–170 秒誤行、158 秒 `otherFeed`、holdout 152.75 秒の同時 `otherKill` 1 行、hit 音の recall 不足（Phase 3j end-to-end で hit R0.200）と kill sound の未知素材 generalization 不足（Phase 3j leave-one-out visual oracle P0.500/R0.526、end-to-end 通常動作 P0.696/R0.842）など(結果文書の一覧)
- **Phase 4**: スマートレンダリングと書き出し並列化。
  実測結果: [highlight-phase4-results.md](highlight-phase4-results.md)。現状: `smartRender:auto/off`、キーフレーム境界の byte-for-byte packet copy、GOP 途中カットの両端だけ再エンコードする GOP bridge、B フレーム並べ替え・オープン GOP 素材の copy-safe boundary に基づく packet copy、複数 sample description を使った SPS/PPS 差の表現、HW+MF software H.264 の 2 segment parallel encode（CLI は `--parallel-encode` で opt-in。子プロセス化後の再測定では 240fps 素材で serial 2.15x / parallel 1.93x と低速なため opt-in のまま）が動く。残作業は parallel 出力や、source と MF piece の parameter set が一致しない smart 出力の複数 sample description を ClipTrim 側で再入力できるようにするかどうかの判断、decode 重複を避ける並列構成、速度可変・追加音声床を含む分割、B フレーム素材の nonzero `media_time` video edit list 対応。GOP bridge/単純 copy の音声は 2026-11-30 に AAC packet copy 化したが、music bed や混在再エンコードを含む場合は連続 AAC fallback が残る。配布物は `tools/publish-highlight.ps1` / `tools/publish-rust.ps1` で自己完結 zip を作り、gpui-kit の component/assets feature と hl-app の未使用 alhazen 依存を外して hl zip 30.3%・ClipTrim zip 17.6% 減らした。起動時間は cold/warm を分けた再測定、待機 Private memory は GPUI 本体側の初期化調査が残る

## 備考

- ゲーム Edit の調査(2026-11-27、4 本・約 12.8 万字)は [research/edit/README.md](research/edit/README.md)。
  本書の EditList・フレーム合成・演出・音合わせ・MCP の節はその結論を反映している

- ソースのfpsがスローの品質を決める。60fps録画なら0.5倍速で実質30fps+ブレンドで十分滑らか。
  余裕があれば120fps録画はハイライト用途でかなり有利。fpsが高いほどブレンド不要で済む区間が増える
- AMDハードウェアエンコーダ(AMF)は品質/bitがソフトウェアエンコードに劣るが、
  YouTube等は再エンコードされるため高ビットレート運用で実害なし
