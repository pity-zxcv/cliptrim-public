# Valorant edit コマ単位分析 C: YouTube 長尺・プロ編集者

調査日: 2026-12-01。対象は YouTube の高再生 montage/edit、長尺 montage、プロ選手・公式 hype film で 11 本。Orca 内蔵ブラウザで専用タブを開き、動画ファイルはダウンロードせず、再生中の `<video>` を canvas に sampling した。広告はスキップ可能になるまで待ってから本編だけを計測した。

## 0. 方法と注意

- 全体スキャン: Zishu / cjaiye 0.44 / Meiy は 0.1 秒間隔、その他 8 本は 0.5 秒間隔。0.5 秒間隔のカット数は「全体構造を掴むための推定」で、0.5 秒未満の連続カットは数え落とす。ただし要件の 1 秒刻みよりは細かい。
- 詳細スキャン: 代表イベントを 1/60 秒または 1/30 秒刻みで撮影し、輝度・white 面積・sharpness・RGB ずれ・position shift を計測した。position shift は実際のカメラ移動と編集 shake を分離できないため、ここでは主にフラッシュ・ブラー・色ずれ・持続フレームを根拠にする。
- 音は聞けない。曲名は description/title、拍同期は映像イベントの周期性から推定した。BPM は参考値であり、特に 0.5 秒 scan では grid 量子化の影響が出る。
- `cjaiye-enemy` として入手した ID は実際には VALORANT ではない日本語 talk/広告映像だったため除外した。`florescent-candy-hearts` と `vct-top25-2025` は候補だったが、browser runtime timeout が続いたため今回の 11 本には入れていない。
- 画像・計測 JSON は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\edit-study\youtube-pro\` に保存し、リポジトリには入れていない。

## 1. 対象一覧と定量サマリ

| 作品 | 投稿者 | 尺 | 再生数 | fps/配信 | scan 推定カット | flash 候補 | 中央輝度/彩度 | 備考 |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| [No Lie](https://www.youtube.com/watch?v=c1VjTbzcEds) | Zishu | 105 s | 4.51 M | 1440p60 | 53（30.5/min）、IOI 中央 1.15 s | 30 | 95.8 / 30.6 | 高密度な芸術派 montage |
| [0.44 1600dpi](https://www.youtube.com/watch?v=j3g2tjPnxrI) | cjaiye | 455 s | 105 K | 2160p60 | 268（35.4/min）、IOI 中央 1.30 s | 135 | 105.2 / 41.7 | 7.5 分の長尺。素の gameplay 主体 |
| [2025](https://www.youtube.com/watch?v=O4V025M5cHQ) | Meiy | 201 s | 348 K | 1080p60 | 85（25.4/min）、IOI 中央 1.55 s | 35 | 100.5 / 35.5 | 色・形・マスクを使う pro montage |
| [Heat Waves](https://www.youtube.com/watch?v=OVmfFeLcRqI) | cjaiye | 162 s | 1.26 M | 2160p60 | 39（14.5/min、0.5 s scan） | 26 | 100.7 / 44.6 | 2021 年の比較的素直な montage |
| [매일 노력하는 Dep #1](https://www.youtube.com/watch?v=V53n8oZtBLo) | Dep | 351 s | 350 K | 1080p60 | 85（14.6/min、0.5 s scan） | 57 | 98.0 / 32.1 | 暗め・紫/pink の pro stylized montage |
| [Aimers: ZETA Dep](https://www.youtube.com/watch?v=Q-pwdxsvM9k) | Varvel | 169 s | 113 K | 1080p60 | 41（14.6/min、0.5 s scan） | 27 | 98.4 / 29.5 | 選手 portrait/reaction 要素あり |
| [monster](https://www.youtube.com/watch?v=R3KP3NYHmVg) | dacoit | 198 s | 54 K | 1440p60 | 49（14.9/min、0.5 s scan） | 32 | 106.8 / 36.2 | grain/white wave/pink を使う編集 |
| [Champions 2023 was a movie](https://www.youtube.com/watch?v=-4z43hDK9bk) | VCT | 279 s | 720 K | 1080p24 | 68（14.7/min、0.5 s scan） | 45 | 46.9 / 23.3 | 実写・観客・選手の cinematic story |
| [HIT DIFFERENT](https://www.youtube.com/watch?v=W3FV9Cjb2oE) | VALORANT | 228 s | 712 K | 2160p24 | 56（14.8/min、0.5 s scan） | 37 | 78.1 / 33.3 | 公式 hype film |
| [Untouchable](https://www.youtube.com/watch?v=H2N0eHGOi_w) | ClownY | 18 s | 1.66 M | 1080p60 | 5（17.6/min、0.5 s scan） | 3 | 77.1 / 45.1 | 超短尺。大きな title/card |
| [2160p 120fps VALORANT EDIT](https://www.youtube.com/watch?v=4wT9MxZ0qbo) | LP2 | 188 s | 235 | 2160p60 表記 | 45（14.4/min、0.5 s scan） | 30 | 86.1 / 25.5 | 高 fps 訴求の技術参照 |

0.1 秒 scan できた 3 本では、カット/大きな画面変化の間隔中央値は 1.15–1.55 秒、p10 は 0.50–0.59 秒、p90 は 2.31–4.19 秒だった。長尺でも「常に 1 秒未満」ではなく、素のプレイを 2–4 秒見せる間と、山場で 0.5 秒間隔に畳みかける間がある。

## 2. 作品ごとの観察

### 2.1 Zishu — No Lie（105 s, 2022）

曲は description 上 Sean Paul ft. Dua Lipa「No Lie」。冒頭 2 秒は黒/暗部から即座に gameplay へ入り、長い導入はない。全編 16:9、HUD・minimap・killfeed を残す。色彩は原色を残しつつ、イベント時だけ黄色・白・緑へ跳ぶ。後半 79–94 秒は flash/whip/硬い cut が密集し、104.4 秒付近は magenta 系の大きな図形/card で終わる。

コマ観察:

- **38.10 s の yellow/invert transition**: 37.983 秒までは通常映像。38.000–38.067 秒の 5 コマで白黒反転・edge/negative 状になり、38.083 秒から黄色の全面 flash が始まる。中心 38.100 秒で輝度 214.7、white 面積 52.0%、RGB shift は最大 16.3 px。+7 コマ以降は黄色い曲線光/streak が画面を横断し、+20 コマまで残る。単なる white flash ではなく、**反転 5 コマ → 黄色 blowout 8 コマ前後 → 光跡を伴う whip** の 0.4 秒超の複合遷移だった。
- **51.50 s の iris/mask transition**: 51.150–51.317 秒の約 12 コマで円形マスクが黒背景の中へ縮小し、51.383–51.400 秒で二重円/拡大、51.417 秒で強い radial/zoom blur の新場面へ切り替わる。white 面積は最大 30.0%、sharpness は median 4.08 に対し最小 0.62 まで落ちた。円形ワイプと post-cut blur を組み合わせている。
- **74.70 s の whip/kill 周辺**: -21 ～ -8 コマは敵と円形の青緑エフェクトをほぼ保持した slow/hold 区間。-7 コマで急激に方向ブラーへ入り、-1～+2 コマは黄緑に露出が跳ね、+4～+6 コマで輪郭が戻る。静止・速度変化・ブラー遷移が一続きになっている。

### 2.2 cjaiye — 0.44 1600dpi（455 s, 2026）

7.5 分の長尺。冒頭は黒い logo/card から weapon inspect/引き抜きへ入る。大半は 16:9 の gameplay をほぼそのまま見せ、HUD・minimap・killfeed・crosshair を隠さない。clip 間は weapon inspect、reload、 smoke、壁・人物による occlusion を使った自然なマッチカットが多い。Zishu/Meiy より常時演出は薄く、multi-kill や round の山でだけ whiteout/flash を強くする。

コマ観察:

- **151.60 s の whiteout impact**: 151.567 秒(-2 コマ)で全面白へ跳ぶ。事前輝度 156.8 → ピーク 239.5、white 面積 85.1%。白保持は約 6–7 コマ、その後 10 コマほど灰色の煙/低コントラストを経て戻る。総エンベロープは 16–18 コマ（60 fps で 0.27–0.30 s）。HUDと下部テキストは白層より上に残る。
- **101.80 s の smoke occlusion transition**: 画面内の smoke/cloud が 10 sample（1/30 s scanで約 0.33 s）かけて画面を覆い、完全 occlusion 中に場面が入れ替わり、次の smoke から出る。人工的なフラッシュではなく、ゲーム内オブジェクトを natural matte として使う遷移。左端に最大 1.9 px 程度の cyan fringe が残る。
- **228.30 s の whip/transition**: white は 1.25% にとどまるが輝度 149.0→195.3、sharpness は median 5.73→最小 3.03。白く飛ばすより、ブラーと露出で繋ぐタイプ。
- 下部には `>>> WHAT'S UP, SON?` のような小さな lyric/caption が黒帯付きで継続表示される。大字の中央歌詞ではなく、映像を邪魔しない補助テキスト。

### 2.3 Meiy — 2025（201 s, 2025）

ピンク・紫・シアンを強めた aesthetic/pro montage。HUD は残るが、白い縦 flash、波状 mask、円形/リボン状の形が HUD の上に重なる場面が多い。キャラクター silhouette や freeze 的な間もあり、Zishu より「形」と「色面」が強い。テキストは小さめの lowercase lyric が下部に出る。

コマ観察:

- **41.10 s の colored flash**: 40.933 秒までは通常 gameplay。41.067 秒(-1 sample)で peach/skin tone の全面色面が入り、41.100–41.200 秒はほぼ不透明、そこから 41.600 秒まで徐々に透過して映像が戻る。輝度は 79.7→192.2 だが white 面積は 0.1% しかなく、これは白ではなく **色つき flash**。30 fps scan なので、60 fps 換算では full 色面 7–8 コマ・fade 20 コマ超の設計になる。
- **138.80 s / 174.10 s の impact**: 輝度上昇は +9～+26 と小さく、white も 0.9–3.1%。全面 whiteout ではなく、色調・ブラー・小さな光で kill を強調する。138.8 s では RGB shift が最大 1.9 px。
- 画面全体にピンクの波・円・煙が出入りし、gameplay よりも編集レイヤが主役になる時間が長い。

### 2.4 cjaiye — Heat Waves（162 s, 2021）

2021 年の高再生 montage。比較的素直で、gameplay の色味と銃火/ability 自体の橙色を活かす。最新作 0.44 より編集密度は低く、長めのプレイを見せる。中央輝度は 100.7、彩度は 44.6 と今回のクリエイター系では高め。scan では 84 s と 13 s に強い flash 候補、124 s に大きな画面変化が出た。84.0 s の 1/60 s 計測では輝度 176.2→212.7、white 面積は最大 69.8% で、2021 年時点ではかなり素直な white flash impact だった。RGB shift は 0.9 px と小さく、色ずれより明るさで叩く。0.5 s scan なのでカット数は過小推定だが、少なくとも Zishu 型の 0.5–1.0 秒連続カットよりは緩い。

### 2.5 Dep — 매일 노력하는 Dep #1（351 s, 2026）

5.8 分の pro/stylized montage。紫・黒・pink の暗いトーンで統一され、煙や波状の形を画面いっぱいに使う。39 s 付近には紫色の垂直 bar/図形、311–350 s でも暗い gameplay と graphic flash が交互に出る。カット間隔中央値は 1.0 s（0.5 s scan）で、長尺だが演出密度は高い。flash 候補 57 は今回の長尺では多め。歌詞テキストより、色面・形・選手の動きでグルーヴを作るタイプ。328.0 s の詳細計測では輝度 151.7→193.5 だが white 面積は 0.1% にとどまり、sharpness が 1.36 まで落ちた。白く焼くのではなく、紫/pink の色面と blur で繋ぐ設計だ。

### 2.6 Varvel — Aimers: ZETA Dep（169 s, 2024）

選手 portrait 要素が強く、opening には `Reaction to "Dep"` の文字/reaction 的な導入が入り、その後 gameplay と実写/ reaction が混ざる。通常の montage と違い、kill だけでなく「Dep という選手を紹介する」構成。中央 edge 指標は 17.61 と高く、暗部・コントラスト・細い線/文字が多い。演出は montage 部に集中し、documentary 部ではカットが緩い。70.5 s は scan では flash 候補だったが、詳細では輝度 172.8→174.0・white 2.6% にとどまり、実際には flash ではなく場面/被写体の切替だった。

### 2.7 dacoit — monster（198 s, 2026）

白・pink の波状ワイプ、grain、暗い gameplay、赤系の銃/ability が交互に出る。22 s や 44 s 付近の thumbnail では白/pink の大きな wave が画面を覆う。彩度中央値 36.2、輝度 106.8 と明るめだが、暗い gameplay との差が大きい。scan 上は 122.5 s に最大級の flash+cut 候補があり、終盤へ向けて畳みかける構成。122.5 s では輝度 161.8→222.6 に跳ねる一方 white は 1.0% のみで、whiteout ではなく高輝度の色面/光による transition だった。sharpness は最小 1.77 まで低下し、強い blur を伴う。

### 2.8 VCT — Champions 2023 was a movie（279 s, 2023）

公式 story/hype。gameplay より、選手・観客・舞台・歓声・リアクションの実写が主役。中央輝度は 46.9 と非常に暗く、色は cinematic な低彩度/コントラスト。カット間隔中央値は 2.5 s（0.5 s scan）で、クリエイター montage より明確に長い。強い visual event も white flash というより、舞台照明・crowd・炎・光の中での hard cut。168.0 s では輝度 183.2→219.0、white 20.8%、sharpness 最小 2.39 で、光と motion blur は強いがゲーム montage 型の RGB split/ズーム punch は薄い。感情は「キルの快感」ではなく「大会の物語」で作る。

### 2.9 VALORANT — HIT DIFFERENT（228 s, 2022）

公式 hype film。実写/cinematic shot、選手、舞台、gameplay が混ざり、24 fps の filmic な motion blur がある。中央輝度 78.1、彩度 33.3。147.5 s や 124.5 s に強い flash 候補。ゲーム中心 montage と違い、kill ごとの punch/flash は少なく、音楽映像的なライティング・レンズ・スローモーションで高揚を作る。147.5 s は輝度 190.0→201.1、white 51.0% で、照明/炎/実写高光を含む cinematic な white peak だった。

### 2.10 ClownY — Untouchable（18 s, 2023）

18 秒の超短尺。導入から cinematic/replay 風の映像を使い、8 s 付近には画面いっぱいの pink `UNTOUCHABLE` title/card が出る。カット間隔中央値 4.75 s だが、これは長い title/card を含むため。gameplay montage というより、1 つの曲・1 つの title フック・短い映像列で完結する YouTube 上の short-form edit に近い。8.0 s では輝度 120.4→150.1、white 7.0% にとどまり、白 flash より大きな pink title と色面で印象を作っていた。

### 2.11 LP2 — 2160p 120fps VALORANT EDIT（188 s, 2024）

高解像度・高 fps を売りにする技術参照。scan では全体的に暗め（輝度 86.1、彩度 25.5）、sharpness/edge は低めで、滑らかさと解像感を優先する。終盤 179.5–181 s に最大の flash+cut 候補がある。179.5 s では事前輝度 228.8・white 58.7% とすでに白い画面で、終了 card/白転換的なイベントだった。タイトルは 120fps だが YouTube format 上は 2160p60 が上限として見えたため、少なくとも配信面では 60 fps として扱った。

## 3. 長尺 YouTube / pro edit と TikTok・Shorts の違い

`valorant-scene.md` の調査では、縦型 short は 1920×1080 を高さいっぱいに 9:16 crop すると中央約 608 px しか残らず、minimap と killfeed が外れる。1 動画 1 round/1 瞬間、最初の 1–2 秒に `ACE` や `1v3` の結果テキスト、final kill に 1 回だけ punch zoom、という構成が推奨されている。今回の YouTube 長尺と比べると違いは明確だった。

| 項目 | YouTube 長尺 / pro | TikTok・Shorts 系 |
|---|---|---|
| 尺 | 100–455 秒。作品の中に緩急と章立てがある | 5–30 秒。1 round/1 kill/1 hook |
| 画角 | 16:9。HUD/minimap/killfeed を残す | 9:16。crosshair 中心 crop で HUD が外れやすい |
| 冒頭 | logo/weapon inspect/即 gameplay。2 秒で世界観に入る | 最初の 1–2 秒に結果テキストか最強の kill |
| clip 長 | 通常 1–4 秒、山場で 0.5–1.0 秒 | 0.4–1.0 秒に寄せやすい |
| 演出密度 | 全部に強い演出はかけない。multi/clutch/終盤で振幅を上げる | 常時 shake/zoom/text/flash。1 作に数回でも強く見せる |
| テキスト | 小さな lyric/caption が下部。player名や曲名程度 | 大きな hook/結果テキストが中央・上部 |
| 色 | 作品全体の LUT/色調を統一し、flash色をアクセントに使う | 高彩度・高コントラストで即時に目を引く |
| 音 | BGM に加えて gunshot/ability/round 音を残す傾向 | BGM 優先になりやすい。hook に低音/impact |
| 遷移 | smoke/object occlusion、iris、colored flash、whip、match cut | hard cut、zoom through、white flash、CapCut template |
| 公式/pro | 実写・観客・選手の物語を混ぜ、cut は長め | pro clip でも縦型に再構成し文脈を文字で補う |

重要なのは、長尺だから演出が弱いのではなく、**演出の budget を山場に集中している**こと。通常 kill は素直に見せ、3K/4K/clutch/ラウンド終了/サビで flash・mask・whip の振幅を上げる。

## 4. 数値レシピ: ハイライトエディタの演出に落とすなら

以下は 60 fps 出力基準。観測値に合わせ、強さは `normal / multi / clutch or final` で分けるのがよい。

### 4.1 Kill impact（標準）

- 速度: approach 1.00 → slow 0.25 を 6–8 コマで、hold 4–8 コマ、release 1.00–1.25 を 8–12 コマで。通常 kill なら速度変化なし/ごく浅く、multi 以上で使う。
- punch zoom: scale 1.08–1.14。3 コマで立ち上げ、5–7 コマで戻す。長尺では 1.12 を超える過大 zoom は稀。
- flash: white または色つき overlay を opacity 0.75–0.95 で 2–4 コマ、その後 8–12 コマで 0 へ。cjaiye の大きな whiteout は full 6–7 コマ + 残り 10 コマだったが、これは climax 用。
- shake: 振幅 8–14 px、周波数 24–30 Hz、6–8 コマで減衰。回転は 1–2°まで。画面の実カメラ移動と混ざるため、それ以上は読みにくい。
- radial blur: peak 12–20 px、8–12 コマで減衰。chromatic aberration は通常 3–6 px、climax では 10–16 px まで観測。
- grade: flash 中は彩度 0.4–0.7、戻りで通常彩度へ。Meiy 型なら白ではなく peach/pink/cyan の colored flash。

### 4.2 Whip / zoom-through transition

- 遷移前に 10–16 コマの slow/hold（速度 0.20–0.35）を作り、一気に 2.0–3.0 倍相当へ抜ける。
- 方向 blur 24–40 px、方向は pan/aim 方向。6–8 コマでピーク、cut は blur 最大の 1–2 コマに置く。
- zoom は 1.05→1.12。cut 後 3–5 コマで 1.00 へ戻す。
- chromatic aberration 4–8 px、色収差を進行方向へ少し偏らせる。
- 白でなくてよい。Zishu 74.7 s では黄緑の露出と blur、cjaiye 228.3 s では white 1.25% のまま輝度+46/ブラーで繋いでいた。

### 4.3 Smoke / object occlusion transition

- ゲーム内 smoke・壁・体・武器 inspect が画面の 80–100% を覆う区間を探し、完全 occlusion 中で cut する。
- 入り 0.25–0.40 秒、 occlusion 0.05–0.15 秒、出 0.30–0.50 秒。全体 0.7–1.0 秒でもよい。
- 人工 flash は不要。代わりに exposure +0.1–0.3、blur 2–6 px、grain を少量。

### 4.4 Iris / shape mask transition

- 円形マスク close 10–14 コマ、最小半径で 1–2 コマ保持、cut 後 open 4–8 コマまたは開かずに新場面へ。
- マスク中は外側を黒ではなく深い色面にしてもよい。Zishu では二重円/拡大を 2 コマ挟んでから切り替えていた。
- cut 直後に radial blur 12–20 px と flash 3–5 コマを重ねると「飛び込んだ」感が出る。

### 4.5 Invert / colored flash climax

- invert/edge negative 4–6 コマ → 色 flash 6–8 コマ → light streak/色収差 10–20 コマ。
- 色は白だけでなく yellow / peach / pink / cyan。white 面積は 30–85% まで幅があるが、色面なら white 面積が低くても輝度は 2 倍以上跳ねる。
- この強い演出は 1 作品に数回まで。毎 kill に使うと読みにくく、長尺では確実に疲労する。

### 4.6 Text / lyric

- 長尺 YouTube では lyric/caption は小さく下部、1–2 行、黒帯または shadow。中央大文字は title/card のみ。
- 入出は 4–8 コマの opacity/slide で十分。拍に合わせて言葉を切り替えるなら 0.25–0.5 秒周期より、フレーズ単位の方が読める。
- text を被写体の後ろに回り込ませるマスクは pro edit の特徴だが、自動化では最初は不要。まず HUD を避ける safe area と小さな lyric でよい。

## 5. hl-editlist / hl-render との対応表

現状の実装は、`hl-editlist` が SpeedCurveStyle（approach/slow/exit speed、brake/hold/release seconds、ease）、Impact style（punch, shake, flash, intensity, radial blur, chromatic aberration）、LUT、transition、SFX、effect budget を持つ。`hl-render` は radial blur/chromatic aberration shader、shake overscan、fit-over-blur、crop、`.cube` LUT、transition audio fade、music ducking、BassDrop/Whoosh を持つ。

| 観測した演出 | 現在できるか | 実装上の差分・難しさ |
|---|---|---|
| output→source time map による speed ramp | できる。TimeMap/SpeedKeyframe/Ease がある | 自動で kill 前後に置く作曲機能は必要。実装難度: 小–中 |
| frame blending による擬似 slowmo | できる方向。windowed temporal synthesis がある | optical flow ではないが、今回観測の大半は frame blend で足りる。難度: 小 |
| punch zoom 1.08–1.14、3 コマ rise / 4–7 コマ fall | ほぼできる。Impact punch は 60fps で 3f rise + 4f fall、scale max 1.12 | fall を 5–7f まで調整可能にするとより近い。難度: 小 |
| shake 8–14px / 6–8f 減衰 | できる。ShakeParams がある | 減衰形状・方向 bias の追加で精度向上。難度: 小 |
| exposure flash / whiteout | 一部できる。flash は exposure ベース | 真の white overlay opacity・任意色 flash・HUD 上位合成は未対応。難度: 小–中 |
| radial blur 12–20px | できる。Impact/transition に radial blur がある | 現在 envelope は固定。観測に合わせ peak/decay/frame 数を公開したい。難度: 小 |
| chromatic aberration 3–8px | できる。shader と strength がある | Zishu の 16px は multiplier で近づくが、固定 envelope の調整が必要。難度: 小 |
| direction/whip blur | できない。radial blur はあるが directional blur がない | motion-vector 方向の multi-tap blur、pan 方向推定。難度: 中 |
| smoke/object occlusion transition | 自動ではできない | 手動 marker なら crossfade+cutで近似可能。自動には occlusion/scene segmentation が必要。難度: 中–大 |
| iris / circle / shape wipe | できない | mask shader + animated shape parameters。難度: 中 |
| text/lyric rendering | できない | text layout、font、stroke/shadow、time-aligned cue、safe area。難度: 中 |
| text behind subject / rotoscope mask | できない | subject segmentation or depth/matte。難度: 大 |
| invert/edge negative | できない | shader は簡単。envelope を 4–6fで制御すればよい。難度: 小 |
| strobe / flicker | できない | exposure/opacity の rectangular wave。難度: 小。ただし光感受性配慮の上限が必要 |
| glow / bloom / light streak | 一部困難 | bloom 自体は中程度。曲線 light streak は overlay/粒子系统が必要。難度: 中–大 |
| film grain / vignette | LUTで近似できるが独立制御はない | shader追加は小–中 |
| game外素材 insert / reaction video layering | できない | asset track/picture-in-picture/composite timeline。難度: 中 |
| cinematic freecam/replay 風の実写混在 | 扱える素材構造がない | clip source を複数種類に拡張し、gameplay と insert を混在可能にする。難度: 中 |
| effect density/budget | ある。EffectBudget と target effects/10s がある | 今回の知見として normal は薄く、multi/clutch/final で振幅を上げるプリセットが有効。難度: 小 |
| BassDrop / Whoosh | できる | visual flash/whip との時間 alignment を style 側で調整するだけ。難度: 小 |

## 6. 実装優先度の提案

1. **まず既存機能の数値を観測値に合わせる**: punch 1.12/3f rise、shake 8–14px、radial blur 12–20px、chroma 3–6px、impact flash 2–4f + decay 8–12f。これだけで Zishu/cjaiye の基本 impact にはかなり近い。
2. **colored flash と white overlay を exposure とは分ける**: `flash_color`, `overlay_opacity`, `decay_frames`, `blend_mode` を持つと Meiy/peach、Zishu/yellow、cjaiye/whiteout を同一モデルで扱える。
3. **directional blur を足す**: whip pan、zoom-through、knife/weapon inspect の編集で最も不足している。radial だけでは Zishu 74.7s の横向きの抜けが作れない。
4. **shape mask / iris transition**: 円形 close-open だけでも Zishu 型の強い signature になる。次に smoke/luma matte。
5. **text/lyric は後回しでよい**: YouTube 長尺では大きな中央歌詞より、小さな下部 caption と title/card が多い。最初は hook/title の 1–2 行で十分。
6. **effect budget は必須**: 長尺では「全部にかける」ほど劣化する。normal kill は速度と軽い punch のみ、multi/clutch/final で flash・blur・mask transition を増やす。

## 7. 結論

YouTube 長尺・プロ編集の core は、TikTok 型の「常時最大刺激」ではない。16:9 と HUD を残し、素直な gameplay を見せる時間を確保しながら、キルやサビで **速度差・colored/white flash・directional/radial blur・mask transition** を一気に畳みかける。Zishu は invert→yellow flash→light streak、iris mask、whip blur の複合が特徴で、cjaiye は長尺の素直な gameplay と smoke occlusion/whiteout の使い分け、Meiy は peach/pink の colored flash と形による aesthetic だった。公式 hype はさらに実写・観客・物語が主役で、kill impact の定型はむしろ少ない。

したがってハイライトエディタは、After Effects 的全能な transition 集より先に、(1) kill graded effect budget、(2) 精密な speed ramp、(3) colored flash、(4) directional/radial blur、(5) simple shape/smoke transition、を実装すると今回の YouTube 長尺の質感に最も近づく。
