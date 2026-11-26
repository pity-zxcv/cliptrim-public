# Valorant の Edit シーン調査：文化・様式・トレンド（2020–2026）

調査日: 2026-11-27。英語・日本語で 66 回検索し、公式ページ・GitHub・制作会社・販売ページ・コミュニティ記事・チュートリアル系ページなど、本文まで確認した主要ソースは 28 件。以下では `[確認]` を公式ページまたは一次情報に近いソースで確認できた事実、`[実践]` を編集者・ツール提供者・コミュニティの実践知、`[推測]` を複数ソースからの解釈、`[注意]` を古い・変化しやすい・一次確認が弱い情報として区別する。

## 1. シーンの全体像

Valorant の「Edit」は、厳密には一枚岩ではない。少なくとも次の 4 系統が混ざって呼ばれている。

1. **montage / fragmovie**: 複数試合・複数ラウンドのキルを曲に乗せて繋ぐ 1〜5 分前後の作品。CS や CoD の fragmovie 文化の直系で、プレイヤーの実力・武器・反応速度を見せることが中心。
2. **edit**: 1 曲・1 プレイ・1 テーマを短く編んだ 10〜60 秒程度の作品。速度変化、CC、シェイク、テキスト、マスク、3D など、編集そのものを鑑賞対象にする。
3. **highlight / best plays**: プロ選手・配信者・公式大会の良い場面を比較的プレーンに集めるもの。編集量は少なく、素材の強さと文脈が主役。
4. **short vertical edit**: TikTok・YouTube Shorts・Instagram Reels 向けの 9:16。単発クリップからミニモンタージュまで幅があるが、最初の 1〜2 秒で状況を伝える点が共通する。

2020 年の closed beta 時点ですでに Team Liquid、ScreaM、Adult Swim らを題材にした fragmovie が注目されており、Valorant はリリース直後から「プレイを編集して見せるゲーム」だった。Sportskeeda の 2020 年記事は、fragmovie を「選手のゲーム内スキルと能力を見せる highlight reel」と説明し、PHINX-FX による ScreaM 作品などを挙げている。[確認](https://www.sportskeeda.com/valorant/valorant-top-fragmovies-far-closed-beta)

初期の中心地は横長 YouTube だったが、2024〜2026 年には TikTok/Shorts/Reels が事実上の主戦場になった。TikTok hashtag 分析ページ TikTokHashtags.com では、関連 hashtag レポート内で `#valorantedit` が約 32.6 万件・37 億表示・投稿当たり 11,197 表示と集計されていた。[注意: 表示数は変動し、分析サービス経由](https://tiktokhashtags.com/hashtag/valorantediting/) Riot France がコミュニティクリップを集めた fragmovie でも、制作会社 Carburant は最終成果物を YouTube 本編だけでなく Reels・TikTok・Shorts 用の 3 本の 9:16 cutdown に分解したと明記している。[確認](https://www.carburant.fr/en/our-work/la-decale-qui-regale-8)

## 2. 様式の分類と特徴

### 2.1 clean edit / smooth montage

「clean」はエフェクトが少ないことではなく、**速度・カット・色・音が滑らかで、プレイの読み取りを邪魔しない**ことを指す。代表参照は cjaiye / Connorjaiye。vidIQ の 2026-11-25 時点データでは、チャンネル登録者 49.4 万・総再生 1 億 4946 万・投稿 312 本で、代表動画は `ENEMY` 352 万再生（2021-12-21）、`Heat Waves` 126 万再生（2021-11-07）など。[確認: 第三者統計](https://vidiq.com/youtube-stats/channel/@cjaiye/) cjaiye 風を解説するチュートリアルが複数存在し、「smooth editing」が一種の流派名になっている。[実践例](https://www.youtube.com/watch?app=desktop&v=Kt_BAN2YG_A)

典型仕様は次の通り。

- 尺: 1〜3 分の横長が基本だが、近年は Shorts 版も作る
- 曲: ポップス、EDM、hyperpop、 melodic rap。歌詞の情景に合わせることも多い
- 技法: 曲のフレーズに合わせたクリップ選択、緩やかな velocity、控えめな punch-in、統一された CC、必要最低限の flash/shake
- 重要点: crosshair、敵、kill feed、残り人数が読めること。視聴者が「何が起きたか」を理解できることが「clean」とされる

### 2.2 sync edit

キル、発砲、クロスヘア移動、切り替わりを曲のドラム・歌詞・ベースに置く様式。YouTube チュートリアル「How To Make A Montage With NO Editing Skill」は、波形を見て clap の最初のピークを取り、クリップの最初をそこへ置き、必要なら 1 フレーム単位でずらす手順を説明している。解説者は、銃声や爆発が聞こえる瞬間ではなく「実際に弾を撃つフレーム」を優先すると述べ、7 フレーム程度の微調整例を示している。[実践](https://www.youtube.com/watch?v=KRrQzRZ9UBM)

自動 montage 生成プロジェクト `editing-gameplay-montages` も同じ結論に達している。BPM の理論グリッドではなく、ドラムのアタックを実測し、kill feed の出現ではなく致死弾の発射フレームを切り出し点にする。作者は Valorant の kill 音が Apex 系のリズミカルな hit sound と違い、音程があってタイミングが不規則なため beat sync に使いにくいと分析している。[実践/GitHub](https://github.com/gustavomenani/editing-gameplay-montages)

ここで重要なのは、**sync は「BPM に合わせる」ことではなく「聞こえるアタックに合わせる」こと**だ。強拍・snare・bass drop など重要音だけに絞る方が、全 beat に切るより音楽的に見えるという助言も複数の編集解説に共通する。[推測]

### 2.3 velocity edit

速度を曲に合わせて上下させる様式。After Effects の time remapping と Graph Editor、CapCut の Speed Curve で作られる。OlafMotion の velocity 解説は、構成要素を beat marker、time remapping、Pixel Motion/Twixtor による滑らかな slow motion、4〜8 フレームの impact shake、CC、大きな beat だけの flash/glow と整理している。[確認/実践](https://olafmotion.com/explore/velocity-edit-after-effects/)

CapCut 公式解説でも、Speed > Curve の custom 編集で上方向へ動かすと最大 10 倍、下方向で 0.1 倍まで速度を変え、`Smooth slow mo` を有効にできると説明される。[確認/ベンダー](https://www.capcut.com/resource/how-to-do-velocity-on-capcut) ゲーム edit では、キル直前に速くして緊張を作り、命中・kill feed・武器 inspect などで急減速し、次の beat で通常速度へ戻す型が多い。[実践]

velocity edit で最も品質差が出るのは中間フレームである。高 fps 素材、After Effects の Pixel Motion、Twixtor、RIFE などの補間が使われる。Zishu の販売 project file には「すべて 120 FPS Valorant clips」「60 Mbps bitrate」と明記されており、上位制作では高 fps 素材が前提になっている。[確認/販売ページ](https://payhip.com/Zishustreams)

### 2.4 CC 重視 / aesthetic edit

ここでいう CC は creative cloud ではなく colour correction。コントラスト、彩度、色調、vignette、glow、grain、film emulation を統一し、ゲームプレイより空気感を売る。phonk、hyperpop、ambient、R&B、Agent ごとの theme song、恋人・キャラクター・lore 系のファン edit と重なる。TikTok では CapCut template 経由で short aesthetic edit が量産され、gameplay montage とは別の生態系を形成している。[推測]

編集パック販売では、CC・shake・transition・one-frame glitch・overlay・clip を ZIP に束ねた商品が 1〜10 ドル程度で大量に売られている。Rocklan の Gumroad には `HURRICANE` 9.99 ドル、`Red Roses` 7.49 ドル、`Monster` 4.99 ドルなどの Valorant project file が並ぶ。[確認](https://rocklan.gumroad.com/) この市場の存在は、シーンが「完成作品を見る」だけでなく「他人の編集構成を分解して学ぶ」文化であることを示す。

### 2.5 cinematic / 3D edit

observer freecam、3D camera tracking、Blender/Unreal Engine、3D agent model、depth of field、sky replacement、HUD 除去、letterbox、光線・粒子・lens flare を使う映画風の編集。英語圏には `VALORANT 3D and Editing` という Discord サーバーがあり、2021-05-20 開設、2026 年時点で 12,796 メンバー・2,918 オンラインと表示されている。無料 asset、チュートリアル、3D tool、feedback を提供すると明記されている。[確認](https://discord.com/servers/valorant-3d-and-editing-845075183038627881)

この系統では Sapphire、BCC/Continuum、RSMB、Magic Bullet Looks、Twitch、Optical Flares、Trapcode、Deep Glow などの plugin 名が販売 project file や tutorial に頻出する。[注意: 商品ごとの要求構成は異なる] 競技プレイの再現というより、Valorant の世界観を使った映像制作に近い。

### 2.6 fragmovie / 競技ハイライト

長尺で選手やチームの強さを見せる様式。Riot France の community highlight は drift phonk を採用し、コミュニティから集めたクリップを武器種と品質で pre-selection し、private game mode の Spec Mode で緊張感と視点変化を追加した。制作会社は「edgy and intense」と表現している。[確認](https://www.carburant.fr/en/our-work/la-decale-qui-regale-8)

VCT 観戦制作では observer が「in-game director」とも呼ばれ、POV 切替と freecam を担当する。observer の Victor Pothikan は Valorant を「fast-paced」で、mini-map があってもマップ反対側の kill を即座には知れず、常に正しい POV を取る準備が必要だと説明する。また freecam では top-down、security camera 風、cinematic angle を探すと語っている。[確認/インタビュー](https://www.bigtopindies.com/slice-of-life-victor-pothikan/) 別の observer DazedDreams は「casters are the storytellers, observers are the story」と述べ、observer が視聴体験と物語の決定者だと強調している。[確認](https://www.vlr.gg/206440/observers-are-the-story-dazeddreams-on-observing-in-valorant)

### 2.7 TikTok / Shorts / Reels の縦型 edit

縦型の最大制約は画角である。1920×1080 を高さいっぱいに 9:16 crop すると中央約 608 px 幅しか残らず、crosshair は残るが、デフォルト HUD の左上 minimap と右上 kill feed は外れる。DOR の 2026 年ガイドはこの計算を明示し、縦型では `ACE` `1v3 clutch` のような結果テキストが必要になると説明する。[確認/ベンダー](https://clip.dor.gg/en/blog/how-to-make-valorant-shorts)

推奨手順として同ガイドは、1 動画 1 ラウンドまたは 1 瞬間、最初の 1〜2 秒に結果テキスト、最初の交戦の 1〜2 秒前から開始、最後の kill または defuse 直後に終了、one-tap なら 5〜10 秒、ace/clutch なら間の待ち時間を削って約 30 秒、final kill に 1 回だけ punch zoom、BGM は gunshot/footstep/spike sound を埋めない音量、としている。[実践/ベンダー](https://clip.dor.gg/en/blog/how-to-make-valorant-shorts)

縦型には 2 つの layout がある。

- **crop 型**: 中央 608 px を大きく見せる。迫力はあるが、minimap/kill feed が消える
- **fit + blurred background 型**: 横画面全体を縦 canvas の中央に置き、背景を blur fill する。情報は残るが game画面は小さい

自動 montage プロジェクトも vertical 1080×1920 で「game window over blurred background」を標準レイアウトの一つにしている。[実践/GitHub](https://github.com/gustavomenani/editing-gameplay-montages)

### 2.8 プロ選手・大会公式ハイライト

`Valorant Vision` は 2026 年時点で約 85K subscribers・352 videos と表示され、「high quality and original Valorant montages with storylines」を自称し、`BEST PLAYS OF THE WEEK Ep.190`、`JAPAN AIMBOT - MEIY HIGHLIGHTS`、`IS TENZ STILL BETTER???` など pro/player 中心の高頻度投稿を行っている。[確認/チャンネル表示](https://www.youtube.com/@valorantvision/videos) こちらは芸術的 edit というより、強い素材を週次で届けるメディア型である。

Riot 公式も edit 文化を取り込んだ。2025 年の Champions of Champions では「ESPORTS EDIT: Show us your editing skills」として、2025 VCT Global Events / International Leagues の公式放送映像を使い、30 秒未満の edit を募集した。158 participants と表示され、創造性・テーマ適合・ execution を評価し、community vote と Riot panel で進行した。[確認](https://ftw.riotgames.com/en-us/valorant/challenges/champs-edit) 公式が 30 秒未満を指定したことは、e-sports edit の標準尺が短尺化したことの強い証拠である。

## 3. 2020〜2026 年のトレンド変遷

### 2020〜2021: fragmovie から montage へ

closed beta の時点で pro/player fragmovie が成立。初期は横長 YouTube で、kill の連続・曲に合わせたカット・選手紹介が中心だった。2021 年には cjaiye の `Heat Waves` `ENEMY` のような音楽主導 montage が伸び、滑らかさ・曲との一体感が評価軸になった。[推測: 代表動画の公開年と再生数から](https://vidiq.com/youtube-stats/channel/@cjaiye/)

### 2021〜2022: velocity / sync / project file 文化の形成

After Effects・Premiere Pro・Vegas Pro による time remap、shake、CC、flash が定型化し、tutorial と project file の売買が広がった。drift phonk は 2020 年以降 TikTok で車・筋トレ・高刺激動画と結びついて流行し、Billboard は 2022 年に公式 phonk playlist や Fast & Furious 関連展開を報じている。低音・cowbell・暗いボーカルサンプルという音響が FPS montage の速度変化と相性がよく、Valorant コミュニティ制作でも採用された。[確認: 音楽トレンド一般](https://www.billboard.com/music/rb-hip-hop/phonk-dance-subgenre-fast-furious-soundtrack-1235172937/)

### 2023〜2024: 縦型・CapCut・クリエイター向け短尺編集

TikTok/Shorts/Reels の影響で、1 ラウンドまたは 1 プレイを縦型で届ける形式が増えた。CapCut の無料・template・speed curve・auto caption が参入障壁を下げ、Zishu/Ladiff 風の smooth montage を CapCut PC で作る tutorial まで登場した。[実践例](https://videokray.ru/main-video/IzHCkng99PY/tutorial-valorant-montage-smooth-using-capcut-pc-and-photshop-like-a-zishu-ladiff-part-3)

同時に「配信者向けにシンプルな同期・モーションブラー・トランジションを入れる」Flights/Ethos/Grim 風 tutorial のように、芸術派 montage とは別に、YouTube 実況・stream highlight 向けの軽量 edit も定型化した。[実践](https://www.youtube.com/watch?v=w_yEdLCaLOA)

### 2025: replay 実装と公式 edit コンテスト

2025-09-16/17 の patch 11.06 で PC replay が実装され、edit 制作に大きな転機が来た。それまでは自分の POV を録り逃すと素材にならなかったが、以降は全 10 人の first-person・freecam・HUD 非表示・0.1〜8 倍速で取り直せる。ただし replay は video export ではないため、投稿用には再生画面を別途録画する必要がある。[確認](https://playvalorant.com/en-us/news/dev/replays-everything-you-need-to-know/)

同年、Riot の Champions of Champions が 30 秒未満の esports edit を公式競技化した。ここでは AI-generated/produced artwork を禁止し、音楽は Creator-Safe / UGC-Friendly playlist から選ぶルールだった。[確認](https://ftw.riotgames.com/en-us/valorant/challenges/champs-edit)

### 2026: リプレイ拡張・AI/ローカル自動化

patch 12.00（2026-01-06）で Custom Swiftplay / Standard の replay が追加され、party leader が lobby 設定で recording を opt-in した場合に利用できる。[確認](https://playvalorant.com/en-us/news/game-updates/valorant-patch-notes-12-00/) patch 12.10（2026-05-27）では friend list から eligible modes の replay を見られるようになり、custom は毎試合 recording を有効化する必要がある。[確認](https://playvalorant.com/en-us/news/game-updates/valorant-patch-notes-12-10/) patch 13.10（2026-11-10）では試合中に bookmark を打ち、replay timeline でその瞬間へ移動できるようになった。[確認](https://playvalorant.com/en-us/news/game-updates/valorant-patch-notes-13-10/)

並行して AI/自動化ツールが増えた。GLworm は Valorant の kill feed を読んで ace・headshot・kill・knife・ability・ultimate・death・round の 8 種を検出し、切り出し・9:16 化・montage・投稿まで行う Windows アプリとして、GPU で 59ms・CPU で 2.9 秒という検出性能を謳う。[確認/ベンダー](https://glworm.com/) Valocut は 100% offline の computer vision で kill を timeline 上に mark し、horizontal/vertical export や montage 化を行うとしている。[確認/ベンダー](https://valocut.com/)

GitHub には、YOLO で kill を検出し transition・audio mixing まで行う `Ved235/auto-montage`、[確認](https://github.com/Ved235/auto-montage/) kill detection・音楽解析・beat timing・RIFE・剪映 draft export を組み合わせた Claude Code skill `Jul11us/gaming-video-editor`、[確認](https://github.com/Jul11us/gaming-video-editor) 同じく Claude Code で beat-synced edit を生成する `gustavomenani/editing-gameplay-montages` がある。[確認](https://github.com/gustavomenani/editing-gameplay-montages) 2026 年の最先端は「AI が作品を全部作る」より、**素材探索・キル検出・beat 解析・初稿生成を自動化し、人間または編集 AI が反復調整する**方向に見える。[推測]

## 4. 有名 editor・チーム・チャンネル・コミュニティ

- **cjaiye / Connorjaiye**: clean/smooth montage の代表参照。`ENEMY` `Heat Waves` `Middle of the Night` `Boy's a Liar` など 2021〜2023 年の作品が大きく再生された。[確認/統計](https://vidiq.com/youtube-stats/channel/@cjaiye/)
- **Zishu**: 高品質 velocity/montage の参照として tutorial 題材になる。販売 project file には 120fps・60Mbps clips、SFX/VFX alignment、After Effects project、Sapphire/BCC 系を要求する構成が記載されている。[確認/販売ページ](https://payhip.com/Zishustreams)
- **Ladiff**: tutorial タイトルで Zishu と並ぶ名前。VLR 等の community でも best editor 候補として言及されるが、公開統計や明確な公式プロフィールは少なく、作風の定量化は難しい。[注意]
- **Rocklan**: Valorant player/editor。Gumroad で複数の montage/edit project file を販売し、YouTube tutorial でも sky replacement・HUD removal・smooth editing などを扱う。[確認](https://rocklan.gumroad.com/)
- **Valorant Vision**: pro/player highlight の high-volume channel。Best Plays of the Week を 190 回前後まで継続している。[確認](https://www.youtube.com/@valorantvision/videos)
- **VALORANT 3D and Editing Discord**: 12,796 members。asset library、tutorial、feedback、3D tools を提供する公開コミュニティ。[確認](https://discord.com/servers/valorant-3d-and-editing-845075183038627881)
- **日本の受託制作層**: 有名 auteur より、ココナラ・Lancers・foriio で受注する editor が見つかる。ココナラでは 1〜3 分の esports キル集、[確認](https://coconala.com/services/2943708) 3 分程度の APEX/Valorant montage + thumbnail、[確認](https://coconala.com/services/2492588) 0.5〜1.5 分の FPS キル集/MONTAGE [確認](https://coconala.com/services/3434689) が販売されている。foriio には FENNEL の一部動画や VALORANT pro player 動画の編集経験を示すクリエイターが登録されている。[確認](https://www.foriio.com/users-lp/%E5%8B%95%E7%94%BB%E7%B7%A8%E9%9B%86/valorant)

日本語圏では、海外のような「editor 個人の作風が大規模にブランド化した montage scene」より、配信者・VTuber・pro チーム向けの実務制作と受託市場が目立つ。これは公開情報の見えやすさの差でもあるため、有名 editor がいないとまでは言えない。[推測]

## 5. リプレイ機能が edit に与えた影響と制約

### できること

Riot 公式 FAQ によると、patch 11.06 の replay では次が可能。[確認](https://playvalorant.com/en-us/news/dev/replays-everything-you-need-to-know/)

- 全 10 人の first-person 視点
- 敵/味方 outline の on/off、投射物 follow の on/off
- third-person free observer cam
- 0.1x / 0.25x / 0.5x / 1x / 2x / 4x / 8x
- round skip、任意時間 jump、kill/death/ultimate icon
- minimap/HUD の表示・非表示
- 任意時点の combat report

日本語メディア FISTBUMP の実機レビューでは、timeline の黒/灰色が round を表し、Space で再生停止、5 秒戻し/送り、V で player/free camera 切替、free camera は WASD+E/Q、F で投射物追尾、timeline 上で赤線=death・青丸=kill・ultimate は icon 表示になると説明されている。[確認/実機レビュー](https://fistbump-news.jp/article/2025/09/17/1580.html)

### edit 制作上の意味

1. **撮り逃しの救済**: ACE/clutch を録画していなくても、patch 有効期間内なら再現録画できる。
2. **多視点化**: 自分の POV だけでなく、敵に倒される側・味方のカバー・freecam の俯瞰を同じ時間軸で撮れる。
3. **clean plate を得やすい**: HUD/minimap 非表示は cinematic edit に重要。ただし実戦 montage では kill feed や timer が文脈になるため、全部消せばよいわけではない。
4. **slow motion の素材化**: replay 側を 0.1x/0.25x で再生しながら録画すれば、編集時の time remap と組み合わせられる。ただし内部で何 fps 相当の滑らかさが得られるかは公式明示がなく、実際の録画画质を検証する必要がある。[推測]
5. **cinematic camera の民主化**: 以前は observer/custom/大会環境に近い撮影が必要だった freecam 風素材を、普通の ranked match から作れる。

### 制約

- replay は動画ファイルではなく、clipping/sharing/export はない。自分の client で再生し、OBS 等で録画する必要がある。[確認/FAQ 転載](https://esports.gg/guides/valorant/answering-questions-valorant-replay-system/)
- patch 更新で旧 replay は互換性を失い、さらに 21 日で削除される。パッチ周期が 2 週間なら、撮り直し可能期間はかなり短い。[確認/サポート情報の転載](https://senseos.gg/guides/valorant/valorant-replays/)
- サーバー視点の replay のため、実際に自分が見た client 表示や OBS 録画と小さな差があり得る。高 ping の影響もある。[確認](https://esports.gg/guides/valorant/answering-questions-valorant-replay-system/)
- 音声/テキスト chat は記録されない。
- launch 時点では custom game と esports tournament realm は未対応。custom は 2026 年に追加されたが、VCT/pro match replay は 2026 年時点でも提供されていないと二次情報では整理されている。[注意/二次情報](https://turbosmurfs.gg/article/valorant-replay-system)
- minimap/megamap 上の fog of war は完全には隠せず、ability minimap や設置 preview marker など一部要素は replay に出ない。[確認](https://playvalorant.com/en-us/news/dev/replays-everything-you-need-to-know/)

## 6. 素材の撮り方：録画設定とゲーム内設定

### 基本方針

Valorant は高速な横移動・細い敵シルエット・小さな HUD 文字があるため、配信画質ではなく編集用ソースとして高 bitrate 録画が必要である。1080p60 を下限、slow motion を多用するなら 120fps 録画が有利。最終投稿が 60fps でも、120fps ソースは 0.5x slow motion で実フレームを残せる。ただし高 fps は容量と編集負荷が増える。[実践]

### 推奨値

OBS 公式 advanced guide は、NVENC なら Constant QP 16〜23、keyframe interval 2、Preset P5、High Quality、two-pass quarter resolution、profile High、B-frames 2 を例示する。x264/AMD/QuickSync でも品質値 16〜23・keyframe 2 が共通基準として示されている。[確認](https://obsproject.com/kb/advanced-recording-settings-guide)

2026 年の録画設定ガイドは、CBR/VBR 値を直接入れる場合の目安として 1080p60 で 20,000〜25,000kbps、1440p60 で 40,000〜50,000kbps、4K60 で 80,000〜100,000kbps、編集用なら CQP/CQ 18〜20、keyframe 2 秒を推奨する。[実践/ベンダー](https://clip.dor.gg/en/blog/best-game-recording-settings) NVIDIA は streaming では 1080p に 8〜12Mbps 程度を示すが、これは配信向けで、編集・アーカイブには不十分である。コーデック効率は H.264 1.0x・HEVC 1.35x・AV1 1.43x と説明される。[確認](https://www.nvidia.com/en-us/geforce/guides/broadcasting-guide/)

実務上の目安は次のように整理できる。

| 用途 | 解像度/fps | 品質 |
|---|---|---|
| 通常の kill montage 素材 | 1920×1080 60fps | CQP 18〜20、または 20〜25Mbps 以上 |
| 1440p でプレイしている場合 | 2560×1440 60fps | CQP 18〜20、または 40〜50Mbps 以上 |
| 強い slow motion 用 | 1080p/1440p 120fps | 容量と GPU 負荷を確認し、高 bitrate/HEVC |
| 4K アーカイブ | 3840×2160 60fps | 80〜100Mbps 以上、AV1/HEVC 推奨 |

Zishu project file の 120fps・60Mbps は「60fps でも高 bitrate にすべき」という意味ではなく、120fps 素材の一例として読むべきである。fps・解像度・codec が違う値を直接比較できない。[注意]

### OBS / Vanguard

OBS 公式 troubleshooting は Valorant など一部ゲームで OBS を administrator として実行する必要があると明記する。[確認](https://obsproject.com/kb/game-capture-troubleshooting/) anti-cheat compatibility hook は原則有効のまま使い、Game Capture が黒画面・不安定なら borderless + Window Capture か Display Capture に逃がす。過去に OBS 31 の certificate 問題や Vanguard 更新と衝突した事例があるが、2026 年の現在も同じ問題が再現するとは限らない。[注意]

ファイル形式は編集互換性だけなら MP4 だが、録画クラッシュ耐性のため MKV で録り、後で remux する運用が安全である。音声は game・mic・Discord を別トラックにすると、montage では mic/Discord を外しやすい。[実践]

### NVIDIA / AMD の録画

NVIDIA app / ShadowPlay では Instant Replay が予期しない clutch の保存に向く。2026 年の設定ガイドでは Alt+Z から Instant Replay を有効化し、Alt+F10 で直前を保存、replay length は 1〜2 分程度、1080p60 で 35〜50Mbps、編集・アーカイブ用途では native 60fps で 100〜130Mbps まで上げる例が示されている。ただしこの 100〜130Mbps は保守的な高品質寄りで、20〜25Mbps 推奨源とかなり差がある。容量・codec・編集回数を見て調整すべきで、一律の正解ではない。[実践/第三者](https://gamerhardware.org/nvidia-shadowplay-recording-guide/) 別の Valorant 向けガイドは Instant Replay を 2〜5 分、60fps、20,000kbps とする軽めの設定を示しており、目的によって推奨が分かれる。[実践/第三者](https://www.ascent.gg/blog/how-to-record-valorant-clips)

AMD 公式は ReLive/Adrenalin の bitrate について、高いほど高画質だがファイルも大きくなり、既定値は 30Mbps で 0.1Mbps 刻みに調整できると説明する。HEVC は H.264 より高効率だが、対応 GPU と編集側互換性を確認する必要がある。[確認/公式だが記事は古い可能性](https://www.amd.com/en/resources/support-articles/faqs/DH-023.html) 2026 年の AMF ガイドは、Adrenalin で codec を選び、1080p なら 40〜60Mbps 程度へ上げ、録画解像度をゲーム/モニターと一致させる手順を示す。[実践/ベンダー](https://clip.dor.gg/en/blog/amd-game-recording-settings)

### ゲーム内設定

- gameplay montage では crosshair・timer・kill feed を残す方が文脈を伝えやすい
- cinematic/replay では Hide User Interface In Game、minimap/HUD 非表示、必要なら observer 側の first-person arm 非表示を使う
- streamer mode/privacy では自分や他者の名前を agent/generic 名に匿名化できる。編集後に名前を消すより撮影時に設定する方が安全。[確認/設定項目](https://support-valorant.riotgames.com/hc/en-us/articles/45805987561619-Anonymizing-Your-Riot-ID)
- 4:3 stretched は FPS 文化として根強いが、Riot は 16:9 を強く推奨し、ProSettings.net 追跡対象 700 人の 68% が 1920×1080 と報告される。録画ソフト・capture method によって stretched 出力がそのまま入るか、native/black bars になるかが変わるため、編集用途では native 16:9 が無難。[注意/環境依存](https://clip.dor.gg/en/blog/valorant-stretched-res)

## 7. Riot のコンテンツ規約と音楽

Riot Legal Jibber Jabber は 2018 年更新だが、現在も公式 legal ページとして有効な基準である。個人が Riot IP を使った無料 fan project を作ることを広く許可する一方、paywall・crowdfunding・business/entity による commercial project は原則禁止し、例外として個人の passive ad revenue、gameplay streaming の subscription/donation、Riot API 条件付き commercial project を認める。[確認](https://www.riotgames.com/en/legal)

重要なのは「元映像を少しコメント付きで再投稿する」だけでは original contribution にならず、esports match や他者 VOD の転用を防ぐと明記されている点だ。montage/edit はカット・選曲・速度・色・テキストなどの創作性が必要になる。また Riot logo/trademark は使えず、公開時には `created under Riot Games' "Legal Jibber Jabber" policy ... Riot Games does not endorse or sponsor this project` に相当する notice を示すよう求めている。[確認](https://www.riotgames.com/en/legal)

音楽について、Riot の Creator-Safe Guidelines は Spotify/SoundCloud の creator-safe playlist を示し、player-created content/stream ではガイドライン遵守なら monetize 可能と説明する。ただし音楽そのものの再配布、ContentID での claim、商品広告だけを目的とした使用などは commercial exploitation に当たり得る。[確認](https://www.riotgames.com/en/riot-music-creator-safe-guidelines)

2025 年公式 edit challenge では、Creator-Safe playlist は strike も monetization claim も基本的に避けられるが、UGC-Friendly playlist は strike は避けられても publisher/recording owner が ad revenue を得る monetization claim が付き得ると区別されていた。さらにコンテスト応募では AI-generated/produced artwork が禁止されていた。[確認](https://ftw.riotgames.com/en-us/valorant/challenges/champs-edit) 商用受託 edit や editor への報酬がどこまで passive ad revenue の例外に入るかは個別法務判断であり、Legal Jibber Jabber の文面だけで安全と断定しない。[注意]

## 8. 見る人が「かっこいい」と感じる要素

### 文脈・緊張が第一

同じ headshot でも、圧倒的有利な試合の 1 kill と、1v3 post-plant・残り 20 秒・eco round Sheriff ace では重みが違う。Shorts ガイドが最初の 1〜2 秒に `1v3` `ACE` `eco-round Sheriff` を置けと言うのは、kill 自体より stakes を先に理解させるためである。[実践/ベンダー](https://clip.dor.gg/en/blog/how-to-make-valorant-shorts)

### 同期は意識されずに効く

視聴者は beat marker を解析しないが、銃声・cut・shake が snare/bass drop に乗ると「気持ちいい」と感じる。`editing-gameplay-montages` は、cut/flash を beat の 1 フレーム前に置くと視覚的には同期して見えるが、後ろにずれると遅れて感じるとさえ述べている。これは厳密な心理実験ではなく作者の実践知だが、±数フレームが体感品質を変えるという点は tutorial 群とも一致する。[実践](https://github.com/gustavomenani/editing-gameplay-montages)

### 滑らかさと速度差

velocity edit の快感は「遅くして見せる」「速く戻して驚かせる」の差から生まれる。slow motion がカクつくと一気に安く見えるため、Pixel Motion/Twixtor/RIFE/高 fps が重視される。OlafMotion は impact shake を 4〜8 フレームとし、flash/glow は最大の beat だけに使うべきだとする。[実践](https://olafmotion.com/explore/velocity-edit-after-effects/)

### 読みやすさは品質の一部

過剰な zoom/shake/flash は、crosshair・敵位置・kill feed を隠し、何が起きたか分からなくする。縦型で kill feed が消えるなら text で結果を返す必要がある。逆に、cinematic では HUD を消して映像美を優先する。「どの情報を残すか」を様式ごとに決めることが重要で、HUD の有無は単なる好みではない。[推測]

### 音は BGM だけではない

gunshot、footstep、spike plant/defuse、ultimate voice line は Valorant の緊張そのものである。DOR の Shorts ガイドも BGM を game audio が埋もれない音量に下げるよう指示する。[実践](https://clip.dor.gg/en/blog/how-to-make-valorant-shorts) 上手い edit は、曲に合わせるだけでなく、効果音・無音・game audio のピークを配置する。

### 変化と緩急

序盤に強いフック、中盤でプレイや武器の variation、終盤近くに最高の場面を置く構成が有効である。kill 数を機械的に並べるより、1 回の clutch に前後 5〜10 秒の文脈を残した方が記憶に残ることがある。[推測]

## 9. ハイライトエディタへの示唆

ここからは `docs/highlight-editor-design.md` の前提、つまり Rust+GPUI、JSON EditList を唯一の正、GUI と MCP/AI が同じ headless renderer を使う、核機能が frame blending・velocity curve・punch-in・beat sync・LUT・AI 自動編集・無加工区間 packet copy、という設計に接続する。

### 9.1 最優先は「フレーム精度の速度カーブ + 補間」

調査した様式の中心は velocity であり、設計書の核機能と一致する。要件を次のように具体化できる。

- speed は秒ではなく source time / timeline time / beat event の 3 系統で指定できること
- 0.1x〜10x 程度を許可し、0.1x では frame blending quality が必須であること
- ease-in/ease-out のカーブをグラフで編集し、急加速は beat に正確に落とせること
- blending mode は少なくとも duplicate/frame blend/optical flow 相当の抽象を持ち、最初は Vegas 相当の frame blend、後で optical flow/RIFE を差し替え可能にすること
- 60fps 素材だけでなく 120fps 素材を slow motion 用に正しく扱い、output 60fps を前提に source fps を表示すること

単純な `rate` ではなく、時間再写像 `source_time = f(timeline_time)` を EditList に持つべきである。velocity は切れ目の連続ではなく、連続関数としてプレビューできる必要がある。

### 9.2 beat sync は BPM グリッドではなく onset イベントベース

波形表示は設計書通り重要だが、波形だけでは足りない。必要なのは次の 3 層である。

1. 音声波形とズーム時のミリ秒/フレーム表示
2. onset/transient 検出による実測アタック候補
3. ユーザーまたは AI が「この音に合わせる」と確定した beat marker

BPM 推定は補助でよい。強拍・snare・bass drop の方が全 beat より重要なので、marker に weight/type を持たせ、`sync target = downbeat/snare/bass_drop/manual` を区別するとよい。`+/-1 frame` nudge、複数選択イベントの一括 nudge、sync ずれ ms 表示は必須級である。

### 9.3 punch-in/shake/flash は「小さな合成プリミティブ」でよい

After Effects 完全互換は不要。Valorant edit の 80% は次で構成できる。

- scale/position/rotation の keyframe transform
- punch zoom: kill/impact 中心に短く拡大し、数フレームで戻る
- impact shake: 60fps timeline で 4〜8 フレーム。初期値として 1〜3px/deg ではなく、映像幅比の小さなオフセットを乱数ではなく滑らかな減衰カーブで動かす
- flash: 1〜2 フレームの白/色付き overlay または exposure pulse。頻度制限
- vignette/glow/grain は後回しでよいが、LUT と併用する前提で設計する

重要なのは、プリセットを「キルイベントに適用」できることである。AI が毎回 scale キーを生やすのではなく、`impact(punch=..., shake=..., flash=..., intensity=...)` を event time にバインドし、内部で transform keyframes に展開する方が EditList が安定する。

### 9.4 kill detection は kill feed より「撃った瞬間」を目指す

Valorant では kill feed の出現が発射より遅れる。beat-synced edit では致死弾の発射・命中音・kill feed のどれを anchor にするかで印象が変わる。解析は少なくとも次の候補を別イベントとして出すべきである。

- ammo counter 減少 / muzzle flash: 実発射フレーム
- hit marker / damage sound: 命中
- kill feed 行出現: 結果確定
- round score 変化 / ace banner / clutch 解消: ラウンド文脈

GLworm は kill feed の row を読んで武器・headshot・knife・ability・ultimate を分類すると明記し、Valocut は offline CV で kill を mark するとしている。[確認](https://glworm.com/) [確認](https://valocut.com/) 自前エディタも最初から汎用 AI video understanding を目指すより、固定 UI 位置・色・テンプレートを利用した Valorant 特化 detector が実装コストと精度のバランスに優れる。検出結果には必ず confidence と evidence frame thumbnail を付け、MCP/AI が理由を確認できるようにする。

### 9.5 context window を EditList の第一級メタデータにする

かっこよさは kill 単体ではなく、1v3・post-plant・eco・残り時間から生まれる。自動切り出しは `kill_time ± padding` では不十分で、ラウンド開始/最初の交戦/最後の kill/defuse までの文脈を分析する必要がある。少なくとも次の属性を保持したい。

- round number、score、remaining time
- kill count in round、1vX、ace/clutch/flawless らしさ
- spike plant/defuse event
- weapon、headshot、ability kill
- 開始前に残す context seconds、終了後に残す tail seconds

Shorts ガイドの「one-tap は 5〜10 秒、ace/clutch は 30 秒程度」はそのまま初期プリセットにできる。1 動画 1 ラウンド、最初の 1〜2 秒で結果 text、という構造もテンプレート化できる。

### 9.6 9:16 は crop ではなく layout 問題として実装する

縦型対応は解像度変更だけでは足りない。必要な機能は次の通り。

- 16:9 master timeline と 9:16 delivery layout の分離
- crop-center / fit-over-blur の 2 モード
- per-clip pan keyframes、または crosshair/enemy tracking による crop center 推定
- kill feed/minimap が切れることを示す overlay 表示
- platform UI と重なりやすい下部・右端を避ける safe area
- `ACE` `1v3 clutch` 等の text layer を timeline ではなく layout 側に配置できること

設計上は、EditList の映像合成とは別に `CanvasTransform` か `DeliveryFormat` を持たせると、同じ edit から 16:9 と 9:16 を両方出せる。

### 9.7 LUT/CC は色味だけでなく「シリーズの統一感」として扱う

CC preset が売買される理由は、作品群を同じ世界観に見せるためである。LUT 対応に加え、exposure/contrast/saturation/temperature/vignette の基本補正を持ち、clip 単位と global adjustment layer 相当の両方に適用できるようにすべきである。LUT が強すぎる場合の intensity 0〜1 も必要。Valorant は map ごとに色温度が違うため、map 名が分かれば `map-specific base correction` を提案する価値がある。

### 9.8 replay 素材は「別ソース種別」として扱う

replay file を直接 parse する必要はない。現実の制作ワークフローは、replay を再生して OBS capture した video file を入れることになる。したがってエディタ側では入力 metadata に `source_type: live_capture/replay_pov/replay_freecam` を持たせればよい。replay 素材では HUD 非表示や freecam により kill feed detector が効かない場合があるため、detector の confidence が下がることを UI で説明する。

また patch expiry と 21 日削除があるため、素材管理側で「この replay はまだ client 上で再撮可能か」ではなく、**録画済み file だけを正本**として扱うべきである。外部の replay 保存期限に依存する設計は危険である。

### 9.9 AI 自動編集は「生成」より「計測と反復」

GitHub の自動 montage プロジェクトが示すように、AI/自動化が既に強いのは kill 抽出、beat/onset 解析、初稿タイムライン生成、vertical layout である。一方で、同期の 1 フレーム調整、効きすぎた shake の削減、文脈の選択は人間の判断が残る。MCP では次の tool 群を優先すべきである。

- `analyze_video`: fps/解像度/音声/波形/kill 候補/round context
- `analyze_music`: onset/drum hit/downbeat/section/energy
- `propose_editlist`: 明示的な制約付きで EditList JSON を生成
- `render_proxy_range`: 指定秒数だけ低解像度 preview を生成
- `extract_frames`: sync 判定用に event 前後 10〜20 フレームを画像列で返す
- `evaluate_sync`: 各 event の target beat との ms/frame 差を表で返す
- `diff_editlist`: AI が何を変えたかを JSON diff で示す

公式コンテストが AI-generated artwork を禁止したのはコンテスト固有ルールだが、音楽・素材権利・創作性の責任は残る。したがって AI 完成品を自動投稿する方向ではなく、preview と承認を前提にする現在の設計思想は妥当である。

### 9.10 packet copy / smart rendering の優先度は core effect より下

無加工区間の packet copy は有用だが、Valorant edit では velocity/LUT/transform が広範囲に掛かるため、長尺配信のカット編集ほど効かない場面が多い。特に frame-exact beat sync を優先するなら、keyframe 境界に合わせてカット位置をずらす packet copy は受け入れられない。よって優先順位は次がよい。

1. 全編集区間を frame accurate に再エンコードできる正しい renderer
2. velocity/blending/transform の高速 preview/proxy
3. 完全無加工かつキーフレーム境界と両立する区間だけの smart rendering

つまり packet copy は性能最適化であって、編集精度を犠牲にする根幹機能にしてはいけない。

### 9.11 推奨する実装優先度

- **P0**: 60fps 基準の frame-accurate timeline、速度カーブ、frame blending、transform keyframes、waveform、manual beat marker、LUT、BGM/game audio volume、16:9 export
- **P1**: onset/beat detection、kill/round detection、punch/shake/flash presets、9:16 layout、proxy render、MCP analysis/proposal、text template
- **P2**: optical flow/RIFE 相当、map-aware CC、crosshair/enemy tracking crop、multi-perspective replay montage、sound design automation、smart rendering
- **非目標**: 3D camera tracking、Blender/UE 連携、particle/VFX 合成、完全な After Effects 代替。これらは cinematic/3D edit には必要だが、個人用 Valorant highlight editor の初期価値に対して重すぎる

### 9.12 最終出力とワークフローの推奨

個人利用の既定値は、master 1080p60 または 1440p60、H.264/HEVC、編集用 high bitrate、platform 別 export を推奨する。ソースが 120fps でも platform 向け最終出力は通常 60fps でよく、120fps の価値は slow motion 用である。録画素材は CQP 18〜20 または解像度別高 bitrate、OBS は administrator、音声は分離、replay は撮り直し期限前に capture、という運用を UI の import checklist に組み込める。

## 10. 結論

Valorant edit の本質は「キルを集める」ことではなく、**緊張のあるゲームイベントを、音楽の物理的なアタックに数フレーム精度で結びつけ、読みやすさを保ちながら速度差と色で感情を作る**ことにある。2024〜2026 年の主流は短尺化・縦型化・AI 補助・replay/freecam による多視点化であり、同時に Riot の著作権・音楽ルールとプラットフォームの再圧縮という制約が強くなっている。

Rust+GPUI の個人用エディタが目指すべきなのは After Effects の複製ではなく、Valorant 特有の kill/round/beat/transform/LUT を高速に扱う「編曲器」である。設計書の frame blending、velocity curve、punch-in、beat sync、LUT、MCP、headless renderer という中心は調査結果と強く一致する。特に重要なのは、速度変化を連続時間写像として実装すること、beat を BPM ではなく onset marker として扱うこと、縦型を独立 layout として扱うこと、AI に preview/diff/evaluation を返させること、packet copy より frame accuracy を優先することである。
