# Highlight Frost テーマ結果

## 実装

`design/mock/highlight-frost.html` を正本に、`crates/hl-app` へ Frost のダーク/ライトを入れた。

- `theme.rs`: モックの `.mock` / `.mock[data-theme="light"]` から `glass`、`glass_2`、`glass_deep`、`rim`、`glass_line`、`fill` 系、`label` 系、`inv`、`accent`、`kill`、`beat`、`ok`、`warn`、`wave` 系などのトークンを写した。状態色はキル/警告/成功だけに限定し、選択と主操作は白黒の反転面へ寄せた。
- `ui_prefs.rs`: 明暗とガラス有無を `highlight-ui-settings.json` に保存する。`theme_dark=None` はシステム設定に従う既定で、既存の `highlight-editor.json` / `lastSaveDir` は触らない。上バーの月/日ボタンで明暗を切り替え、設定タブの「すりガラスを使う」でガラスを切り替える。
- `background.rs`: 現在の停止/再生フレームを 64x36 へ落とし、3 回の box blur、地の色、ヴィネット、粒子を 128x72 の 1 枚へ焼く。再生時間を 0.5 秒単位に丸めたキーでキャッシュし、ガラスなしでは新しい霞画像を作らない。描画中に古い画像を捨てず、次フレームで `drop_image` する。
- `ui.rs` / `view`: パネルは `paint_backdrop` の blur 40・saturation 1.4、上辺の光、1px の線を持つすりガラス。ガラスなしでは backdrop blur を描かず、`glass_2` の不透明に近い面へ切り替える。
- レイアウトは上バー、3 列（素材 272px / プレビュー / 編集 368px）、全幅タイムライン。既存の速度グラフは削除せず「演出」タブへ移し、クリップ速度編集・ease・実効 fps の操作と UIA を残した。
- 素材行は実動画から抽出した縮小画像、解析状態チップ、進行バー、解析イベント数を表示する。タイムラインのクリップにも実動画の縮小画像と `timeMap` から計算した速度曲線を重ねた。演出タブの型カードは `SpeedCurveStyle` の approach/brake/hold/release から出した線を見せる。縮小画像は最大 2 件ずつ裏で抽出し、失敗キーは再投入しない。
- プレビューには現在クリップと速度のチップ、クリップ境界・キル位置・再生位置を描くシークバーを追加した。シークバーは `hl.preview-scrub` を持ち、クリックで既存の停止/seek/preview 経路へ入る。
- タイムライン高さをモック側へ寄せ、クリップレーンを高く、補助レーンを薄くした。既存のクリップ/音声/マーカー/解析点の hit test、zoom/pan、並べ替え、分割、UIA アイテムは残した。

無いデータは作っていない。キル数は解析 document のイベント数、縮小画像は実ソース/実クリップのフレーム、速度曲線は `timeMap`、キル位置は既存のキル候補の output time から出す。

## 画面証拠

実アプリを作業用フォルダーへコピーした `hl-app.exe` で `--demo --size 1440x900 --panel analysis` として起動し、PrintWindow で保存した。Narrator は起動していない。

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\dark-glass.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\dark-flat.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\light-glass.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\light-flat.png`

モックとの対応: 上バーのブランド/ファイル状態/undo/redo/ファイル操作/明暗、左の素材カード、中央プレビューと下のシークバー、右のタブ編集パネル、全幅タイムライン、クリップ内縮小画像と速度曲線、選択クリップの反転縁、ガラスありでは映像の色が窓全体へ滲む。ガラスなしでは同じ layout のまま背景の霞と backdrop blur を落とし、パネルが不透明になる。

既知の視覚差: モックの 96px レーン見出し列や小節番号の専用レーンまでは再構成していない。既存の音声・マーカー・解析レーン操作を壊さないため、補助レーンは従来の機能を薄い行として残した。自動下書きカードには主キルの実フレームを使う 32px の帯を足した。

## UIA

`tools/uia-probe.ps1 -Operation tree` を実行し、72 nodes を取得した。主要な AutomationId が見えることを確認した。

- `hl.root`、`hl.main-toolbar`
- `hl.new`、`hl.open`、`hl.save`、`hl.export`
- `hl.theme-dark`、`hl.theme-light`
- `hl.panel-tablist`
- `hl.preview-video`、`hl.preview-scrub`、`hl.play`
- `hl.timeline`
- `hl.source.*`

生データ: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\uia-tree.json`

## 性能

測定用 exe は shared target から `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\bin\hl-app.exe` へコピーして実行した。`--demo --play`、10 秒、1/2 品質・先読みあり、`HL_PLAYBACK_STATS` の frame=30 刻みログを使った。デモ起動直後は解析と縮小画像抽出も走るため CPU 値は UI だけの純粋な比較ではない。

最終バイナリでの代表値:

| 設定 | fps 平均（開始後の標本） | 終端付近 | CPU（全コア合計） | 備考 |
|---|---:|---:|---:|---|
| ガラスあり | 58.50fps | 60.03fps | 3.07% | 累計 10 dropped。4.5-5.5s は 52-55fps、その後 60fps |
| ガラスなし | 58.23fps | 60.02fps | 3.05% | 累計 11 dropped。4.5-6s は 51-55fps、その後 60fps |

ガラスなしの 1 回目は 5.5-6s に 17.65fps まで落ちる外れ値（平均 47.03fps）が出たが、2 回目は上表のとおり 60fps へ戻った。クリップ境界・解析/縮小画像 worker・ffmpeg の立ち上がりが重なる区間で瞬間低下が出る。ぼかし背景を切っても起動直後の落ち込みが消えるわけではないため、この低下は Frost のガラスだけが原因とは言えない。

生データ:

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\playback-stats-glass-on.log`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\playback-stats-glass-off.log`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\playback-stats-glass-off-second.log`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\playback-measure.json`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\playback-measure-off-second.json`

アイドル時は従来どおり再生中だけ `request_animation_frame` を呼ぶ。霞画像は再生位置を 0.5 秒へ丸めたキーと、停止画の完了済み `PreviewKey` でキャッシュし、実プレビューが差し替わったときだけ作り直す。ガラスなしでは `Ambient::get` が画像を返さず、backdrop blur も描かない。

厳密な同一 checkout の before/after は取れなかった。実装前の exe を保存していなかったため、過去の `hl-r4` コピーは版が古く比較に使わなかった。比較としては、実装前の phase2 実測が同種デモで平均 55.46fps・終了時 60.005fps、今回の最終バイナリがガラスあり 58.50fps・ガラスなし 58.23fpsで、終端は両方 60fps である。

## 試験

追加/更新した試験:

- 明暗パレットのトークン差と Frost 色の意味（`theme::tests`）
- UI prefs の既定と JSON round-trip（`ui_prefs::tests`）
- 既存のレイアウト/解析/タイムライン/プレビュー/再生試験は全て継続

最終確認は `powershell -File tools/rust-check.ps1`。結果は `OK: build / clippy / fmt / deslop / test all passed`。ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\rust-check-final.log`。

## 残り

- モックのレーン見出し列・小節番号の完全な再現
- ガラスあり/なしの性能差の再測定（解析が走らない済み素材で複数回）
- ライト/ダーク切り替えを OS 設定変更へ実行時追従させるかどうか（現在は起動時のシステム既定 + 明示保存）

## 追従修正: 実データとモック差分（2026-12-01）

前回の指摘を受け、空に近い `--demo` ではなく `%LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood-2\dogfood2-edit-corrected.json`（4 素材・8 クリップ・BGM・マーカー）を `--editlist` で開いて確認した。EditList の `analysisRef` が指す解析 cache を起動時に読むようにし、実データのキル候補・拍・シーンが初回表示から出るようにした。無い候補や拍は作っていない。

### 画面の変更

- タイムラインをモックの固定レーンへ寄せた。左 96px に `クリップ` / `キル / シーン` / `ビート` / `BGM` の見出しと色印を置き、描画側は 24px 目盛り、76px クリップ、28px キル/シーン、28px ビート、40px BGM。従来の可変マーカーレーンはビートレーンへ統合し、クリップ trim/move、マーカー選択、音声選択、解析キル選択、zoom/pan は残した。
- クリップは実ソース縮小画像を全長へ敷き、下端にクリップ名と長さ、`timeMap` から計算した速度曲線、選択中の取っ手を重ねる。キルはひし形、シーンは細い棒、小節頭は長い tick、BGM は再生済み部分を濃くする。再生位置の上に時刻 pill を描く。
- 編集タブを segmented control にした。自動下書きカードにはクリップ数/見送り/長さの 3 タイル、実フレームの帯、作り直す/プレビュー/採用を置く。詳細な候補操作はプレビュー後だけ開くようにし、生成直後はカードを畳む。キル操作と拍操作は候補一覧の下の文脈側へ移し、上部のボタン羅列を減らした。キル行の証拠画像を大きくした。
- プレビューは 16:9・角丸 12 の枠へ収め、中央の丸い反転再生ボタン、左の時刻、下のクリップ境界/キル位置つきシークバーにした。`停止フレームは hl-render の合成です` は出さず、fps 表示を短くした。クリップ名/速度チップは映像の左下にある。
- 上バーでは新規/開くを ghost、保存を通常、書き出しだけ primary にし、明暗は月/日の文字ではなく記号アイコンへ変えた。
- 素材行は縮小画像へ長さを重ね、ファイル名から拡張子と `Replay ` を除いた日時を主表示にした。`さらに読む` と `タイムラインに追加` は必要なときだけ出し、下にドロップ領域を置いた。

### 実データの画面証拠

作業用フォルダーへコピーした exe を `--editlist %LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood-2\dogfood2-edit-corrected.json --size 1440x900 --panel analysis` で起動し、PrintWindow で撮った。Narrator は起動していない。キル候補、拍、キル印、BGM レーン、自動下書きカードが見える状態。

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\dark-glass.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\dark-flat.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\light-glass.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\shots\light-flat.png`

モックの同じ 4 状態を headless Edge で撮り、app/mock を左右に並べた比較も保存した。

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\mock\dark-glass.png` ほか 3 枚
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\comparisons\dark-glass-compare.png` ほか 3 枚

残る視覚差: 実アプリは実データの映像色を背景に滲ませるためモックの青灰より暖色に見える。キル候補行は証拠画像を大きくしたが、モックほど情報密度の高い 3 段組版にはなっていない。小節番号は実の downbeat から出すため、データに downbeat が無い場所には番号を作らない。

### 検証

最終確認は `powershell -File tools/rust-check.ps1` を完走し、`OK: build / clippy / fmt / deslop / test all passed` を得た。ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost\rust-check-followup.log`。

## Frost 仕上げ 2 回目（2026-12-01）

`design/mock/highlight-frost.html` と dogfood2 実データの残差分を詰めた。対象は `crates/hl-app` のみで、既存の AutomationId と操作経路は残した。

### 画面の変更

- キル候補行を透明行へ変え、ホバー/選択だけ面を出す。左に 112x40・角丸 8 のキルフィード切り出し、右に状態チップ、タイトルは「3 連続キル」「自分のキル」「味方のキル」などの表記にした。サブ行は `0:41.20・素材 1・0.97` 形式。自分のキルだけ赤い点、それ以外は赤い輪にし、偏差の文字色は無彩色へ戻した。選択行だけ前/後ステッパー・試聴・クリップ化を展開し、一覧下端に 32px のフェードを置いた。
- タイムラインのビートは通常/小節頭とも無彩色へ戻し、BGM 波形は平方根で振幅を持たせて未再生 `--wave` / 再生済み `--wave-on` で描く。再生位置の時刻 pill は左右端で内側へ寄せ、目盛りの数字は要素側で配置して pill と端との衝突を避ける。下端に重なっていた通知はタイムライン上部へ移し、標準時はクリップ数と拍数だけを示す。
- 素材一覧はスクロール領域、ドロップ領域は一覧の下に固定した。行は 88x52・角丸の縮小画像、右下の長さ、状態の小さな点、キル数を持ち、進行バーは解析中だけ出る。
- 上バーの月/太陽と undo/redo、プレビューの再生/停止/前のキル/次のキルを 16px グリッドのベクターアイコンへ変えた。月はモックの SVG アークを円弧サンプリングで再現し、選択中のテーマは白黒反転にする。
- プレビューの前/次キルボタンは採用済みキルの output time へ wrap しながら移動し、停止して候補行も選択する。速度チップは 1.0x 付近では隠し、fps は通常 `60 fps` の出力 cadence だけを示し、実測が低下したときだけ実測値へ変える。
- 自動下書きカードは 3 つの数字タイル、クリップ長比の縮小画像帯、キル位置の赤線、作り直す/プレビュー/採用の 3 ボタンへ並べ替えた。破棄は右端の控えめなボタンにし、採用はプレビュー後だけ有効なままにした。
- 映像以外の色はキルの赤と再生位置に限定し、緑/オレンジは状態チップの小さな点だけに使う。偏差や解析状態の本文は無彩色に戻した。

### 画面証拠

dogfood2-edit-corrected.json を `--editlist` で開き、自動下書き生成後に先頭のキル候補を選択した状態で撮った。exe は shared target から `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost2\bin\hl-app.exe` へコピーして実行し、Narrator は起動していない。

- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost2\shots\dark-glass.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost2\shots\dark-flat.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost2\shots\light-glass.png`
- `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost2\shots\light-flat.png`
- 比較画像: `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost2\comparisons\dark-glass-compare.png` ほか 3 枚

モックと実データでは映像色・素材内容が違うため、背景に滲む色と縮小画像そのものは一致しない。採用ボタンはプレビュー前では無効なため、モックの静的な有効表示とは状態が違う。自動下書きが 13 クリップある実データでは帯の各クリップが細く、モックの 8 クリップより赤線と画像が密に見える。

### 検証

最終確認は `powershell -File tools/rust-check.ps1` を完走し、`OK: build / clippy / fmt / deslop / test all passed` を得た。ログは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost2\rust-check-final.log`。 UIA smoke ではキル候補 21 行、素材 4 行、前/後ステッパーの RangeValue、試聴/クリップ化/下書きボタン、前/次キル、タイムライン、パネルタブを確認した。生データは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-frost2\uia-smoke-final.json`。
