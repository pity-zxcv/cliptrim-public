# 自動化・AI・オープンソース動画技術の調査

調査日: 2026-11-27。対象はゲームハイライトの自動検出・自動編集、ビート検出、LLM/MCP による編集、タイムライン標準、オープンソース動画エンジン、Windows の GPU 動画パイプライン。本文中の `[確認]` は一次資料または公式資料で確認できた事実、`[推測]` は公開情報からの解釈、`[古い可能性]` は更新が遅い・開発停止の可能性がある情報である。

## 0. 要約

1. 商用自動クリップは大きく 3 系統に分かれる。(a) ゲーム内イベント/リプレイ/Overwolf GEP を読む **イベント駆動型**（Medal・Outplayed・Insights）、(b) 録画済み VOD を後からコンピュータビジョンや音声で読む **映像解析型**（Eklipse・Powder・JETT CLIP・GLworm・各種 OSS）、(c) ゲーム非依存の汎用ソーシャルクリップ AI（OpusClip・Descript）である。
2. 「編集」まで自動化する製品は増えたが、実態はカット抽出・縦横変換・字幕・簡単な効果にとどまる。Vegas 系ハイライト Edit に必要な速度カーブ、フレームブレンド、ビート同期、パンチインを本格制御する製品は少なく、ここに自作エディタの差別化余地がある。
3. 研究面では、AMD 研究者らの 2025 年論文が X-CLIP 微調整で FPS ゲーム未見映像に 90% 超のイベント検出精度、INT8 量子化後も 92.9% を報告している。一方、個人専用・Valorant 固定なら YOLO/テンプレート/OCR によるキルフィード検出のほうが軽く実用的である。
4. タイムライン標準は OpenTimelineIO が最有力だが、公式の feature matrix 上 **Fancy Speed Effects は OTIO でも未対応**であり、速度カーブとフレームブレンドはアプリ固有メタデータとして設計する必要がある。OTIO をそのまま正とせず、OTIO 互換レイヤーを出力可能な独自 JSON EditList が妥当である。
5. Windows では D3D11 + Media Foundation のゼロコピー経路が現実的である。GStreamer/MLT の既存 NLE パイプラインは汎用性と引き換えに GPU→CPU→GPU のコピーを抱えやすく、これは本設計の「D3D11 にそろえる」判断を裏付ける。

## 1. 自動クリップ・自動 Edit 製品

### 1.1 イベント駆動型: Medal / Outplayed / Insights Capture

**Medal** `[確認]`。Windows 上でハードウェアエンコードによりバックグラウンド録画し、F8 で過去 15 秒〜10 分を保存する。対応ゲームでは kill、multi-kill、ace、clutch、win などのイベント発生時に自動保存する。Valorant では Kill、2K/3K/4K、Ace、Death、Assist、Knife Kill、First Blood、Clutch、Thrifty、Flawless が列挙されている。Full Session Recording では個別ファイルではなくタイムライン上にブックマークを落とす。サポート記事は、Streamer Mode が検出用情報を隠すこと、多くの自動クリップ対応ゲームがゲーム側 Replay system を基盤にしていることに注意を促す。無料で録画・自動クリップ・編集・共有ができ、Premium は 2026 年 6 月時点で月 $9.99、年払い換算月 $7.99、無制限・原本品質アップロード、自動字幕など。ソース: https://medal.tv/auto-clipping / https://support.medal.tv/support/solutions/articles/48001167701-what-is-automatic-event-detection-auto-clipping- / https://medal.tv/changelog

重要なのは、Medal のフィードバックで「常駐せず、録画済み長尺から後でキルイベントを AI 検出したい」という要望に対し、Valorant 自動クリップをその方向で作り直す旨の回答があることである `[確認]`。リアルタイムイベント連携は強いが、ゲーム更新・Streamer Mode・リプレイ仕様に依存して壊れやすい。後処理映像解析への移行は、自作アプリの OBS 録画後処理モデルと同じ方向である。ソース: https://feedback.medal.tv/2644

**Outplayed** `[確認]`。Overwolf クライアント上で動き、NVIDIA/AMD/Intel の GPU ハードウェアエンコーダで録画する。自動ハイライト、full match、manual hotkey、screen recording の 4 系統。対応ゲームではイベントを読み、タイムラインに kill/objective のマーカーを出し、前後最大 180 秒を切り出す。無料 Core は広告付きで録画・編集・共有が可能、Premium は広告除去・高度なレイアウト・強化 fullscreen・Editor project watermark 変更/除去。Valorant ページでは Clutch、Spike Defused などが例示されている。ソース: https://outplayed.tv/ / https://outplayed.tv/games/valorant / https://outplayed.tv/premium

基盤の Overwolf Game Events Provider (GEP) はゲームごとに feature 単位で購読する。Valorant の公開ドキュメントでは `match_start`、`match_end`、`spike_defused`、`spike_detonated`、`kill_feed`、shop/scoreboard の開閉、planted_location などがあり、`kill_feed` は attacker/victim/assist/headshot/weapon/チーム可否を返す。GEP は購読開始が遅いとイベント欠落や信頼性低下の可能性があると明記する。ソース: https://dev.overwolf.com/ow-native/live-game-data-gep/supported-games/valorant/ / https://github.com/overwolf/overwolf.github.io/blob/source/pages/api/live-game-data/live-game-data.mdx

**Insights Capture** `[確認]`。10,000+ タイトルを自動録画し、45+ ゲームで kill/death/assist をブックマーク。2026 年 2 月のヘルプでは Highlights Only mode が full recording からイベントだけを寄せた montage を自動生成し、イベント前後の保持秒数を変えられる。ただし既定では元録画を削除する設定で、無加工素材を残すには `Delete original recording` を無効化する。Basic free + cloud/team 向けの高額プラン。ソース: https://insights.gg/insights-capture / https://insights.gg/help/en/articles/13772894-how-can-i-automatically-record-highlights-of-my-gameplay / https://insights.gg/pricing

**示唆的な限界** `[推測]`。3 製品とも「見つける」「切り出す」「簡単に共有する」までは強いが、編集は trim/merge/text/share が中心で、かっこいい Edit の速度曲線やビート同期を細かく制御するものではない。イベントが正確でも、演出としての時間構造は利用者が作る必要がある。

### 1.2 録画後解析型: Eklipse / Powder / Kill Frames / 日本語圏ツール

**Eklipse** `[確認]`。Twitch/YouTube/Kick/Facebook の配信 VOD をクラウド解析し、kill、clutch、ace などを抽出し、縦動画・字幕・テンプレートまで付ける。2024 年 5 月の公式 blog では Premium 月 $19.99/年 $149.99、2026 年 11 月のヘルプでは月 $24.99/年 $179.99 と変動している。配信 VOD 起点なので画質は配信圧縮に依存し、ローカル原画質 OBS 録画の再利用には弱い。処理時間・ストレージ・無料枠の制約がある。ソース: https://blog.eklipse.gg/eklipse-news-and-guide/eklipse-new-premium-plan.html / https://eklipse.gg/help/is-eklipse-free-or-paid/ / https://eklipse.gg/

**Powder** `[確認]`。Windows ローカルで複数の AI モデルを動かし、長時間録画や配信からクリップと automontage を作る。公式は 2025 年 3 月に AMD XDNA NPU 加速の Counter-Strike 2 対応を発表し、CPU/GPU をゲームに残しながらリアルタイム highlight と自動 montage を目指す。EU CORDIS レポートには 40+ のゲームイベントモデル、80+ ゲームを 90% 超で識別するゲーム分類、音声による感情検出、月 200 万 AI clips という記述がある。これはベンダー/プロジェクト報告であり独立検証ではない。ソース: https://www.powder.gg/ / https://www.businesswire.com/news/home/20250306279293/en/Powder-Unleashes-First-Ever-AI-Powered-NPU-Accelerated-Video-Editing-for-Gamers / https://cordis.europa.eu/project/id/190156232/reporting

**Kill Frames** `[古い可能性]`。Valorant 専用で、ユーザーが gameplay と音楽をアップロードすると ResNet50 ベースの kill detection で montage を返す。公開ページでは CPU inference、最大 1 時間・推奨 40 分、入力と同じ解像度/fps、free は週 1 本、$10/$20 プラン。Product Hunt 説明では ResNet50 と明記。2026 年に停止したとする第三者ページもあるが、公式ページ内容と矛盾するため現状は不確か。ソース: https://www.killframes.com/ / https://hunted.space/product/kill-frames/launches/kill-frames

**Athenascope** `[確認・古い可能性]`。2018 年創業の AI/コンピュータビジョン型 highlight サービスで、streamer/creator 向けに gameplay footage を解析して key moment を見つける無料ツールだった。2022 年春にサービスを閉じ、同年 5 月にチームが Roblox へ joined/acquired。Roblox 公式は 2023 年に founder Chris Kirmse が同社で従来と近い開発を続けていると紹介する。技術的には先駆けだが、事業として独立サービスを保てなかった点が重要で、自動クリップ単体の継続的収益化は難しい。ソース: https://corp.roblox.com/pt-br/not%C3%ADcias/2023/10/accelerating-innovation-eight-startup-founders-continuing-innovate-roblox / https://linkedin.com/company/athenascope / https://www.marketscreener.com/quote/stock/ROBLOX-CORPORATION-117793644/news/Roblox-Corporation-acquired-Athenascope-Inc-42719208/

**日本語圏の特化例** `[確認]`。GLworm は録画しない post-processing 型で、OBS/Xbox Game Bar 等の MP4/MKV/MOV/WebM を読み、Valorant の kill feed を 1 行ずつ読んで Ace/Headshot/Kill/Knife/Ability/Ultimate/Death/Round を切り出す。ローカル処理・再トリム・モンタージュ・縦横変換・音声レーンをうたう。JETT CLIP は 2024 年 3 月に無料化が報じられ、事前録画からキル/デスを検出し、武器・ラウンドキル数などで絞り込む。対応は 5v5・13 ラウンド先取マッチに限定されていた。DOR は日本語ページで Valorant のイベント自動クリップとラウンド単位録画を掲げる。ソース: https://glworm.com/ja / https://valorantnews.jp/archives/82360 / https://clip.dor.gg/ja/games/valorant

**OSS/個人制作例** `[確認]`。GitHub には Valorant 専用の実装が複数ある。`auto-montage` は Roboflow 学習の YOLO で kill を検出し、rotation/zoom/translation/distortion transition と音声混合まで行う。`valorant-auto-editor` は手作業ラベル 10K 画像の YOLOv5 で一定間隔フレームを分類し、40 分映像で約 15 分と報告。`crispy` は Valorant/LoL/OW2/CS2/The Finals 対応を掲げ、confidence 0.8、解析 8fps、kill 前後 3 秒、5 秒以内の kill を同一 highlight へ連結する設定例を示す。`Highlightly` は kill banner で約 91% mAP の YOLOv8、縦動画、karaoke captions、kill 時の red flash/shake/zoom punch。ソース: https://github.com/Ved235/auto-montage / https://github.com/mrjmac/valorant-auto-editor / https://github.com/Flowtter/crispy / https://github.com/HasanRazaRawjani/Highlightly

### 1.3 汎用 AI clipping / OS・GPU 付属機能

**OpusClip** `[確認]`。ゲーム特化ではないが、ClipAnything は gaming/vlog/sports/interview 等を扱い、プロンプト指定、AI reframe、facecam+gameplay layout、caption、Virality Score（hook/flow/value/trend）を提供する。2026 年表示価格は Free、Starter $15/mo、Pro $29/mo。ゲーム内意味を理解するわけではなく、「ソーシャルで伸びそうな短尺」への再構成が本業。ソース: https://www.opus.pro/for-gamers / https://www.opus.pro/pricing / https://help.opus.pro/docs/article/virality-score

**Steam Game Recording** `[確認]`。2024 年 11 月に正式化。背景録画・on-demand・replay・clip/share・timeline marker があり、開発者は `ISteamTimeline` で状態説明、範囲イベント、ゲームモードを埋め込める。`AddRangeTimelineEvent(title, description, icon, priority, start offset, duration, clip priority)` の例があり、event 前後の秒数を負/正の offset で渡す発想は NVIDIA Highlights と同じ。Steam 以外のゲームでも overlay が動けば録画可能だが、Valorant は Steam 配信ではないため直接利用は限定的。ソース: https://partner.steamgames.com/doc/features/timeline / https://steamcdn-a.akamaihd.net/steamcommunity/public/images/steamworks_docs/english/Steamworks_Features_SF_2025.pdf / https://www.pcgamer.com/software/platforms/steam-game-recording-is-now-available-for-everyone-and-its-packed-with-neat-features/

**NVIDIA ShadowPlay Highlights** `[確認・古い可能性]`。ゲーム開発者が Highlights SDK でイベント ID、重要度、開始/終了 delta(ms) を登録し、例えば startDelta=-3000、endDelta=2000 で自動録画する仕組みだった。しかし NVIDIA 公式は現在 legacy SDK でサポート終了と明記し、2024 年には GitHub 非公開の報告がある。技術的には正しい設計だが、第三者アプリが全ゲームに適用できる仕組みではなかった。ソース: https://developer.nvidia.com/highlights / https://developer.nvidia.com/blog/nvidia-highlights-unity-tutorial/ / https://forums.developer.nvidia.com/t/cant-download-access-highlights-on-github/293943

**AMD ReLive / Record** `[確認]`。Instant Replay は最大過去 20 分を保持し、録画・GIF・共有・AV1 encode・RX 9000 系の新エンコーダなどを提供するが、自動イベント検出の仕組みは主機能ではない。 OBS + 後処理のワークフローでは「撮る」機能としては優秀でも「編集判断」は別系統が必要。ソース: https://www.amd.com/en/resources/support-articles/faqs/DH-023.html / https://www.amd.com/en/products/software/adrenalin/video-streaming.html

## 2. 研究: ハイライト検出・ビート同期・編集エージェント

### 2.1 ゲームハイライト検出

**Gameplay Highlights Generation（2025, AMD）** `[確認]`。1 秒クリップをイベント/背景に分類し、X-CLIP を FPS ゲーム固有データで微調整。OCR/ゲームエンジン連携はゲームごとの工程が重いため、自然言語 supervision を使う video understanding model で genre 内汎化を狙う。test accuracy 94.3%、INT8 PTQ で 92.9%、モデルサイズは FP32 768MB→INT8 192MB。Windows では ONNX Runtime DirectML backend。重要なのは「1 秒単位の粗い分類 + 後で連結」という現実的設計で、フレームごとの完全理解を要求しない点。ソース: https://arxiv.org/html/2505.07721

**GameStory / CS:GO（2018-2019）** `[確認]`。MediaEval の GameStory task は player view、commentator stream、俯瞰、音声、kill/death/round/buy/bomb 等の telemetry を含む CS:GO データセットを提供した。2019 年修士論文の hybrid system は 19 時間超の gameplay から約 4 時間の highlight を抽出し、4,653 round 中 97.04% を検出したと報告。telemetry が使える場合は映像認識より遥かに強いことを示す。一方、本件の Valorant 個人録画では公式 telemetry が使えないため、kill feed/音声/API 代替になる。ソース: https://ceur-ws.org/Vol-2283/MediaEval_18_paper_8.pdf / https://ceur-ws.org/Vol-2670/MediaEval_19_paper_1.pdf / https://netlibrary.aau.at/obvuklhs/content/titleinfo/5920443/full.pdf

**3M: Multi-modal Multi-task Multi-teacher Learning for Game Event Detection（2024）** `[確認]`。esports の game event detection を multi-modal/multi-task/multi-teacher で扱う arXiv 論文。詳細な数値は未精読だが、ゲームイベント検出が単純な画像分類ではなく、映像・音声・時系列の multi-task 問題として研究されていることは確認できる。ソース: https://arxiv.org/abs/2406.09076

### 2.2 音楽に合わせた編集

**AutoMatch / BeatX（2023）** `[確認]`。short video 編集向けに「BGM のどこで transition を入れるべきか」を Audio Beat Matching (ABM) として定式化し、87k 曲超の注釈データセットと baseline BeatX を提示。重要なのは beat 位置そのものだけでなく「transition 適性」を教師データ化している点で、単なる tempo tracker より編集用途に近い。ソース: https://arxiv.org/abs/2303.01884

**Visual Rhythm and Beat（SIGGRAPH 2018）** `[確認]`。映像内運動から visual beat/onset strength/tempo 相当を推定し、音楽 beat に time-warp で揃える。ゲーム編集では、キル・銃声・クロスヘア移動・画面シェイクを visual beat として抽出し、BGM beat にアンカーを合わせる発想に対応する。ソース: https://abedavis.com/files/papers/VisualRhythm_Davis18.pdf / https://dl.acm.org/doi/10.1145/3197517.3201371

**MV-Crafter（2025）** `[確認]`。LLM で music semantics を考えた script を作り、dynamic beat matching と visual envelope-induced warping で単調性を保ちつつ music/video rhythm を同期する。生成動画前提だが、「音楽 beat 数と視覚イベント数が一致しない場合に単調性を保って割り当てる」問題はハイライト編集でも同じ。ソース: https://arxiv.org/abs/2504.17267

### 2.3 LLM/エージェントによる編集

**LAVE（2024）** `[確認]`。映像へ自動 caption を付け、LLM agent が editing objective を plan/action に分解し、ユーザーは agent と直接 UI の両方で編集できる。8 人の user study では低フラストレーションで満足な成果が得られたが、著者も professional editing の精密性は future work とする。本設計の「GUI と MCP が同じ EditList を編集する」思想と同じ方向。ソース: https://arxiv.org/abs/2402.10294

**Agent-based Video Trimming（2024）** `[確認]`。Video Captioning Agent が slice を構造化し、Filtering Module が低品質を捨て、Video Arrangement Agent が story として並べ、Video Evaluation Agent が評価する。重要なのは highlight detection に加えて「並べ替え」を対象にした点。ソース: https://arxiv.org/abs/2412.09513

**EditDuet（2025）** `[確認]`。Editor agent が NLE 的 tool を使って sequence を作り、Critic agent が自然言語 feedback か render 判定を返す multi-agent。EditStock の documentary footage で評価し、coverage/time constraint/human preference で既存手法を上回ったとする。本設計の「区間だけプロキシレンダリング→AI が見て修正」は Editor/Critic ループの簡易版として妥当。ソース: https://arxiv.org/abs/2509.10761

**Prompt-Driven Agentic Video Editing System（2025）** `[確認]`。数時間の叙事映像を temporal segmentation、memory compression、cross-granularity fusion で索引化し、free-form prompt から再構成。400+ 動画で Descript/OpusClip と比較。ゲームハイライトは叙事性が薄い一方、複数試行の中から「どのキルを残すか」を story/pacing として扱える。ソース: https://arxiv.org/abs/2509.16811

## 3. ビート検出・音楽解析ライブラリ

| ライブラリ | 方式と精度/速度の傾向 | ライセンス | Rust アプリへの適性 |
|---|---|---|---|
| aubio | C。onset/pitch/tempo/beat。`aubiotrack` は buffer 512/hop 256 が既定で realtime jack mode もある | GPLv3 `[確認]` | Rust binding `aubio-rs` があるが GPL 伝播を避けたい配布では採用しにくい。プロトタイプ外部ツールなら可 |
| librosa | Python。Ellis 2007 dynamic programming beat tracking。onset envelope→autocorrelation tempo→DP。offline 向け | ISC `[確認]` | 解析 worker/Python 連携なら容易だが、本設計のプロセス内 Rust 方針には反する。アルゴリズム参照として最良 |
| madmom | RNN/DBN 等。offline/online。2018 年 0.16.1 以降更新が弱い | code BSD、model/data CC BY-NC-SA `[確認]` | 非商用モデル条項が厄介。個人利用でも配布形態を選ぶ。保守性も注意 |
| Essentia | C++/Python。`RhythmExtractor2013(method="multifeature")` が推奨だが whole-track statistics で realtime 不適。一部 algorithm は realtime mode 可 | AGPLv3 または商用ライセンス、pretrained model は CC BY-NC-ND `[確認]` | 精度は魅力だが AGPL/NC は自作アプリ組込みに不向き。比較参照に留める |
| BeatNet | CRNN+causal particle filtering。online joint beat/downbeat/tempo/meter。GTZAN unseen で online 既存を上回り offline baseline に近いと報告 | CC BY 4.0。ただし software に CC を使う点は issue 化され、madmom 依存との指摘あり `[確認]` | 高精度だが Python/依存の扱いを要確認。アルゴリズムの参照価値は高い |
| beat-track-rs | pure Rust。symphonia decode、mel+spectral flux、autocorrelation tempo、Ellis DP。global tempo のみ。実測で 5 曲中 4 曲は librosa と同じ tempo、1 曲は octave 差と README が正直に述べる | Apache-2.0/MIT 系 `[確認]` | まず採用候補。0.x で実績は少ないが依存が小さく、BGM は通常一定 tempo なので用途に合う |
| librosa-rs | pure Rust と称し librosa 1.0 fixture と照合。onset/tempo/beat tracking まで広い | 不明瞭な点を要確認（librosa 本体は ISC） | 2026 時点で新しい。採用前にテスト・ライセンス・保守状況を見る |
| pulseweave | streaming bar/beat/tatum。8–192kHz 入力、約秒 2 回 update、callback ではなく別 worker 推奨 | MIT OR Apache-2.0 `[確認]` | 2026-09 作成で極めて新しく downloads も少ない。設計参照には良いが第一選択には早い |

主要ソース: https://github.com/aubio/aubio / https://librosa.org/doc/latest/_modules/librosa/beat.html / https://github.com/CPJKU/madmom / https://essentia.upf.edu/tutorial_rhythm_beatdetection.html / https://github.com/mjhydri/BeatNet / https://docs.rs/crate/beat-track-rs/latest / https://crates.io/crates/pulseweave

実務判断 `[推測]`。本アプリのビート検出はリアルタイム再生中に正確予測する必要はない。BGM を配置した時点で offline に全曲解析し、beat/downbeat/onset strength/構造（intro/drop）を JSON に保存すればよい。まず beat-track-rs 相当の Ellis DP を Rust 内で検証し、downbeat/構造が必要なら別モデルに限定する。GPL/AGPL/NC のライブラリをエンジンに直接リンクするのは避ける。

## 4. LLM/MCP とタイムライン表現

### 4.1 既存の動画編集 MCP

**FFmpeg raw command 系**。`Video_Editor_MCP` は 2025 年 1 月作成で `execute_ffmpeg` を提供するが、LLM に自由な FFmpeg コマンドを渡すため安全性・検証・編集表現が弱い。2026 年の `ffmpeg-skill` は probe→可能なら lossless edit→check→verify の固定 workflow と 42 tool、型付き contract を持ち、raw command よりはるかに安全。ソース: https://github.com/kush36agrawal/video_editor_mcp / https://github.com/kajisho5/ffmpeg-skill

**timeline 保持型**。`mnehmos.ffmpeg-llm.mcp` は JSON timeline を source of truth にして FFmpeg filter graph を生成し、clip_add/clip_trim/preview_segment/render_full、analysis、background render、undo/redo、OpenRouter vision autopilot を持つ。設計思想は本アプリに近い。`kinocut` は guardrailed MCP、typed tools、workspace 制限、quality gate、Video Receipt を掲げる。ソース: https://github.com/Mnehmos/mnehmos.ffmpeg-llm.mcp / https://github.com/kyanitelabs/kinocut

**DaVinci Resolve MCP**。`samuelgursky/davinci-resolve-mcp` は 2025 年 3 月作成で 4,000+ stars、公式 Scripting API 経由で media pool/timeline/color/Fusion/Fairlight/render を制御し、136 actions の guarded workflow を持つ。ただし外部 scripting は Studio 版前提。Resolve 21.1 では free 版の Python scripting も制限され、in-app bridge は 21.0.x までの不確実な経路と README が明記する。ソース: https://github.com/samuelgursky/davinci-resolve-mcp / https://github.com/modelcontextprotocol/servers/pull/1013 / https://wiki.archlinux.org/title/DaVinci_Resolve

**Premiere Pro MCP/CLI**。`prpr` は Premiere の UXP plugin が外に websocket を張る逆接続構成を取り、inspect、sequence、effects、export を typed JSON で包む。Premiere は外部 scripting socket がなく、mutation には `lockedAccess`+transaction、時間は 254,016,000,000 tick/sec、silent failure があると説明する。これは MCP 設計の警告になる。別実装も多数あるが、tool schema があっても実機で readback できるとは限らない。ソース: https://github.com/mhadifilms/prpr / https://github.com/leancoderkavy/premiere-pro-mcp / https://github.com/morim3/mcp_adobe_premiere

**Descript MCP** `[確認]`。公式 remote HTTP MCP (`https://api.descript.com/v2/mcp`) で、import、Underlord による自然言語 edit、publish、transcript export、timeline export（EDL/AAF/SESX/FCPXML/Premiere XML/Resolve XML）、project readback を提供する。5 tools だけの小さい surface に絞り、job status を返す構成は MCP UX の好例。ソース: https://www.descript.com/mcp / https://help.descript.com/developers/mcp/overview / https://github.com/descriptinc/descript-mcp

### 4.2 タイムライン標準

**OpenTimelineIO** `[確認]`。Pixar 発の Academy Software Foundation プロジェクトで、editorial cut information の API/interchange format。JSON `.otio` を正とし、clips/timing/tracks/transitions/markers/metadata を扱い、embedded media は参照しない。AAF/ALE/CMX3600/FCP XML/xges 等の adapter がある。`RationalTime(value,rate)` と `TimeRange(start_time,duration)` で frame accurate な時間を扱う。ソース: https://opentimelineio.readthedocs.io/en/latest/ / https://opentimelineio.readthedocs.io/en/stable/tutorials/otio-file-format-specification.html

決定的な制限は feature matrix に明記されている。OTIO 自体は multiple tracks、audio/video、gap、markers、nesting、transitions、linear speed effects を持つが、**audio/video effects は OTIO core で unsupported、fancy speed effects も unsupported**。`LinearTimeWarp` は全クリップ一様な scalar だけで、速度カーブではない。`range_in_parent()` では timewarp 後の親時間を求められるが、曲線は別途アプリ metadata にする必要がある。ソース: https://opentimelineio.readthedocs.io/en/latest/tutorials/feature-matrix.html / https://opentimelineio.readthedocs.io/en/latest/api/python/opentimelineio.schema.html / https://github.com/AcademySoftwareFoundation/OpenTimelineIO/issues/1280

**xGES/GStreamer** `[確認]`。GStreamer Editing Services XML の OTIO adapter は multi-track、audio、gap、markers、nesting、transitions、effects を持つが、linear/fancy speed effects は unsupported。xGES は GES に寄せたい場合の出口にはなるが、速度カーブ中心の Edit 正本にはならない。ソース: https://github.com/OpenTimelineIO/otio-xges-adapter

**設計上の結論** `[推測]`。OTIO の概念（Timeline/Track/Clip/Gap/Transition/Marker/MediaReference/RationalTime）は採用し、JSON schema の field 名や時間モデルも寄せるべき。一方、正本は `cliptrim_edit` 固有で、速度曲線・frame blending・punch-in/LUT/beat anchor/smart render 節点を metadata ではなく第一級型として持つ。`export_otio` を後付けで実装すれば、外部 NLE への橋渡しと将来の相互運用が可能。

## 5. オープンソース動画エンジンと Windows GPU パイプライン

### 5.1 MLT / Shotcut / Kdenlive

MLT は producer/consumer/filter/transition の C フレームワークで、Shotcut/Kdenlive の中核。並列処理や hwaccel はあるが、公式 FAQ は「多くの plugin が GPU 最適化ではなく、decoded image を system memory に戻す必要があり、この memory transfer が bottleneck」と明言。Shotcut FAQ も、CPU processing mode ではフィルタ・transition・compositing・mixing に GPU を使わず、4K 超の hardware decode を制限する理由として GPU→system RAM の転送を挙げる。Shotcut forum の開発者説明では 4K60 を hwdecode すると preview/display と GPU effect の組合せで複数回コピーが起きるとされる。ソース: https://mltframework.org/faq/ / https://www.shotcut.org/FAQ/ / https://forum.shotcut.org/t/enable-vaapi-in-preview-player/46269

Kdenlive の 26.08 手冊は GPU processing (Movit) が MLT/movit の互換性問題で disabled と記し、limited to no GPU support for playback、complex effects では preview render を推奨する。24.08 で easing・effect group・curve editor prototype は改善しているが、基盤は CPU/MLT 中心。ソース: https://github.com/KDE/kdenlive/blob/master/dev-docs/architecture.md / https://docs.kdenlive.org/en/getting%5Fstarted/configure_kdenlive/configuration_playback.html / https://kdenlive.org/news/releases/24.08.0/

これは MLT/Kdenlive/Shotcut が悪いのではなく、**汎用クロスプラットフォーム NLE の最適化目的が違う**ということである。本アプリのように素材を OBS 録画へ限定し、D3D11 固定にすれば、構造的にずっと少ないコピーで済む `[推測]`。

### 5.2 GStreamer / GES / Rust bindings

GStreamer Editing Services は `GESTimeline` を `GstElement` として扱い、layer/track/clip/effect/transition を提供し、LGPL。Rust bindings は safe API だが、1.16 未満は thread safety に問題があると明記。GStreamer 1.24 (2024-03) は D3D12 decode/convert/composition/rendering、D3D11 QML sink、CUDA IPC、GES の hardware compositor 対応などを進めた。GES hardware acceleration 文書では、backend compositor の rank を上げることで `memory:GLMemory` 等に留まり、native memory が無ければ upload/download を挿入または software fallback する。ソース: https://gstreamer.freedesktop.org/documentation/gst-editing-services/ / https://gstreamer.freedesktop.org/documentation/gst-editing-services/hardware-acceleration.html / https://gstreamer.freedesktop.org/releases/1.24/ / https://gstreamer.freedesktop.org/documentation/rust/stable/latest/docs/gstreamer_editing_services/

d3d11 plugin は H.264/HEVC/VP8/VP9/MPEG2/AV1 decoder、d3d11compositor、d3d11convert、download/upload、sink を含む。2023 の 1.22 時点で D3D11 texture sharing、YUV blending、decoder rank primary化が入っている。GStreamer は有力な参照実装だが、GPUI と同一 D3D11 device に乗せ、タイムライン評価と shader を自作する本設計とはレイヤーが違う。GES を採用するとプラグイン交渉・upload/download・メモリ型選択を追う必要があり、専用化の利点が薄れる `[推測]`。ソース: https://gstreamer.freedesktop.org/documentation/d3d11/index.html / https://gstreamer.freedesktop.org/releases/1.22/

### 5.3 Olive / Natron / VapourSynth

Olive は node graph、cache、OpenGL/GLSL を志向した GPL NLE だが、0.2 alpha/unstable で、2024-12 rebuild の元コードは 2023-09 時点、2025 年には maintenance を問う discussion がある `[古い可能性]`。node graph/cache 設計は参考になるが依存は避ける。ソース: https://github.com/olive-editor/olive / https://github.com/olive-editor/olive/discussions/2390

Natron は OpenFX host + tile-based multithread render engine + Qt GUI の compositor。32-bit float linear、OpenColorIO、OpenFX plugin の設計は LUT/color pipeline の参考になるが、NLE ではなく compositor。GPLv2。ソース: https://natron.readthedocs.io/en/rb-2.6/maintainers/overview.html / https://github.com/natrongithub/natron

VapourSynth は frame-level multithreading、generalized colorspace、per-frame properties、Python scripting、variable format を持つ frame server。Rust からは `vapoursynth` crate（MIT/Apache-2.0 wrapper）で `.vpy` 評価、frame 取得、plugin 呼び出しが可能。高度な時間補間やフィルタの参照には有用だが、Python/core の配布依存と GPU 非中心設計は本アプリの主経路ではない。ソース: https://vapoursynth.com/doc/introduction.html / https://github.com/rust-av/vapoursynth-rs

### 5.4 Rust 動画 crate

`ffmpeg-next` は 6.8M+ downloads、FFmpeg 3.4〜8.0 対応を目指す薄い wrapper で WTFPL。強いが unsafe/FFmpeg 配布/codec license を自分で管理する必要がある。`video-rs` は ffmpeg-next 上の high-level toolkitで 2026 年 0.13 まで活発だが「work-in-progress、bugs、将来的に ffmpeg 非依存 rave へ」と明記。`gstreamer-rs` は GStreamer 公式だが、gtk-rs/GObject の release cycle に追随する。`rav1e` は BSD-2-Clause の Rust AV1 encoder で 0.8.1 (2025-06) だが、SVT-AV1 より遅い評価が一般的で、H.264/HEVC 主用途には関係しない。`avio`/`ff-*` は 2026 年新興の Rust-native editing engine で immutable Timeline、undo/redo、wgpu compositor、FFmpeg primitives を持つ。アーキテクチャは参考になるが、wgpu は本設計で避ける DX11/DX12 interop 問題を持ち込み、pre-1.0。ソース: https://crates.io/crates/ffmpeg-next/range/%5E8.1.0 / https://crates.io/crates/video-rs / https://github.com/GStreamer/gstreamer-rs / https://github.com/xiph/rav1e / https://crates.io/crates/avio / https://crates.io/crates/ff-render

### 5.5 Media Foundation / D3D11 / FFmpeg の実例とスループット

Microsoft 公式では、D3D11 decode では `IMFDXGIDeviceManager` を作り、`MFT_MESSAGE_SET_D3D_MANAGER` で decoder MFT に渡す。MFT は `MF_SA_D3D11_AWARE` を返し、DXVA-compatible format を使う。出力 texture array は `D3D11_BIND_DECODER` と必要な bind flag を持ち、各 surface を `MFCreateDXGISurfaceBuffer` で media buffer 化する。Source Reader では 8bit NV12、10bit P010 が現実的な出力。Video Processor MFT は colorspace conversion、tone mapping、resize、deinterlace、frame rate conversion、rotation、crop を行い、NV12/P010/P016/A16B16G16R16F 等を扱う。ソース: https://learn.microsoft.com/en-us/windows/win32/medfound/supporting-direct3d-11-video-decoding-in-media-foundation / https://learn.microsoft.com/en-us/windows/win32/api/mfapi/nf-mfapi-mfcreatedxgisurfacebuffer / https://learn.microsoft.com/en-us/windows/win32/medfound/video-processor-mft

ゼロコピー encode の要点は、capture/render と encoder が同じ D3D11 device を共有し、RGBA を GPU 上で NV12 に変換し、`MFCreateDXGISurfaceBuffer(IID_ID3D11Texture2D,...)` で MFT へ渡すこと。D3D11 device には `D3D11_CREATE_DEVICE_VIDEO_SUPPORT` を付け、MF が別スレッドから触るため multithread protection を有効化する。ソース: https://lazyharu.com/en/zero-copy-gpu-encoding/

性能の公開実測として、GStreamer MediaFoundation encoder 開発者は 4K H.264 transcode で、RTX 3060 上 GStreamer 1.18 が 2分1秒、D3D11-aware 化した 1.19.1 が 1分9秒、NVCODEC plugin が 1分19秒だったと報告。Intel iGPU でも 3分8秒→2分45秒。環境依存の注意付きだが、DXVA/Media Foundation 組合せが vendor API 直結と同等以上になり得ることを示す。別の Wabcut 検証では 1080p60 の hwdownload が約 3.2ms/frame、zero-copy import が 0.04–0.06ms/frame、6x1080p60 で decode p50 約 4.5ms→0.7ms、PCIe upload 約1.1GB/s→0 と報告。後者は単一環境のプロジェクト計測だが方向は強い。ソース: https://medium.com/@seungha.yang/gstreamer-media-foundation-video-encoder-is-now-faster-direct3d11-awareness-20c1568dd4ab / https://wabcut.zyphite.com/developer/zero-copy

FFmpeg でも 2025 年に MediaFoundation encoder documentation が整備され、`h264_mf`/`hevc_mf`/`av1_mf`、D3D11 input、`scale_d3d11`、rate control mode、quality mode が文書化された。FFmpeg source の `process_d3d11_frame` は AVFrame の `ID3D11Texture2D` と subresource index を `MFCreateDXGISurfaceBuffer` に渡している。日本語のニコラボも `-hwaccel d3d11va -hwaccel_output_format d3d11` で GPU memory copy を避け、D3D11→NVENC/AMF/QSV/MF の組合せをまとめている。これは FFmpeg を最終エンジンにしないとしても、実装の正しさを照合できる。ソース: https://www.mail-archive.com/ffmpeg-devel@ffmpeg.org/msg186493.html / https://www.ffmpeg.org/doxygen/8.0/mfenc_8c_source.html / https://nico-lab.net/combine_hw_decoder_filter_encoder_with_ffmpeg/ / https://nico-lab.net/media_foundation_with_ffmpeg/

### 5.6 smart rendering / packet copy の落とし穴

LosslessCut の smart cut は、cut point から次の keyframe までを再エンコードし、それ以降を packet copy で連結する。実装上、入力 bitrate を検出できない場合は file size/duration から推定し、1.2x して単一 generation の劣化を抑える。しかし issue には seek accuracy、音声 sample による glitch/desync、字幕、rotation、keyframe が区間内に無い場合などの残課題が列挙されている。ソース: https://github.com/mifi/lossless-cut/issues/126 / https://deepwiki.com/mifi/lossless-cut/3.3-smart-cut-and-keyframe-handling

H.264/H.265 の copy concat は codec だけ同じでは足りない。profile、resolution、pixel format、fps、SAR、time base、audio codec、sample rate、channel layout、container、さらに decoder 初期化に必要な extradata/SPS/PPS が一致する必要がある。Avidemux forum の開発者回答は copy mode では extradata が “every single bit” 一致しなければならないと明言。FFmpeg の `h264_metadata`/`h264_redundant_pps` が存在すること自体が、in-band parameter set と global header の齟齬が実害を起こす証拠である。ソース: https://avidemux.org/smif/index.php?topic=20427.0 / https://charj.it/blog/ffmpeg-concat-videos / https://www.ffmpeg.org/ffmpeg-bitstream-filters.html

## 6. ハイライトエディタへの示唆

### 6.1 要件・優先度への影響

1. **検出はリアルタイム連携ではなく録画後解析を主経路にする。** Medal が後処理キル検出へ作り直そうとしていること、GLworm/JETT CLIP の存在、Riot Vanguard で memory reading が制限されることから、OBS 録画の kill feed/CV 解析が最も制御可能。Overwolf GEP は公式に近くて強いが、ユーザーが別常駐アプリを入れる必要があり、購読タイミングやゲーム更新に依存する。自作アプリでは Phase 3 以降の任意プラグインに留めるべきである。
2. **Valorant 特化の第一検出器は YOLO/テンプレート + ROI + 時系列 smoothing で十分。** X-CLIP の 94.3%/92.9% は示唆的だが、195M parameter/192MB quantized は個人アプリには重い。crispy の公開設定（8fps、confidence 0.8、前後 3 秒、5 秒以内統合）は初期値として具体性がある。Valorant なら top-right kill feed、bottom HUD agent、round banner、spike/round状態を固定 ROI で読み、UI スケールと解像度正規化だけ厳密にする。
3. **AI の仕事は「かっこいいか」ではなく、まず構造化イベント列を作ること。** キル時刻、自分/味方/敵、headshot、weapon/ability、multi-kill間隔、round、clutch 可能性、音量・銃声、画面 motion を `AnalysisDocument` として保存する。LLM/VLM は後からこの structured evidence と少数フレームを見て選択・並べ替え・演出を決める。全フレームを VLM に食わせる設計はコストと遅延が大きい。
4. **EditList 正本は OTIO 互換概念 + 独自第一級型。** OTIO の RationalTime/Track/Clip/Gap/Marker/MediaReference は採用するが、OTIO が fancy speed effects と effects を持たない以上、速度曲線、ベロシティエンベロープ、frame blend、transform keyframe、LUT、beat snap、smart-render eligibility は独自 schema に必須。OTIO/xGES/Resolve XML は export として後付けする。
5. **MCP tool は小さく、readback-first にする。** Premiere/Resolve MCP の混乱が示すように、数百 tool を並べても実機で動かなければ意味がない。Descript のように少数の job-oriented tool と job status を基本にし、`inspect_editlist`、`analyze_media`、`get_frames`、`set_editlist`、`render_proxy_segment`、`get_rendered_frames`、`validate_editlist` から始める。全ての mutation は transaction ID を返し、readback で確認できること。
6. **“フィードバックループ” は優先度を上げるべき。** EditDuet の Editor/Critic、LAVE の direct UI + agent、AVT の Evaluation Agent はいずれも、一度の生成より反復評価が有効なことを示す。本設計の `render_proxy_segment→frames返却` は Phase 3 の中心であり、単なる便利機能ではない。AI が見たい時間・解像度・fpsを指定でき、低解像度 contact sheet と個別 frame の両方を返すとよい。
7. **スマートレンダリングは設計初期から EditList に刻む。** 無加工区間か、加工区間か、GOP 境界に合わせられるかはレンダラーだけでなく編集モデルの属性にすべき。UI は「このカットを keyframe に吸着すると再エンコード回避」のインジケータを出せる。ただし最初から部分再エンコードを目指さず、LosslessCut の残課題にある音声サンプル、seek、timestamp、extradata 問題を検証項目に入れる。

### 6.2 パラメーター・UI への具体入力

- クリップ抽出初期値: kill 前 2.5–4 秒、後 1.5–3 秒。multi-kill は 4–6 秒以内を連結。round 全体は別カテゴリにし、highlight と混ぜない。crispy の 3s/3s/5s は妥当な起点だが、Valorant は kill 前の peek/jiggle が重要なので前をやや長くする。
- ビートスナップ: カットは beat/downbeat だけでなく、銃声 onset と BGM onset の nearest neighbor を表示する。UI 上は waveform + beat grid + event marker の 3 層。強 beat はカット、弱 beat は zoom punch/shake に使い分ける。DOR の日本語ガイドも、ビート 1 つに 1 カットへ固執せず、強弱でカット/エフェクトを分けることを推奨している。ソース: https://clip.dor.gg/ja/blog/how-to-make-gaming-montage
- 速度カーブ: Vegas の Velocity envelope は映像だけに作用し、audio には作用しない。Velocity は -100%〜1000%、Playback rate は映像+音声という違いがある。自作でも `video_time_map` と `audio_policy` を分離し、スロー区間の音声は mute/keep/pitch-preserve を選べるようにする。Vegas の frame blend は「前後フレームを crossfade のように混ぜる」、optical flow は別扱いで新規フレーム生成と明確に分かれている。ソース: https://vegas-magazine.com/velocity-envelope/ / https://help.magix-hub.com/video/vegas/22/en/content/topics/3-projects/project_properties.htm
- frame interpolation: RIFE 系は高品質だが occlusion/cut/scrolling text/UI で artifact が出る。LAVIB 2024 では RIFE の PSNR/SSIM/LPIPS が EMA-VFI/FLAVR に大きく劣る結果もある。初期実装はユーザー愛用の単純 frame blend で正しい。シーンチェンジと killfeed UI 急変では blend weight を落とすまたは無効化し、AI 補間は experimental に留める。ソース: https://arxiv.org/abs/2011.06294 / https://arxiv.org/abs/2406.09754 / https://videoprocessing.ai/benchmarks/video-frame-interpolation.html
- LUT/color: `.cube` だけでなく OCIO/CLF を将来見据え、input color space（BT.709/BT.2020、limited/full）を EditList と素材 metadata に保持する。OCIO 自体は LUT-format agnostic で GPU shader 生成もできるが、C++ 依存が大きい。まず 3D LUT を GPU texture として apply し、BT.601/709 の default 違いと limited/full range を絶対に曖昧にしない。ソース: https://opencolorio.readthedocs.io/en/stable/tutorials/baking_luts.html / https://learn.microsoft.com/en-us/windows/win32/api/d3d11/ns-d3d11-d3d11_video_processor_color_space
- プレビュー: Kdenlive/Shotcut の苦戦から、複雑区間は proxy/pre-render を正当な第一級機能にする。ローカル preview cache は GOP 単位ではなくフレーム正確な intra-only/low-res H.264/HEVC か raw-ish NV12 cache として、シークを速くする。解析用はさらに低解像度 JPEG/PNG contact sheet を作る。

### 6.3 採用すべき既存標準・ライブラリ

**採用/参照するもの**

- OTIO の時間・構造概念: `RationalTime`、`TimeRange`、Clip/Track/Gap/Marker/Transition/MediaReference。ただし正本は独自。
- FFmpeg mfenc.c と Microsoft Learn: D3D11 texture → `MFCreateDXGISurfaceBuffer` → MF encoder MFT の正しい手順。
- GStreamer d3d11/GES hardware acceleration 文書: backend memory type negotiation、upload/download 挿入点、rank 選択の考え方。
- beat-track-rs / librosa の Ellis DP: 第一 beat tracker。結果は beat time だけでなく onset strength envelope も保持する。
- `windows-rs` / Media Foundation wrapper 実装（openipc-video、moq-video、filmcraft の公開例）: Rust で MF を direct に叩く参考。ただしライセンスと成熟度を確認し、コピーではなく API 手順参照にする。
- LosslessCut smart cut: GOP bridge、bitrate 1.2x、音声/seek の課題リスト。

**避ける/慎重にするもの**

- MLT/Kdenlive/Shotcut のエンジン移植。クロスプラットフォーム汎用性の代償として CPU frame path が大きく、D3D11 texture-native 設計と衝突する。
- GPL/AGPL/CC-NC の解析ライブラリ直接組込み。aubio GPLv3、Essentia AGPLv3、madmom model/data CC BY-NC-SA、Essentia pretrained model CC BY-NC-ND。個人利用でも配布・将来の公開を狭める。
- raw FFmpeg コマンドを LLM に自由実行させる MCP。検証不能・上書き破壊・filter graph の爆発を招く。typed tool + workspace + dry-run + receipt が必要。
- FFmpeg/GStreamer/Avio を「とりあえず全部」抱えること。依存と抽象化が増え、素材が均一という最大の利点を捨てる。wgpu compositor を採用すると D3D11 decoder/encoder との interop が再発する。
- OTIO/xGES を正本にすること。fancy speed effects 非対応なので、核機能が metadata に落ちて schema が腐る。

### 6.4 Phase 計画への反映

- Phase 0: 実 OBS 素材で H.264/HEVC、8/10bit、BT.709/2020、fps、GOP 長を記録し、MF decode→D3D11 texture→shader→MF encode を測る。NV12/P010 texture を encoder に渡す時、同一 D3D11 device + multithread protection + video support flag を必須条件にする。Wabcut/GStreamer の数値から、1080p60 複数本で 0.5GB/s 級の copy が消えるなら設計は十分成立する。
- Phase 1: JSON EditList に `timebase/rational`、clip source range、parent range、video time map、render eligibility、color metadata、analysis ref を入れる。速度カーブなしでも最初から型を予約する。
- Phase 2: waveform/beat grid/event marker を同じ時間座標で描く。タイムラインのズーム・シーク性能は NLE より「数分素材の高密度編集」に特化し、preview cache を併設する。
- Phase 3: MCP の第一弾は 7 tool 以内。job receipt に入力 hash、EditList hash、render settings、出力 probe、検証結果を残す。AI が「編集できた」と言っても readback がなければ失敗扱いにする。
- Phase 4: smart rendering は keyframe aligned copy → GOP bridge partial encode の順。SPS/PPS/extradata 一致を byte-level fixture で検証し、音声は video より早い段階で独立検証する。失敗時は全再エンコードへ自動 fallback し、無劣化を壊さない。

## 7. 最終評価

利用者の設計（Rust + GPUI + D3D11 + Media Foundation、JSON EditList、MCP、無加工区間 packet copy）は、2024–2026 年の公開情報から見て方向として強い。既存 NLE の最大の問題は機能不足ではなく、GPU/CPU boundary と汎用フォーマット対応のコストであり、素材を統一した専用アプリはその問題を構造的に回避できる。自動化も、完璧な general AI を待つより、Valorant 固定のイベント検出 + beat/onset structured analysis + LLM の編集判断 + proxy render feedback のほうが現実的である。

最大の注意点は 3 つ。第一に、タイムライン標準は速度カーブを十分に表現できないため、最初から独自 schema を正にすること。第二に、MCP は工具数より readback/preview/receipt が重要であること。第三に、smart rendering は bitstream parameter と音声/タイムスタンプで壊れやすく、検証なしに「パケットコピー」と呼んではいけないことである。
