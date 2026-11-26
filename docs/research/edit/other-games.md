# Valorant 以外のゲーム Edit 文化から学べること

調査日: 2026-11-27。対象は CS 系、Fortnite、Apex Legends、Overwatch、Rainbow Six Siege、Call of Duty、Halo、Minecraft PvP、osu!、Rocket League、League of Legends、Marvel Rivals。比較のため Quake、Team Fortress 2、Splatoon 3 にも触れる。英語・日本語あわせて 51 回検索し、公式ドキュメント、公式パッチノート、GitHub、コミュニティガイド、フォーラム、日本語ブログ、販売ページを読んだ。本文中のURLは確認に使った主要出典である。

表記ルール:**確認**は公式または一次資料・本文を読んだ資料で裏付けられた事実、**推測**は複数資料からの解釈、**古い可能性**は旧作・旧版の情報で現在も同じとは限らないもの、**単一ソース**は確認先が少ない情報である。

---

## 0. 総論:Edit文化を決めたのは「編集ソフト」より先に「デモ/リプレイの形式」だった

ゲーム Edit の表現は、編集者の趣味だけでなく、素材が何を記録しているかで強く決まる。大きく3種類ある。

1. **画面録画だけがあるゲーム**: OBS、ShadowPlay、コンソールの保存機能などで一人称映像を撮る。編集の主戦場はカット、速度、ズーム、シェイク、色、音ハメになる。Apex Legendsや多くのValorantクリップはこちら。
2. **デモ/リプレイがゲーム状態を再シミュレーションするゲーム**: 一人称以外の視点、フリーカメラ、HUD非表示、時間変更ができる。CS、Halo、Fortnite、Overwatch、Siege、Rocket League、Minecraft ReplayMod、LoLがこちら。編集は「2D映像の加工」から「撮影そのもののやり直し」に広がる。
3. **入力やイベントだけを記録するゲーム**: osu!や古いQuake/CSのデモ。ファイルは小さく、正確だが、表現はゲーム側の再現能力に依存する。

この差は技術の差であると同時に美学の差でもある。画面録画しかない文化では、キル確認・フリック・照準中心を壊さない「速度ランプ+パンチイン+シェイク」が発達した。再撮影できる文化では、カメラパス、焦点距離、被写界深度、世界とキャラクターの分離合成、3Dソフトとの往復が発達した。

---

## 1. CS: fragmovieとHLAEが作った「オフライン撮影所」

### 1.1 文化史

CSのfragmovieは、単なるキル集から映画志向の映像作品まで長い歴史がある。Dot Esportsの回顧では、2002年公開の **Frag or Die**(Andreas “bds” Thorstensson)が、広く知られた最初期のCS fragmovieとされる。800×600、30fps、10分10秒、239MBという当時の配布情報も残る。2004年の **Ruination** は11分超で、プレイヤー調査、デモ確認、音声込みのクリップ採取に膨大な時間を使ったと作者が述べている。**Annihilation**系は編集過多の限界例として言及される一方、**Annihilation II**は650万回以上の再生を記録したとされる。確認: https://dotesports.com/counter-strike/news/counter-strike-frag-movie-pubmasters-1347 / https://www.esreality.com/post/156381/frag-or-die-a-bds-counter-strike-movie/ / https://www.team-aaa.com/fr/breve/ruination-cs-movie_68425 / https://www.vakarm.net/news/read/Ces-videos-qui-ont-marque-Counter-Strike/9254

CS:GO期には、Tweedayのようなチーム付きムービー編集者が現れ、NiPなどのeスポーツ組織が映像制作をブランドの一部にした。Tweedayは2014年のインタビューで「よくプロデュースされた映像」への需要と競争の変化を語っている。確認: https://www.gamespot.com/articles/nip-movie-editor-kevin-tweeday-tweedale-interviewe/1100-6438124/

頂点のひとつが NikkyyHD の **Clockwork 4**(2016)である。PCGamesNは「6分のうちおよそ半分が完全なカスタムコンテンツ」と評し、Dust 2やInfernoが再構築され、実際のキルと実況だけを借りた映像世界になっていると書く。つまりCS fragmovieの到達点は、ゲーム映像を忠実に見せることではなく、**ゲームの1キルを物語の中心に置いた短編映画**だった。確認: https://www.pcgamesn.com/counter-strike-global-offensive/csgo-frag-video-clockwork-4 / https://www.youtube.com/watch?v=PjoXLq7fqXY

### 1.2 HLAEの核心: デモを撮影スタジオに変える

HLAE(元Mirv Demo Tool)は2004年に始まり、GoldSrc/CS 1.6では少なくとも2005年の公開初期から知られる。初期からマット、深度画像、ワイヤーフレーム、ズーム、エンティティ追跡を持ち、2007年前後にcampath文化と結合した。確認: https://github.com/advancedfx/advancedfx/wiki/HLAE-History

CS:GOでの基本手順は、HLAE経由で`-insecure`付きにゲームを起動し、デモを読み、`demoui`で時間を探し、必要なコマンドを入れて`mirv_streams`で書き出す。HLAEは技術的には cheat 相当のフックなので、VACサーバーに入る用途ではなく、あくまでデモ再生・撮影用途という注意が公式に明記されている。確認: https://github.com/advancedfx/advancedfx / https://doc.hlae.site/guides/csgo/Your-first-recording-in-CSGO

重要なのは、**リアルタイム録画ではなく時間を止めて何パスも書き出す**点だ。

- `mirv_campath add`で現在時刻・位置・回転・FOVをキーフレーム化し、最低4点で`mirv_campath enabled 1`。デモ速度を1/4に落として点を打つ、または一時停止中に`mirv_input camera`で飛び回り、`mirv_skip time 1.5`で1.5秒進めて次の点を打つワークフローが公式に書かれている。パスはXMLで保存・再読込できる。確認: https://github.com/advancedfx/advancedfx/wiki/Source:mirv_campath
- `mirv_streams add normal`、`add depth`、`add matte`などで通常映像・深度・マットを別ストリームにする。深度は`depthValMax 4096`のように調整できる。1920×1080・120fpsの非圧縮画像列は約712MB/秒と公式ガイドが警告し、SSDと空き容量を推奨している。確認: https://doc.hlae.site/guides/csgo/Your-first-recording-in-CSGO / https://doc.hlae.site/commands/AfxHookSource/mirv_streams
- GoldSrc側では`mirv_movie_splitstreams`で world のみ、entityのみ、両方分離を出力できる。マット色例は`mirv_matte_setcolor 0 255 0`。`mirv_movie_depthdump 1`で深度をTGAに落とし、`mirv_depth_exr`では23bit精度のOpenEXR深度を出せる。確認: https://github.com/advancedfx/advancedfx/wiki/GoldSrc:Matte-Effects / https://github.com/advancedfx/advancedfx/wiki/GoldSrc:mirv_depth_exr
- GoldSrcのサンプリングは「ゲームの1フレームはシャッター時間ゼロの写真であり、そのままでは実写カメラよりカクついて見える」という問題意識から生まれた。`mirv_sample_sps`はデフォルト180、出力fpsの少なくとも3倍が推奨。公式例は`sps 180 -> fps 30`と`sps 1200 -> fps 30`の比較で、複数サンプルから出力1フレームを作る実質モーションブラーである。確認: https://doc.hlae.site/guides/cs/Sampling-System / https://doc.hlae.site/commands/AfxHookGoldSrc/mirv_sample_sps
- Source側でも`host_framerate 1200; mirv_streams record fps 1200`という例があり、FFmpeg直書き出しもできる。確認: https://doc.hlae.site/commands/AfxHookSource/mirv_streams
- `mirv_agr`はプレイヤー・武器・投射物・カメラの動きをBlenderへ持ち込むAdvancedFX Game Recording。30fpsが必須と書かれ、`recordPlayers`、`recordWeapons`、`recordProjectiles`、`recordCamera`などを個別に選べる。`mirv_camio`はBlender/After Effects/Cinema 4D向けカメラデータを入出力する。確認: https://doc.hlae.site/commands/AfxHookSource/mirv_agr / https://doc.hlae.site/commands/AfxHookSource/mirv_camio

CS2では`mirv_campath`、`mirv_input`、`mirv_streams`などはあるが、公式も「tiny hook」「多くの機能はない」としている。コミュニティ整理では、CS:GOほど細かいレイヤー分離がなく、viewmodel/world/particles単位の分離、POV、skin差し替えなどが欠けているとされる。確認・2025年時点のコミュニティ情報: https://doc.hlae.site/commands/AfxHookSource2/introduction / https://github-wiki-see.page/m/eirisocherry/cs2-editing/wiki/Missing-features

### 1.3 HLAEがEditに与えた影響

確認できる事実として、CSでは高fps・深度・マット・別レイヤー・カメラパスが20年近く使われてきた。推測として、これがCS編集を「画面にエフェクトを掛ける文化」から「もう一度撮影し直す文化」にした。高fps出力はTwixtor的な推測補間ではなく、本物の時間分解能を与える。深度とマットは、被写界深度、背景差し替え、プレイヤーだけの色調整、壁越し表示、煙だけの合成を可能にした。カメラパスとBlender連携は、映像編集の範囲をタイムラインの外、3D空間へ広げた。

一方でAnnihilation系の評価が示すように、技術が増えるほど「過剰編集で見づらい」問題も起きた。CSの歴史は、**できること全部を使うのではなく、キルと音楽の重心を残す**という編集倫理の教訓でもある。

---

## 2. ゲーム別の文化と撮影パイプライン

### 2.1 Fortnite: replayが「建築・編集・射撃」をドローン映像に変えた

FortniteのReplay Systemはv3.5(2018)で導入された。公式機能は Third Person、Drone Follow、Drone Attach、Drone Free、Gameplay のカメラ、露出・絞り・焦点距離・フォーカス距離、ネームプレート・輪郭・リプレイ領域・ダメージエフェクトの可視化である。PCではカメラカットをCtrl+Numpadに保存し、時間付きで切り替えられる。確認: https://www.fortnite.com/news/fortnite-battle-royale-replay-system / https://www.fortnite.com/news/v3-5-patch-notes / https://www.pcgamer.com/tips-for-using-fortnites-replay-mode/

Epicは導入直後の2018年4月に **Replay Royale Contest** を開き、Replay systemを使った60〜90秒のハイライト動画を募り、評価基準を Replay systemの習熟・創造性・Fortniteらしさとした。景品にはAlienware Aurora PCやAtomos Ninja Flameが含まれた。つまりFortniteでは、機能が自然発生しただけでなく、公式がコンテストでシネマティック編集を強く誘導した。確認: https://www.fortnite.com/news/replay-royale-contest

リプレイはネットワーク通信を再生する仕組みで、自分の周囲の「Replay Region」だけが記録される。コミュニティWikiでは半径250m、再生速度0.10x〜4.00xとされるが、これは非公式情報なので単一ソース扱いとする。確認(公式): https://www.fortnite.com/news/fortnite-battle-royale-replay-system / 非公式: https://fortnite.fandom.com/wiki/Replay_Client

実用ガイドは、銃撃ならDrone Followでスロー、建築ならDrone Freeで高所から引いて速める、という逆方向の時間操作を勧める。これは重要で、**アクションはスロー、構築はタイムラプス**というFortnite特有の編集文法を公式外の実践が明確に示している。確認: https://www.pcgamer.com/tips-for-using-fortnites-replay-mode/ / https://www.polygon.com/fortnite-battle-royale-guide/2018/4/23/17262030/replay-tool-youtube-video-highlights-how-to/

ただし`.replay`は動画ではなく、リプレイを再生しながら別途画面録画する必要がある。古いリプレイはアップデート後に読めなくなることがある。日本語の実用ガイドでも、縦9:16・15〜30秒・最初の3秒にキルというショート動画運用が説明されている。確認・2026年の日本語実用記事: https://clip.dor.gg/ja/blog/record-fortnite-clips

Edit文化としては、2018〜2020年の「ドリームショット/トリックショット+建築編集」系、2020年代の「velocity・transition・tournament placement video」系がある。Boris FXが2024年に18歳未満の編集者へ行ったインタビューでは、Fortnite編集者がS_Shake、BCC Lens Blur、S_DissolveLumaを使い、「キルにはシェイクを掛けるのが標準」と述べている。確認: https://borisfx.com/news/new-school-of-motion-the-editors-of-tomorrow/

### 2.2 Apex Legends: replay不在が速度ランプ主体にした

Apexには少なくとも長年、本格的なTheater/Replayを求めるユーザー投稿があり、公式同等機能は確認できなかった。EAフォーラムの投稿でも「コンテンツ制作者がシネマティック角度を撮れるように」「timescaleを変えられるように」と要求されている。確認(要望の存在): https://forums.ea.com/discussions/apex-legends-feedback-en/add-a-replaytheatre-system-/8650742

推測: このためApex Editはフリーカメラや被写界深度より、POV素材の速度、音、照準、移動を強調する方向に進んだ。Apexは戦闘が数秒で上下方向に動き、tap-strafe、wall bounce、ジップ、ジャンプパッドが絡む。中央固定クロップでは縦動画化しにくく、動体追従のreframeが必要になる。自動クリップツールの解説も、視聴者が理解できるクリップとして「1v3、異常なmovement、最終リング、失敗、リアクション」を挙げ、中央固定ではなくアクション追跡を勧める。確認(商用ツール側の主張): https://autoclip.dev/blog/how-to-clip-apex-legends-clips

音ハメの実践では、キル音だけでなく、フリックや移動技、カメラの大きな動きを強拍に置く。あるチュートリアルは「7フレーム進めても大体正しく感じる」と述べるが、これは制作者個人の経験則であり普遍値ではない。単一ソース: https://www.youtube.com/watch?v=KRrQzRZ9UBM

### 2.3 Overwatch: 自動ハイライトと再レンダリング書き出しの早い実装

Overwatchは2017年7月にハイライトを強化した。自動生成の「Today’s Top 5」は24時間保持、手動キャプチャは12秒、Recently Capturedは最大36件。PCではエクスポート品質を選べ、Windows 8以降で最大4K対応と公式パッチノートにある。別資料では4K60fpsとも書かれる。確認: https://overwatch.blizzard.com/en-us/news/patch-notes/live/2017/07/ / https://www.pcgamer.com/you-can-now-save-your-overwatch-highlights/

2019年のReplaysは直近10試合をパッチ期間中だけ保持し、一人称・三人称・俯瞰・フリーカメラ、速度変更、UI非表示、マップオーバーレイ、カメラブックマークを提供した。公式の助言が重要で、「ハイライト映像を作るならスローモーションを使いすぎるな。最も衝撃のある瞬間だけ遅くしろ」と明言している。確認: https://overwatch.blizzard.com/en-us/news/23000187/

推測: OverwatchのEditは、CSのような銃弾1発の美しさより、チームファイトとアビリティの因果を見せる必要がある。このため過剰な速度変化より、俯瞰・視点切替・HUDオン/オフを使った「理解できるハイライト」が育ちやすい。

### 2.4 Rainbow Six Siege: Match Replayは分析用途からコンテンツ用途へ

SiegeのMatch Replayは2021年のCrimson HeistでPCベータとして入り、巻き戻し・早送り・ラウンド選択・速度選択ができた。現在のヘルプではPVP試合を自動記録し、最大12試合をローカルのMatchReplayフォルダに保存する。確認: https://www.ubisoft.com/en-us/game/rainbow-six/siege/news-updates/seasons/crimsonheist / https://www.ubisoft.com/en-us/help/rainbow-six-siege/gameplay/article/using-the-match-replay-feature-in-rainbow-six-siege/000100946

2023年のOperation Dread Factorでfree cameraが追加され、公式は「戦略レビューとコンテンツ制作」の両方に言及した。確認: https://www.ubisoft.com/en-us/game/rainbow-six/siege/news-updates/seasons/dreadfactor

推測: Siegeの映像価値はキルそのものより、破壊、ドローン、設置、クロスファイア、時間差の構図にある。Free camの追加が遅かったため、Edit文化はCSほど成熟していないが、「1キルを空間の因果として見せる」点ではValorantに最も近い参照例である。

### 2.5 Call of Duty: trickshot・MLG・Theater Mode

CoDのEdit文化は「うまいプレイ」だけでなく「決まる確率が低い遊び」を競うtrickshot文化だった。回転、ジャンプ、武器切替、ノースコープを組み合わせ、FaZe、OpTic、SoaRなどがチーム化した。FaZeは2010年創設で、2012年に100万登録へ到達。Tubefilterはトリックショットを「スケートボード映像に似た文化」とし、360 no-scopeがミーム化し、montage parodyも生まれたと記述する。確認: https://www.tubefilter.com/2018/04/26/what-is-faze-clan-gaming-youtube-twitch/ / https://www.youtube.com/watch?v=wV-6BYdTbsA

Black Ops(2010)のTheater Modeは、試合を記録し、クリップを編集してプレイヤーカードに付け、他人を劇場に招待できる社会的な機能だった。当時のTreyarchトップへのインタビューで明確に語られている。確認: https://www.theglobeandmail.com/technology/gaming/controller-freak/treyarch-studio-chief-mark-lamia-on-call-of-duty-black-ops/article1456533/

Black OpsのDolly Camは、タイムライン上の異なる地点にカメラマーカーを置き、指定速度でシームレスに移動する仕組みだった。当時のガイドでは、YouTube直アップロードは30秒・360pという制約があった一方、ファイル共有ではより長くHDで残せたとされる。古い可能性: https://www.callofdutyzombies.com/topic/134742-theater-mode-dolly-cam/ / https://gamefaqs.gamespot.com/boards/960189-call-of-duty-black-ops/57879954

現代でもBlack Ops 6のTheater Modeは、早送り/巻戻し/一時停止、一人称・三人称、fly-cam、キル/デスへの直接スキップ、録画を備える。ただし録画は7日で失効し、アップデートでも失効する。確認: https://support.activision.com/black-ops-6/articles/theater-mode-black-ops-6

推測: CoDから学べるのは、カメラ技術より先に**ショットの命名と共有**だったことだ。「360 no-scope」「Temperrr Shot」のように、視聴者が何を見ているか即座に理解できるラベルが編集の中心にあった。Editはその稀な行為を、音楽とスローで儀式化する役割を持つ。

### 2.6 Halo: Saved Filmsがコンソールに「撮影所」を持ち込んだ

Halo 3(2007)のTheater/Saved Filmsは、キャンペーン・マルチ・Forgeの試合をゲームデータとして保存し、任意角度から見直せた。15分のマルチ映像が約5MB、直近25ゲーム、保存上限100本という情報が残る。映像ではなくゲームデータなので小さい。クリップ切り出しとスクリーンショットもでき、MachinimaとMontageに使われた。確認: https://www.halopedia.org/Halo_3 / https://halo.bungie.org/bwu/index.html?item=135

Bungieの2007年記事は、カメラをプレイヤーから外し、芝生を進む自分を映画的な角度から見て、引きのショットやスローモーションにする体験を宣伝している。確認: https://halo.bungie.org/bwu/index.html?item=135

推測: Haloの重要性は、フリーカメラをPCのmodではなくコンソールの標準体験にした点だ。CoDのTheater Modeにも影響したと考えられる。編集者が「実況プレイの記録者」から「試合の再撮影者」になる転換点である。

### 2.7 Minecraft PvP: ReplayMod、ヒットシンク、モーションブラー

ReplayModは完全クライアント側でプレイを自動記録し、自由飛行、カメラロール、任意エンティティ観察、0.1x〜8xの時間変更、最大10分のキーフレームタイムライン、位置キーフレーム(x,y,z,yaw,pitch,roll)を提供する。パスはデフォルトでCubic Spline、`O`でLinearと切替できる。確認: https://www.replaymod.com/docs/

書き出しはFFmpegを使い、MP4、WEBM、MKVロスレス、PNG列、Minecraft 1.14以降はOpenEXR列を選べる。PNG/EXRでは深度マップも出力でき、空をクロマキー化できる。日本語解説では1080p60なら20Mbpsが実用目安とされる。確認・日本語: https://goli-carft.com/minecraft-replay-mod-encoding/

Minecraft PvPの編集は「ヒットが当たったフレーム」をビートに置くhitsyncが中心だ。2026年のガイドでは、2分のモンタージュに3〜5秒のクリップを25〜40本、少なくとも60fps、同一FOV・リソースパック、hit flash・totem particles・crystal explosionの最初のフレームをビートに合わせる、と具体的に書かれている。確認(新しいコミュニティガイド): https://umbrellacreators.com/blog/how-to-edit-minecraft-pvp-montages-to-music

古いHypixelフォーラムでも、カットはkick/clapに合わせる、Minecraftは色が dull なのでMagic Bullet LooksやBSL shaderで鮮やかにする、速度変化やパルスの多用は見づらい、という議論がある。確認・古い可能性: https://hypixel.net/threads/tool-guide-essential-guide-to-a-bedwars-montage.3969460/ / https://hypixel.net/threads/pvp-editing-feedback-please.1047932/

近年は速度方向に応じた velocity-based motion blur がMOD化され、中心と手元は残して高速フリックだけ方向性ブラーを出す例もある。確認・2026年の新しすぎるMOD情報: https://modrinth.com/project/M5szsQT4

### 2.8 osu!: カメラではなく「完璧なタイミングデータ」

osu!の`.osr`はプレイの直接エミュレーションであり、対応するbeatmapがあれば完全なリプレイを再構成できる。`H`でリプレイ要素を隠し、Cinema replayではスキン要素を隠し、背景映像とpass storyboardを出し、ノート完了タイミングのhitsoundを鳴らす。速度は1x・2x・0.5x。確認: https://osu.ppy.sh/wiki/en/Gameplay/Replay

推測: osu!では映像の中心が照準ではなくカーソル軌跡と音ゲーの判定なので、CS系のようなスロー・パンチインより、**曲・譜面・入力の同期**が編集価値になる。手元カメラ(liveplay)とリプレイの同期、skin、storyboard、スコア画面、Danser/o!rdrのような自動レンダラーが編集文化の一部になる。o!rdrはDanserを使い、リプレイを選ぶとサーバー群で動画化する無料サービスとして公開された。確認: https://osu.ppy.sh/community/forums/topics/1292871

ここで重要なのは「カメラがなくてもEditは成立する」ことだ。素材が強い同期情報を持つなら、カメラ演出よりタイミングと可視化を磨く方が効く。

### 2.9 Rocket League: dollycamと力学の見せ方

Rocket LeagueではBakkesModのDollyCamPlugin2が編集者の標準装備になった。プラグインは2017年作成で、リプレイ内に waypoint を置き、カメラ位置と回転を個別補間する。Linear、Bezier、Cosine、Hermite、Catmull-Rom、Chaikin、保存/読込を持つ。確認: https://github.com/bakkesmodorg/DollyCamPlugin2

コミュニティガイドの手順は、リプレイでFly - Noneにし、`exec dollycam`、Numpad 5で点を追加、`dolly_render 1`で可視化、最初の点より前へ巻き戻してNumpad 1で追従開始である。確認: https://akucchi.gitbook.io/ultimate-rocket-league-editing-guide/making-your-first-cinematics/creating-a-path

Rocket League編集ガイドは、ReShade、BakkesMod、Dollycam、Cinematics Buddy、Replay Itemmod/Manipulator、Simple Replay Editor、POV to Cinematic、Seamless Replay Transition、3D text、tracking、depth map、Element3Dを扱う。確認: https://akucchi.gitbook.io/ultimate-rocket-league-editing-guide / https://akucchi.gitbook.io/ultimate-rocket-league-editing-guide/summary

推測: Rocket Leagueのキルに相当するのはボールコントロールとゴールであり、被写体が球体・車・空間軌道なので、CSの静止した銃口ズームより、**軌道に沿ったカメラ**が映える。画面内の速度ベクトルが明確なゲームでは、パンチインより横移動・オービット・引きの方が強い。

### 2.10 League of Legends: Riot公式Replay APIとLeague Director

RiotのLeague Director(2019公開)は、LoLリプレイの再生・速度、FPSカメラ、チャンピオン/ミニオンへのカメラアタッチ、HUD/ヘルスバー/通知の非表示、FOV、near/far clip、カスタムスカイボックス、影方向、depth/height fog、被写界深度、キーフレームシーケンサー、補間方式、webm/pngキャプチャを備える。確認: https://github.com/RiotGames/leaguedirector / https://archive.runeterra.net/na/developer-corner/AmtMIQB3

特に重要なのは、カメラ位置だけでなくグラフィック設定までキーフレーム化することだ。つまり「時間に沿ってFOV・霧・DoF・太陽方向・スカイボックスを変える演出」が公式APIで可能だった。実践チュートリアルでも、キルごとのシーケンスを作り、UIを消し、Premiereで曲に合わせる流れが示されている。確認: https://www.youtube.com/watch?v=geqSircOgFo

LoLのプロ観戦 observer は三分割構図を使い、1v1では中央に置きすぎず焦点を分けると語る。確認: https://www.bigtopindies.com/slice-of-life-victor-pothikan/

推測: LoLは俯瞰ゲームなので、FPSのキル集ほど画面中心のフリックに依存しない。チャンピオンの物語、スキル命中、集団戦の構図、環境演出が強く、velocityだけの編集よりシネマティック再撮影との相性がよい。

### 2.11 Marvel Rivals: 新しいタイトルのハイライト自動化とキャラクターEdit

Marvel Rivalsでは試合後にヒーローごとのハイライトを見て保存でき、直近5件がクラウドに残るとされる。ローカル保存時に画質を選べる。確認・2025年ガイド: https://dotesports.com/marvel/news/how-to-view-and-save-your-match-highlight-in-marvel-rivals

コミュニティ情報では、履歴からフルマッチを再生し、プレイヤー視点・フォローカメラ・フリーカメラ・速度変更・キルイベントタイムラインを使えるとされる。2025年5月30日の公式パッチでは、観戦者がキャラクター輪郭・ヘルスバー・名前の表示を切替可能になり、free-camには衝突トグルが追加された。確認(公式は観戦機能): https://www.marvelrivals.com/gameupdate/20250523/41548_1236397.html / 単一ソース・2026年更新Wiki: https://onlyfarms.gg/wiki/marvel-rivals/replay-code-explained

Edit文化はまだ新しいが、キャラクター性が強い。2025年の分析では、Marvel RivalsのVenom関連クリップから始まった「Symbiote Style」編集がTikTokで数千万再生級に広がり、歌詞をキャラクター背後に置く、タイピング効果、エモート同期などが使われたとされる。単一ソース: https://usergeneratededits.substack.com/p/inside-2025s-biggest-user-generated

推測: 新規ゲームでは、高度な技術編集より先に「キャラクターの見た目・エモート・台詞・曲」がバズの核になる。Valorantにもエージェント性はあるが、キル映像中心の自作エディタでは、キャラクターEditと競技ハイライトを分けて考えるべきだ。

### 2.12 TF2/Quake/Splatoon: 補助的ながら重要な例

Quakeでは1996年のDiary of a Camperが、プレイヤー視点から独立したカメラを持つ初期例とされる。Stanfordの研究は、Quakeのdemo形式でプレイヤー座標とカメラ座標を分けられたことがmachinima的転換だったと指摘する。確認: https://web.stanford.edu/~lowood/Texts/highperformanceplay_finaldraft.pdf / https://www.denofgeek.com/games/how-quake-sparked-a-filmmaking-revolution/

TF2は2011年のReplay Updateで、サーバー記録、一人称/三人称/free camera、in/out pointによるtake、モーションブラーとアンチエイリアス、ゲーム内YouTubeアップロードを公式に入れた。確認: https://www.teamfortress.com/replayupdate/

TF2コミュニティの frag video 論は、frag videoを「authentic competitive gameplayを見せる編集済みコンピレーション」と定義し、音楽が雰囲気・テンポ・ビートドロップの感情的重心を作ると説く。確認: https://www.teamfortress.tv/66146/deconstructing-the-frag-video

日本語圏のSplatoon 3キル集記事は、武器の攻撃間隔と曲BPMを比較する実践を示す。60fpsで16F間隔なら`60*60/16=225`、14Fなら約257BPM。実際には8分音符で感じる tempo に落とし込み、武器の振り間隔より少し遅い曲を選ぶと爽快感が出るという。確認: https://kahoblog.com/splatoon3-kill-clips

---

## 3. 共通技法と差異の比較表

| ゲーム | リプレイ/撮影基盤 | カメラ・時間制御 | 出力の性質 | 特徴的なEdit | 最大の教訓 |
|---|---|---|---|---|---|
| CS 1.6/CS:GO | デモ+HLAE | campath、time slowdown、stream別、超高fps | 非圧縮画像列/FFmpeg/EXR/AGR | 深度・マット合成、DoF、再撮影、カスタム3D | 時間分解能とレイヤー分離は表現を根本拡張する |
| CS2 | HLAE Source2 | campath等はあるが機能限定 | screen/限定的streams | CS:GO風だが制約大 | エンジン移行で表現資産は失われうる |
| Fortnite | ネットワークリプレイ | Drone/free、0.1x〜4x、焦点設定 | 画面再録画 | 建築タイムラプス、銃撃スロー、ドリームショット | 行動種別で時間方向を変える |
| Apex | 実質POV録画 | 外部編集のみ | OBS/ShadowPlay | velocity、shake、reframe、hit sound sync | replayがないと2D時間演出が発達する |
| Overwatch | ハイライト+Replay | free/俯瞰/bookmark、速度 | 最大4K書き出し | チームファイトの因果、アビリティ可読性 | スローを使いすぎない公式助言が重要 |
| R6 Siege | Match Replay | 2023以降free cam、速度 | ゲーム内再現を録画 | 破壊・位置関係・ラウンド分析 | 空間因果を見せるカメラが強い |
| CoD | Theater Mode | fly-cam、キル/デススキップ、dolly | 7日で失効、外部録画 | trickshot、360 no-scope、killchain | 技の命名と共有が文化を作る |
| Halo | Saved Films | free cam、slow、clip | 小さいデータ+外部変換 | machinima、montage | 標準機能が撮影文化を作る |
| Minecraft | ReplayMod | keyframe path、0.1x〜8x | MP4/PNG/EXR/depth | hitsync、shader、CC、motion blur | ヒット確定フレームを拍に置く |
| osu! | 入力リプレイ `.osr` | 0.5x/1x/2x、UI/Cinema | 再現を録画/外部レンダラ | liveplay同期、storyboard、hitsound | 同期情報そのものが映像価値 |
| Rocket League | replay+BakkesMod | dollycam waypoint、多様な補間 | 再現を録画 | orbit、tracking、3D text、seamless | 運動ベクトルに沿ったカメラが強い |
| LoL | Replay API | camera+グラフィック全般keyframe | webm/png | skybox/fog/DoFを時間変化させる | カメラだけでなく世界設定も演出対象 |
| Marvel Rivals | highlight/replay/spectator | follow/free、UI要素toggle | ハイライト保存+録画 | キャラクター性、歌詞・エモート同期 | 新タイトルではキャラクターmemeが先行する |

---

## 4. ゲーム横断で共通する技法

### 4.1 曲が先、キル確定が拍

最強の共通則は「クリップ頭ではなく、インパクトの瞬間を拍に合わせる」である。Minecraftでは赤いダメージフラッシュ、totem、爆発の最初のフレーム。Apex/Valorant系ではキル音、hitmarker音、キルバナー、フリック終端。TF2論ではビートドロップが感情の重心になる。推測として、視聴者は編集点そのものより「世界で何かが確定した瞬間」と音楽の一致に快感を覚える。

### 4.2 速度ランプは「遅くするため」ではなく「理解の配分」

共通パターンは、アプローチや移動を速め、命中・キル・着地だけを等倍またはスローにすることだ。Fortniteでは銃撃スロー、建築早送り。Minecraftではヒットとヒットの間を速め、ヒット自体は遅くしない/等倍にする。Overwatch公式はスローの多用を戒める。日本語圏でも、撮影時に手ぶれで緩急を付けるのではなく、撮影は均等速度、編集で曲線を付けるのが正解とされる。確認: https://note.com/newurawafilm/n/n3cafef3c7e90

### 4.3 高fpsとフレーム補間は別物

HLAEの高fpsサンプリングは、実際にゲーム時間を細かく進めて複数画像を合成する。Twixtorなどのoptical flowは、既存2フレーム間の動きを推定して新しい中間画像を作る。RE:Vision Effectsはピクセル単位のtrackingでframeをwarp/interpolateすると説明する。確認: https://revisionfx.com/products/twixtor/

frame blendingは隣接フレームを混ぜるだけなので、動き推定の失敗はない代わりに二重像・ゴーストが出る。optical flowは滑らかだが、銃口・クロスヘア・煙・粒子・人物交差で破綻しやすい。確認: https://loopdesk.ai/blog/optical-flow-vs-frame-blending / https://filmdaft.com/guide-how-to-edit-awesome-slow-motion-video-with-video-examples/

### 4.4 シェイク、フラッシュ、CCは「プリセット化された身体感覚」

2024年の若手編集者インタビューでは、S_Shake、BCC Lens Blur、S_DissolveLuma、shake、colour correctionが定番として挙がる。別のvelocity解説では、impact shakeは通常4〜8フレームとされる。確認: https://borisfx.com/news/new-school-of-motion-the-editors-of-tomorrow/ / https://olafmotion.com/explore/velocity-edit-after-effects/

推測: これらは映像情報を増やすためではなく、ビートの触覚化である。キルそのものが強いほど小さく、素材が弱いほど大きくなりやすい。CS史の「overedited」批判が示す通り、効果の総量管理が必要だ。

### 4.5 編集パックとテンプレートが技術を商品化した

Payhip等では、2025年時点で100+ Fortnite presets、50+ DaVinci Resolve presets、50+ After Effects presets、1000+ SFX、練習クリップ、プロジェクトファイルを$9.99程度で売る例がある。別パックはCOD用cfg、ReShade、CC、shake、glitch、Twixtor、LUT、After Effects scriptsを含む。確認: https://payhip.com/b/t56bx / https://payhip.com/b/Wi7d

推測: これは「編集技法が個人の秘技から、配布可能なパラメーター集」になったことを意味する。CapCutテンプレートも同じ方向で、公式ページはvelocity templatesを共有プリセットと説明する。確認: https://www.capcut.com/resource/best-velocity-capcut-templates

---

## 5. 2024〜2026年のトレンド

### 5.1 縦型・短尺・最初の数秒

YouTubeは2024年10月15日から、正方形または縦長で最大3分の動画をShortsとして扱うようにした。同時に、既存Shortをテンプレート化する機能、トレンドページ、Veoによる生成映像の導入を発表した。確認: https://blog.youtube/news-and-events/tall-updates-coming-to-shorts/

TikTokは2023年のゲームレポートで、2022年のゲームコンテンツ視聴が3兆回を超え、#GameEditをファン編集の中心と位置付けた。確認: https://newsroom.tiktok.com/en-us/whats-next-gaming-2023

実践的には、縦9:16、15〜30秒、最初の3秒以内に見せ場、音なし視聴者向けの1行テキストが日本語のゲームクリップ指南でも繰り返される。確認: https://clip.dor.gg/ja/blog/record-fortnite-clips

### 5.2 テンプレート化: CapCutとAlight Motion

CapCutのvelocity templatesは、低速/高速シーケンスを簡単に作る共有プリセットと公式に説明される。公開テンプレートには数万回規模の使用数が表示され、2024〜2025年には9:16や3:4用のvelocity/shakeテンプレートが流通した。確認: https://www.capcut.com/resource/best-velocity-capcut-templates / https://www.capcut.com/template-detail/Velocity-and-shakes/7321935984096972037 / https://www.capcut.com/template-detail/VELOCITY-BEAT/7463378392797220149

Alight Motion側は公式性の薄い二次流通だが、QRコード、XML、shake/CC/velocityプリセットの配布動画とストックサイトが大量にある。特にFree Fire、Mobile Legends、PUBG/BGMIなどモバイルゲームで強い。確認・エコシステムの例: https://editingstock.com/20-shake-effect-project-file-alight-motion/ / https://mobilelegends.ph/simple-velocity-tutorial-mobile-legends-using-capcut-and-alight-motion/

推測: これにより「編集の基礎体力」は民主化されたが、同じプリセットを使う動画が増え、差別化は素材選択・同期精度・微調整・独自の音楽理解へ移った。

### 5.3 AIはエフェクト生成より先に「探す・つなぐ・翻訳する」

Adobeは2025年4月、Premiere Pro 25.2でFirefly-powered Generative Extend in 4K、ローカル解析のMedia Intelligence、27言語の自動翻訳キャプション、H.264/HEVCの性能改善を発表した。Media Intelligenceは物体・場所・カメラ角度を自然言語検索でき、解析はローカルで行われる。確認: https://blog.adobe.com/en/publish/2025/04/02/introducing-new-ai-powered-features-workflow-enhancements-premiere-pro-after-effects

CapCutも自動字幕、背景除去、ビート同期、モーショントラッキング等を前面に出し、2026年時点の公式ページではChatGPT/Codex連携まで謳っている。確認: https://www.capcut.com/resource/best-velocity-capcut-templates

推測: ゲームEditで最初に実用化されるAIは「映像を生成するAI」ではなく、1)長時間録画からキルを探す、2)ビートとインパクトを対応付ける、3)編集案をテンプレートとして組む、4)プレビューを見て修正する、という編集判断ループである。

### 5.4 若年化・受注化・プリセット高速化

Boris FXの2024年インタビューでは、18歳未満のゲームハイライト編集者が、クライアントのクリップを音楽・effects・transitionsで編集し、X/Twitterを営業・ポートフォリオに使い、プリセットで少なくとも5倍速く編集すると語る。確認: https://borisfx.com/news/new-school-of-motion-the-editors-of-tomorrow/

推測: 編集者個人の職人性は消えていないが、市場は「速く・流行の形式で・納品する」方向に強く傾いている。自分専用エディタでも、プリセットを黒箱で使うのではなく、内部パラメーターを検査・調整できることが差別化になる。

---

## 6. Valorantへ転用できる手法

ValorantはCSに近いタクティカルFPSだが、CSのような成熟した公式/非公式デモ撮影基盤がなく、多くの編集はOBS等の一人称録画から始まる。したがって、他ゲームから直接持ち込めるものと、持ち込めないものを分けるべきだ。

### 6.1 直接持ち込めるもの

1. **キル確定フレーム中心の音ハメ**: Minecraftのhitsyncをそのまま使える。キルバナーではなく、ヘッドショット音・hitmarker音・致命弾の発射フレーム・敵が倒れ始めるフレームを別種イベントとして検出する。
2. **アプローチ高速・キル等倍/スロー**: ApexとFortniteの文法。振り向きやpeek開始は1.2〜2.0倍、命中直前で1.0倍、キル直後0.2〜0.5倍、次ビートで復帰、というテンプレートが作れる。数値は推測・提案であり文化資料の固定値ではない。
3. **パンチインをdollycamの代替にする**: フリーカメラがないため、キル直前に1.10〜1.25倍、その後0.15〜0.35秒で1.35〜1.60倍まで寄るデジタルズームがカメラ移動の代替になる。数値は提案。過剰な中心ズームはクロスヘア依存のValorantで有効だが、ミニマップやキルフィードを切らない設計が必要。
4. **インパクトシェイクを小さく短く**: 4〜8フレームというvelocity文化の目安を採用し、初期値は5フレーム、振幅数px、回転0.2〜0.5度程度に抑える。過剰なshakeはCSのoveredited批判の再現になる。
5. **色彩はLUTで統一し、エフェクトはキルだけに限定**: MinecraftのCC/Shader文化と同じく、ゲーム自体の平坦さをLUTで補う。フラッシュ・グローはドロップと最高のキルだけに使う。
6. **曲のBPMと武器レートの関係を見る**: Splatoonの`60*60/フレーム間隔`をValorantにも応用できる。例えば60fps素材で連発感覚が12Fなら300BPM相当、18Fなら200BPM相当。実際は半分や8分音符で聴くので、BPM 100〜160の曲で強拍に合わせやすい。

### 6.2 持ち込めない・慎重にすべきもの

1. **真のカメラパス**: CS/Fortnite/Rocket League/LoLの再撮影は、3D空間データがあるから成立する。OBS映像だけから本物のカメラ移動は作れない。深度推定や2.5D投射で擬似視差は可能だが、Phase 1の必須機能にすべきではない。
2. **真の被写界深度**: HLAEやLoLのDoFはゲーム深度を使う。画面録画では深度がないので、AI深度推定によるぼかしは別研究項目。銃・クロスヘア・敵の境界を壊しやすく、優先度は低い。
3. **キャラクター/ワールドの分離合成**: HLAEのmatte streamの代わりにAI segmentationは考えられるが、高速な銃口・煙・エージェント輪郭で失敗しやすい。まずはクロップ内座標・マスク指定など、失敗しても全体を壊さない局所機能に限定すべきだ。
4. **何でも速度を変える編集**: Overwatch公式の助言通り、スローは最も衝撃のある瞬間だけにする。Valorantの1キルは短いので、全部スローにすると情報密度が崩れる。

---

## 7. ハイライトエディタへの示唆

ここからは、`docs/highlight-editor-design.md`のRust + GPUIエディタへ直接効く形に落とす。設計の核は、Vegas相当のフレームブレンディング、速度カーブ、パンチイン、ビート同期、LUT、MCPによるAI自動編集、無加工区間のパケットコピーである。

### 7.1 最重要要件: velocityは「数値編集可能な単調時間写像」にする

HLAE・League Director・ReplayModが示すのは、良い時間演出はすべてキーフレーム化され、保存・再編集できることだ。EditList JSONでは速度を単なる`rate`ではなく、出力時刻からソース時刻への単調増加写像として表現すべきである。

推奨スキーマ概念:

```json
{
  "timeMap": {
    "kind": "speedSpline",
    "points": [
      {"t": 0.0, "speed": 1.4, "ease": "smoothStep"},
      {"t": 1.2, "speed": 0.25, "ease": "cubicOut"},
      {"t": 1.8, "speed": 1.0, "ease": "cubicInOut"}
    ]
  }
}
```

UI上は速度グラフだが、内部では時間積分値も保持または再計算し、速度点の編集でクリップ末端が意図せず動く問題を防ぐ。Vegasのvelocity envelopeが`0%`・逆再生・百分率を持つように、Freeze(0%)、reverse対応を将来見据える。初期実装は0〜300%の正方向でよい。

### 7.2 フレームブレンディングを既定、optical flowは後回しで正しい

CS/HLAEの教訓は「本物の高fpsが最強」だが、OBS録画済み素材では後から真の時間分解能を増やせない。したがって設計書通り、まず単純ブレンドでよい。optical flowは銃口・クロスヘア・煙・フラッシュで破綻するため、Phase 1に入れるべきではない。

実装上の推奨:

- 60fps入力・60fps出力のとき、0.5倍速は実効30fps。単純ブレンドで許容範囲。
- 120fps入力なら0.5倍速でも実効60fpsなので、ブレンドを弱めるか無効化できる。
- 60fps入力で0.25倍速は実効15fpsなので、ブレンドだけでは限界がある。UIに「この速度は補間依存」という警告を出す。
- ブレンド量を固定ではなく、`speed`と`sourceFps/outputFps`から自動調整する。速度が1に近いほど0、0.5以下で強くなる。
- クロスヘア周辺やキル確定フレームでの二重像が嫌なら、ユーザーが区間ごとに`blend`/`nearest`を選べるようにする。

推測だが、Valorantでは十字線と敵輪郭が小さいため、ブレンドのゴーストは映画映像より目立つ。だから「滑らかさ」と「キルの鋭さ」を区間ごとに切り替えられることが重要だ。

### 7.3 高fps録画の推奨値を明示する

設計書の備考は正しい。具体的には:

- 60fps録画: 0.5倍で実効30fps、0.25倍で実効15fps。
- 120fps録画: 0.5倍で実効60fps、0.25倍で実効30fps。
- 144fps録画: 0.5倍で実効72fps、60fps出力へ余裕がある。

つまりスロー重視なら120fps録画は画質以上に編集自由度を上げる。HLAEの`1200 -> 30`ほど極端ではなくても、**入力fpsは未来の速度カーブへの保険**である。アプリ側は素材fpsを検出し、速度カーブ適用時に「実効fps」を表示すべきだ。

### 7.4 ビート同期は検出だけでなく「イベント種別の優先順位」が必要

各ゲームに共通するのは、すべての拍に同じ意味を持たせないことだ。MCP解析ツールは少なくとも次を返すべきである。

```json
{
  "music": {"bpm": 148.0, "beats": [0.0, 0.405, 0.811], "downbeats": [0.0, 1.621], "drops": [18.2]},
  "gameEvents": [
    {"t": 1.18, "type": "hitmarkerSound", "confidence": 0.72},
    {"t": 1.24, "type": "killConfirm", "confidence": 0.91},
    {"t": 1.31, "type": "flickEnd", "confidence": 0.63}
  ]
}
```

優先順位の初期案: `killConfirm` > `flickEnd` > `weaponImpact` > `bigCameraMove` > `hitmarkerSound` > `smallMovement`。Apexの実践知にあるように、カメラの大きな運動はキルがなくても拍に乗せる価値がある。ただし7フレーム許容という話は個人の経験則なので、既定は60fpsで±2フレーム以内を緑、±3〜4を黄、それ以上を赤とし、AIが調整提案できるようにするのがよい。

### 7.5 パンチインは単一ズームではなく3種類に分ける

設計書のパンチインは正しいが、他ゲーム比較から少なくとも3タイプ必要と分かる。

1. **Impact Punch**: キル確定に合わせて急速に寄り、戻す。Apex/Valorant velocity向け。
2. **Track Punch**: 敵または照準位置へcrop中心を追従しながら寄る。縦動画reframeにも使う。
3. **Cinematic Push**: 0.5〜1.5秒かけてゆっくり寄る。CS/Fortniteのカメラ言語の代替。

transformキーフレームは`scale/x/y/rotation`だけでなく、cropの中心座標と補間方式を持つべきだ。AIは敵位置を直接理解できなくても、フレーム差分・色・照準中心から tracking target を推定できる。失敗時は中央ズームへfail-openする。

### 7.6 シェイク/フラッシュは「エフェクト予算」として管理する

CS史とOverwatch公式の教訓から、AIが全部のキルにシェイクと閃光を置くのは危険である。プロジェクト単位で`effectBudget`を設ける。

- 通常キル: 小さいパンチインまたは無加工
- マルチキル: punch + 弱shake
- クラッチ/最終キル: punch + shake + flash + LUTアクセント
- ドロップ直後の最高キル: 最も強いプリセット

MCPの編集ツールは「プリセットを適用」だけでなく、「この区間のエフェクト密度」を返すべきだ。例: `effectsPer10s`、`shakeCount`、`flashCount`、`speedChangeCount`。人間の編集者が気付く「うるさすぎ」をAIにも検査させる。

### 7.7 LUTは配布文化に合わせて「弱さ」を既定にする

Minecraft編集ではCCが作品の顔になる一方、古いフォーラムでは露出過多や過剰なぼかしが批判された。LUTプリセットは強い見た目を売りにしがちだが、ゲームHUDと敵の可読性を壊さないよう、既定強度は50〜70%程度にし、`intensity`を必ず持つべきだ。

Valorant向けには少なくとも3系統: `neutral`(競技情報優先)、`cold`(青白いFrost系)、`warm`(phonk/アグレッシブ系)。色相そのものより、コントラスト・白飛び・赤系敵輪郭の保持を評価する自動チェックがあるとよい。

### 7.8 縦型は後工程ではなくEditListの出力プロファイルにする

2024〜2026年のトレンドから、16:9編集を後で中央切り抜く方式は不十分だ。Apexの教訓通り、動きの速いゲームではアクション追従 crop が必要になる。出力プロファイルをEditListに持たせる。

- `landscape16x9`: 通常編集
- `vertical9x16`: crop spline付き
- `square1x1`または`vertical3x4`: CapCutテンプレート文化に対応

同一タイムラインから複数アスペクトを出せるが、cropキーフレームは出力ごとに別レイヤーで持つ。UIは縦表示中にHUD・敵・クロスヘアが外れていないかヒートマップ的に警告する。初期実装では中央+手動調整+簡易追従で十分だ。

### 7.9 MCPのキラー機能は「編集案」ではなく「検査付き編集案」

他ゲームの文化が示すのは、良い編集がプリミティブの組合せでできていることだ。だからMCPは次の粒度にすると強い。

**解析系**
- `extractFrames(range, stride)` — 視覚確認
- `analyzeAudio(track)` — BPM、onset、drop、音量カーブ
- `detectGameEvents(clip)` — kill音、hit音、キルフィード、画面フラッシュ、大きなフリック
- `estimateMotion(range)` — カメラ速度、フリック開始/終了、画面上の主移動方向

**構築系**
- `createImpactEdit(clip, eventTime, beatTime, style)` — 速度カーブ+punch+shakeを1回で提案
- `applyTemplate(templateId, mappings)` — CapCut的な再利用だが中身はJSONで検査可能
- `setOutputCrop(profile, keyframes)`

**フィードバック系**
- `renderRange(range, quality)` — プロキシレンダリング
- `compareBeforeAfter(range)` — 元速度/元画との比較フレーム
- `auditEdit()` — 音ハメ誤差、実効fps、エフェクト密度、ゴーストリスク、クロップ外れを返す

この`auditEdit()`が重要である。CapCut/テンプレート文化の欠点は「それっぽいが同質化・過剰」になりやすいことなので、AIは適用者である前に検査者であるべきだ。

### 7.10 スマートレンダリングと演出の相性

設計書のパケットコピー方針は他ゲーム編集と相性がよい。なぜなら、良いEditは全編エフェクトだらけではなく、重要な数秒だけ加工し、残りはハードカットだからだ。

EditListに`renderHint`を持たせる。

- `copy`: ハードカットのみ、速度1.0、transform/LUT/overlayなし
- `render`: 速度変更、ズーム、LUT、テキスト、トランジションあり
- `review`: AI/ユーザー未確認だがレンダリング必要

タイムラインUIでは無加工区間を緑、加工区間を紫などで示し、「この動画の72%は無劣化コピー」といった指標を出すと、エンジンの優位性がユーザーに見える。GOP途中の部分再エンコードは最後でよいが、キーフレーム位置にカットを吸着する「スマートトリム提案」は早めに入れられる。

### 7.11 優先度の提案

他ゲーム調査を踏まえた実装優先度は次がよい。

1. **Phase 1の絶対核心**: カット、速度カーブ、単純フレームブレンド、transformパンチイン、波形、手動ビートマーカー。
2. **次に効く差別化**: イベント検出(音ベース中心)、ビート検出、Impact Editプリセット、区間プロキシレンダリング。
3. **表現の広がり**: LUT、フラッシュ、シェイク、縦型crop、テキスト。
4. **AI自動編集**: auditEditを含むMCPループ。最初から全自動を目指さず、「1キルに適用→プレビュー→修正」を速くする。
5. **後回し**: AI深度/ segmentation によるDoF、擬似3Dカメラ、optical flow、生成AIによる映像拡張。

理由は、CS/LoL/Rocket Leagueの高度な表現はゲーム内部データに支えられているのに対し、Valorant OBS素材では再現コストが高く、失敗が画質破綻に直結するからだ。逆に速度・音ハメ・パンチインは2D映像だけで確実に効く。

### 7.12 最終的な設計原則

1. **再撮影できない前提で、再撮影の効果を2Dプリミティブに分解する**。パンチイン・crop追従・速度・ブラーで、dollycamの代替を作る。
2. **本物の時間情報を尊重する**。高fps素材を優遇し、実効fpsを表示し、嘘の滑らかさを既定にしない。
3. **キル確定は宗教的に正確に扱う**。1フレーム単位で検査でき、波形・ゲームイベント・ビートを同じ時間軸に出す。
4. **プリセットは黒箱にしない**。CapCut/Payhip文化の利便性を取り込みつつ、すべてJSONで開いて微調整できるようにする。
5. **過剰編集を機械的に抑止する**。CS史とOverwatch公式助言が示す通り、スロー・フラッシュ・シェイクは希少であるほど効く。
6. **AIは監督ではなく撮影助手+編集助手+検査員にする**。かっこいいかの最終判断は人間かモデルでもよいが、エンジン側は確実な計測と正確なプリミティブを提供する。

---

## 8. 調査上の注意と残課題

- CS:GO/HLAEの情報は公式ドキュメントが充実しているが、CS2は2025〜2026年も開発途中で、欠けている機能が今後実装される可能性がある。
- Fortnite公式ページは直接fetchでは403になったが、公式検索結果でReplay Systemの主要本文を確認し、PCGamer・Polygon・日本語実用記事とも機能の核心は一致していた。数値の再生速度範囲は非公式Wiki由来なので厳密には要再確認。
- Apexの「公式replay不在」は2026年時点の公開情報からの判断で、要望と第三者ガイドには多数痕跡があるが、否定事実の証明としては弱い。
- Marvel Rivalsのフルリプレイ細部は公式パッチよりコミュニティ情報が多い。ハイライト保存と観戦者表示トグルは公式確認できる。
- Payhipや編集パックの内容は販売ページの自己申告であり、実際の品質を検証したわけではない。
- YouTubeチュートリアルの語る数値(例: シェイク4〜8フレーム、7フレーム許容)は経験則として有用だが、学的・公式根拠ではない。本稿では推奨初期値として分離した。

## 9. 特に重要だった発見

1. **CSの高度な表現は編集ソフトではなく、HLAEによる高fps・深度・マット・カメラパス・3D連携の撮影基盤から生まれた**。
2. **ゲームごとの時間操作は逆でも成立する**。Fortniteでは銃撃を遅く建築を速く、Minecraft/Apexでは移動を速く命中を等倍/スローにする。時間操作は行動の理解コストに従う。
3. **ヒットシンクの基本はクリップ頭ではなく、ダメージフラッシュ・キル音・爆発などの確定フレームを拍に置くこと**。
4. **2024〜2026年の編集は高度化と同時にテンプレート化し、プリセットは商品になった。差別化はパラメーター検査・微調整・素材理解へ移っている**。
5. **自作エディタで最も転用価値が高いのは3Dカメラ再現ではなく、速度カーブ・フレームブレンド・パンチイン・音ハメ・エフェクト予算・検査付きAIループ**である。
