# ハイライトエディタ静的監査　2026-12-18

最初に直したいのは、**途中保存した編集を再開できない問題**と、**別素材や旧版を操作できてしまう問題**。続いて下書きの確認手順、書き出した映像・音声・色の一致を優先する。末尾の表に優先度「高」の項目と確認方法をまとめた。

対象は `hl-app`、`hl-render`、`hl-analysis`、`hl-editlist`、`hl-mcp`、`hl-phase0`。行番号は監査時の作業ツリーを基準にした。コードと既存の設計・実測記録を照合し、ビルド、テスト、アプリ起動、再計測は行っていない。以下の操作例と数値例はコードから導いた確認条件で、速度改善幅は未測定。影響は発生時の大きさ、優先度は発生条件と復旧の難しさも含めて判定した。

## ドッグフードの追跡

| 記録 | 現在の実装と監査上の扱い |
|---|---|
| 初回の素材追加、BGM、候補、拍、支援技術（`docs/highlight-dogfood.md:40-54`） | `docs/highlight-dogfood-fix-results.md:11-21,45-60` に修正後の操作記録がある。素材登録と配置は別操作、BGM は 0 秒開始、候補は絞り込み・スクロール可能で、一括拍合わせと UIA も実装済み（`crates/hl-app/src/app/runtime/events.rs:64-71`、`crates/hl-app/src/app/project/dialogs.rs:199-205`、`crates/hl-app/src/app/view/panels/analysis.rs:299-309,534-581,757`）。 |
| 初回の MCP 操作（`docs/highlight-dogfood.md:64-73`） | 一括解析、ひな形、イベントからのクリップ化、拍の取り込み・整列、全体プロキシ、構造化エラーは対応済み（`docs/highlight-phase5-results.md:89-100`、`crates/hl-mcp/src/lib.rs:546,747,917,1043,1143,1890-1916`）。 |
| 2 回目の下書き、縦横出力、実行中のボタン、スクロール（`docs/highlight-dogfood-2.md:76-82,93`） | 採用候補の素材名、一覧スクロール、実行中の無効化、2 形式の別名出力、失敗分だけの再試行は実装済み（`crates/hl-app/src/app/view/panels/draft.rs:218-229,355-365`、`crates/hl-app/src/app/export/plan.rs:65-67,90-101`、`crates/hl-app/src/app/export/ops.rs:61-70`）。以下では再生成後や別プロジェクトへの切り替え後を扱う。 |
| 2 回目の MCP 操作（`docs/highlight-dogfood-2.md:79,109-111`） | 空のひな形への音声追加、出力・LUT 操作、区間用の遷移 ID 付け替え、Windows パス正規化を確認（`crates/hl-mcp/src/lib.rs:1418-1431,1534`、`crates/hl-mcp/src/tool_support.rs:743-748,889-894,981`、`crates/hl-render/src/audio.rs:165-180`）。 |

## 性能に関する判断

`hl-phase0` は GPU 経路を比較するベンチマークで、AMF 設定と GPU 列挙は既に `hl-render` から参照している（`crates/hl-phase0/src/main.rs:14-44`）。過去の MF 測定では映像エンジンが 94〜97% に達し、後の 60 秒素材でも直列 2.042 倍に対して 2 分割 1.290 倍だった（`docs/highlight-phase0-results.md:7-9`、`docs/highlight-phase4-results.md:125-137`）。別条件の直結 AMF の結果とは分けて扱い、並列数の一律引き上げは提案から外した（`docs/highlight-editor-design.md:9-14`、`docs/highlight-phase5-results.md:482-490`）。

## 編集と書き出しの操作

### 1. 素材だけで保存した編集を再び開けるようにする

- 根拠: `crates/hl-app/src/app/view/layout.rs:605-615`、`crates/hl-app/src/model/persistence.rs:59-76,156-170`、`crates/hl-editlist/src/validate.rs:351-355`、`crates/hl-mcp/src/tool_support.rs:887-894`
- 問題: 仮クリップを作らなくなったため、素材や BGM だけで保存するのは自然な操作。保存は成功し、次回の「開く」は空の動画トラックを理由に拒否する。最後のクリップを削除して保存した場合も同じ。
- 提案: hl-editlist に編集中と書き出し用の検証を設ける。編集中は正しい動画トラックが 1 本あればクリップ 0 本を許し、保存前と読込時に同じ検証を使う。MCP の英文エラー文字列による例外判定も置き換え、書き出しは従来どおり止める。
- 影響: 高
- コスト: 中
- 優先度: 高

### 2. 素材を切り替えたら前のキル選択を解除する

- 根拠: `crates/hl-app/src/app/runtime/media_ops.rs:4-9`、`crates/hl-app/src/app/analysis/ops.rs:324-329,418-431,451-459`、`crates/hl-app/src/app/view/panels/analysis.rs:151-154,463,650-657`
- 問題: 一覧は明示選択した素材を優先するよう修正済み。一方、A の候補を選んでから B に切り替えると、B の一覧に選択行がなくても「却下」が有効なまま残り、A の確認メタに書き込む。
- 提案: 候補選択を素材の実体キーと結び付け、素材切り替え時に一致しなければ解除する。確認・却下・演出の実行直前にも同じ判定を通し、選択対象の行に操作を集める。
- 影響: 高
- コスト: 小
- 優先度: 高

### 3. 素材一覧のキル数をレビュー行と揃える

- 根拠: `crates/hl-app/src/app/view/layout.rs:669-672,837-843`、`crates/hl-app/src/app/view/panels/analysis.rs:42-57,105-114,137-146`、`crates/hl-app/src/app/analysis/ops.rs:179-193,231-263`、`crates/hl-analysis/src/video.rs:655-659`
- 問題: 素材一覧の「キル」は全イベント数なので、シーン変化も加算する。解析見出しはキル系イベント数、候補一覧は同一行の集約と手動候補を反映した数になり、同じ素材でも数が揃わない。
- 提案: 共通の候補一覧から絞り込み前の総数と表示数を出す。「キル候補 7 件」「自分だけ 3 / 7 件」のように区別し、「要確認 ○ 件・採用は利用者が決めます」は「要確認 ○ 件」に縮める。
- 影響: 中
- コスト: 小
- 優先度: 中

### 4. 下書きの修正をまとめてから最終版を確認できるようにする

- 根拠: `docs/highlight-dogfood-2.md:40-44`、`docs/highlight-frost-results.md:94`、`design/mock/highlight-frost.html:609-616`、`crates/hl-app/src/app/view/panels/draft.rs:11-17,188-193,255-282,355-365`、`crates/hl-app/src/app/analysis/draft.rs:90-96,130-147`、`crates/hl-app/src/app/mod.rs:227-235,259-277`、`docs/highlight-phase5-results.md:392-395`
- 問題: 初回確認後に型を 1 回変えるだけで確認状態が消え、操作行も隠れる。行が見えるのは再生完了後なので、再生中の自動再開処理に通常の行操作から届きにくい。記録の 13 回の修正を連続して行えない。
- 提案: 初回確認後に開いた一覧の表示状態と、現版を最後まで確認した状態を分ける。修正中は一覧とスクロール位置を保ち、モックの確認チップを「変更あり・再確認」に切り替える。採用は最終版の自然終了後だけ有効にする。
- 影響: 高
- コスト: 中
- 優先度: 高

### 5. 除外した全クリップを素材名と時刻で戻せるようにする

- 根拠: `crates/hl-app/src/app/view/panels/draft.rs:288-353`、`crates/hl-app/src/app/analysis/draft.rs:149-159,240-268`、`crates/hl-app/src/app/mod.rs:293-306`、`crates/hl-editlist/src/draft.rs:155-165,788-799,909-922`
- 問題: 「戻す」は先頭 4 件のみで、全行が「除外中のクリップ」。見送り行も素材名がなく、「追加」は強制候補にするだけで、同じクラスタの除外指定が後段で再び優先される。全除外で生成が失敗した後は古い案を再度プレビューでき、操作内容と再生対象が食い違う。
- 提案: 見送り行にも素材名を付ける。除外集合から全件の復元行を作り、素材名・区間・主キルを表示する。除外中はクラスタ単位の「戻す」に統一する。生成失敗中は復元操作を残し、古い案の再生・採用を止める。5 件以上の除外と全除外の両方を確認する。
- 影響: 高
- コスト: 中
- 優先度: 中

### 6. 書き出しの確認と再試行を元の編集に固定する

- 根拠: `crates/hl-app/src/app/export/ops.rs:5-21,49-76,95-119`、`crates/hl-app/src/app/export/plan.rs:13-18`、`crates/hl-app/src/app/view/mod.rs:82-87,122-126`、`crates/hl-app/src/app/runtime/input.rs:501-519`、`crates/hl-app/src/app/project/dialogs.rs:300-330`、`crates/hl-app/src/app/project/ops.rs:12-20`
- 問題: 確認時の EditList は複製するが、実行時の基準ディレクトリはその時点のモデルから取り直す。確認中に Undo しても古い版が出力される。A の失敗後に B を開いて再試行すると、A の相対パスを B のフォルダーから解決し得る。
- 提案: ジョブに基準ディレクトリ・プロジェクト世代・編集版を保存する。編集が変われば確認内容を更新し、新規・開くで前の確認と再試行を切り離す。進行中のジョブは元の編集名と結び付け、完了通知も同じ世代に戻す。
- 影響: 高
- コスト: 中
- 優先度: 高

### 7. 未使用の素材が見つからなくても書き出せるようにする

- 根拠: `crates/hl-app/src/app/export/preflight.rs:28-32,71-93,103-106,124-125`、`crates/hl-render/src/render.rs:335-346`、`crates/hl-render/src/audio.rs:1120-1133`
- 問題: 事前確認は素材一覧の全パスを必須扱いする。下書きで使わなかった録画を別の場所に移すと、実際に映像・ゲーム音の読み込みに使う録画が揃っていても開始できない。
- 提案: 書き出し対象のクリップが参照する sourceId を集め、使用中の素材だけを必須とする。未使用分は「使用していない素材が 1 件見つかりません」と折り畳んで示す。既存出力との衝突防止は維持する。
- 影響: 中
- コスト: 小
- 優先度: 中

### 8. AV1 で使えないエンコーダーを事前に除外する

- 根拠: `crates/hl-app/src/app/view/panels/settings.rs:36-45,228-236`、`crates/hl-app/src/app/export/preflight.rs:184-211`、`crates/hl-render/src/render.rs:402-425,574-587,734-758`、`crates/hl-render/src/encoder.rs:759-763`、`docs/highlight-phase5-results.md:472-480`
- 問題: AV1 直結の復旧後も、AV1 と SW を同時に選べる。事前確認は Media Foundation が使えると表示するが、MF 側が受けるのは H.264 と HEVC のみ。AMF 初期化失敗時も非対応の MF に進み、先に音声準備まで済ませてしまう。
- 提案: 形式と実装の対応表を hl-render で共有し、AV1 では SW を無効にする。AMF が使えない場合は「AV1 を使えません。H.264 または HEVC を選択」と開始前に示す。初期化失敗時も元の AMF エラーを保持し、MCP に選べる形式を返す。
- 影響: 高
- コスト: 小
- 優先度: 中

## 解析とプレビューの性能

### 9. 解析画像の保存先を Windows で有効な名前にする

- 根拠: `crates/hl-app/src/media/media_key.rs:36-57`、`crates/hl-app/src/app/analysis/ops.rs:9-25,62-72`、`crates/hl-analysis/src/video.rs:530-542,649-651,711-725`、`crates/hl-analysis/src/cache.rs:60-81,279-293`、`crates/hl-app/src/analysis.rs:35-47`
- 問題: GUI の実体キーは縦棒区切りでドライブ名・パスも含む。これをそのまま evidence 配下に連結している。Windows では縦棒をフォルダー名に使えず、未キャッシュ時はシーンやキルの PNG 保存エラーが解析全体に伝播する。キャッシュからの再生成は同じ失敗を黙って無視する。
- 提案: 実体キーはメモリ内の照合に使い、証拠画像のフォルダー名には解析オプションを含む既存の 16 進キャッシュキーを使う。画像保存だけの失敗は警告として返し、時刻・候補・拍を利用可能にする。
- 影響: 高
- コスト: 小
- 優先度: 高

### 10. 再生中の素材一覧と下書きの再計算を減らす

- 根拠: `docs/highlight-phase2-results.md:391-408`、`crates/hl-app/src/app/view/mod.rs:19-23,99-113`、`crates/hl-app/src/app/view/layout.rs:630-651`、`crates/hl-app/src/media/media_key.rs:45-55`、`crates/hl-app/src/app/mod.rs:145-148`、`crates/hl-app/src/app/view/panels/draft.rs:10-17,208-210,313-315,355-365`
- 問題: 再描画のたびに各素材の metadata を縮小画像要求と行生成で 2 回読む。解析タブでは下書き全体を複製し、非表示時にも候補の整列と行生成を済ませる。既存記録には 60 fps 素材で画面更新が約 30 Hz の例がある。因果関係は未計測。
- 提案: 素材の実体キーは登録・更新時に取得し、描画では保持値を使う。下書きは共有参照とし、表示する行だけ生成する。4 素材・13 クリップと大量素材の両方で、再生中のファイル照会回数、描画時間の 95 パーセンタイル、実表示フレーム数を比較する。
- 影響: 高
- コスト: 中
- 優先度: 中

### 11. 解析完了を 2 秒刻みの待機から切り離す

- 根拠: `crates/hl-app/src/app/analysis/ops.rs:41-58,74-91,119-121`、`crates/hl-analysis/src/cache.rs:220-248,364-370`、`crates/hl-analysis/src/video.rs:104-119`
- 問題: 直列キューは進捗通知スレッドの sleep が終わって join できるまで完了通知を送らない。終了直前に sleep に入れば約 2 秒待つ。さらにキャッシュ命中時は証拠画像の再抽出前に進捗 100% を通知し、キャンセルも引き継がない。
- 提案: 停止通知で起こせる recv_timeout に変える。画像再生成に既存のキャンセル・進捗対応抽出を使い、完了通知の直前に 100% にする。短い音声解析 4 件を連続投入し、完了から次の開始までの空白を測る。
- 影響: 中
- コスト: 小
- 優先度: 中

### 12. 音声ミックスで毎サンプルのキー複製と全区間走査を省く

- 根拠: `crates/hl-render/src/audio.rs:786-829,855-873`、`crates/hl-editlist/src/timemap.rs:82-93,135-137,159-164,250-258`、`crates/hl-render/src/render/preview_playback.rs:1175-1183`
- 問題: ゲーム音を残す場合、全サンプルで全クリップを走査する。該当区間では速度評価と積分のたびにキーフレームを複製・整列する。48 kHz・40 秒・8 クリップなら範囲判定だけで約 1,536 万回。再生開始にも同じ処理が入る。
- 提案: 区間ごとにソート済みキー、積分の累積値、outputOffset の積分値、PCM 参照を準備する。区間の開始から終了サンプルまでだけを走査し、重なる区間は従来の順序で加算する。一定速・分割後・拍合わせ後の PCM と準備時間を比較する。
- 影響: 高
- コスト: 中
- 優先度: 中

### 13. 停止画のシークで GPU と変換処理を使い回す

- 根拠: `crates/hl-app/src/app/preview/ops.rs:32-65`、`crates/hl-render/src/render.rs:2205-2218,2237-2254,2308-2368`、`crates/hl-render/src/render/preview_playback.rs:206-244,610-624`、`crates/hl-render/src/color.rs:89`、`crates/hl-render/src/render.rs:2441-2446`、`crates/hl-phase0/src/bench.rs:862-867`、`crates/hl-phase0/src/main.rs:14-22`
- 問題: 停止画 1 枚ごとに編集を JSON 化して別スレッドで復元し、GPU、入力、合成器を作り直す。さらに FP16 を NV12 にして読み戻し、全画素を CPU で BGRA に変換する。連続したコマ送りで初期化と変換が繰り返される。停止画・診断 PNG・Phase 0 の CPU 変換は、輝度だけを伸張し、色差の 255/224 倍を省いている。
- 提案: 既存の最新要求を優先するキューは残し、専用スレッドに型付き編集と GPU 資源を保持させる。再生側の BGRA 変換を停止画用の全品質で使い、前後 1 フレームと遠距離シークの所要時間、色、LUT、遷移を照合する。診断 PNG の CPU 経路は共通の色変換係数を使い、Phase 0 の旧測定条件とは区別する。
- 影響: 高
- コスト: 大
- 優先度: 中

## 編集結果と出力の一致

### 14. 先頭トリム後も速度カーブと演出位置を保つ

- 根拠: `crates/hl-app/src/model/editing.rs:158-187,208-227`、`crates/hl-editlist/src/timemap.rs:98-132`、`docs/highlight-editlist-schema.md:21-23`
- 問題: 先頭トリムは現在の先頭速度と移動秒数の積で素材開始を求め、カーブと演出時刻を据え置く。1 秒で 1 倍から 3 倍へ直線加速する区間を 1 秒切ると、消費量は積分で 2 秒だが現在は 1 秒しか進まない。
- 提案: 短縮時は分割と同じ map_output_time、cut_to_end、演出の時刻移動を使う。延長時はドラッグ開始時の原本から再計算し、原本より前は先頭速度で補う。ドラッグの往復で映像・速度・演出が元に戻ることを確認する。
- 影響: 高
- コスト: 中
- 優先度: 高

### 15. 削除・移動・分割後に遷移の接続先を更新する

- 根拠: `crates/hl-app/src/model/editing.rs:95-124,213-231`、`crates/hl-app/src/model/undo.rs:47-67`、`crates/hl-editlist/src/validate.rs:664-710`、`crates/hl-editlist/src/draft.rs:735-739`、`crates/hl-editlist/src/style.rs:789-814`
- 問題: A から B への遷移があるとき、A を削除すると参照先が消え、A を分割すると遷移が前半と後半の間に移る。A を末尾に動かすと検証で拒否される。下書きの再生成でも元のクリップだけを消し、以前の遷移を残す。
- 提案: 編集前の隣接ペアを記録する。分割時は後半に出口を移し、削除・並べ替えで消えた接続は解除する。再生成時は元の接続を持ち込まない。残った遷移の長さを再検証し、編集と同じ Undo 単位で戻す。
- 影響: 高
- コスト: 中
- 優先度: 高

### 16. 映像・ゲーム音・拍の配置を同じフレーム境界に揃える

- 根拠: `crates/hl-editlist/src/operations.rs:132-150,165-199`、`crates/hl-app/src/model/timeline.rs:37-64`、`crates/hl-render/src/render_types.rs:219-223`、`crates/hl-render/src/audio.rs:789-810`、`crates/hl-editlist/src/style.rs:908-928`、`crates/hl-editlist/src/operations.rs:218-226`、`crates/hl-editlist/src/validate.rs:749-777`
- 問題: 映像はクリップ長と重なりを各々フレームに丸める。ゲーム音・画面上の開始位置・型の効果音は端数を含む秒を累積する。240 fps の 241 フレームを等速で 8 本並べ、60 fps にすると、9 本目の映像は 8 秒、音声側は約 8.033 秒から始まる。
- 提案: クリップ内部の連続時間は維持し、出力上の開始・終了・重なりは timeline_frame_layout から秒と音声サンプルに変換する。拍ずれ表示も出力境界を使う。丸めた両側の遷移が中央クリップを超えない検査も加える。
- 影響: 高
- コスト: 大
- 優先度: 高

### 17. 10 ビット映像の色差の振幅を設計値に戻す

- 根拠: `docs/highlight-phase1-results.md:256`、`crates/hl-render/src/color.rs:68-90,188-203`、`crates/hl-render/src/encoder.rs:68-76,293-301,318-325`、`crates/hl-render/src/blend.rs:99-106`、`docs/highlight-phase5-results.md:480`、`crates/hl-render/tests/render_hdr.rs:148-186`
- 問題: 設計では P010 の色差は中心 512、範囲 64〜960。シェーダーの Cb/Cr は ±0.5 なのに係数が 448 なので、出力は 512 ± 224、つまり 288〜736 に縮む。入力も 448 で割るため外部素材では色差が倍になる。内部往復や無彩色だけでは見逃しやすい。既存の再生テストは画面が黒一色でないことを確かめている。
- 提案: 入出力の色差スケールを全幅 896 に統一する。独立した基準色で青の Cb、赤の Cr が 960 付近、無彩色が 512 になることを確認し、外部の Main10 入力と出力を別々に測る。
- 影響: 高
- コスト: 小
- 優先度: 高

### 18. ゲーム音を消しても効果音はプレビューで鳴らす

- 根拠: `crates/hl-app/src/model/persistence.rs:17`、`crates/hl-app/src/app/playback/worker.rs:219-220,279-281`、`crates/hl-render/src/render/preview_playback.rs:1164-1170`、`crates/hl-render/src/audio.rs:884-886,1103-1114`
- 問題: 既定のゲーム音ミュートで BGM がなく効果音だけあると、再生側は音声なしと判定する。書き出し側は sfx_events があるため合成し、確認時に聞こえなかった効果音が完成品に入る。
- 提案: ゲーム音・音声トラック・効果音の有無を判定する関数を共有し、再生開始待ちと合成に使う。効果音 1 件だけの編集で再生用 PCM と書き出し用 PCM の発音位置を比較する。
- 影響: 中
- コスト: 小
- 優先度: 中

### 19. 同時に出た別のキルを個別に確認できるようにする

- 根拠: `crates/hl-app/src/app/analysis/rows.rs:109-114`、`crates/hl-analysis/src/review.rs:82-103,194-201`、`crates/hl-app/src/app/view/panels/analysis.rs:151-154,169-174`、`crates/hl-app/src/app/analysis/ops.rs:418-431`、`crates/hl-app/src/app/analysis/draft.rs:30-36`
- 問題: 時刻 10 秒の同種イベントが別の行に出るケースは集約の試験で 2 件を期待している。表示の選択判定と UIA キー、保存する確認状態、下書きの候補キーには行番号がない。片方を却下するともう一方も同じ状態を参照し得る。
- 提案: 素材・検出時刻・イベント種別・検出行から安定 ID を作り、選択、UIA、確認メタ、下書きで共有する。時刻を補正しても ID は変えない。旧メタは対応が一意のときだけ引き継ぐ。
- 影響: 高
- コスト: 中
- 優先度: 中

## クレート間の共有

### 20. 確認メタと解析キャッシュの原子的な置換処理を共有する

- 根拠: `crates/hl-analysis/src/cache.rs:115-171`、`crates/hl-analysis/src/review.rs:374-421`、`crates/hl-app/src/util/atomic_replace.rs:16-55`、`crates/cliptrim-storage/src/atomic_json.rs:177-215`
- 問題: 解析内だけでも Windows のファイル置換を二重に持ち、確認メタは一時ファイルを書いて 1 回だけ置換する。GUI は一時的な共有違反を再試行し、ClipTrim 側はディスク同期と失敗時の後始末も行う。保存対象によって一時的なロックへの耐性が違う。
- 提案: cliptrim-storage の一時ファイル作成・同期・置換・後始末をバイト列用の小さな共通関数に切り出す。JSON の表現と、他プロセスが先に解析結果を置いた場合の検査は各呼び出し側に残す。出力動画の上書き禁止処理は別に保つ。
- 影響: 中
- コスト: 中
- 優先度: 低

## MCP からの確認と採用

### 21. 部分プロキシでも元の遷移と音量の途中経過を保つ

- 根拠: `docs/highlight-phase3-results.md:456-459`、`docs/highlight-editlist-schema.md:46-48`、`crates/hl-mcp/src/tool_support.rs:693-697,738-776`、`crates/hl-render/src/render.rs:1373-1384`、`crates/hl-render/src/audio.rs:927-948`
- 問題: 遷移 ID の付け替えは直ったが、重なり時間を切り詰めて再び 0% から合成する。半分過ぎたクロスフェードから確認しても冒頭に戻る。音声トラックの開始だけを移し、ダッキングは元の出力時刻のままなので、10〜15 秒のプロキシで 12 秒の減音が 2 秒に来ない。
- 提案: 元のタイムライン上で必要区間を評価し、出力時にだけ時刻を 0 へ戻す。区間 JSON を維持する場合は遷移の元の長さと経過量、フェードの元の端、減音区間の交差と移動を保持する。全体出力の同時刻と画像・音量を比較する。
- 影響: 高
- コスト: 大
- 優先度: 中

### 22. 下書きの拍に別の曲の解析を混ぜない

- 根拠: `crates/hl-mcp/src/draft_tools.rs:196-226`、`crates/hl-mcp/src/lib.rs:1070-1094`、`crates/hl-analysis/src/beatmap.rs:19-42`
- 問題: 指定した音楽解析に一致するトラックがないと先頭トラックに代替する。曲 B の拍を曲 A の配置やトリムで変換し、再生される曲と違う拍で下書きが成立し得る。通常の拍取り込みには不一致エラーがある。
- 提案: 通常の取り込みと照合処理を共有する。一致なしは audio_track_not_found と候補 ID を返し、同じ曲を複数配置している場合は audioTrackId で対象を指定できるようにする。
- 影響: 高
- コスト: 小
- 優先度: 中

### 23. 別フォルダーの下書きでも採用時と同じ素材を参照する

- 根拠: `crates/hl-mcp/src/draft_tools.rs:182-184,314-349`、`crates/hl-mcp/src/tool_support.rs:815-825`、`crates/hl-mcp/src/lib.rs:1934-1940`、`crates/hl-editlist/src/paths.rs:36-72`
- 問題: draftPath に保存するときは plan.edit をそのまま書く。編集本体が project/edit.json、確認用が previews/draft.json なら、相対参照 media/a.mp4 の基準が変わる。同名ファイルがあると採用前と後で映像が変わる。
- 提案: 確認用に複製した編集だけに、区間プロキシと同じ rebase_editlist_paths を適用する。採用用原本とハッシュは元の基準を維持し、両方のフォルダーに同名の別素材を置いて参照先を検査する。
- 影響: 高
- コスト: 小
- 優先度: 中

### 24. プレビューの有効期限をサーバーの稼働中も守る

- 根拠: `crates/hl-mcp/src/draft_store.rs:3-16,79-99`、`crates/hl-mcp/src/draft_tools.rs:45-69,92-129,320-326,357-369`
- 問題: 保存記録には 24 時間の期限がある。メモリにある案は期限・記録の有無を調べずに返すため、同じトークンの採否が再起動の前後で変わる。全引数付きの書き込みでも照合前に記録を再保存する。
- 提案: 確認と採用の入口を分け、採用時は有効な保存記録、対象パス、元の編集と下書きのハッシュを検査する。期限切れや記録削除では再確認を促し、照合失敗時に期限を延長しない。
- 影響: 中
- コスト: 小
- 優先度: 中

### 25. 書き出しワーカー異常時にも MCP の待機を終える

- 根拠: `crates/hl-mcp/src/export_tools.rs:227-236,280-308,620-656`、`crates/hl-app/src/app/export/ops.rs:114-128`
- 問題: 通常の描画エラーは failed に更新される。ところが spawn_blocking のタスク自体が異常終了した場合はログだけが残る。外側の join 結果も捨て、wait=true は全件が終了状態になるまで 50 ms 間隔で待ち続ける。
- 提案: タスクの外側にジョブと項目番号を残し、JoinError でも当該項目を failed に更新する。異常内容と再試行可否を返し、他形式の成功結果を保持する。1 件だけ意図的に失敗させ、待機応答と状態照会の両方を確認する。
- 影響: 高
- コスト: 小
- 優先度: 中

## 優先度「高」の要約

| 番号 | 提案 | コスト | 修正後の確認条件 |
|---:|---|:---:|---|
| 1 | 素材だけで保存した編集を再び開けるようにする | 中 | 4 素材と BGM をクリップ 0 本で保存し、再読込できる |
| 2 | 素材を切り替えたら前のキル選択を解除する | 小 | A から B へ移った直後に A を却下できない |
| 4 | 下書きの修正をまとめてから最終版を確認できるようにする | 中 | 13 回の修正を続け、最終確認後だけ採用できる |
| 6 | 書き出しの確認と再試行を元の編集に固定する | 中 | 別プロジェクトの素材を再試行で参照しない |
| 9 | 解析画像の保存先を Windows で有効な名前にする | 小 | 未キャッシュ素材で候補と証拠画像が揃う |
| 14 | 先頭トリム後も速度カーブと演出位置を保つ | 中 | 加速中の先頭トリムが同位置の分割結果と一致する |
| 15 | 削除・移動・分割後に遷移の接続先を更新する | 中 | 遷移付きの 2 本を編集後も保存・再読込できる |
| 16 | 映像・ゲーム音・拍の配置を同じフレーム境界に揃える | 大 | 端数のある 8 本の後で 9 本目の映像と音が同時に始まる |
| 17 | 10 ビット映像の色差の振幅を設計値に戻す | 小 | P010 の色差が中心 512、両端 64 と 960 になる |
