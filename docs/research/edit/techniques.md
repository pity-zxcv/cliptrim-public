# ゲーム Edit の技法とツール：技術調査

調査日: 2026-11-27。対象は Valorant を中心とするゲーム Edit で、実際の編集者が何をどう設定しているかだけでなく、プラグイン公式文書とオープンソース実装（f0e/blur、smoothie-rs、RIFE）を読み、再実装可能なレベルまで掘り下げた。検索は英語・日本語で 50 回、主要な本文・ソースコードは約 30 ページ/ファイルを確認した。

本文中の確度は次のように分ける。**[確認済]** は公式文書・論文・ソースコードなど一次情報。**[コミュニティ]** はチュートリアル、Reddit、フォーラム、販売ページなどで、実務上広く使われるが正規の仕様ではないもの。**[推測]** は複数情報からの再実装向け解釈。年式が古い情報はその旨を明記する。

---

## 1. フレームブレンディング、速度変換、モーションブラー

### 1.1 技術分類：ここでいう「ブラー」は少なくとも 4 種類ある

1. **時間方向の単純ブレンド（frame blending）**  
   出力時刻に対応する複数の実在フレーム、または隣接 2 フレームを画素ごとに加重平均する。物体は動かないのでワープしない代わりに、残像・二重像が出る。計算は非常に軽い。
2. **オプティカルフロー補間**  
   画素やブロックの動きベクトルを推定し、中間時刻へ画素を移動させて「存在しなかったフレーム」を合成する。RSMB、Twixtor、AE Pixel Motion、DaVinci Optical Flow、SVP がこの系統。速い動きや遮蔽でワープ・にじみが出る。
3. **機械学習による補間**  
   RIFE、Topaz、DaVinci Speed Warp、Twixtor 8 の ML アルゴリズムなど。中間フローと信頼度を学習モデルが予測する。自然なことが多いが、HUD・文字・フラッシュでは破綻しやすい。
4. **変換やアニメーションのモーションブラー**  
   ズーム・シェイク・スライドなど、エフェクト自身が既知の運動を持つ場合は、その運動方向にブラーを掛ける。AE の Transform/3D、Sapphire S_Shake、RSMB の外部ベクトル入力が近い。素材の見た目を推定するより正確で安い。

Edit で見た目上重要なのは「どれが一番高級か」ではなく、**素材の実在フレームをどれだけ平均するか（シャッター開放量）**と、**補間で画面をワープさせるか**の切り分けである。

### 1.2 Vegas Pro の Resample

[確認済] 旧世代の Vegas にはイベント単位で **Smart resample / Force resample / Disable resample** があり、Smart は「計算上のイベントフレームレートがプロジェクトレートと異なり、プロジェクト fps が 24 以上」などの条件でだけリサンプルし、Force は常時リサンプル、Disable はしない、と説明されてきた。旧ヘルプミラーにその条件が残る（情報は古い可能性）。[legacy Vegas help](https://www.vegascreativesoftware.info/us/vegas-pro-14-edit/resampling.htm)

[確認済] 現行 MAGIX ヘルプでは、プロジェクト/イベントのリサンプル方式として **Frame blend / Optical flow / Disable resampling** が示され、Frame blend は旧 **Force resample** に相当すると説明される。新規プロジェクトの既定は Disable である。[MAGIX Help – Resampling](https://help.magix-hub.com/video/vegas/22/en/content/topics/3-projects/project_properties.htm)

実務上の意味は：

- **Disable** は整数位置やサンプル位置に近い実フレームを使い、残像が出ない。60fps 素材を 60fps のまま扱うなら最もシャープ。
- **Frame blend/Force** は速度変更時に隣接フレームを混ぜ、スローのカクつきを残像で誤魔化す。Valorant の「Vegas っぽいスロー」の核はこの安直さにある。
- **Optical flow** は見た目は滑らかだが、照準・HUD・キルフィード・マズルフラッシュの周辺でワープしやすい。Vegas 系の古い美意識では frame blend が基準で、optical flow は特別な用途である。

Vegas の速度エンベロープは旧ヘルプ上、イベント速度を **-100% から 300%** の範囲で扱い、速度を変えるとイベントの長さが変わる。たとえば 10 秒イベントを 200% にすると約 5 秒、50% ではソースの半分しか表示されない。速度ポイントには fast/slow/smooth などのフェード形状がある。[Vegas velocity envelope legacy help](https://www.vegascreativesoftware.info/us/vegas-pro-14-edit/envelopes-velocity.htm)

### 1.3 f0e/blur の実装：重み関数まで読んだ結果

f0e/blur はゲーム編集コミュニティで広く使われる無料ツールで、VapourSynth 上で **重複フレーム除去 → 任意で SVP/RIFE 補間 → 加重フレームブレンド → 最終 fps 選択** を行う。README とソースコードで処理順を確認した。[f0e/blur README](https://github.com/f0e/blur) / [blur.py](https://github.com/f0e/blur/blob/master/src/vapoursynth/blur.py)

核心の式はかなり単純である。

```text
frame_gap   = int(input_fps / blur_output_fps)
blur_frames = int(frame_gap * blur_amount)
blur_frames が偶数なら blur_frames += 1   # 中心フレームを置くため
radius = floor(blur_frames / 2)
out[n] = Σ w[i] * in[n - radius + i] / Σw[i]
```

実装では入力を時間方向にずらしたクリップを `-radius..radius` だけ並べ、VapourSynth/akarin.Expr などで加重和を取る。端では先頭・末尾フレームを繰り返して穴を埋める。blur のコードでは出力フレームの選択に ChangeFPS 相当の離散化が入り、`frame_gap` は整数に丸められる。この「整数化」と「奇数個の窓」は再現性に効く。[f0e/blur rendering/interpolation scripts](https://github.com/f0e/blur/tree/master/src/vapoursynth)

重み関数は設定で選べる。実装から確認できる形は：

- **equal**: `w_i = 1/N`。全フレーム均等。
- **ascending**: `1,2,...,N` を正規化。過去より現在寄り。
- **descending**: その逆。
- **pyramid**: 中心で最大、両端へ線形に減る三角窓。
- **gaussian**: `w(x)=exp(-(x-mean)^2/(2σ^2))` を正規化。blur の設定例では bound `[0,2]`、mean `2`、標準偏差 `1`。
- **gaussian_sym**: mean 0 を中心として左右対称にサンプルするガウス窓。
- **custom / divide**: 任意の重み配列を必要数へ伸縮する。
- **vegas_weights**: smoothie-rs に残る近似実装では、`blend_factor = int(input_fps/out_fps * blur_amount)`。重み数を奇数に揃え、偶数係数では `[1,2,2,...,2,1]`、それ以外では全て 1 にして正規化する。これは厳密な Vegas 社内実装ではなく、コミュニティによる「Vegas 風」再現である。f0e/blur 側にも同じ考え方の `vegas(frames)` が移植されている。[smoothie-rs weighting.py](https://github.com/couleur-tweak-tips/smoothie-rs/blob/main/target/scripts/weighting.py) / [smoothie-rs blending.py](https://github.com/couleur-tweak-tips/smoothie-rs/blob/main/target/scripts/blending.py) / [f0e/blur weighting.py](https://github.com/f0e/blur/blob/master/src/vapoursynth/blur/weighting.py)

つまり「Vegas の魔法」ではなく、多くの場合 **均等または端だけ半分の時間窓で平均している**。この性質は静的 HUD が比較的崩れにくい理由でもある。画面の静止部はどのフレームでも同じ値なので、単純平均ではほぼ変わらない。逆に動く敵・銃身・エフェクトだけが残像化する。

blur の設定例・推奨値としては、60fps 入力で blur amount `1`、interpolated fps を入力の約 5 倍、出力 60/120fps、weighting に `gaussian_sym` または `vegas` を使う例が多い。README/issue 系では、interpolated fps を上げすぎると品質が悪化する、SVP では入力の 10 倍程度が上限目安、RIFE は高品質だが遅い、とされる。60fps 入力 → 1200fps 中間補間 → 120fps 出力・blur amount 2 という設定例もあるが、これは高級な「実フレーム積分」ではなく、先に AI/オプティカルフローで偽フレームを作ってから平均する方法である。[f0e/blur configuration documentation](https://blur.sh/config)

重要なのは、**interpolated fps が高いほど平均窓を細かくサンプルできるが、補間フレーム自体の失敗も平均に混ざる**ことである。60fps 実素材だけで 1200fps 相当の真実が得られるわけではない。

### 1.4 smoothie-rs：Rust 化された blur のレシピ

smoothie-rs は blur 系ワークフローを Rust 側で扱いやすくした系統で、VapourSynth スクリプトを recipe として構成する。公式ドキュメントの recipe には interpolation、frame blending、flowblur、artifact masking、timescale、color grading、LUT、pre-interpolation の各セクションがある。[smoothie-rs usage/recipes](https://ctt.cx/video/smoothie/recipe/)

確認した代表値：

- interpolation: recipe/ドキュメント例では fps `960` または `1920`、speed `medium`、tuning `weak`、algorithm `23`。版と recipe によって既定値が違うため、数値は固定仕様ではなく出発点として扱う
- frame blending: fps `60`、intensity `1.0`、weighting `equal`
- LUT: opacity 既定 `0.2`
- pre-interp: 係数 `3x`、モデル `rife-v4.4`

smoothie-rs ドキュメントは、補間を使うなら **少なくとも 120fps で録画する**ことを推し、60fps で SVP だけに頼ると生素材より悪く見えることがあると警告する。tuning は多くの利用者が `weak` を好み、SVP の algorithm 13 はアーティファクトを隠しやすいが滑らかさが落ち、23 は最も滑らかだがマスクが弱い、という整理である。[smoothie-rs interpolation docs](https://ctt.cx/video/smoothie/recipe/)

`blending.py` には “bright blend” もある。smoothie-rs の文書では一時的に RGB48 へ変換すると説明され、現在の f0e/blur 実装では `blur_gamma` が 1 以外なら RGBS へ変換し、`x gamma pow` で持ち上げて平均した後 `1/gamma` で戻す。これは Premiere 系の明るい残像に近づける意図と読める。**ガンマのまま平均するか、持ち上げて平均するか**は残像の明るさを大きく変える。ゲーム Edit で「白っぽく抜けるブラー」が好まれるなら、この gamma/bright blend 相当の選択肢が要る。[f0e/blur blending.py](https://github.com/f0e/blur/blob/master/src/vapoursynth/blur/blending.py)

### 1.5 SVPflow：古典的だが詳細なブロック/ベクトル補間

SVP は `SVSuper` が階層化した画像データを作り、`SVAnalyse` がブロック単位で動きベクトルを探し、非公開実装の `SVSmoothFps` がベクトル・遮蔽マスク・品質マスクを使って中間フレームを描く。[SVPflow manual](https://www.svp-team.com/wiki/Manual:SVPflow)

確認した主なパラメータ：

- `pel`: 動き探索の画素精度。1/2/4。4 は細かいが重い。
- block width: 8/16/32、overlap 0–3。
- `rate.num/den/abs`: 出力レートを倍率または絶対 fps で指定。
- `algo`:
  - 1: 次フレームからの後方ベクトルだけで画素を移す。最速だが粗い。
  - 2: 最も近い時間側のフレームを使う。2D アニメ向け。
  - 11: 前後の部分運動補償を時間重みで混合。
  - 13: 11 に動的メディアンを加え、アーティファクトは少ないがハローが出る。
  - 21: 遮蔽/開放マスクを加えハローと端部を改善。
  - 23: 隣接フレームの追加ベクトルも使いハローを減らすが、滑らかさが落ちることがある。
- `mask.cover`: 遮蔽マスク強度。推奨 50–100。
- `mask.area`: SAD が悪い領域のマスク強度。100 推奨だが滑らかさを大きく削ることがある。
- `scene.mode`: 0 は最大滑らかさ、1/2 は補間を減らして破綻を減らす、3 はベクトル品質に応じて自動切替。
- `scene.blend`: シーンチェンジで ConvertFps 風に混ぜるか、ChangeFps 風にフレームを繰り返すか。

blur が生成する SVP 設定では、super `{pel:1,gpu}`、vectors `{w:blocksize,overlap}`、smooth `{rate:{num:new_fps,abs:true}, algo, mask:{area,area_sharp:1.2}}` という形が確認でき、通常のブラー用途ではシーンブレンドを切る傾向がある。[f0e/blur interpolate.py](https://github.com/f0e/blur/blob/master/src/vapoursynth/blur/interpolate.py)

### 1.6 RIFE：現在の無料 AI 補間の中心

[確認済] RIFE（ECCV 2022）は、既存の optical-flow モデルを外部に用意せず、IFNet が 2 枚の入力と時刻 `t` から中間時刻への双方向フロー `F(t→0)`, `F(t→1)` と融合マスク `M` を直接推定する。再構成は概念的に

```text
I_t = M ⊙ backward_warp(I0, F(t→0))
    + (1-M) ⊙ backward_warp(I1, F(t→1))
```

で、その後 RefineNet が残差を補正する。任意時刻補間が可能で、論文では SuperSlomo/DAIN より 4–27 倍速く同等以上の品質と主張される。[RIFE paper, arXiv:2011.06294](https://arxiv.org/abs/2011.06294)

実用上の速度は GPU・解像度・実装依存である。Flowframes のユーザー集計では、RIFE CUDA 2倍補間で RTX 3070 が 1080p 出力約 19.5fps、720p 約 40fps、GTX 1070 が 1080p 約 9.2fps、720p 約 18.2fps とされる。古いモデル/版なので現在値ではないが、「1080p を実時間以上で連続処理するのは高級 GPU でも簡単ではない」という規模感は掴める。[Flowframes Benchmarks](https://github.com/n00mkrad/flowframes/blob/main/Benchmarks.md)

Flowframes では重複フレーム検出、シーンカット検出、RIFE PyTorch/NCNN の切替が重要である。シーン検出を誤ると、誤検出区間で補間がスキップされて急にカクつく。Valorant のような HUD つき高コントラスト映像では、フラッシュ・スモーク・文字表示をシーンチェンジと誤る可能性がある。[Flowframes GitHub](https://github.com/n00mkrad/flowframes)

[確認済] Topaz Video の現在の補間モデルは用途別に分かれる。2026 年の開発者向け文書では、Apollo がスローモーションと fps 変換の推奨、Chronos が実世界の直線/重なり運動、Aion が高解像度・激しいパララックス・最大 16x 級の極端なスロー、Apollo Fast/Chronos Fast が速度優先と整理される。Apollo は特に `2x/4x/8x` の整数倍に強く、1 回で 8 枚の補間フレームを生成してから出力 fps を作る。アプリ側文書では、frame interpolation は映像だけに適用され音声は除去される、重複フレームを補間フレームへ置き換えるオプションと sensitivity がある、と明記されている。商用 AI ツールでも、RIFE/Flowframes と同じく「重複フレーム処理と音声の扱い」が実用を左右することが分かる。[Topaz frame interpolation models](https://developer.topazlabs.com/video-models/frame-interpolation) / [Topaz Video filter documentation](https://docs.topazlabs.com/video-ai/filters/frame-interpolation)

### 1.7 RSMB / Twixtor / AE / DaVinci の位置付け

**RSMB（RE:Vision ReelSmart Motion Blur）** はモーションブラー追加に特化し、自動ピクセル追跡、可変ブラー量、前景/背景マット分離、トラックポイントやスプラインによる誘導、RGB+A 追跡、外部 3D モーションベクトル入力を持つ。Pro のベクターワークフローでは、アルファ・最大移動量・シャッター長相当の設定が結果を左右する。[RSMB product/manual](https://revisionfx.com/products/rsmb/)

**Twixtor** はモーションブラーというよりリタイミング本体である。速度は `%` 指定で、キーフレーム可能、Pro はマット・トラックポイント・スプライン・モーションベクターで誘導できる。2024 年の Twixtor 8 では ML 学習済みアルゴリズムが追加され、速いパンや強いモーションブラー素材での “wobble / gloopiness / ghosting” を減らすとされる。価格は Regular `$329.95`、Pro node-locked `$595`。[Twixtor 8 release report](https://www.cgchannel.com/2024/03/revision-effects-releases-twixtor-8-in-beta/)

[確認済] RE:Vision の公式助言は、Twixtor には **高 fps・短シャッター・少ない撮影時モーションブラー**が有利だというものである。フレームが 2 倍あれば探索窓は半分で済み、横方向に近くを高速移動する対象ほど高 fps が効く。重複フレームは事前に除去し、フィールド/3:2 パルダウンも処理しておく必要がある。目安として、補間精度が良いのは画面幅の約 5% までの変位で、それを超えると運動の分離が難しくなる。[How do I get the most out of Twixtor?](https://revisionfx.com/faq/how_do_i_get_the_most_out_of_twixtor/)

**After Effects Pixel Motion Blur** は Shutter Angle、Shutter Samples、Vector Detail を持つ。Adobe 文書では露出時間は `shutter_angle/(360×fps)`。例として 24fps・90°なら 1/96 秒。Vector Detail 100 は 1 画素ごとにベクトルを計算する意味で、非常に高コストである。[Adobe AE time effects](https://helpx.adobe.com/after-effects/desktop/apply-effects-and-animation-presets/list-of-effects/time-effects.html)

**AE Timewarp** は Whole Frames / Frame Mix / Pixel Motion を選べる。Adobe 文書上、既定速度 50 がちょうど元フレーム位置に乗らないのは、元フレームと補間フレームが交互に出てパルス状に見えるのを避けるためである。Error Threshold、Block Size、チャンネル重み、シャッター制御がある。[Adobe Timewarp effect](https://helpx.adobe.com/after-effects/desktop/apply-effects-and-animation-presets/list-of-effects/time-effects.html)

**DaVinci Resolve** では Retime Process が Nearest / Frame Blend / Optical Flow。Optical Flow の品質として Standard Faster/Better、Enhanced Faster/Better、AI Speed Warp Faster/Better があり、Speed Warp は Studio 側の高負荷機能である。Resolve 19 で Speed Warp Faster、Resolve 20 では Smooth Cut にも AI Speed Warp が使われる。Neural Engine 依存で、無料版では制限がある。[Blackmagic Resolve manual / new features](https://www.blackmagicdesign.com/products/davinciresolve)

### 1.8 推奨 fps と画質の実務比較

確実に言えるのは、**スローの品質はまず実録画 fps で決まる**ことである。

- 60fps 録画を 0.5 倍にすると、実フレーム密度は 30fps 相当。2 フレーム blend ならかなり滑らかに見える。
- 120fps 録画を 0.5 倍にすると 60fps 相当で、0.25 倍でも 30fps 相当。ブレンド量を減らせるので残像が薄く、HUD も読める。
- 240fps 以上はさらに有利だが、OBS のキャプチャ、GPU、エンコーダ、ストレージの全てが実時間で間に合う必要がある。

[確認済] OBS 高 fps 録画ガイドでは、fps を Fractional で 120/1、240/1 などに設定し、ゲーム側 fps を録画レート以上に安定させること、低速ストレージや長すぎるキーフレーム間隔を避けることが示される。NVENC では高 fps 用途に Max Quality を避け、Quality/Performance 側にする例がある。公式 OBS ガイドの一般録画基準は NVENC CQP 16–23、keyframe 2 秒、P5/High Quality/2pass、x264 CRF 16–23 などである。[OBS high fps troubleshooting](https://obsproject.com/forum/resources/how-to-troubleshoot-high-fps-recordings-120-144-240-300-fps-recording.1433/) / [OBS Advanced Recording Settings](https://obsproject.com/kb/advanced-recording-settings-guide)

画質傾向の整理（一部は推測ではなく実装上の帰結）：

| 方式 | 強み | 弱み | HUD/文字 |
|---|---|---|---|
| 実フレーム単純平均 | 破綻しない・非常に速い | 残像・二重像 | 静止 HUD は比較的保たれる |
| 2フレーム lerp | 最も軽く Vegas 風 | 大きな速度低下でカクつく | かなり保たれる |
| SVP/ optical flow + blend | 残像を細かく滑らかにできる | ハロー、遮蔽破綻、重い | 照準・文字周辺でにじむ |
| RIFE + blend | 高品質なことが多い | GPU コスト、フラッシュ/文字で崩壊 | シーン検出とマスクが必須 |
| RSMB/Twixtor Pro | マット・誘導で修正できる | 高価、設定が難しい | 手作業なら分離可能 |
| DaVinci Speed Warp | 統合環境では高品質 | Studio/Neural Engine 依存、重い | 同様に破綻しうる |

---

## 2. 速度の緩急（velocity / speed ramp）

### 2.1 数学モデル

編集ソフト内部で重要なのは、速度の数値より **出力時間 t からソース時間 T(t) への写像**である。瞬間速度は `dT/dt`。スローなら 0–1、等速なら 1、早送りなら 1 以上。逆再生は負だが、多くのゲーム Edit では逆転は特殊演出で、通常は単調増加にする。

[コミュニティ] 典型的な速度カーブは次の形である。[Vidova speed ramp guide](https://vidova.ai/blog/how-to-make-a-velocity-edit)（チュートリアル系のため標準仕様ではない）

1. 走り出し: `1.5–3.0x`
2. ブレーキ: `0.2–0.3s` で急減速
3. 見せ場: `0.25x` 前後を 1–2 ビート
4. 抜け: 再び `1.5x` 以上へ

BPM からビート間隔は `60/BPM` 秒。例えば 140BPM では 1 ビート約 0.429 秒、2 ビート約 0.857 秒である。キルの瞬間をちょうどビートに置き、その前後で急加速・急減速させる。完全停止や逆転は意図的な場合以外避ける。

### 2.2 Vegas の実務

[コミュニティ] Vegas チュートリアルでは、ビート位置にマーカーを置き、イベントに velocity points を打ち、ビート前後 30 フレーム程度に制御点を作る例が見られる。値は片側 `300%`、見せ場 `50%` 前後、フェード形状を slow/fast にする、というものである。数値は楽曲・素材 fps・見せたい時間で変わるので「定数」ではないが、**300% → 50% の落差**が Vegas 系 velocity の典型である。

Vegas の強みは、タイムライン上でイベント端と速度エンベロープが同じ感覚で触れること、Frame blend と組み合わせたときの残像が素直なことである。弱点は、速度カーブが「イベントの時間伸縮」と結合していて、音楽ビートに合わせた出力時間ベースの設計がやりにくいことである。

### 2.3 After Effects の実務

[確認済] AE の Time Remapping はレイヤーのソース時刻そのものをキーフレーム化する。ショートカットは `Ctrl+Alt+T`（Windows）。キーフレームに Easy Ease（`F9`）を掛け、値グラフまたは速度グラフで形を調整する。[Adobe Time Remapping](https://helpx.adobe.com/after-effects/desktop/animate-in-after-effects/time-stretching-and-time-remapping/time-stretching-time-remapping.html)

[コミュニティ] よくある手順は：

1. クリップ入り口と出口に time-remap キーフレームを打つ。
2. 終端キーフレームをドラッグして、クリップの尺をビート区間に合わせる。
3. 見せ場の前後にキーフレームを追加する。
4. Easy Ease にし、速度グラフを「急に入って緩やかに抜ける」形にする。
5. Frame Blending を Frame Mix または Pixel Motion にする。重い場合は Twixtor/RSMB に置き換える。

「1 つのグラフ形状で 80–90% のクリップに対応できる」とするチュートリアルもあるが、これは編集者の個人的定型であり普遍的仕様ではない。実際には、入りで加速するか、すでに高速で始めるか、キル直前に完全な山を作るかで複数型ある。

### 2.4 速度とブラーの組み合わせ

[推測] 実装上は、速度に応じてブラー量を変えるべきである。

- 1x 付近: ブラーなしまたは極小。残像が出るとむしろ不自然。
- 0.5x: 実フレーム密度が半分。2–3 フレーム程度の軽い blend。
- 0.25x: 実フレーム密度が 1/4。窓を広げるか、光学/AI 補間が必要。
- 2x 以上: フレームを捨てるだけでよい場合が多いが、速い動きに残像を付けたいなら時間窓を追加する。

すなわち `blur_amount` は単なる好みではなく、**有効シャッター角**として設計できる。映像の自然なシャッターは 180°（フレーム周期の半分露出）が基準だが、ゲーム Edit では残像を誇張するため 270°や 360°相当、場合によっては複数フレーム窓が使われる。AE の Pixel Motion Blur の式を借りれば、出力 fps を `fps_out`、シャッター角を `θ` として時間窓は `θ/(360×fps_out)` 秒である。ソースが `fps_in` なら、この窓に入る実フレーム数はおよそ `fps_in×θ/(360×fps_out)` となる。

---

## 3. シェイク、パンチイン、スクリーンパンプ、ズーム

### 3.1 Sapphire S_Shake

[確認済] S_Shake は平行移動・ズーム・回転をランダムかつ再現可能に揺らす。同じ seed/parameter なら同じ揺れが生成される。Style は **Normal / Twitchy / Jumpy**。[Sapphire S_Shake documentation](https://borisfx.com/documentation/sapphire/ofx/shake/)

主要な既定値：

- Amplitude `1`
- Frequency `8`
- Twitchy の Stillness `0.7`、Twitch Frequency `2`
- Jumpy の Drift `0.3`
- X Rand Amp `0.2`、Y Rand Amp `0.1`、Z/Tilt Rand Amp `0`
- Motion Blur Length `1`。フィールド処理では `0.5`、フレームでは `1.0` 程度が写実的
- RGB Randomness / RGB Frequency により RGB チャンネルを別経路で揺らし、色ずれにできる

重要なのは、シェイクが単なる `x/y` ランダム移動ではなく、**非周期揺れ + 周期揺れ + zoom/tilt + 色ずれ + motion blur** の合成として設計されている点である。Edit っぽさは振幅よりも減衰とブラーで決まる。

[コミュニティ] 定番の使い方は、カットをまたぐ adjustment layer に 20–30 フレーム程度のシェイクを載せ、振幅をカット中心で最大、両端 0 にする。例として frequency `12`、中心 amplitude `0.5`、motion blur 有効というレシピがチュートリアルにある。数値は解像度と fps 依存である。

### 3.2 AE wiggle / 自作シェイク

AE では `wiggle(freq, amp)` が最も簡単な揺れである。調整レイヤーに Transform を置き、位置へ `wiggle(8,20)`、拡大率を 105% 程度にして画面端の穴を隠す例が多い。Motion Tile の mirror edges を使う場合もある。シャッター角 180°程度のブラーを併用すると、単なる画像の上下動ではなくカメラシェイクに見える。

減衰つきの例：

```text
amp = linear(time, inPoint, inPoint+0.6, 40, 0);
wiggle(12, amp)
```

この形は、最初 40px 相当の大きな揺れを 0.6 秒で 0 に減衰させる。実装上は乱数ではなく seed 固定の疑似乱数にし、編集・再レンダリングで結果が変わらないようにすべきである。

### 3.3 パンチイン / スクリーンパンプ

[コミュニティ] パンチインはキル・ヘッドショット・ビートの瞬間に `110–130%` へズームし、数フレームで戻す演出である。ハードな例では `150%` まで行くが、線形キーフレームだと機械的なカクつきに見えるため、イーズアウト/イーズインが必須である。2–4 フレームの瞬間的なものから、0.3–1 秒かける slow push まで幅がある。

スクリーンパンプは音量やビートに合わせて画面全体を脈動させる。DaVinci/AE 系の例では、1→1.5→1 に数フレームでズームし、中央付近で zoom blur `0.4` 程度を掛ける。音楽の振幅をキーフレーム化し、scale や exposure に式で接続する方法もある。実装上の要点は：

- scale だけだと平面的。動いた方向へ radial/zoom blur を掛けると速く見える。
- 画面端が欠けるので、常時 `103–108%` に拡大するか、mirror edge 相当の補正が必要。
- 回転を 0.5–2°だけ混ぜると、単純ズームよりカメラ感が出る。
- seed を固定し、ビートごとに位相をリセットするとリズムに乗る。

### 3.4 Twitch、Deep Glow、補助エフェクト

[確認済] Video Copilot Twitch は独立したノイズプラグインではなく、Blur、Color、Light、Scale、Slide、Time という複数 operator を Amount/Speed で統合制御するものである。Ease In/Out、Border mode、random seed、operator ごとの RGB Split などがある。[Video Copilot Twitch](https://www.videocopilot.net/products/twitch/)

[確認済] Deep Glow 2 は AE 内蔵 Glow より自然な減衰を目的にした人気プラグインで、Radius、Exposure、Threshold/Threshold Smooth、ガンマ補正、アスペクト比、chromatic aberration、lens dirt などを持つ。チュートリアル的には、タイトな radius `50–100px` と広い radius `400–800px` を重ね、chromatic aberration `1.5–3`、アナモルフィック風の筋なら aspect `0.1–0.2` という例がある。値は 1080p 前提で、解像度に比例させる必要がある。[Deep Glow 2](https://aescripts.com/deep-glow/)

---

## 4. 色補正（CC）と LUT

### 4.1 Lumetri の典型構造

[確認済] Premiere/After Effects の Lumetri Color は、Input LUT、ホワイトバランス、トーン（露光量・コントラスト・ハイライト・シャドウ・白・黒）、Creative（Look/LUT 強度・シャープ・彩度）、Curves、Color Wheels、HSL Secondary などを段階的に持つ。[Adobe Lumetri Color](https://helpx.adobe.com/premiere/desktop/correct-color/add-color-effects/apply-lumetri-looks.html)

ゲーム Edit では映画調の自然さより、次の目的が強い：

- マップごとの色温度差を揃える
- 敵の赤・紫・緑のアウトラインを浮かせる
- 空やネオンを高彩度にしつつ、HUD の白を潰さない
- ハイライトで白飛びするフラッシュをグローとして活かす
- 最後に軽い sharpen と grain で圧縮耐性と質感を足す

### 4.2 Valorant CC パックの実態

[コミュニティ] Valorant CC パックは、多くが Magic Bullet Looks、Mojo、Renoiser、Sapphire、BCC、RSMB/Twixtor を前提にした `.ffx` / `.prfpset` / プロジェクトファイルの集合である。販売ページには「強すぎる場合はプリセット強度を 65–75% に下げる」「照明/グロー系を CC や sharpen の前に掛ける」といった注意が見られる。

これらは技術標準ではなく商品だが、重要な事実は **CC 単体ではなく、グロー・粒子・ブラー・シャープを含むチェーンが売られている**ことである。単純な色カーブだけでは市場の「CC っぽさ」には届かない。

### 4.3 `.cube` LUT の技術仕様

[確認済] `.cube` はテキスト形式で、任意の 1D LUT または 3D LUT を持つ。3D LUT は `LUT_3D_SIZE N`、N は 2–256、RGB 格子点が `N^3` 個並ぶ。中間色は補間する。実務では 17³、33³、65³ がよく使われる。[Adobe/ARRI cube LUT specification references](https://kono.phpage.fr/images/a/a1/Adobe-cube-lut-specification-1.0.pdf)

補間は trilinear が基本だが、tetrahedral は同じ格子サイズで色相のねじれを減らしやすい。大きな LUT を読むより、小さな LUT + tetrahedral のほうが品質/コスト比が良い場合がある。[SMPTE tetrahedral interpolation overview](https://journal.smpte.org/periodicals/SMPTE%20Motion%20Imaging%20Journal/129/2/17/)

実装注意点：

- LUT は色空間依存。Rec.709 素材に log 用 LUT を直接掛けると破綻する。
- プリセット強度（opacity）は必須。Valorant CC では強いため 0.6–0.8 に下げる場面が多い。
- 8bit 整数処理はバンディングを出しやすい。GPU 上では 16bit float 相当で処理したい。
- LUT をブラーの前に掛けるか後に掛けるかで残像の色が変わる。一般には「色付きの素材をブラーする」ほうが自然だが、ネオンを強調するため後置もあり得る。この優先度は美学の問題であり、切替可能にするのがよい。[推測]

---

## 5. トランジション、オーバーレイ、テキスト、3D

### 5.1 定番トランジション

[コミュニティ] ゲーム Edit で頻出なのは：

- ハードカット（最重要。ビートに正確に乗るならこれだけで強い）
- zoom in/out + 強い motion blur
- whip pan / directional blur
- shake カットイン
- glitch / RGB split
- flash / whiteout / blackout
- light leak / particle / dust overlay
- displacement / turbulent noise による画面破壊

短編/Reels 系でも、これらの多くはカットをまたぐ adjustment layer に乗せ、プリセット化して別のカットへドラッグできる形で作られる。[Olaf Motion transitions guide](https://olafmotion.com/explore/reels-transitions-after-effects/)

実装例として、カット中心に adjustment layer を約 30 フレーム置き、シェイク振幅を中心で最大にするレシピがある。別の displacement レシピでは Turbulent Displace の amount `550`、size `15`、complexity `10`、Fractal Noise の evolution を `time*100`、前クリップを scale `100→140`、後クリップを `70→100` にする例がチュートリアル文字起こしに見られる。数値はその素材・解像度専用の例であり標準ではないが、「過剰な変位 + 両クリップの逆方向ズーム」という構造は典型的である。[Advanced AE transitions tutorial](https://www.youtube.com/watch?v=b27hUOqAyKk)

### 5.2 オーバーレイ合成

[コミュニティ] 黒背景の light leak、火粉、dust、VHS ノイズは **Screen/Add** で黒を抜く。50% グレー基準の grain/scanline は **Overlay/Soft Light** を使う。販売パック側も「多くは Screen、grain/scanline は Overlay」と案内している。不透明度はおおよそ 20–80% で調整される。白飛び系 flash はキルやビートに合わせて 1–3 フレームで立ち上げ、5–15 フレームで減衰させる。[ContentLab overlays pack](https://www.contentlabfx.com/editing-packs/overlays)

### 5.3 テキストと 3D

[確認済] AE の 3D Camera Tracker は映像を解析してカメラを解決し、トラック点からテキスト・null・ソリッドを生成できる。ゲーム映像では HUD や固定 UI が誤追跡を起こすため、背景の建物・地面・壁の点を選ぶ必要がある。[Adobe 3D Camera Tracker](https://www.adobe.com/learn/after-effects/web/add-3d-text-video-footage)

[コミュニティ] 実務では、完全な 3D 合成より「キル後にスコアや煽り文を背景へ浮かせる」「中心にキネティックタイポグラフィ」「軽い parallax」が多い。Blender の無料/有償プロジェクトファイルを利用する層もあるが、これは編集技法というより素材市場である。

---

## 6. 音、ビート同期、キル音、ダッキング

### 6.1 ビート検出とマーカー

[コミュニティ] Premiere/AE には汎用的な高精度ビート検出は標準では弱く、実務では手動マーカーが今も多い。Premiere では再生中に `M`、AE の音声レイヤーではテンキー `*` でマーカーを打つ。波形のピークそのものより 1 フレーム前に置くと体感が合う、という実務知識もある。DaVinci Resolve Studio 20 以降にはビート表示があるが無料版にはない、とする 2026 年のガイドもある。[Onset Engine beat marker guide](https://onsetengine.com/guides/add-beat-markers-premiere-resolve-after-effects/)

[確認済] BeatEdit は IBT/MARSYAS 系の研究に基づくビート追跡をうたう有償プラグインで、Premiere 版は約 `$99.99` である。シーケンスマーカーやクリップマーカーを生成し、ビートに合わせた自動編集を補助する。[BeatEdit / mamoworld](https://aescripts.com/beatedit-for-premiere-pro/)

[コミュニティ] Valorant のキル音は音程があってもリズム的には連続しないため、音楽の全ビートへ機械的に合わせると不自然になる。編集者は「完全同期」ではなく数フレームの許容窓を利用する。ある解説動画では、カットが 7 フレーム早くても同期して感じられる例が示されている。これは厳密な知覚実験ではないが、**数フレーム単位の曖昧さを UI が許す**必要があることを示す。

### 6.2 キル音・SE・ライザー

実際の montage は BGM だけでなく、次を重ねる。

- Valorant のキル音、headshot、clutch、ace 音
- 打撃感のある impact / bass hit
- トランジション用 whoosh
- ビルドアップ用 riser / uplifter
- 逆再生 cymbal / downlifter
- 観客・実況・vocal chop

[コミュニティ] 音のタイミングが 100ms 程度ずれるだけで「安っぽい」と感じられることがある。プロの montage では、ゲーム音の分離・リタイミング、impact、whoosh、riser、crowd/commentary、vocal chop、ducking を重ねるとされる。ビジュアルより先に音を置き、映像を音へ合わせる編集者が多い。ゲーム音を完全に消すのではなく、キル瞬間だけ露出させると臨場感が出る。[Increditors gaming montage sound design](https://increditors.com/video-editing-for-gaming-youtubers-highlights-montages-more/)

特に重要な実例として、Andy Forsberg が Claude に Valorant highlight reel を繰り返し作らせた実験では、合成音楽・合成効果音・TTS を多用した高技術版より、**実際の Valorant キル音と ACE 音、実在の楽曲**を使った版が採用された。筆者の評価は「AI was great at finding and verifying. It was mid at taste.」で、これは MCP 自動編集の役割分担を考える上でかなり重要である。[Can Claude Edit a Valorant Highlight Reel?](https://andyforsberg.com/claude-valorant-highlight-reel/)

### 6.3 ダッキング

[コミュニティ] ダイアログ用途では、音楽を単に下げるより、会話帯域の `1.5–3kHz` 付近に `2–4dB` の EQ 上の穴を開ける方法が有効とされる。手動オートメーションはセリフより約 200ms 早く下げ始める例がある。Resolve のサイドチェインでは threshold 既定 `-15dB`、ratio 既定 `2:1`・実務開始値 `3:1`、attack `1.4ms`、release `93ms` が参照され、別の音響ガイドでは会話 peak `-6〜-3dBFS`、その下の音楽 `-20〜-15dBFS` が目安とされる。これらは公式の一律仕様ではなく実務ガイドの値である。[Music under speech](https://addaly.com/learn/motion-and-audio/ducking-and-beds) / [Resolve sidechain ducking guide](https://tryuncle.com/learn/davinci-resolve/how-to-duck-background-music-under-dialogue-in-davinci-resolve) / [BOLD Cine sound mixing](https://www.boldcine.com/university/lessons/sound-design-for-video)

[推測] ゲーム Edit ではセリフの代わりにキル音・impact を ducking のトリガーにできる。キル音が鳴る 100–300ms だけ BGM を 2–5dB 落とす、あるいは BGM の低域ではなく中高域を一時的に削ると、音楽のエネルギーを保ったままキル音が通る。ビート同期編集では「ducking しすぎてグルーヴを殺さない」ことが重要である。

---

## 7. 書き出し、YouTube 圧縮、Shorts/TikTok

### 7.1 YouTube 公式推奨

[確認済] YouTube の推奨アップロード設定は MP4、H.264 High Profile、音声 AAC-LC または Opus、progressive、連続 B フレーム 2、closed GOP をフレームレートの半分、CABAC、4:2:0、録画時と同じ fps、である。[YouTube upload encoding recommendations](https://support.google.com/youtube/answer/1722171?hl=en)

SDR 推奨ビットレートは：

| 解像度/fps | 推奨映像ビットレート |
|---|---:|
| 1080p30 | 8 Mbps |
| 1080p60 | 12 Mbps |
| 1440p60 | 24 Mbps |
| 2160p30 | 35–45 Mbps |
| 2160p60 | 53–68 Mbps |

HDR はおおよそ +25%。YouTube は必ず再エンコードするため、ロスレスを上げても配布品質がそのままになるわけではない。しかしブロックノイズの少ない高品質マスターを上げることは有効である。

### 7.2 「4K アップロード trick」

[コミュニティ] 1080p 編集でも 2160p にアップスケールして投稿すると、2160p 向けのより高いビットレート/別コーデック処理が割り当てられ、結果として 1080p 再生でも見た目が改善する、という方法が長年使われている。2019–2020 年頃の実測では VP9 側配信による改善が示され、2026 年時点の解説でも仕組みは認めつつ、AV1/VP9 の割当は作成者が制御できないと注意している。YouTube が正式に保証する仕様ではなく、コーデック割当・時期・チャンネル条件は不透明で変わる。したがって **確実な公式最適化ではなく、費用の高い経験則**として扱うべきである。[FilmDaft YouTube quality tests](https://filmdaft.com/how-to-get-better-image-quality-on-your-youtube-videos/) / [What the platform does to your upload](https://addaly.com/learn/video-editing/the-platform-re-encode) / [VMAF 2160 upscale comparison](https://andsobegins.com/article/2020/09/22/VMAF-comparisons-for-2160-upscaled-Content-on-YouTube.html)

### 7.3 Shorts / TikTok

[確認済] YouTube Shorts は 2024-10-15 以降、正方形または縦動画で最大 3 分まで対象になった。1 分超で有効な著作権クレームがあるとグローバルにブロックされる場合がある。縦の標準は 9:16、1080×1920、MP4 H.264+AAC が無難である。[YouTube Shorts upload eligibility](https://support.google.com/youtube/answer/15424877?hl=en)

[確認済] TikTok の developer/API 文書では 23–60fps、各辺 360–4096px、最大 4GB といった制約が示されている。一般投稿 UI の内部的な再エンコード条件は公開仕様どおりとは限らない。[TikTok video posting reference](https://developers.tiktok.com/docs/en/content-posting-api-media-transfer-guide)

---

## 8. ツール別ワークフローとプリセット市場

### 8.1 Vegas Pro

Valorant/CS 系の古参ワークフローでは、Vegas が velocity、タイムライン編集、frame blend の中心である。高級な補間や仕上げに外部 blur/smoothie、Sapphire、BCC、Magic Bullet、Twixtor/RSMB を組み合わせる。Vegas の利点はタイムライン操作が速く、イベント単位の velocity/resample が直感的なこと。弱点はコンポジション構造が AE ほど強くなく、現行の GPU 活用も限られることである。Vegas 公式系の time remapping 解説と、velocity マーカー同期の短尺チュートリアルが典型的な入口である。[Vegas time remapping](https://www.vegascreativesoftware.com/blog/time-remapping/) / [Vegas velocity tutorial example](https://www.youtube.com/watch?v=cEs6b0OD6dM)

### 8.2 After Effects

AE は「Edit」の表現力の上限を担う。クリップをコンポジション化し、time remap、frame blending/Pixel Motion/Twixtor、adjustment layer で shake/flash/CC、matte や tracking で局所修正を行う。テキスト、3D camera tracker、expression による自動化まで同じ環境で完結する。Valorant チュートリアルでも、波形へマーカーを置き、`Ctrl+Alt+T`、端キーフレーム、Easy Ease、frame blending という流れが繰り返し登場する。欠点は学習コスト、レンダリング時間、プラグイン費用である。[AE Valorant velocity tutorial transcript](https://www.youtube.com/watch?v=VZvOHbz7Iv8)

### 8.3 Premiere Pro

Premiere はカット、音声、Lumetri、time remapping の土台として使われ、複雑な視覚効果は Dynamic Link で AE に送るワークフローが多い。短いゲーム Edit では最初から AE だけで作る人も多く、Premiere は長尺 montage・音声調整・書き出しハブとしての位置付けが強い。Premiere 版の Valorant sync/time-remap チュートリアルもあるが、公開情報量は AE 系より少ない。[Premiere Valorant time remap tutorial](https://www.youtube.com/watch?v=yd02IVaqN-w)

### 8.4 DaVinci Resolve

Resolve は無料版の完成度が高く、Edit/Cut、retime、Optical Flow、Fusion、Fairlight、Color が一体である。Speed Warp を含む高級リタイミングは Studio/Neural Engine 側の強みで、近年の無償・低価格移行先として存在感がある。Payhip 上には Resolve 向けに 95+ CC、40+ shake、145+ overlays、195+ text animations、500+ SFX などを謳うパックもある。ただし Valorant edit プリセット文化は Adobe/Sapphire 系ほど成熟していない。[DaVinci Resolve editing pack example](https://payhip.com/b/C5JEU)

### 8.5 CapCut / Alight Motion

CapCut はテンプレート、auto velocity、speed curve、optical flow、自動キャプションなどを低摩擦で提供し、モバイル/PC の短尺編集で強い。PC 版では Speed タブの倍率/デュレーション、Curve タブのカスタム速度曲線、Velocity Effects、音声ピッチ保持が確認できる。Optical Flow 付き smooth slow-mo を使い、`5x` から `0.3x` へ落とすチュートリアル例もある。内部アルゴリズムは不透明で、細かい重み関数や時間窓を制御する用途には向かない。[CapCut slow motion guide](https://www.createthat.ai/blog/how-to-do-slow-motion-in-capcut) / [CapCut advanced speed ramping](https://www.pradumnafx.in/blog/advanced-capcut-editing-tips/)

Alight Motion はモバイルながら keyframe graph、layer/effect、motion blur、turbulent displacement、random/oscillate 系の値生成を持ち、XML/QR 経由のプリセット共有文化がある。60fps 以上の素材を推し、9:16・1080p・30/60fps プロジェクトを作る velocity チュートリアルが多い。shake は単独エフェクトというより、2–4フレームごとに位置 `15–30px`、回転 `2–4°` を交互に打つキーフレーム束として説明される。数値は制作例であって統一規格ではない。スマホ勢の「velocity 編集」は PC の AE/Vegas とは別のプリセット経済を形成している。[Alight Motion velocity tutorial](https://motionalightdl.com/alight-motion-velocity-edit/) / [Alight Motion shake guide](https://alightmotionsapp.org/how-to-add-shake-in-alight-motion/)

### 8.6 プラグイン・プリセット市場

[確認済] 価格例：

- Sapphire 2026: 年額 `$545`、月額 `$80` など（Boris FX 公式）[Sapphire pricing](https://borisfx.com/products/sapphire/)
- Twixtor 8 Regular `$329.95`、Pro `$595`、2025 年には standalone introductory `$99.94` [CG Channel release](https://www.cgchannel.com/2024/03/revision-effects-releases-twixtor-8-in-beta/) / [Twixtor standalone announcement](https://revisionfx.com/news/2025/01/20/twixtor_sa/)
- RSMB v7 Regular `$109.65`、Pro `$169.95`（2026 年の販売情報）[RSMB v7 pricing](https://www.toolfarm.com/news/reelsmart-motion-blur-v7/)
- BeatEdit Premiere 版約 `$99.99` [mamoworld](https://aescripts.com/beatedit-for-premiere-pro/)
- Deep Glow 2 は `$99.95` 前後で販売されている [Deep Glow](https://aescripts.com/deep-glow/)

[コミュニティ] Payhip/Gumroad などでは、Valorant CC、shake preset、project file、overlay、SFX、render settings が数ドルから数十ドルで売られる。例として Taro's Ultimate Edit Pack は Sapphire、BCC、RSMB、Twixtor、Universe、Magic Bullet Looks を要求し、Rocklan の Gumroad では Valorant montage project file が `$1.99–9.99+` 程度で並ぶ。多くは AE 2023/2024 や特定プラグインを前提とし、購入者が同等環境を持っていることを仮定する。プリセットはアルゴリズムそのものではなく、**高価なプラグイン上のパラメーター束**であることが多い。したがって互換性、プラグイン版数、解像度、fps への依存が強い。[Taro Ultimate Edit Pack](https://payhip.com/b/EtOVN) / [Rocklan Gumroad](https://rocklan.gumroad.com/)

日本語圏でも、Valorant montage の「velocity」「モーションブラー」「CC」「シェイク」解説は YouTube、note、X まとめ、ニコニコに散在する。2026 年の DOR の日本語ガイドでは、キル集は「クリップを集める→結合する→BGM/テキスト→見せたいキルだけエフェクト→書き出す」順で、シェイクズーム・パンチズーム・ハンドヘルド・グリッチ遷移などをテンプレートとして載せ、強いビートにキルを合わせると説明される。カメラシェイクは 2–3 フレームで十分、長いと酔う、という簡潔な運用値もある。Adobe 日本語ヘルプや日本語ブログでは、タイムリマップの値グラフが右上がりなら正方向、水平なら停止、右下がりなら逆再生であることが確認できる。一方、英語圏に比べて重み関数や補間アルゴリズムまで書いた公開情報は少なく、再現可能な設定値は動画内画面読み取りに依存しがちである。[DOR キル集ガイド](https://clip.dor.gg/ja/blog/kill-montage-how-to-make) / [DOR モンタージュガイド](https://clip.dor.gg/ja/blog/how-to-make-gaming-montage) / [Adobe Japan time remapping](https://helpx.adobe.com/jp/after-effects/using/time-stretching-time-remapping.html) / [CG-Method タイムリマップ](https://cg-method.com/after-effects/after-effects-time-remap/)

---

## 9. ハイライトエディタへの示唆

ここからは `docs/highlight-editor-design.md` の Rust + GPUI ハイライトエディタへ直接結び付ける。設計書の前提は、JSON EditList を唯一の正とし、D3D11 の MF デコード → GPU 合成 → GPUI プレビュー / MF エンコード、Phase 1 で速度カーブ + フレームブレンディング、Phase 3 で MCP 解析、Phase 4 でスマートレンダリングである。

### 9.1 最重要：frame blending を 2 モードで設計する

設計書には「出力時刻 t → ソース時刻 t' → t' を挟む 2 フレームを lerp」とある。これは最小実装として正しいが、調査からは **Vegas 風と blur 風を分ける**のがよい。

1. **blend2 モード（Vegas 相当の最小実装）**  
   小数位置の前後 2 フレームを線形補間。実装が軽く、速度カーブとの相性がよい。60fps→0.5x には十分強い。
2. **windowed モード（f0e/blur 相当）**  
   `blur_amount` と出力 fps から時間窓を決め、N フレームを重み付き平均する。重みは equal / vegas / pyramid / gaussian_sym / ascending / descending / custom を実装できる。

推奨の内部式：

```text
base_gap = input_fps / output_fps
window   = round_odd(base_gap * blur_amount)
weights  = normalize(weight_fn(window))
```

`round_odd` で奇数化し、中心フレームを固定する。f0e/blur が `int()` で切り捨てている点まで互換にするか、`round` にするかは設定化してよい。少なくとも `vegas` 重みは smoothie-rs の `[1,2,...,2,1]` / 全 1 実装を参考にしつつ、名称を「Vegas 風」として誤解を避ける。

### 9.2 補間より先に「ソース fps 優位」を作る

RIFE/SVP は後回しでよい。理由は、コストと破綻処理が重く、Valorant HUD/文字を崩しやすいからである。それより録画運用で 120fps を確保するほうが品質/実装コスト比が高い。設計書の「60fps なら 0.5x で十分、余裕があれば 120fps はかなり有利」は調査でも裏付けられた。

アプリ側では録画プロファイルを診断し、次を表示するとよい。

- 入力 fps / 出力 fps / 速度から計算した実フレーム密度
- `0.5x` で何 fps 相当になるか
- blend2 で不足する下限速度
- windowed で何フレームを平均しているか
- 補間なしでこれ以上スローにするとカクつく警告

将来 AI/光学補間を入れる場合でも、先に **重複フレーム除去・シーンチェンジ検出・HUD 静止領域マスク**が必要である。特に Valorant は照準・キルフィード・スコアボードが固定なので、画面全体補間より「中央や UI を守るマスク付き補間」が実用差になる。

### 9.3 EditList の速度モデルは速度値ではなく時間写像を持つ

Phase 1 の JSON スキーマでは、速度カーブを単なる `speed` keyframes ではなく、可能なら **出力時間 → ソース時間の単調増加関数**として保存すべきである。UI 上は速度グラフを見せてもよいが、内部の正は積分済み `T(t)` にする。

理由：

- AE Time Remap も本質的にはソース時刻マッピングである。
- ビートに合わせるのは「出力時間上の絶対位置」であり、イベント長が伸び縮みする Vegas モデルだけでは扱いにくい。
- 逆再生や負速度を将来入れても、単調性制約をどこで掛けるか明確になる。
- AI が MCP から編集するとき、`speed` を足し算で弄るより、`beat_time` と `source_kill_time` を結ぶ制約を入れやすい。

初期プリセットとして次を入れるとよい。

```text
rush: 2.0x
brake: 0.25s
slow: 0.25x
exit: 1.5x
vegas classic: 300% -> 50% -> 300%
```

数値はユーザープリセットとして露出し、定数として隠さない。

### 9.4 ブラー量は「シャッター角」でも見せる

`blur_amount` はコミュニティ互換だが、ユーザーにとって直感が悪い。UI 内部では両方出す。

```text
effective_window_seconds = theta / (360 * output_fps)
```

180°を自然、270°を強め、360°を編集っぽい残像、それ以上を stylized と表示できる。速度が変わると実際のソース時間窓も変わるので、プレビュー上は現在値を表示するとよい。単純 2 フレーム blend と windowed blend の切替もここに属する。

色については、初期はガンマ空間のまま平均でよいが、設定に linear-light blend を残す。smoothie-rs の bright blend が示すように、明るさの感じ方が大きく変わる。D3D11 では `R16G16B16A16_FLOAT` などで合成し、banding を避けたい。

### 9.5 パンチイン・シェイクは調整レイヤーとして実装する

「キル瞬間のズーム」は必須機能に入っているが、単独 scale キーフレームだけでなく、次のプリミティブに分解するとよい。

- transform keyframes: x/y/scale/rotation、全て ease 付き
- shake generator: seed、amplitude px、frequency Hz、decay seconds、x/y/scale/rotation の個別係数
- zoom/radial blur: 変換中心と強さ、サンプル数
- adjustment clip/effect clip: カットをまたぐ短い効果区間

S_Shake の設計が示すように、seed による再現性と x/y/z/tilt の独立振幅が重要である。初期プリセット例：

```text
punch soft: 100 -> 112 -> 100%, 3+4 frames, ease-out/ease-in
punch hard: 100 -> 130 -> 100%, 2+3 frames, rotation 0.5deg
shake hit: amp 20px, freq 12Hz, decay 0.4-0.6s
screen pump: scale 100 -> 108 -> 100% または 100 -> 150 -> 100%（強）
```

これらはビート/キル位置へスナップできる必要がある。MCP からも `add_punch(time, intensity)` のような高水準操作と、最終的な keyframe 列の両方を触れるようにする。

### 9.6 ビート同期は「自動 + 手修正 + 許容窓」で設計する

BeatEdit の存在と、手動マーカーが今も主流なことから、ビート検出は完全自動を前提にしない方がよい。MCP 解析系には次を分けて返す。

- 波形ピーク/onset 候補（時刻・強さ・帯域）
- 推定 BPM とビートグリッド
- downbeat 候補
- キル音らしい瞬間（ゲーム音声トラック内のピーク/音色）
- 信頼度

GUI ではマーカーを 1 フレーム単位でドラッグでき、Alt ドラッグ等で数フレーム単位に吸着しない「自由配置」が必要である。キル音とビートが完全に一致しなくても、±数フレームの許容窓内なら体感上成立する。AI には「完全一致ではなくこの窓でよい」ことを制約として渡せるようにする。

### 9.7 音はゲーム音と BGM の 2 系統を最初から分ける

BGM だけの単純ミックスにすると、後からキル音を立てる構造を足しにくい。EditList では少なくとも次を分ける。

- game audio: クリップに付属、速度変更時は mute またはピッチ保持
- music: タイムライン全体の主軸
- sfx: impact/whoosh/riser の独立イベント
- ducking automation: music に対する減衰カーブ

初期はキル位置で music gain を短時間 -2〜-5dB する自動プリセットでよい。高度化として中高域だけ下げる dynamic EQ や、キル音 100ms 前から release する ducking を入れる。音声は CPU 処理で十分という設計判断は妥当である。

### 9.8 LUT は `.cube` を直接読み、CC プリセットは数値で保存する

最初から Magic Bullet 相当を目指す必要はない。必要なのは：

- `.cube` parser
- GPU 3D texture への変換
- trilinear（後で tetrahedral）
- opacity 0–1
- 色空間タグ（Rec.709 / log / linear）
- 追加の exposure/contrast/saturation/sharpen/grain

市場の CC が強すぎて 65–75% に下げる実態から、opacity は最初から必須である。LUT の前後に glow/sharpen を置けるかは設計上重要で、エフェクト順を JSON に保存しなければ再現できない。

### 9.9 トランジションはハードカットと adjustment effect を優先する

設計書の「まずハードカット + クロスフェードで十分」は正しい。調査上も、最も重要なのは複雑なワイプではなく、**ビートに正確なハードカット + その周辺の shake/punch/flash**である。したがって優先度は：

1. ハードカット、クリップ境界の正確なフレーム選択
2. クロスフェード
3. カットをまたぐ adjustment effect（shake/flash/zoom blur/RGB split）
4. その他の定型トランジション

この順なら汎用 NLE 化を避けつつ、Edit っぽさの 8 割を押さえられる。

### 9.10 書き出しは公式推奨に合わせ、4K はオプション扱い

YouTube 向けには H.264 High Profile、AAC、native fps、closed GOP、B フレーム 2 までを基本にする。HW エンコーダーでも高ビットレートを選べるようにし、1080p60 なら少なくとも 12Mbps、ローカルマスターや 1440/2160 では公式表以上も許可する。

4K アップスケール出力は「YouTube 圧縮対策（非保証）」という明確なラベルつき experimental option に留める。スマートレンダリングとの関係では、無加工区間をパケットコピーすると録画エンコーダー設定が残るため、最終出力仕様と混ぜないよう注意が必要である。無加工区間の画質を劣化させない思想と、YouTube 用に全体を再エンコードする思想は別モードにするのがよい。

### 9.11 MCP/AI 編集への示唆

設計書の「AI は見えないものを編集できない」「プロキシレンダリング→フレームを返す」は最も重要な発見でもある。調査全体から、かっこいい Edit は単一アルゴリズムではなく、**ビート・キル・速度・ブラー・パンチ・音・CC の整合**でできている。AI が一度の JSON 生成で全部正しくやる可能性は低い。したがって MCP は編集操作だけでなく検証操作を厚くすべきである。

推奨ツール：

- `analyze_audio`: onset/BPM/downbeat/peak/game-kill candidates
- `analyze_frame`: 任意時刻のフレーム、HUD/照準/敵の有無を AI が見る
- `render_preview`: 指定区間を低解像度または数フレーム PNG 列で返す
- `inspect_editlist`: 速度カーブ・ブラー窓・ビートずれ・音ゲインを数値で返す
- `validate`: クリップ境界、重なり、未使用区間、fps 不足、HUD 破壊リスクを機械検査
- `apply_preset`: punch/velocity/shake/flash/cc をパラメーターつきで適用

AI の創造性に任せる部分は「どのキルを使うか」「どのビートに置くか」「プリセット強度」で、低水準の重み関数や時間写像を毎回生成させる必要はない。表現のプリミティブを正確に提供するという設計思想と一致する。

### 9.12 優先度の結論

調査を踏まえた実装優先度は次の通りである。

1. **出力時間→ソース時間の速度モデル**（EditList の心臓）
2. **blend2 の正確なフレームブレンド**（最小の Vegas 相当）
3. **パンチイン transform + ease + 簡易 zoom blur**（見た目の効果が大きい）
4. **波形/ビートマーカー/キル位置のスナップ**（編集体験の核）
5. **adjustment effect による shake/flash**（トランジションの本体）
6. **windowed frame blending と重みプリセット**（f0e/blur 相当へ拡張）
7. **`.cube` LUT + opacity + 基本色調整**
8. **MCP の解析・プロキシ・検証ループ**
9. **ducking/SFX トラック**
10. **オプティカル/AI 補間、スマートレンダリングの高度部分**

特に 1–6 は相互依存なので、別々の後付け機能ではなく EditList の最初のスキーマに入れるべきである。逆に RIFE/SVP/RSMB 級の補間は後でも差し込める。最初にフレームブレンディングと速度カーブを正確に作るほうが、Valorant ハイライト用途でははるかに価値が高い。

---

## 10. 特に重要な発見 5 つ

1. **f0e/blur の核心は高度な AI ではなく、整数化した時間窓の加重平均である。** `frame_gap=int(input_fps/output_fps)`、`blur_frames=int(frame_gap*blur_amount)`、奇数化、重み正規化という具体的式まで確認できた。
2. **「Vegas 風」重みの公開再現は、奇数窓の全 1 または端だけ半分の `[1,2,...,2,1]` に近い。** つまり自前実装は十分に可能であり、Vegas の内部実装を模倣する必要はない。
3. **高級補間（SVP/RIFE/Speed Warp/Twixtor）ほど HUD・照準・文字のワープ対策が必要になる。** Valorant 専用なら、まず 120fps 実録画と単純ブレンドのほうが品質/コスト比が高い。
4. **編集のかっこよさは個別エフェクトではなく、ビート位置・速度カーブ・短い adjustment effect・音の ducking の時間整合で決まる。** したがって MCP には編集機能だけでなく解析と検証が必須である。
5. **プラグイン/プリセット市場は「独自アルゴリズムの販売」というより、Sapphire/Magic Bullet/Twixtor など高価な既存プラグイン上のパラメーター束の販売である。** 自作エディタは全てを真似る必要はなく、頻出プリミティブを数値公開プリセットとして実装すれば十分競争力がある。
