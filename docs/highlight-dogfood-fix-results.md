# ハイライトエディタ dogfood 修正結果

以前の dogfood と同じ OBS リプレイ 4 本、120 BPM のドラム音源、6 クリップの EditList を Windows の実アプリで使った。元の EditList は複製して操作し、録画と元の成果物は読み取りだけに使用した。証跡は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\dogfood-fixes\` の `shared-gui-operations.jsonl`、画面、EditList に保存した。

## 実アプリの操作回数

click はアプリ内のクリック、dialog はファイル選択・保存ダイアログの往復。以前の値は [dogfood の実測](highlight-dogfood.md) と操作ログから取り、修正後は同じ目的を達成した操作を数えた。計測用の再試行、起動、画面採取は集計から外した。

| # | 以前 | 修正後の実測 | 確認した画面・成果物 |
|---|---|---|---|
| 3 | 仮クリップの後始末に 4 click / 5 key | 後始末 0 click / 0 key。4 本追加後もタイムラインは空。bin から明示的に追加する場合は 1 click | `shared-29-four-source-empty-timeline.jpg`、`four-in-bin-no-clips.json`（素材 4 / クリップ 0）。配置前の素材でも候補を表示できた |
| 4 | 15 s ずれて入り、削除と入れ直しを含めて 9 click / 2 dialog | 同じ再生位置 15 s で追加 1 click / 1 dialog、開始 0.00 s。開始の変更は 1 click と `1.5` + Enter、波形上の移動は 1 ドラッグで 1.50 s → 5.31 s | `shared-22`〜`shared-24` |
| 5 | confidence が近い候補から自分のキルを目視で探索 | 同一行をまとめた 22 候補を連続キルと自分のキルを優先して表示。「自分だけ」1 click で 7 件 | `shared-13-all-candidates.jpg`、`shared-40-final-filter-own.jpg` |
| 6 | 先頭 8 件で打ち切り | 同じリストを 1 回の連続スクロール（12 ノッチ）で末尾へ移動し、22 件目まで到達 | `shared-39-final-scroll-bottom.jpg` |
| 7 | 1 click の行選択でループ再生も開始 | 1 click で選択して停止フレームを表示。試聴時のみ「試聴」1 click でループ開始 | `shared-41-final-selected-paused.jpg`、`shared-42-final-audition-loop.jpg` |
| 10 | 終盤のキルの目印を選ぶまで 3 click（2 回やり直し） | 拡大 1 click の後、同じキルの目印を 1 click で選択。黄色いバーで最寄り拍を確認でき、その拍も 1 click で選べた（選択中は円） | `shared-35-final-kill-nearest-marker.jpg`、`shared-36-final-marker-selected.jpg` |
| 11 | 6 クリップの選択と個別実行に 12 click。解析表示と拍取り込み込みで 14 click | 同じ 6 クリップを「すべて拍に」1 click。拍取り込みは 1 click で 119 件。1 回の Undo で全件戻ることはモデル試験で確認 | `shared-37-final-six-zero.jpg`、`shared-26-beats-imported.jpg` |
| 12 | 拍合わせ後の EditList でずれが赤表示 | 1 click の一括操作で 6 件の最大ずれ 0.0 ms。終盤のキルは赤の −156.6 ms から緑の 0.0 ms 表示になった | `shared-35-final-kill-nearest-marker.jpg`、`shared-37-final-six-zero.jpg` |
| 13 | `D:\obs` から書き込める場所のフルパスを入力 | 保存 1 click / 1 dialog。初回の初期値は `Videos\ClipTrim Edits`、別の場所に保存して新規 Edit を開いた後は前回の保存フォルダーを初期表示 | `shared-09-save-default.tree.txt`、`shared-10-save-last.tree.txt` |
| 14 | 4 素材の追加に 7 click / 4 dialog | 4 素材を一括で 1 click / 1 dialog。フォルダーは 1 click / 1 dialog で、その直下の MP4 を bin に追加 | `shared-29-four-source-empty-timeline.jpg`、`shared-27-folder-bin.jpg` |
| 15 | 解析状態をエクスプローラーやキャッシュで確認 | bin を見るだけで 0 click。4 本の「待ち」「解析中」「完了」を確認。未キャッシュの MP4 は 8% を表示し、存在しない素材を追加した検証用 EditList は「失敗」を表示した。同じ EditList の正常な素材はプレビュー可能 | `shared-27-folder-bin.jpg`、`shared-29`、`shared-30`、`shared-38-final-failure-chip.jpg` |

実アプリは背景ウィンドウに検証用の Win32 入力を送って操作した。Ctrl+Z はその方式で送れなかったため、Undo の回数と編集結果の復元は試験で検証した。

## #12 赤表示の原因

**速度カーブの算法と個別編集の順序の両方**でずれを再現した。旧式は現在の逆写像で求めた出力時間を目標出力時間で割って速度倍率を決めていた。速度が一定なら成り立つが、カーブがあると速度倍率に応じて逆写像が非線形に変わる。dogfood の先頭クリップでは、キル 1.901350 s を拍 1.995436 s へ旧式で合わせると **+73.685 ms** が残った。これは同じクリップとキルを使った計算で、選択違いを含まない。さらに実操作は後方から前方へ個別に合わせていた。先頭の出力長だけでも、目標拍へ正しく合わせると **108.157 ms** 伸び、既に合わせた後続クリップ全体が同じ量だけ動く。

GUI と MCP が呼ぶ `hl-editlist` の共有処理では、目標出力時間までの素材消費量を積分し、イベントまでの素材秒をその値で割って速度倍率を求める。更新後の timeMap を逆写像して残差を検証し、速度の範囲外や 0.05 ms 以上の残差はエラーにする。一括処理では前方から、各クリップの更新後の位置に応じて最寄り拍を選ぶ。表示と処理でクリップのアンカー選択を共有し、選んだキルが該当する場合は優先する。全件の成功を確認してから適用するため、失敗時は EditList と Undo/Redo 履歴を保持する。比較値は `shared-align-nonlinear-comparison.txt` に記録した。

キル候補からのクリップ作成、BGM の出力時刻への拍変換、拍の取り込みも master の共有処理を使う。

## #1 GPUI の UIA 調査

このリポジトリの GPUI は AccessKit 経由で Windows UIA へ出力できる。実装時は `div().id(...).role(...).aria_label(...)` を使い、`accessibility_id(...)` で UIA の `AutomationId` を設定できる。ボタン、リスト項目、数値入力には用途に合う role を与え、繰り返し項目には素材やクリップの安定 ID を使う。

スライダーやカスタム入力では `on_a11y_action(...)` で Increment、Decrement、SetValue などを既存操作に結び付ける。タイムラインは canvas で描画しているため、個々のクリップとマーカーを支援技術に渡すには、表示範囲に対応する論理子要素とフォーカス操作が必要になる。Windows の UIA ツリーで名前・役割・操作・選択状態を確認するところまでを実装時の検証にする。

## 試験

`powershell -File tools/rust-check.ps1` は警告 0、試験 1,077 件成功、失敗 0、既存の HEVC ベンチマーク 1 件は ignore。並行負荷中に既存の削除リトライ試験が一度失敗したため、最終実行は `RUST_TEST_THREADS=1` とした。最終ログは `rust-check-final3.log`、末尾は `OK: build / clippy / fmt / deslop / test all passed`。

追加・更新した回帰試験は、bin 登録後の空タイムライン、フォルダー走査の重複と世代、候補の同一行集約と重み、マーカー拡大時の段位置、非線形カーブの 0 ms、複数クリップへの一括適用と 1 回の Undo、失敗時の履歴維持、イベント開始端での時刻丸めを扱う。

## #1 UIA 実装メモ（2026-11-29）

`hl-app` の主要ボタン、タブ、bin の素材行、キル候補行、音声トラック行、スタイル一覧に AccessKit の role / label / `AutomationId` を付けた。繰り返し項目は EditList の source / clip / marker ID とイベント時刻からキーを作る。数値ステッパーと LUT スライダーは Increment / Decrement / SetValue を既存のモデル操作へ接続し、タイムラインには表示中クリップとマーカーの透明な論理子要素を時刻順で重ね、Tab / 矢印 / Enter で移動と選択ができるようにした。見た目の描画は変えていない。

検証用に `tools/uia-probe.ps1` を追加した。UIA tree の列挙、AutomationId 指定の Invoke / Select / SetValue / Focus を JSON 証跡として残せる。`crates/hl-app/src/accessibility.rs` に AutomationId 用キー、数値表示の解析、タイムライン項目順の単体試験を追加した。

実機検証（2026-11-29 完走）: 当初 content tree が空に見えたのは、共有 target が他 worktree（hl-u11）由来の古い `hl-app.exe` で、アクセシビリティ実装を含まないバイナリを調べていたためだった。正しいバイナリでは AccessKit の遅延 activation（WM_GETOBJECT → 初期 tree → 次フレームの TreeUpdate）がそのまま動き、追加の GPUI パッチは不要だった。なお `hl-mcp` を何度も落としていた rustc の 0xc0000005 は、失敗したビルドの孤児プロセスが shared target へ並行して書き込むことで増殖する既知の環境問題（tools/shared-target-lock.ps1 参照）で、ロックが素直に直列化された実行では再発しなかった。

検証は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-uia\` に JSON 証跡を残した。beat フィクスチャ（素材 4・クリップ 6・マーカー 119）を開いた時点で control view に 175 ノード、そのうち `hl.*` の AutomationId を持つものが 168 件あった。

- 列挙: ツールバー（`hl.new` / `hl.open` / `hl.save` / `hl.export`）、パネルタブ（`hl.panel-tab-0..4`）、bin の素材行（`hl.source.src-N`）、キル候補行（`hl.kill.<source>-<kind>-<time>`）、タイムライン論理子（`hl.timeline.clip.<id>` / `hl.timeline.marker.<id>`）、スタイル適用ボタン（日本語名を含む `hl.style-apply-…`）まで名前つきで並ぶ
- Select: パネルタブ `isSelected` false→true でパネルが実際に切り替わり、キル候補行・素材行・タイムラインクリップでも選択状態が遷移する
- Invoke: キル候補行を選ぶと `hl.kill-make-clip` が Invoke を得て、実行で新規クリップ（clip-12）がタイムラインに現れ候補行が「確認済み・出力 53.69s」に変わる。`hl.beat-align-all` で配置済みクリップの開始・終了が拍へ動く。`hl.save` で EditList が保存される
- SetValue: ステッパー `hl.kill-pre` の RangeValue が 3→4.5、LUT スライダー `hl.lut-slider.project` が 0.6→0.85 へ実際に変わる
- dogfood 手順の UIA 通し: 素材行の選択 → `hl.add-clip`（clip-13 が追加）→ キル候補の選択 → `hl.kill-make-clip` → `hl.beat-align-all` → `hl.save` までを UIA だけで通し、保存ファイルに 8 クリップが残ることを確認した
- 無効時のボタンはクリックハンドラを持たないため Invoke を出さず、有効化すると動的に Invoke が付くことも確認した

Narrator 確認は未実施（検証中にユーザーが PC を使用中だったため、音の出る支援技術の起動を見送った）。読み上げに必要な名前・役割・状態は UIA tree 上ですべて確認できている。

最終 `powershell -File tools/rust-check.ps1` は build / clippy / fmt / deslop / test すべて成功（末尾 `OK: build / clippy / fmt / deslop / test all passed`）。

## dogfood 2 追加修正（2026-11-29）

自動下書きレビュー行に source 名を追加した。4 本程度の同尺 replay を使うと、行表示が `0:34.250・frost velocity` だけではどの素材のキルか判別できず、除外や主キル差し替えを映像プレビュー頼みで判断することになった。`draft_source_label` が source path の file stem を作り、行の detail は `source・時刻・型・...` の順にする。Windows path と forward slash path、`.mp4` / `.mov`、連キル表示を単体試験で固定した。

dogfood 2 本体は `docs/highlight-dogfood-2.md`。GUI は 13 clip の自動下書きから 8 clip / 39.7 秒の Edit を作り、16:9 と 9:16 を書き出した。MCP でも 13 clip から 7 clip の draft を採用し、両形式を書き出した。

なお初回 GUI pass は音声ファイルダイアログへ replay 複数選択が入り、audio track が replay になったため破棄した。corrected pass では BGM 90.0 秒を確認してから素材を追加し、保存 JSONで audio path / 179 markers / 8 clips を確認した。preview 中にもう一度 preview を押すと停止だけになり corrected preview が開始されず採用が無効のまま残る状態も確認した。これは提案として記録した。
