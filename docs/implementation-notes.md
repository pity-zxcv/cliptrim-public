# 実装記録 — ClipTrim（無劣化クリップ編集）

最終更新: 2026-11-13 / 対象: このリポジトリの実装。設計は [design.md](design.md)・[technical-spec.md](technical-spec.md)・[ui-spec.md](ui-spec.md) を正本とする。
設計との差分・最適化の判断は [improvements.md](improvements.md) にまとめてある。

この文書は「何を実装し、何を実測で確認し、何が未達か」を設計文書から分離して記録する。
数値はすべて実測値で、推測にはその旨を書く。

## 0. 2026-11-10 第2回レビューの実施（第1優先 7 項目）

既存の実装記録に残っていた不具合を直し、実素材で通し直した。詳細は [improvements.md](improvements.md) §8。

| 項目 | 変更 |
| --- | --- |
| 音声選択の交差乗算 | `PacketSelection` が time_base の分子を落としていたのを修正（分子≠1 の time_base で音声区間が崩れていた） |
| 保存対象クリップの判定 | `ExportableClipSelector` を新設。安全境界の外・完全重複は保存計画に入らない。計画の区間は実際に保存するパケット列の端点 |
| 保存前検査の接続 | `ValidateBeforeExport` / `BlockingExportIssues` を UI の保存前に接続。保存できないクリップがあれば保存ボタンが無効化され理由が出る |
| 残骸 partial | 同じ rangeId の残骸 partial を保存開始時に片付ける（検証が恒久的に失敗するのを防ぐ） |
| receipt の順序 | 記録を rename の**前**に実行（rename と記録の間で落ちても「出力あり・receipt なし」にならない） |
| JSON の置換 | `AtomicJsonFile` をパスごとに直列化し、`File.Replace` を使う。読み取りは delete 共有を許す |
| ffmpeg の timeout | 保存 60 分・検証 30 分の上限を追加。kill 後の待ちを 5 秒で打ち切る（無限待ちは解消） |
| 検証のキャッシュ | `OutputVerifier` の元動画キャッシュを (パス, ファイル実体) で鍵づけ |
| journal | プロセス間 mutex で読み書きを直列化 |

実測（着手後）: ビルド 0 警告/0 エラー、試験 311 件すべて成功、UiHarness 29 成功。
実素材の保存は出力 153,920,865 bytes・Standard 13/13・priming=used で**着手前と同一**、実機アプリも exit=0。

## 0b. 第2優先（残件 9〜14）の実施（2026-11-11）

| 項目 | 変更 |
| --- | --- |
| 時刻表示 | `FormatClock` をミリ秒で丸めてから分解（`0:60.000` を解消）。`MediaTime` の等価比較を有理数の厳密比較へ（対称・推移律を満たす）。`TimeBase.Equals` を Int128 へ。`SafeBoundarySet` に long 端のガード、`Lcm` は正値のみ |
| 終了時の保存 | `ISessionStore.SaveNow` を追加。`MainViewModel.Dispose` と `AppHost.ShutdownAsync` で同期 flush（自動保存 500ms の取りこぼし防止） |
| priming の窓化 | 必要な区間だけ `-copyts -ss -t` で切り出し、開始 PTS を実測して区間の包含を確認してから使う（確認できなければ全体複製へフォールバック）。temps は実素材 179 秒で 3,583 KiB → **292 KiB** |
| codec config | handler 種別を子ボックスへ継承。照合を「元動画の音声トラック番号」対応へ。**子ボックスの開始位置が 8 バイトずれていたのを修正**（hvcC/esds が常に 0 バイトとして読まれていた） |
| 検証の実効化 | 映像は hvcC の実バイト、音声は esds 内の **AudioSpecificConfig** の実バイトを照合。読み出せなかった場合は不一致扱い（空 vs 空で通らない） |
| 壊れた MP4 | `Mp4SampleTableReader` のサンプル数をファイル長・確保予算で制限。`stsc` 走査を線形化 |

実測: ビルド 0 警告/0 エラー、試験 **326 件**すべて成功、UiHarness 30 成功。
実素材の保存は出力 153,920,865 bytes・13/13・1.85 秒（不変）、実機アプリ exit=0。

## 0c. 第3優先（残件 15〜18）の実施（2026-11-11）

| 項目 | 変更 |
| --- | --- |
| 検証のメモリ | `Mp4SampleTrack` を構造体配列で持ち、`SourcePacketTable` はパケット列を実体化しない。高速経路の確保量 129 B/サンプル → **45 B/サンプル** |
| 索引キャッシュ | 書き込み前にサイズを見積もり、上限超過なら保存しない。上限付きバッファで巨大な確保を避ける |
| ffmpeg のエラー | stderr の先頭と**末尾**（要約）の両方を保持し、失敗メッセージに出す |
| mpv の IPC | イベント経路の `JsonElement.Clone()` を廃止（240 Hz で割り当て 0）。コマンド経路は生 JSON テキストを返す形へ |

実測: ビルド 0 警告/0 エラー、試験 326 件すべて成功、**実素材つきの Media 試験 80 件・Integration 22 件も成功**、
UiHarness 30 成功、実機アプリ exit=0。

## 0d. レビュー指摘2件の修正（2026-11-11）

- 元動画の削除ハンドルに`GENERIC_READ | DELETE`を要求し、同じハンドルでSHA-256の再確認と削除を行えるようにした。削除の結合試験も完全な元動画指紋を設定した条件へ変更した。
- 強検証の通知に`PlanId`と`VerificationRunId`を追加。実際の検証、receipt更新、UIの各層で実行を識別し、同じ範囲・同じ保存計画を再実行した場合も古い完了を新しい出力へ流用しない。
- 再実行時は前の復号を中止し、検証処理を直列化する。強検証開始の順序も維持する。
- receiptの全件書き込み成功後にだけ`Ready`を通知する。記録の不足・対象不一致・書き込み失敗は削除不可とする。
- 通常のDesktop経路では保存側で元動画指紋を補完するため、UI計画の指紋が未計算でも保存済みreceiptの指紋を維持して検証を完了できる。

確認結果: ソリューションのビルドは警告0・エラー0。`CLIPTRIM_MEDIA_TESTS=1`で **336件成功**（Core 170 / Media 80 / Storage 54 / Integration 32）、UiHarnessは **31件成功**。

追加の回帰試験は、古い計画/同じ計画の旧実行、異なる計画ID、receipt書き込み失敗、対象不一致、指紋付き削除、元動画の内容変更、UIの再保存・再読込を扱う。削除試験の対象は専用の合成素材のコピーだけであり、実録画を削除していない。

## 0e. ダブルクリック起動版（2026-11-11）

- `tools/publish-app.ps1`でRelease / win-x64 / self-contained版を作成し、`%LOCALAPPDATA%\Programs\ClipTrim`へ配置する。
- .NET・Windows App SDK・FFmpeg・ffprobe・mpvを同梱する。通常の起動はデスクトップ/スタートメニューの`ClipTrim.lnk`から行い、SDKやビルド操作は不要。
- 本体は`ClipTrim.Desktop.exe`。EXE単独ではなく、リソース・DLL・toolsを含むフォルダー単位で扱う。
- unpackaged publishでアプリ自身の`ClipTrim.Desktop.pri`が欠落し、起動時に`0xc000027b`で終了することを実確認した。`IncludeUnpackagedResourceIndex`ターゲットでPRIをpublishへ明示追加し、公開スクリプトでも存在を確認する。
- 修正後の公開EXEを、PATHからSDK/既存メディアツールを外し、DOTNET_ROOTとCLIPTRIM_TOOLS_DIRを解除した状態で起動した。実録画の最初のフレーム、索引完成、読み込み完了、同梱mpvの起動、正常終了（exit=0）を確認した。実録画への書き込み・削除は行っていない。
- この確認は本PC上の公開版の起動試験。別PCのクリーン環境での検証や、単一EXE形式の配布を実施済みとは扱わない。

関連するSDK側の報告: [unpackaged publishのPRI欠落](https://github.com/microsoft/WindowsAppSDK/issues/6720)。本アプリでは実際の欠落と修正後の起動の両方を確認した。

## 0f. 上部ヘッダのドラッグ移動（2026-11-11）

- `AppHost.CreateView`で`MainView.AttachWindowChrome(window)`の呼び出しが抜けていたため、ヘッダからのドラッグ・最小化・最大化・閉じるが実際のウィンドウへ届いていなかった。画面の生成時に操作先を接続するよう修正した。
- ソリューションのビルドは警告0・エラー0。UiHarness 31件成功（キャプションのドラッグ・ボタン操作を含む）。実マウスの自動操作はComputer Useの接続エラーにより未実施。
- 起動中の旧版を終了せずに公開できるよう、公開スクリプトは使用中のEXEを検出した場合`versions`配下に新しい版を配置し、デスクトップ/スタートメニューのショートカットを更新する。開いている旧版は終了し、ショートカットから開き直すと新しい版になる。

## 0g. 空画面から開いた動画のプレビュー（2026-11-11）

- `PreviewRectTracker.TryUpdate`が矩形の更新と同時に`Visible=true`へ変えていた。その直後の`TrySetVisible(true)`が重複と判定され、非表示だった動画HWNDへの再表示通知が抜ける。矩形と表示状態を独立させ、初回の非表示もホストへ必ず通知するよう修正した。
- 修正前の回帰試験で失敗を確認し、修正後はUiHarness **32件成功**。空画面の反復レイアウト→同じ矩形で読み込み、リサイズと読み込みの同時発生、ホスト再接続を検証する。
- 公開EXEの`--preview-test <動画パス>`は空画面のレイアウトを待ってから動画を開き、動画HWNDの実際の可視性・矩形、GPU出力、D3D11VA、再生位置の前進を検査し、終了コードと`[preview-test]`ログを残す。実録画`2026-11-04 17-54-47.mp4`で成功（441×248、D3D11VA / gpu、PTS 0→18368、終了0）。SDK・既存ツールのPATHと環境変数を外し、同梱ツールで検証した。
- EXEとデスクトップ/スタートメニューのショートカットを更新した。Computer Useは接続エラーのため画面の目視確認は未実施。上記の可視性検査は、画面上のピクセルや重なりの検証とは区別する。

## 0h. プレビュー表示と保存安全性の監査修正（2026-11-11）

- WinUIの子HWNDの既定Z順により`XamlHost`が動画HWNDの手前に残っていた。`XamlHost < VideoHost < PreviewOverlay`を明示し、`--preview-test`で実行時の順序も検査するようにした。実録画を10秒へ移動して画面キャプチャし、映像が実際に表示されることを確認した。
- `EnsureUiThreadAsync`を、awaitの継続自体をUIへ配送するカスタムawaitableへ変更した。`CanExecuteChanged`、`Clips`、`RecentVideos`、`Timeline.Changed`もUIスレッドで発火することを回帰試験に追加した。
- 動画読み込みを直列化し、保存中は別動画を開けないようにした。部分保存の再試行後は、以前成功した出力も含む一括検証がないため、そのセッションの元動画削除を無効にした。
- 元動画削除は、全出力を読み取り共有で保持したままハッシュ・receipt照合・元動画削除まで行う。ハッシュ後の出力差し替えを防ぐ。元動画もハッシュ中は書き込みを共有しない。
- 保存トランザクションには実行中を表す別名の排他leaseを追加し、同じ範囲の同時開始が実行中partialを削除しないようにした。正式名へのrename後のjournal整理失敗は保存失敗にしない。
- 索引のBlocking判定をUI経路でも使用し、mpvの`end-file`詳細を保持するようにした。GPU名の固定、ホバー画像の動画間キャッシュ、セッション位置復元、クリップ末尾での停止、コマ送りフォールバック、240fpsシーク許容差も修正した。
- `tools/measure.ps1`は実利用の`D:\obs\Clips`や他のClipTrim/mpvプロセスへ触らないよう、計測専用データ領域・保存先と、自分が起動したアプリPIDだけを使う形に変更した。
- Releaseビルドは警告0・エラー0。Core 172件、Storage 56件、Media 80件、Integration 33件、UiHarness 35件がすべて成功した。公開EXEの`--preview-test`も終了0で、D3D11VA / gpu、再生位置の前進、`overlay > video > xaml`のZ順を確認した。

## 0i. マウス編集と削除導線（2026-11-11）

- タイムライン上部に「開始をここに」「終了をここに」「分割」「選択を再生」「選択を削除」とUndo / Redoを追加した。空き部分のドラッグで新規作成、クリップ両端のドラッグで開始・終了調整、クリップ中央のドラッグで長さを保った移動ができる。
- クリップ移動はCoreの`ClipListEditor.SetClipPosition`へ追加し、安全境界への吸着、映像終端の制限、長さ維持、履歴への記録を行う。
- 一覧カードの「このクリップを削除」を明確化し、空一覧にはマウスの使い方を表示した。
- 保存バーへ「元動画を削除」を常設した。保存・強検証後、保存後に編集範囲が変わっていなければ、編集画面からも確認画面へ進める。
- UiHarnessは**35件成功**。Coreのマウス移動試験を含め、開始・終了・移動・選択削除ボタンの経路をヘッドレスで確認した。

## 0j. カット位置の学習 準備（M0）（2026-11-12）

[docs/auto-cut-learning-plan.md](auto-cut-learning-plan.md) の M0。学習そのもの（M1〜M6）は未着手で、
**後続が載せられる土台と、学習以前に効く不具合の修正**だけを入れた。

| 項目 | 変更 |
| --- | --- |
| Core の保存ゲート | `CutRange` に由来（`ClipOrigin`）・提案ID・確認状態（`ReviewState`）を init プロパティで追加（位置引数は増やさない）。`ClipListEditor.AddSuggestedClip` / `SetReview` を追加し、境界を動かす8経路は提案クリップを未確認へ戻す。`ExportableClipSelector` が未確認を保存対象から外し、`BlockingIssues` に `SuggestionNotReviewed` を返す。UI のボタン制御を迂回しても保存計画に入らない（I2） |
| セッションの互換 | `ClipRangeSnapshot` に任意項目を追加。旧セッションJSONは手動・確認不要として読む。既定値は書き出さないので、手動クリップの保存形は従来と同一。schemaVersion は1のまま |
| 偽 receipt の除去（A3） | `ISourceRemovalService.RemoveSourceAsync` から receipts 引数を外した。receipt の正本は保存領域で、削除サービスが読み直す。receipt を引数に取る実装（`SourceRemovalService`）はインターフェースを実装しないので、`MainViewModel` の `BuildReceipts`（`FAKEVOL`/`FAKEFILE`）ごと削除できた。検証ロジックは不変 |
| 設定の原子化（A5） | `AppSettingsStore` を `AtomicJsonFile` 経由へ。失敗は握り潰さず `Log` へ1行。JSON のキー名・表記・スキーマ・破損時フォールバックは不変 |
| 自動保存のスレッド（A6） | `SessionStore.SaveAsync` のディスク書き込みをスレッドプールへ移し、呼び出し順に直列化。`SaveNow`（終了時）は同期のまま、保留中の自動保存を待ってから書く |
| 学習データの置き場所（I7） | `ClipTrimPaths` に `LearningDirectory` と配下4つ（examples / features / pending / models）を追加。`CacheManager` の整理対象外であることをテストで固定 |
| 画面のゲート | `UiRules.PendingReviewReason` と `MainViewModel.PendingReviewCount` を追加。未確認がある間は保存ボタンを無効にし、理由に「提案クリップ N 件が未確認です（N キーで確認）」を出す。押されても `StartExportAsync` が止める |

実測: ビルド 0 警告/0 エラー、試験 **455 件**すべて成功（Core 213 / Media 98 / Storage 105 / Integration 39）、
UiHarness **41 件**成功（新規1件: 未確認1件で保存不可 → 承認で保存可 → 境界変更で未確認へ戻る）。

**まだ入っていないもの**: 基礎信号の抽出と学習データの保存（M1）、学習・評価・復号（M2）、
提案の配置と確認モード・N/A キー・捨てる部分の確認（M3）、再学習と自動化レベル（M4）、録画キュー（M5）。
学習データの記録は M1 なので、**この時点でアプリを使っても学習データは貯まらない**。

## 0k. 学習の収集・学習・提案（M1〜M3a）（2026-11-13）

[docs/auto-cut-learning-plan.md](auto-cut-learning-plan.md) の M1・M2・M3a を実装した。
M2 は当初「動くが学習の質が目標に届かない」状態だった。原因を 3 つ特定して直し、
**現在は計画書 §8 の目標（合成データで CV クリップ再現率 ≥ 0.9）を満たしている**（下記）。

### 入ったもの

| マイルストーン | 内容 |
| --- | --- |
| M1 収集 | `FfmpegAudioFeatureExtractor` / `AudioFrameAnalyzer`（トラックごとに PCM 化 → 50ms 窓・ハン窓・自前 radix-2 FFT → RMS / ピーク / ゼロ交差率 / 6 帯域 / スペクトルフラックス）、`BaseSignalExtractor`（PacketIndex → SegmentGrid と映像パケット統計）、`LearningRecorder`（保存成功時に keptRanges を和集合で記録、提案との差分を IoU 0.5 で自動対応付け）、`LearningExportService` の配線、CLI `learn status / import` |
| M2 学習 | `FeatureBuilder`（98 列・録画内正規化・前後 10 秒の文脈窓・禁止特徴なし）、`PositionPrior`（層 A）、`LogisticModel`（層 B-1）、`BoostedTrees`（層 B-2）、`RangeDecoder`（Viterbi＋後処理）、`Evaluation`（録画単位 CV）、`AutomationPolicy`、`Trainer` |
| M3a 提案と確認 | `SuggestionCoordinator`（世代番号で古い提案を破棄）、`ReviewCoordinator`（プレビュー完了まで承認不可）、`DiscardReviewCoordinator`（捨てる部分の確認）、N / A キー、削除ゲートに `discardReviewDone` |

学習は fail-open（I5）、学習データは `learning/` だけに書く（I7）。保存・削除のゲートは従来どおり。

### M2 の評価（計画書 §8 の目標を満たした）

**合成データ（計画書 §8）で CV クリップ再現率 0.9 以上・境界誤差の中央値 1 セグメント以下を満たした。**
実測（録画 30 本・seed 777・120 秒）:

| 指標 | 目標（§8・§5.7） | 実測 |
| --- | --- | --- |
| CV クリップ再現率 | ≥ 0.9 | **0.915**（録画 60 本では 0.920） |
| CV クリップ適合率 | — | **0.962**（同 0.974） |
| 境界誤差の中央値 | ≤ 1 セグメント | **0.00** |
| 素朴な基準（層 A のみ）の再現率 | — | 0.000（層 B が効いている） |

到達までに直した不具合は 3 つ。いずれも「ビルドも試験も通ったまま、指標だけが伸びない」種類で、
**実際に学習を回して数値を測らないと分からなかった**。

1. **最適化が発散していた。** `LogisticModel` の素の IRLS は、特徴量が強く分離していると
   1 ステップで係数が ±上限へ飛び、**「すべて捨てる」に落ちていた**
   （`audio0_rms_z` が kept 7.5 / drop 0.2 と分離しているのに、学習後の出力が kept 0.003 / drop 0.000）。
   対角 Newton 方向＋行探索（罰則つき対数尤度が必ず増える幅だけ進む）に置き換えた。再現率 0.008 → 0.49。
2. **合成データの信号窓が正解より狭かった。** 正解は「8 秒前〜4 秒後」なのに信号は対称な ±5.5 秒で、
   正解の先頭 2.5 秒には信号が存在しなかった。原理的に当てられない区間があり、
   **境界誤差の中央値がちょうど 2 セグメント**になっていた（この一致が手掛かり）。
   信号の窓を正解と同じ非対称（`EventLeadSeconds` / `EventLagSeconds`）にそろえた。
   境界誤差 2.32 → 0.93、再現率 0.867 → 0.922。
3. **復号の最短長フィルターが実クリップを捨てていた。** 最短長にクリップ長の 5 パーセンタイルを
   そのまま使っていたため、**予測がわずかに短いだけで丸ごと捨てられた**。長さがそろった録画群では
   5 パーセンタイル = 中央値 になるので、フィルターが「クリップ 1 本ぶんの長さ」を要求していた。
   実測で再現率 0.915 → 0.366。最短長の目的は「1〜2 セグメントのノイズ除け」なので、
   中央値の 25% を上限にする `ClipShapeStatistics.MinimumLengthNoiseGuardSeconds` を用意した。

回帰は `tests/ClipTrim.Core.Tests/DecoderMinimumLengthTests.cs` で固定した
（最短長が中央値を超えないこと、および合成データで再現率 ≥ 0.9・境界誤差 ≤ 1 を満たすこと）。

陰性対照（正解をランダムに振る）は昇格しない。特徴のリークは無い。

### Lead が直した不具合（いずれも「通ってしまうが提案だけ壊れる」種類）

| 箇所 | 症状 |
| --- | --- |
| `SegmentMatrix` の層 A の列 | 確率（0〜1）を渡していた。契約は対数オッズ。学習・推論の 3 か所すべてで取り違え。共有ヘルパー `PositionPrior.ToLogOdds` に統一 |
| `RangeDecoder.SecondsPerSegment` | tick の中央値を秒として返していた。`MergeGapSeconds` が正の値ならすべての隙間が結合され、録画全体が 1 本のクリップになっていた |
| `Trainer` の指標併合 | 存在しない `EvaluationMetrics.Add` を呼んでいた。`EvaluationAccumulator` へ（中央値と秒の被覆率は録画ごとの平均では出せない） |
| `PreparedRecording` | `Trainer` の入れ子で、`Evaluation` から参照できなかった。名前空間レベルへ |
| `LogisticModel` の最適化 | 素の IRLS が発散し「全否定」に落ちていた。対角 Newton＋行探索へ。再現率 0.008 → 0.49 |
| `ModelStore` の読み込み | 入れ子の保存型にコンストラクタが 2 つあり `System.Text.Json` が選べず、**採用済みモデルを常に読めなかった**（提案が恒久的に無効）。設定可能プロパティのクラスへ。`AtomicJsonFile.Read` にオプション付きの多重定義も追加 |
| 復号の最短長 | 上記 3。予測が短いだけで実クリップを捨てていた（再現率 0.915 → 0.366） |
| `AudioFrameAnalyzerTests` | 期待値 2 件が物理的に誤り（FFT のビン幅 15.625 Hz より細かい境目は分解できない / 窓端の 0 番フレームは減衰する） |
| 削除試験 | 捨てる部分の確認（§6.4）を挟んだので、既存の保存→削除の試験を操作込みに更新 |

### 実測

クリーンビルド 0 警告 / 0 エラー、試験 **614 件**すべて成功
（Core 280 / Media 109 / Storage 155 / Integration 70）、UiHarness **41 件**成功。

### CLI（計画書 §8 の CLI 行）

`learn eval` と `learn suggest` を追加した。

| コマンド | 内容 |
| --- | --- |
| `cliptrim learn status` | 学習例・特徴・使用量 |
| `cliptrim learn import` | 既存セッションと receipt から取り込み |
| `cliptrim learn eval` | 録画単位 CV を回し、素朴な基準と候補モデルごとの指標を出す |
| `cliptrim learn suggest <動画>` | 採用中モデルで保存範囲の提案を JSON で出す |

`learn eval` のために `TrainingResult.Candidates`（候補ごとの `TrainerCandidate`）を足した。
採用した 1 本だけでなく層 A / 層 B-1 / 層 B-2 の全部の指標が返るので、
「なぜこのモデルが選ばれたか」を CLI でも学習パネルでも説明できる。

実測（合成データ 30 本を保存して実行）:

```text
学習の指標（録画単位の交差検証 30 本）
  素朴な基準（層A のみ）: 再現率 0.0% / 適合率 0.0% / F2 0.000 / 境界誤差の中央値 0
    層A（位置の癖）:      再現率 0.0% / 適合率 0.0% / F2 0.000 / 境界誤差の中央値 0
  → 層B-1（ロジスティック回帰）: 再現率 91.5% / 適合率 96.2% / F2 0.924 / 境界誤差の中央値 0
    層B-2（勾配ブースティング木）: 再現率 0.0% / 適合率 0.0% / F2 0.000 / 境界誤差の中央値 0
  採用: 層B-1（ロジスティック回帰）（CV クリップ再現率 91%）
```

実素材（`D:\obs\2026-11-04 17-54-47.mp4`）で `learn suggest` を実行すると、
69 セグメントを抽出しモデルを読み込み復号まで通ったが**提案は 0 件**だった。
合成データで学習したモデルを実素材に当てているので、これは想定どおりの結果。
**実素材で学習例を貯めてから再評価する必要がある**（下記）。

### 次の作業

1. **実素材での評価。** 実素材で保存を 8 本以上繰り返して学習例を貯め、`cliptrim learn eval` で
   指標を出す。合成データの目標は満たしたが、**実素材ではまだ測っていない**。
   `learn suggest` が提案 0 件を返す現状はその証拠（実素材のラベルで学習していない）。
2. 実素材で再現率が足りなければ、境界専用モデル（§5.4 の M6）と特徴量の追加を検討する。
3. M5（連続確認のキュー・先読み）。M6 は M2 の実素材評価の結果を見てから。

## 0l. 提案の画面（M3b）（2026-11-13）

[docs/auto-cut-learning-plan.md](auto-cut-learning-plan.md) §7.1〜§7.3 と §9 M3 の**画面側**（XAML とタイムライン描画）を実装した。
状態は M3a の担当クラスが持ち、画面はそれを描くだけ（**ViewModel には手を入れていない**）。

### 入ったもの

| 場所 | 内容 |
| --- | --- |
| タイムライン（`Timeline/TimelineModel.cs`・`TimelineScene.cs`） | **スコア帯**（高さ 8 DIP。サムネイル帯とクリップレーンの間）にセグメントごとの残す確率を濃淡で表示。**採用前の提案**はクリップレーンに破線の輪郭だけ。 |
| 同上 | **未確認の提案クリップ**は斜線＋「提案 ?」、**確認済み**は通常のクリップ＋小さな「提案」印。要素のキーはセグメント番号・クリップ ID なので、スクロールやズームで作り直さない。 |
| 確認モード（`Views/SuggestionReviewPanel.xaml`） | 「提案 2 / 3 を確認済み」、プレビューの進み具合、［承認］［もう一度再生］［却下］。全件承認で保存ボタンへフォーカス（`MainViewModel.SaveRequested`）。右パネルと狭い幅の両方に置く。 |
| 一覧カード（`Views/ClipCard.xaml`） | 状態バッジ「提案・未確認」「提案・確認済み」。行の投影（`ClipCardState`）に提案の項目が無いため、編集セッションから `MainView.SuggestionBadgeFor` で引く。 |
| 削除確認（`Views/DiscardReviewPanel.xaml`） | §6.4 の「捨てる部分の確認」。捨てる区間の帯（幅は長さに比例・サムネイルは既存の帯キャッシュ）、見逃し候補の［再生］［残さない］、未確認の理由。右パネルと狭い幅の両方に置く。 |
| 学習（`Views/LearningPanel.xaml`・ヘッダーのチップ） | ヘッダーに `LearningStatus.Summary`（「学習 12 本・提案」）のチップ。学習ページは Core の `ILearningPanelProvider`（`LearningPanelView`）から、レベル・次のレベルまでの条件文・直近 10 本の実績文・モデル・昇降格の 1 行をそのまま表示。上限レベルの選択（`IAutomationLevelStore`）、モデルを戻す・学習データを消去（`ILearningPanelProvider`／`ILearningStatusProvider`）、**この録画を学習に使わない / 学習に戻す**（`ExcludeFromTrainingAsync` / `IncludeInTrainingAsync`）も同じパネル。口が来ていない環境では ViewModel の `LearningStatus` だけで最小表示し、無ければパネル自体を出さない。 |

配色はテーマのニュートラルだけで、**提案に新しいアクセント色は足していない**（破線・斜線・「提案」ラベルで区別）。
スコア帯も濃淡のみ。タイムラインの高さは 144 → **152 DIP**（8 DIP のスコア帯を追加）。

### 実測

クリーンビルド 0 警告 / 0 エラー。UiHarness **41 件**すべて成功
（帯の差分更新「スクロールでセルを作り直さない」= 作成 0・削除 0 を維持）。
全試験 **605 件**成功（Core 275 / Media 109 / Storage 155 / Integration 66）。`tools/lint-grid.ps1` の違反 0。

### 画面の目視確認はしていない（正直な記録）

**実際の見た目は確認していない。** このセッションは画像を読めない（read_image がモデル非対応）。
アプリを起動してウィンドウ（1280×820）のスクリーンショットを `out/ui/m3b-window.png` に保存し、
例外なく描画されること（ユニーク色 2,865）までは確認したが、**配色・余白・コントラスト・斜線/破線の見え方や
フォーカスの当りは目視できていない**。しかもこの画面は「動画を開いていない空の状態」で、
スコア帯・提案バー・確認モード・捨てる部分の確認・学習ページは**表示条件を満たさないので写っていない**。
実機で `CLIPTRIM_UI_THEME=Light|Dark` を付け、学習データのある録画を開いて確認が要る。

### ViewModel に追加してほしいもの（M3b からのお願い）

| 残っているもの | 使う場所 | いまの回避 |
| --- | --- | --- |
| `ClipCardState`（または `ClipItemViewModel`）の `IsSuggested` / `IsAwaitingReview` | 一覧の提案バッジ | 画面側で `ClipsState` から引いている |
| `ILearningStatusProvider.Changed` の購読と `nameof(LearningStatus)` の通知 | ヘッダーのチップ（`LearningStatus.Summary`）の更新 | 更新契機が事実上「開いたとき」だけ（学習パネル側は `ILearningPanelProvider.Changed` で即更新する） |
| AppHost の `LearningPanel` / `AutomationLevels` の配線（`UiServices` には口がある） | 学習パネルの全項目 | 未配線なので、今は ViewModel の `LearningStatus` による最小表示 |
| `MainViewModel` の `SourceSha256`（いま開いている録画の SHA-256） | 「この録画を学習に使わない」の対象 | 画面から `ISessionStateTarget.CurrentSourceIdentity` を引いている（索引完成前は null でボタンは出さない）。VM に `SourceSha256` が出れば 1 行で置き換えられる |
| レベル 1 到達時の「1 回だけ」の通知（`LearningPanelView.Notice`） | 通知帯 | パネル内に 1 行だけ出す（通知帯の 1 回案内は VM 側の状態が要る） |

**解決済み**: M4 が学習パネルの型を Core（`ClipTrim.Core.Learning`）へ移し、`UiServices.LearningPanel` /
`UiServices.AutomationLevels` ができたので、パネルは `LearningPanelView`（条件文・直近 10 本の実績文つき）を
Core から直接受け取れるようになった。**しきい値の直書きはしていない**（設定で変わるため）。

## 0m. 学習エンジンの監査修正（2026-11-13）

学習まわりの「ビルドも試験も通るが、提案が静かに壊れている」箇所を監査して直した（ブランチ `wp/learn`）。

### 直したもの（原因つき）

1. **提案で UI が固まる**: `LearningSuggestionService.SuggestAsync` が音声デコード（ffmpeg）を
   `GetAwaiter().GetResult()` で同期待ちし、`Task.FromResult` で返していた。UI スレッドから呼ばれるので、
   モデルがある状態で録画を開くたびに数秒止まった。`Task.Run` ＋ 実際の `await` に変更し、
   呼び出しスレッドは塞がない。診断ログ（`List`）もスレッドプールから書かれるので排他と上限（200 行）を付けた。
2. **時間切れが「提案なし」になる**: サービスが `OperationCanceledException` を握りつぶして null を返していた。
   取り消されたら投げ直す（それ以外の失敗は従来どおり null＋ログ＝fail-open）ので、コーディネーターが
   「計算できなかった」を出す（§6.5）。待ち時間は固定 10 秒をやめ、**録画長 × 0.15 を 15〜60 秒に収める**
   （`SuggestionCoordinator.BudgetFor`。音声デコードが録画長に比例するため）。
   時間切れでも抽出は共有キャッシュ上で続き、次回・保存時に再利用される。
3. **二重抽出と保存前の特徴消失**: 提案用の抽出結果は捨てられ、保存後に記録側がもう一度デコードしていた。
   収集中（モデルなし）は保存するまで何も抽出せず、保存直後に元動画を消すと 10 秒の待ちで間に合わず
   特徴なし（学習不可）になり得た。`LearningSignalCache`（新規。提案と記録で 1 本を共有）を足し、
   **録画を開いた直後（収集中を含む）に抽出を先回りで始める**（`ILearningWarmUp`、コーディネーターが
   `is` で確認して呼ぶ。ViewModel・UiHarness の Fake は無変更）。保存時は完成済みの結果をそのまま
   `features/` へ書く。保存されない録画のためにディスクへは書かない（保持はメモリのみ・最大 3 本。I7 は
   `features/` の外へ出さないことで維持）。キーは SHA-256 ではなくパス・サイズ・更新時刻
   （開いた直後は SHA が未計算のため）。抽出は 1 本ずつ直列。ffmpeg の OS 優先度までは下げていない。
4. **層 B-2（ブースティング木）が再現率 0%**: 原因は 5 つ重なっていた。
   (a) 早期打ち切りの判定が `inf - inf = NaN` で常に偽になり 15 本で止まる、
   (b) 損失の符号誤り、
   (c) 2 本目以降の木の子ノード番号に先頭位置を足しておらず全部が 1 本目の木を指す、
   (d) 閾値がビン番号のまま保存され、予測時に標準化値と比べていた、
   (e) 保存した木は葉の子（-1）を不正と見なして読み戻せない（`FromParts` が常に null）。
   合成データ（24 本・90 秒・seed 777）の CV クリップ再現率: 層 B-2 **0% → 87.8%**（F2 0.888・適合率 93.5%）、
   同条件のロジスティック回帰は 75.5%。層 B-2 が採用されるようになったので、
   保存 → 読み戻し → 提案の経路も試験で固定した（`LearningServingPathTests`）。
5. **提案が学習時と違う特徴で採点されていた（学習と提案の食い違い）**: 提案側の抽出器だけが
   `extractAudio: false` で、音声フレーム特徴（RMS・帯域・スペクトルフラックス）が空のまま採点していた。
   学習は音声特徴つきなので、本番では音声列が全部 0 扱いになり、精度が静かに落ちる。記録側と同じ抽出器を共有して解消。

### 試験
- Core: BoostedTreesRegressionTests 4 件（上記 4 の各原因で旧コードは 4 件とも失敗）。
- Integration: LearningAsyncSuggestionTests 7 件（呼び出しスレッドを塞がない・時間切れはキャンセル・失敗は null・
  ウォームアップの再利用で抽出 1 回・保存前削除でも特徴が残る・キャッシュ上限・失敗の再試行）、
  LearningServingPathTests 1 件。
- UiHarness: 時間切れは Failed／提案 0 件は None／収集中はウォームアップのみ／待ち時間が録画長に比例。

最終検証（`ci.sh all` 実測・exit 0）: ビルド 0 警告、Core **284** / Media **109** / Storage **155** / Integration **78** 成功・失敗 0、UiHarness 全 PASS、lint 違反 0。

### 残した課題
- ~~`LearningRecorder.RefineOutcomeShifts` は全ての結果に対して「最初の提案」の端点ずれを使っており、
  複数の保存でずれの統計が不正確になり得る。2 回目以降の保存（特徴が既にある）では呼ばれない。~~
  → 0o で修正（提案ごとの対応付け＋全コミットへ埋め直し）。

## 0o. 提案〜継続学習の配線監査（2026-11-13・続）

試験済み経路は通るが、本番配線に「静かに壊れる」系の穴が残っていた。原因つきで直した。

1. **提案との差分が本番で一切記録されていない（致命的）**: `LearningRecorder.NoteSuggestion`
   は実装済みだったが `ILearningRecorder` に宣言がなく、`MainViewModel` も呼んでいなかった。
   結果として accepted/edited/rejected・見逃し数が記録されず `RecentOutcomeSummary` が常に空 →
   **自動化レベル 3（連続確認）へは永遠に昇格できない**。`ILearningRecorder.NoteSuggestion` を追加し、
   提案の到着後に ViewModel が控える（`NoteLatestSuggestion`。失敗しても止めない＝I5）。
   なお、控えのキーは SHA-256 ではなく実体キー（パス・サイズ・更新時刻）— 提案時点では SHA が
   未確定のことが多く、SHA 鍵では控え自体が捨てられていた（挿入と照合の鍵不一致という既存の潜れ）。
2. **複数提案でずれ統計が壊れる**: `RefineOutcomeShifts` が全 outcome に「先頭の提案」のずれを記録。
   `Ranges[i] ↔ Outcomes[i]` の対応（BuildCommit の不変条件）に合わせて各自の提案 range を使う。
   また、ずれの埋め直しを「最初の抽出時」だけでなく特徴が分かる時点の**全コミット**へ拡張
   （2 回目以降の保存でもずれが記録される）。
3. **編集済みが「無修正」に誤計上**: `AutomationPolicy.SummarizeRecentOutcomes` の edited 判定が
   ずれ量依存で、ずれ未記録（上記 2 由来）の編集を unchanged に数えていた。`Result == Edited` で判定。
4. **再生飛躍判定の誤判定**: `ReviewCoordinator` の飛び越し検出が `15360` 直打ち（素材固有 time_base）。
   time_base=1/15360 以外の素材で「飛ばした」の誤中断が起きた。`VideoTimeBase.FromSeconds(1.0)` で動的に。
5. **捨て部分のグリッドずれ**: `DiscardReviewCoordinator` が `DurationSeconds` 由来の端点で
   `SegmentGrid` を構築し、提案の `SegmentScores`（索引の Video 範囲基準）と添字がずれて
   見逃し候補の位置が誤った。`IDiscardReviewTarget.VideoStartPts/VideoEndPts` を追加し索引基準に統一。
   併せて「残す範囲」から未確認提案を外していた点（コメントと矛盾）を、コメントどおり残す側へ含めるよう修正。

試験: Integration 新規 3 件（SHA 未確定の控え・複数提案のずれ対応・2 回目保存のずれ埋め直し）。
旧コードでは 3 件とも失敗。最終: ビルド 0 警告・Integration 81/81 成功。

## 0n. UX 改善（2026-11-13）

[docs/auto-cut-learning-plan.md](auto-cut-learning-plan.md) §7.6 と 0l の「ViewModel に追加してほしいもの」を実装した（ブランチ wp/ux）。

| 項目 | 内容 |
| --- | --- |
| J / K / L | L=順方向（重ねて 1→2→4→8×）、K=停止して 1×、J=再生中は一段遅く（1× なら停止）・停止中は 5 秒戻る。逆再生は mpv で滑らかにできないので 5 秒シークで代用（ui-spec §5）。速度の選択肢を 4×/8× まで拡張し、同じ選択ボックスに表示。提案のプレビュー中は J/L で速度を変えない |
| T と［末尾 N 秒を残す］ | 終端から N 秒（15/30/60/90、既定 30、settings.json の `KeepLastSeconds` に記憶・キー無しは既定）以上を、開始を安全境界へ床寄せしてクリップ化。`ClipListEditor.AddClip` 経由で Undo・重複拒否が効く（ui-spec §4.6） |
| カードのバッジ | `ClipCardState` / `ClipItemViewModel` に `IsSuggested`・`IsAwaitingReview`・`SuggestionBadgeText`。`MainView.SuggestionBadgeFor` と ClipCard のコードビハインドの探索を削除 |
| 学習チップの更新 | `ILearningStatusProvider.Changed` を購読し、UI スレッドで `LearningStatus` ほかを通知。破棄・差し替えで購読解除 |
| `SourceSha256` | VM に追加し、学習パネルの対象をこれに切り替え（`ISessionStateTarget` 経由の引きは廃止）。索引の識別情報の SHA が空のあいだは null（従来と同じ） |
| レベル 1 の案内 | 「提案」に初めて届いたとき通知帯で 1 回だけ。`LevelOneNoticeShown` を settings.json に記憶（設定が無い環境でも同一起動では 1 回） |
| 確認モード | 承認後に次の未確認の提案を対象にし、利用者が完了後に操作していなければプレビューを自動開始。却下後も次を対象にする。N → A → … → Ctrl+Enter がキーボードだけで通る |

設定は `IAppSettingsStore` に既定実装つきで追加（実装しない環境・古い settings.json でも動く）。

### 判断が要るもの

- 提案のプレビュー中の J / L は無効にした（速度を上げると確認の意味が薄れるため）。K と Space は効く。
- 「末尾 N 秒」のボタンは右パネルにだけ置いた（1120 DIP 未満の狭い幅では T キーのみ）。
- 完了後の自動プレビューは、完了後にシーク（VM の `SeekAsync` 経由）か再生を始めたら止める。

### 実測

ビルド 0 警告 / 0 エラー。UiHarness **46 件**（41 → +5: シャトル・末尾 N 秒・確認モードのキーボード通し・完了後の操作・学習状態と案内。キー表とヘルプの試験も拡張）、
Core 280 / Media 109 / Storage **156**（+1: 設定の既定値・往復・範囲外）/ Integration 70 すべて成功。lint 違反 0。
**画面の目視確認はしていない**（新しいボタン・バッジの見た目は実機で要確認）。

## 1. 実装した構成

| プロジェクト | 内容 | 実測 |
| --- | --- | --- |
| `ClipTrim.Core` | 有理数時刻、安全境界、範囲編集（ui-spec §4.1/§4.3/§4.5）、ExportPlanBuilder、容量見積もり、保存名、検証レポート | 単体試験 150 件成功 |
| `ClipTrim.Media` | ffprobe 解析、パケット索引（CSV/並行取得/ディスクキャッシュ）、適格性判定、mpv JSON IPC、サムネイル（一括生成）、波形、録画フォルダー | 試験 77 件成功（実素材試験は `CLIPTRIM_MEDIA_TESTS=1`） |
| `ClipTrim.Media/Export` | FFmpeg CLI による保存（AAC priming 経路）、出力検証（payload 照合・時刻・境界復号・全復号）、強検証 | 試験 22 件（Integration）成功 |
| `ClipTrim.Storage` | 保存トランザクション、receipt、セッション、容量、キャッシュ、元動画削除、ログ回転、残骸検出、読み取り保持 | 試験 47 件成功 |
| `ClipTrim.Cli` | probe / index / export / verify のヘッドレス実行 | 実素材・合成素材で実測済み |
| `ClipTrim.WinUI` | 1 画面 UI（XAML + ViewModel）、キーボード、状態機械、最近使った動画、出力の再生 | ヘッドレス検証 26 項目成功 |
| `ClipTrim.Desktop` | Win32 ホスト + WinUI XAML Island + 動画用 HWND + mpv 起動 + 合成ルート + 起動時後片付け | 実機で保存まで通し確認済み |

ソリューションは `ClipTrim.slnx`（11 プロジェクト）。`dotnet build ClipTrim.slnx` は 0 警告 / 0 エラー。

## 2. 実行環境（実測）

| 項目 | 値 |
| --- | --- |
| OS | Windows 11 Pro 10.0.26300 x64 |
| .NET SDK | 10.0.403（リポジトリ内 `.dotnet/` にローカル導入。システムには未導入） |
| FFmpeg / ffprobe | 8.1.1-full_build-www.gyan.dev |
| mpv | 0.42.0（`C:\Program Files\MPV Player\mpv.exe`） |
| Windows App SDK | 1.8.260921001（NuGet、`dotnet build` でビルド可能） |
| 実素材 | `D:\obs\Replay 2026-11-07 15-13-25.mp4` 2,378,388,311 bytes / SHA-256 `157dc7e1…ffe5c9b6ffe3` |

## 3. 性能（実測の要約）

詳細と前後比較の条件は [improvements.md](improvements.md) §7 を参照。

| 対象 | 実測 |
| --- | --- |
| probe（解析のみ / ディスクキャッシュ） | 166 ms / 1.1 ms |
| 索引（コールド / 2 回目以降） | 425〜615 ms / 16〜130 ms |
| サムネイル 172 枚（一括 / キャッシュ） | 1,310 ms / 504 ms |
| 開く→最初のフレーム（アプリ） | 267〜412 ms |
| 開く→索引完成（アプリ・キャッシュ利用） | 371〜529 ms |
| 保存 + Standard 検証（11.5 秒クリップ・154 MB） | 1.9 秒（プロセス内計測）/ 3.2 秒（CLI の壁時計） |
| 保存後の Strong 検証（全復号を含む） | 7.6〜9.1 秒 |
| UI 入力（タイムライン操作・ホバー） | 描画データ生成 p95 0.27 ms・ホバーヒット 0.12 ms |
| 再生位置の UI 更新 | 60 Hz に間引き（通知 240 回/秒） |

再測定は `tools\measure.ps1`（ビルド・全テスト・CLI・アプリの数値を一括出力）。

## 4. P0-A（WinUI ＋ 再生）の実測

実機で成立した HWND ツリー（実行中アプリから列挙）:

```text
ClipTrim.MainWindow                                 1280x820
├─ ClipTrim.XamlHost (WS_CHILD)
│   └─ Microsoft.UI.Content.DesktopChildSiteBridge   ← WinUI 3 の描画
├─ ClipTrim.VideoHost (WS_CHILD)                     ← プレビュー矩形に追従
│   └─ class='mpv'（mpv が --wid で作成。同一矩形）
└─ ClipTrim.PreviewOverlay (WS_CHILD, layered alpha=1) ← 動画領域の入力受け皿
```

mpv を埋め込んで実素材を再生したときの JSON IPC 実測:

| 項目 | 実測値 |
| --- | --- |
| hwdec-current | `d3d11va`（RX 9070 XT） |
| video-params.pixelformat / hw-pixelformat | `d3d11` / `nv12` |
| 解像度 / fps | 2560x1440 / container-fps 240・estimated-vf-fps 240 |
| frame-drop-count（3 秒再生） | 0 |
| 位置 | time-pos が前進（8.79 秒） |

- XAML の描画と、別 HWND の mpv 描画が同時に見えることをピクセルサンプリングで確認した。
- 入力: 動画領域のクリック/ホイールはオーバーレイが受け、フォーカスを XAML へ戻す。
- 子プロセス: 自プロセスを Job Object（KILL_ON_JOB_CLOSE）へ入れ、親終了時に mpv を取り残さない。
- 落とし穴（実測）: オーバーレイは `WS_EX_LAYERED` + `SetLayeredWindowAttributes(alpha=1)` が
  正しく適用されないと映像を覆う。適用されない場合は映像が隠れるため、実装では設定を必須にしている。
- 障害からの復旧: `IPlaybackRecovery`（Core）を mpv 実装が満たし、`RestartAsync` /
  `RestartWithoutHardwareDecodeAsync`（GPU→CPU）を UI の通知帯から呼べる。

## 5. P0-B（無劣化保存）の実測

### 5.1 音声の直前 access unit（technical-spec §7-2）を含む経路

保存経路は「音声のみの MP4 を 1 度作る → 映像=元動画・音声=その MP4 の 2 入力で stream copy」。
MP4 の seek は映像キーフレーム索引で解決されるため、元動画から音声だけを先行シークすると余計な
パケットが入るが、音声のみの MP4 に切り出せば sample 単位で位置を合わせられる。

| 項目 | 実測値 |
| --- | --- |
| 出力 | 153,920,865 bytes（priming なし経路 +392 bytes） |
| 映像 | 2750 パケット（元 ordinal 2250..4999）size/SHA-256 全一致・PTS = 元 − 144000・不一致 0 |
| 音声 | 物理 539 パケット（ordinal 438..976）。提示は先行分を除く。size/SHA-256 全一致 |
| AAC | 先頭 PTS=−1488 / skip_samples=1488（priming 1024 + 先行 464）。提示原点 0、末尾追加 448 tick |
| 設定 | hev1/mp4a、2560x1440 yuv420p bt709 tv sar=1:1、48kHz/2ch、**hvcC 実バイト一致（119 bytes）・AAC AudioSpecificConfig 実バイト一致（5 bytes）** |
| 境界 | 先頭キーフレーム・先頭単独復号 0 エラー・終端 176000 tick（Sout を含まない） |
| 検証 | Standard 13/13・Strong 14/14（全復号 0 エラー・2750 フレーム） |
| 所要 | 保存 + Standard 1.9 秒（priming 経路の増分は実測 +約 130 ms） |

priming を物理保持しない経路（出力 153,920,473 bytes・物理 538 パケット・先頭 PTS=−464）も
同じ検証器で合格する。計画が priming を要求して出力に無い場合は**不合格**（テストで固定）。

フォールバック（保存は失敗させない）: 音声の事前抽出に失敗 / 2 入力の保存が検証で不合格 /
元動画の編集情報が提示内容を変える（ffmpeg 生成の一般 MP4 など）→ 単一入力経路へ戻し、
その事実を `ExportClipResult.AudioPrimingMode`（used / fallback-single-input / not-requested）に残す。

### 5.2 アプリ経由（Desktop 実行、`--autotest`）

| 段階 | 実測 |
| --- | --- |
| 読み込み → 最初のフレーム | 267〜412 ms |
| 読み込み → 索引完成 | 371〜529 ms（索引キャッシュヒット時） |
| I/O でクリップ作成 | 11.5 秒 / 見積 158MB / 保存ボタン「1件を保存」 |
| 保存前の元動画指紋 | `157dc7e1…ffe5c9b6ffe3`（開いた直後に低優先度で先読み。保存時の待ち 0 ms） |
| 保存 + Standard 検証 | 1.94 秒・出力 153,920,865 bytes・13 チェック合格・priming=used |
| コミット | partial → 正式名 rename、receipt 保存（source パス付き） |
| 保存後の強検証 | 7.6 秒で完了・receipt を Strong へ更新→「準備完了」 |
| 保存結果の再生 | 出力ファイルを実際に開いて再生し、終了・「編集に戻る」で元動画と位置へ復帰 |

## 6. 試験

| プロジェクト | 件数 | 実行方法 |
| --- | --- | --- |
| `ClipTrim.Core.Tests` | 172 | `dotnet test` |
| `ClipTrim.Media.Tests` | 98 | `dotnet test`（実素材は `CLIPTRIM_MEDIA_TESTS=1`） |
| `ClipTrim.Storage.Tests` | 75 | `dotnet test` |
| `ClipTrim.IntegrationTests` | 33 | `CLIPTRIM_MEDIA_TESTS=1 dotnet test` |
| `ClipTrim.WinUI.UiHarness` | 40 | `dotnet run --project src/ClipTrim.WinUI/UiHarness` |

- Core は実素材の数値（time_base 1/15360、1 フレーム 64 tick、境界間隔 16000 tick、
  希望 10.20–20.10 秒 → 144000–320000 tick / 2750 フレーム / 音声 439..976 + priming 438）を合成索引で固定。
  加えて time_base の分子が 1 でない場合（1001/30000）の音声選択と、
  保存対象クリップの判定（安全境界の外・完全重複・未完成）を固定。
- Media は JSON / CSV 単一 / CSV 4 分割並行の索引が全パケットで一致すること、ディスクキャッシュの往復・破損、
  サムネイル一括（172 枚 ≤6 秒・実 PTS 一致）、波形の旧実装一致、IPlaybackRecovery を固定。
- Export は moov サンプル表経路と ffprobe 経路の一致、改変検出（4 点を 32KB 反転）、
  priming の有無の両経路、元動画削除の通しと負のケース（Standard のみ・出力改変・出力削除・ハードリンク）を固定。
- Storage は receipt の一時ファイル→flush→置換、残骸 partial の掃除、JSON の置換と読み取りの直列化、
  記録が rename より前に残ること（`CommitAsync(persistRecord)`）を固定。

## 7. 確定した内部契約

1. 境界: `Sin = max{k in K | k <= Rin}`、`Sout = min{k in K ∪ {videoEOF} | k >= Rout}`。映像は `Sin <= PTS < Sout`。
   比較は交差乗算で**分子も含める**（`audioPts × audioTB.Num × videoTB.Den` ⟷ `videoPts × videoTB.Num × audioTB.Den`）。
   保存計画は安全境界の外・完全重複を含まない（`ExportableClipSelector`）。計画の区間は実際に保存する
   パケット列の端点（`VideoSelection.FirstPts` / `LastEndPts`）で、宣言値と一致する。
2. 出力時刻: 全トラック共通で `元の PTS - Sin`。トラックごとに 0 へ詰めない。
3. 出力 timescale: 映像と音声の time_base の LCM（本素材 1/384000）。
4. 音声: 区間と重なる完全な access unit に加え、直前 access unit を物理保持する（`ExportPlanOptions.IncludeAudioPriming`
   既定 true）。保持できない素材では単一入力経路へ戻し、経路を `ExportClipResult.AudioPrimingMode` に残す。
   どちらの経路も計画と出力が食い違えば検証で不合格になる。
5. 元ファイル指紋: `SourceIdentity.Sha256` は開いた直後は空。`SameContentAs` は両方計算済みのときだけ true。
   保存前に確定する（Desktop は開いた直後に低優先度で先読みし、サイズ・更新時刻の不変を確認して使う）。
6. 保存: 一意な `.cliptrim-partial.mp4` へ直書き → Standard 検証 → `FlushFileBuffers` → **receipt を記録** →
   上書きなし rename。記録が rename より先なので、途中でプロセスが落ちても「出力あり・receipt なし」にならない。
   同じ rangeId の残骸 partial は保存開始時に片付ける（検証が恒久的に失敗するのを防ぐ）。
7. 元動画の削除: Strong 検証済みの receipt がある場合だけ可能。UI が組み立てた receipt は使わず、
   保存領域の receipt を読み直してから削除する。編集中は元動画を `FileAccess.Read` + `FileShare.Read` で保持し、
   他プロセスからの書き換え・削除を防ぐ（削除の直前に解放する）。
8. 索引: 内容が同一（volume + fileId + size + mtime + ツール同一性）と確認できた場合だけディスクキャッシュを使う。
   取得は CSV の 4 分割並行を既定とし、併合の検査が 1 つでも崩れたら単一パスへ戻す。
9. 検証の高速経路（moov サンプル表）: サンプル表は構造体配列で持ち、パケット列は実体化しない
   （45 B/サンプル。8 時間 240fps でも 310 MB 程度）。壊れた表で巨大な配列を作らないよう
   サンプル数をファイル長と確保予算で制限する。

## 8. 見た目（UI デザイン）

WinUI の標準テーマ（ThemeResource）を正本に、余白の多いカード型レイアウトへ刷新した。トークンは
`src/ClipTrim.WinUI/Themes/ClipTrimTheme.xaml` に集約し、画面側はトークンだけを参照する。
さらに [unslop](https://github.com/heydamir/unslop)（Damir Sokolovsky, CC BY 4.0）の監査手法で 9 パスを適用した
（記録は [unslop-audit.md](unslop-audit.md)）。方向は「静か・厳密・速い」「暗い編集卓」「映像だけが色を持つ」。

| 項目 | 内容 |
| --- | --- |
| 背景 | XAML Island ホストの `DesktopWindowXamlSource.SystemBackdrop = MicaBackdrop(MicaKind.BaseAlt)`。XAML ルートは透明。未対応環境（`MicaController.IsSupported()=false`）ではルート直下の不透明フォールバック層を表示 |
| カード | 角丸 16、面のランプ色（ダーク #19191B / ライト #FFFFFF）+ 1px のハーフライン（文字色 8%）。**ダークは影なし**（面の段差で奥行き）、ライトのみ 1 層 2px の薄い影 |
| 角丸・余白 | 4px グリッドのみ。カード 16 / 内側 8（= 外側 − 余白）/ コントロール 8 / キーキャップ・バッジ 4–6。外周 16・カード間 12・カード内 16,12・行間 4/8/12 |
| 文字 | 12（メタ）/13（副次）/14（本文）/16（見出し）。ウェイト 400/500。数値は Consolas＋右揃え（m:ss.mmm / 2.38 GB / #1234） |
| ボタン | 通常・プライマリ（アクセント）・ゴースト・アイコン・小。ホバーは面の色変化のみ（140ms・拡大しない）・押下 0.98・無効 0.4 |
| アクセント | システムアクセントを **3 種類だけ**（プライマリボタン・再生位置・選択中クリップ）。選択は面の段差＋ハーフライン＋番号でも示し、色だけに頼らない |
| タイトルバー | **ネイティブのキャプションを廃止**。`AppWindowTitleBar.ExtendsContentIntoTitleBar=true` + `PreferredHeightOption=Collapsed` でキャプション帯の高さを 0 にし、ヘッダをウィンドウ最上部へ。右端に自前の最小化/最大化・元に戻す/閉じる（46×32、角丸6、閉じるはホバー #C42B1C）。ヘッダ空白のドラッグで移動（スナップ有効）、ダブルタップで最大化切替。リサイズ枠と角丸・影はプラットフォーム（DWM）が担当 |
| 詳細 | ショートカットはキーキャップ（角丸4・高さ20・行28）。ヘルプはキーキャップ 2 列。「対象」はキーキャップ風のモノ表記。 |
| 検証用 | `CLIPTRIM_UI_THEME=Light|Dark` でテーマを固定できる。`tools/lint-grid.ps1` が 4px グリッド・角丸・文字サイズ・禁則文言を機械検査する（**違反 0**） |

実測（実機、DPI 100%）:

| 項目 | 実測 |
| --- | --- |
| Mica 適用 | 起動ログ `backdrop: MicaBackdrop(BaseAlt) applied`（両テーマで確認） |
| ルート余白の Mica グラデーション | ダーク: 12 色・輝度 15〜32（幅 17） / ライト: 18 色・輝度 194〜232（幅 38） |
| 本文コントラスト比 | ダーク 6.58:1 / ライト 7.65:1（≥4.5:1） |
| プレビュー | カード内側の井戸に 428x241（16:9）で配置。mpv の HWND が同じ矩形（実測） |
| レイアウト | 960×640: 通常 422 / 一覧あり 572 / 通知+一覧 626 DIP（≤640）。820: プレビュー行 398 DIP |
| 回帰 | UiHarness 28 項目すべて成功（60Hz 間引き・差分描画・ホバー経路は不変）、全テスト 324 件成功 |
| スクリーンショット | `out/ui/chrome-dark.png` / `out/ui/chrome-light.png` / `out/ui/header-right-zoom.png`（`tools\inspect-ui.ps1` で再取得可能） |
| ネイティブ帯の除去 | WindowRect − ClientRect = 16×8 px（縦 8px は上下 4px ずつのリサイズ枠のみ。旧キャプション帯は約 31px） |
| キャプションボタン | ヘッダ右端に 3 つのグリフクラスタを検出（中心 x=1127 / 1175 / 1223、間隔 48 = 46px + 2px） |

## 9. 保存先の選択と記憶

| 項目 | 実装 |
| --- | --- |
| 既定の保存先 | 元動画と同じフォルダーの Clips（ui-spec §6） |
| 選択 | 保存バーの「変更」→ OS のフォルダー選択。**Win32 の IFileOpenDialog（FOS_PICKFOLDERS）** を使う |
| 記憶 | %LOCALAPPDATA%\ClipTrim\settings.json の LastOutputDirectory（端末内のみ・外部送信なし） |
| 起動時の決定 | 記憶したフォルダーが実在すればそれ、無ければ既定へフォールバック |
| 選択後 | 空き容量・書込可否を再評価し、通知帯に「保存先を変更しました」。書けない場合は理由を出す（勝手に戻さない） |
| 開く | 「フォルダーを開く」でエクスプローラー。保存結果の「フォルダーで表示」も同じ経路 |

実測した経緯と注意:

- WinRT の FolderPicker はこの XAML Island ホストで**ダイアログが表示されず、呼び出しも完了しない**
  （--pick-folder-test で、ウィンドウが作られず await が返らないことを確認）。
- クラシック COM に置き換えた結果、#32770 の「保存先のフォルダーを選択」ダイアログが表示され、
  キャンセルで null が返ることを実測。
- 実機の通し: settings.json に保存先を書いて起動 → 保存結果がそのフォルダーに出る（D:\obs\ClipsCustom）。
  実在しないフォルダーを記憶していた場合は既定の D:\obs\Clips に保存される。
- 保存先の変更に伴い、XAML トークン（CT.*）は **アプリケーション Resources に登録**する方式へ変更した。
  ClipCard のように単独で InitializeComponent するコントロールは親の Resources を見ないため、
  旧来の MainView へのマージだけでは ClipCard 生成時に XamlParseException になった（実測・修正済み）。

## 10. 既知の制約・未達

1. priming 経路は音声のみの MP4 を一時作成する。**必要な区間だけを `-copyts -ss -t` で切り出す**ようにした
   （実測: 179 秒の録画で temps 3,583 KiB → **292 KiB**。1 時間録画なら約 75 MB → 約 1 MB）。
   切り出したファイルの開始 PTS を実測して必要な区間を含むことを確認してから使い、確認できなければ
   従来どおり全体の複製へ戻る（保存は失敗させない）。成功・失敗・キャンセルで必ず削除し、
   1 日より古い残骸は次回保存前に片づける。
2. 切れ目の聴感確認（AAC の立ち上がり）は未実施。実機再生での確認項目として残している。
3. `CodecConfigHash` は ffprobe から hvcC/esds の実バイトが取れないため代用値（codec_tag + profile +
   level + extradata_size）。実際の extradata バイトは出力検証側で MP4 から読んで比較している
   （映像=hvcC、音声=esds 内の AudioSpecificConfig）。
4. 検証の高速経路（moov サンプル表）は「編集情報が no-op の MP4」だけに使う。疑わしい場合は ffprobe 経路へ戻す
   （fail-closed）。一般の ffmpeg 生成 MP4 は遅い経路になる。
5. サムネイル帯は**実画像を敷いている**（安全境界のキーフレーム。一覧カード・ホバーと共有のキャッシュ）。
   画像が届くまでは面色のまま。帯のセルは差分で使い回すので、スクロール・ズームで作り直さない
   （UiHarness「帯のサムネイル: セルを作り直さない」が固定）。
6. UI の見た目の最終調整（DPI 125/150/200%、混在 DPI、960×640 の詰まり）は数値検証のみで、
   実ウィンドウでの目視は未実施（Mica の見え方はデスクトップの壁紙にも依存する）。
   見た目の確認は `tools\inspect-ui.ps1` とスクリーンショット（out/ui/*.png）で行う。
7. 元動画の削除操作そのものは実素材では実行していない（実素材を失わないため）。強検証完了と削除可否までを実測し、
   削除は合成素材のコピーで試験している。
8. mpv のバージョン表示だけが `mpv=none` になることがある（起動・再生は成功する）。
9. 索引の更なる高速化は ffprobe が 2.38 GB を読む費用が下限（CSV 単一で 650〜700 ms）。これ以上は
   moov を自前解析する別方式が必要で、無劣化契約への影響が大きいため今回は見送った。

## 11. 再現手順

```powershell
# ビルド
$env:DOTNET_ROOT = (Resolve-Path .\.dotnet).Path
$env:PATH = "$env:DOTNET_ROOT;$env:PATH"
.\.dotnet\dotnet.exe build ClipTrim.slnx

# 実測（ビルド・全テスト・CLI・アプリの数値を一括出力）
.\tools\measure.ps1

# アプリ（既定: 空画面）
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop

# アプリで指定の動画を開く
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --open "<動画パス>"

# 実装の結合確認（解析 → 索引 → mpv 埋め込み再生 → シーク）
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --selftest "<動画パス>"

# 画面を動かして保存 → 強検証 → 出力の再生まで通す自動確認
.\.dotnet\dotnet.exe run --project src\ClipTrim.Desktop -- --open "<動画パス>" --autotest

# CLI
.\.dotnet\dotnet.exe run --project src\ClipTrim.Cli -- probe "<動画パス>" --no-sha256
.\.dotnet\dotnet.exe run --project src\ClipTrim.Cli -- export --source "<動画パス>" --out "<出力先>" --range 10.20-20.10

# 配布物（固定バージョンの FFmpeg/mpv・.NET・Windows App SDK を同梱した x64 zip）
.\tools\fetch-media-tools.ps1   # 固定版を third_party\media-tools へ取得（SHA-256 検証済み）
.\tools\publish-app.ps1 -InstallDirectory out\dist\ClipTrim -NoShortcuts `
    -ZipPath out\dist\ClipTrim-win-x64.zip

# 配布物の最小環境検証（PATH を絞り DOTNET_ROOT を外して実行する例）
$env:PATH = 'C:\Windows\System32;C:\Windows;C:\Windows\System32\WindowsPowerShell\v1.0'
Remove-Item Env:\DOTNET_ROOT, Env:\CLIPTRIM_TOOLS_DIR -ErrorAction SilentlyContinue
.\out\dist\ClipTrim\cliptrim.exe probe "<動画パス>" --no-sha256
.\out\dist\ClipTrim\ClipTrim.Desktop.exe --selftest "<動画パス>"
```

## 12. 次の段階

- P3: ~~障害試験の拡充（容量不足、長い日本語パス、強制終了、外付け切断）~~ → §0s で実施済み。
  残る未実施は人の耳・実機が要る 2 件のみ: 削除操作の実機確認（実素材）、
  AAC 切れ目の聴感確認。
- P4: ~~固定バージョンの FFmpeg/mpv を同梱した x64 配布物~~ 実施済み（0t）。
  残: 真のクリーン環境（別 PC・VM）での起動確認。
- UI: DPI 実機での目視調整、提案の表示（スコア帯・提案バー・確認モード・捨てる部分の確認）の目視確認。

## 6b. コードレビュー（2026-11-11）の対応

[docs/code-review-2026-11-11.md](code-review-2026-11-11.md) の未修正 3 項目を実装した。

| 項目 | 対応 | 実測 |
| --- | --- | --- |
| P1: journal の安全な更新 | 参照用（寛容）と更新用（厳格）の読み込みを分離。更新は mutex 取得時のみ。取得不可・破損・読めない場合は空リスト上書きを中止し `ExportJournalUnavailableException`（IOException 派生・Reason）を返す。BeginAsync は partial と active lease を残さず失敗。Remove/Prune の書き戻しは best-effort。ResidualOutputScanner は「残骸なし」と「記録が読めない」を区別 | Storage **75**（+13）。mutex 保持・破損 JSON・読取不能・構造不正・残留なし・解放後成功を固定 |
| P2: mpv の要求期限 | 1 要求 = 1 期限（リンク CTS + CancelAfter）。書き込みロック取得・パイプ書き込み・flush・応答待ちを同じ期限で待ち、期限切れは段階付き `MediaToolException`。呼び出し側キャンセルは区別。期限切れメッセージの引数は 200 文字上限 | Media **89**（+9）。応答しない/詰まる偽サーバーで期限+余裕内に復帰、2 本目、キャンセル、文言を固定 |
| P3: MainViewModel 分割（第 1 段） | セッション保存・復元を `EditingSessionCoordinator`（284 行）へ抽出。UI スレッド復帰・切替時キャンセル・flush 順・内容同一時のみ復元・保存失敗で操作を止めない、を契約として明記。公開 API と XAML バインディングは不変 | UiHarness **36**（+1）。MainViewModel 3,579 → 3,560 行 |

最終検証（2026-11-11・Lead 実測）: ビルド 0 警告 0 エラー、lint-grid 違反 0、
テスト **405 件成功 / 失敗 0**（Core 172 / Media 89 / Storage 75 / Integration 33 / UiHarness 36。
Media・Integration は `CLIPTRIM_MEDIA_TESTS=1` で実素材経路も実行）。
実アプリ: 開く→最初のフレーム 452 ms、索引 1,303 ms。--autotest で保存 2,057 ms → Standard 13 項目合格
（priming=used・153,920,865 bytes）→ 強検証 8,501 ms → 出力の再生 → 編集に戻る、まで成功。

残る段階的な分割候補: 保存結果の再生、サムネイル取得。
## 6c. コードレビュー残課題の対応（2026-11-11 続き）

前回の対応で残った 3 点を実装した。

| 項目 | 対応 | 実測 |
| --- | --- | --- |
| A: IPC 接続が壊れたときの自動再接続 | `MpvIpcClient` が「接続使用不可」を判定（書き込み段階の期限切れ・書き込みエラー・読み取りループ終了）。使用不可になった時点で待機中の要求を全失敗させ、以降は書き込みを試みず即失敗。`MpvPlaybackController` は共通送信ヘルパーで使用不可を検知すると `RestartAsync` → 元のコマンドを 1 回だけ再試行。10 秒に 1 回・連続 2 回までに制限し、超えたら Failed + 理由を通知。応答待ちの期限切れでは再接続しない（mpv が重い処理中の可能性） | 実 mpv を強制終了 → **118〜123 ms** で別 PID に復帰し位置 9.375 秒へ戻る（State は Paused）。クールダウン内の再切断は 1 ms で失敗通知。偽パイプで即失敗 0 ms も確認 |
| B: 書き込みロック待ち段階の到達試験と実測 | 要求ごとの期限シーム（internal）を追加。1 本目（1 MiB・期限 3 秒）が write lock を保持している間に、2 本目（期限 200 ms）が「書き込みロック待ち」段階で期限切れになることを固定 | 2 本目は **202 ms** で段階付き期限切れ。実 mpv の get_property 往復 100 回は p50 **0.035〜0.044 ms** / p95 **0.174〜0.222 ms** / 失敗 0（期限追加の通常経路コストは観測されず） |
| C: MainViewModel の残り 2 責務 | 保存結果の再生を `OutputPlaybackCoordinator`（202 行）、サムネイル取得を `ThumbnailCoordinator`（368 行）へ抽出。UI スレッド適用・切替キャンセル・古い世代の破棄・出力消失時の削除停止を契約として明記 | 公開 API・XAML バインディング不変。MainViewModel **3,559 → 3,350 行**。UiHarness **38 件**（36 + 2） |

### mpv IPC の要求期限と段階（Media）

- 要求 1 件の全体（書き込みロック取得・パイプ書き込み・flush・応答待ち）に単一の期限（既定 2 秒）を適用する。
- 期限切れは段階名付きで報告する: 書き込みロック待ち / パイプ書き込み / 応答待ち。
- 書き込み段階の期限切れ、書き込みエラー、読み取りループの終了では接続を「使用不可」とし、待機中の要求を
  すべて失敗させたうえで、次の IPC 操作で接続を作り直して 1 回だけ再試行する。
- 応答待ちの期限切れでは接続を使用不可にしない（mpv が重い処理中の可能性があり、作り直すと再生位置と読み込み状態を失うため）。
  書き込みロック待ちの期限切れも同様に扱う。
- 自動再接続は 10 秒に 1 回まで・連続 2 回まで。超えた場合は Failed と理由を通知し、利用者の明示的な再起動に委ねる。
- 「書き込みロック待ち」段階は防御的経路であり、実 mpv では再現できない（共有の期限では保持側が先に諦めてロックを解放するため）。
- 実測（2026-11-11 / mpv v0.42.0-3-g902818753）: get_property 往復 100 回で p50 0.04 ms / p95 0.2 ms / max 43.5 ms（外れ値 1 件）。
  mpv 強制終了からの自動再接続は 118〜123 ms で別 PID に切り替わり、位置 9.375 秒へ復帰した。

最終検証（2026-11-11・Lead 実測）: ビルド 0 警告 0 エラー、lint-grid 違反 0、
テスト **414 件成功 / 失敗 0**（Core 172 / Media 96 / Storage 75 / Integration 33 / UiHarness 38。
Media・Integration は `CLIPTRIM_MEDIA_TESTS=1` で実素材・実 mpv 経路も実行）。
実アプリ: 開く→最初のフレーム 665 ms、索引 766 ms。--autotest で保存 2,444 ms → Standard 13 項目合格
（priming=used・153,920,865 bytes）→ 強検証 10.7 秒 → 出力の再生 → 編集に戻る、まで成功。
## 6d. 残り候補の対応（2026-11-11 さらに続き）

前回残した 4 つの候補を実装した。

| 候補 | 対応 | 実測 |
| --- | --- | --- |
| IPC 再接続の軽量経路 | 復旧順序を「軽量（クライアント再接続）→ 重量（プロセス再起動）」に変更。軽量は mpv をそのまま使いつつ IPC クライアントを同じパイプへ接続し直し、observe_property の再登録と pause/time-pos の読み直しだけを行う（**シークしない**）。失敗時のみ RestartAsync へフォールバック | 軽量復旧 **11.5〜12.7 ms**（旧 122〜159 ms）、PID 不変、位置 9.375 秒のまま。プロセス Kill 時は従来どおり ProcessRestart（122〜159 ms）。診断値 LastRecoveryKind |
| 実 mpv での書き込み詰まり再現 | テストから NtSuspendProcess / NtResumeProcess（PROCESS_SUSPEND_RESUME、管理者権限不要）で mpv の全スレッドを一時停止し、1 MiB のコマンドを送る | **601 ms で「段階: パイプ書き込み」の期限切れ**（RequestTimeout 600 ms）→ 直後のコマンドは 0 ms で即失敗 → 再開後の軽量復旧 2〜40 ms で位置復帰 |
| 再接続上限時の UI 文言と導線 | 起動時の失敗と再生中の停止で見出しを分け、再生中は「再生を続けられませんでした」＋理由（LastFailureMessage）＋次にやることを通知。同じ失敗の重複抑止、復旧中は CPU/再試行を無効化、成功で通知を消す。理由の取得口として UiServices.PlaybackFailureMessage（任意）を追加し Desktop から配線 | UiHarness 追加テストで (a) 理由付き通知 (b) 2 ボタン各 1 回 (c) 復旧で通知が消える (d) 重複なし を実測 |
| タイムライン帯の実画像 | 帯セルに安全境界 PTS を持たせ、ThumbnailCoordinator のキャッシュ（ホバーと共有・上限 96）から Image を敷く。可視範囲をまとめて要求（バッチ優先）、スクロール/ズームで世代を進めて古い応答を破棄、セル要素は差分適用で作り直さない | 実アプリの帯領域で 222 色（従来の面色セルより描画が増えた）。ハーネスで画像割当・上限解放・スクロールで再生成しない・古い世代破棄を固定 |

補足:
- 実アプリ --autotest を 2 回実行したところ、1 回目だけ AAC priming が fallback-single-input になり（単一入力でも 13 項目合格・保存は成功）、
  2 回目は priming=used（153,920,865 bytes）だった。フォールバックは設計どおりの安全動作だが理由を追えなかったため、
  保存進捗メッセージ（フォールバック理由を含む）を desktop.log に残すようにした。
- 通知帯の NotificationCoordinator への切り出しは未実施（次回候補）。

最終検証（2026-11-11・Lead 実測）: ビルド 0 警告 0 エラー、lint-grid 違反 0、
テスト **418 件成功 / 失敗 0**（Core 172 / Media **98** / Storage 75 / Integration 33 / UiHarness **40**。
Media・Integration は CLIPTRIM_MEDIA_TESTS=1 で実素材・実 mpv 経路も実行）。
実アプリ: 開く→最初のフレーム 383 ms、索引 514 ms。--autotest で保存 → Standard 13 項目合格
（priming=used・153,920,865 bytes）→ 強検証 8.5 秒 → 出力の再生 → 編集に戻る、まで成功。

## 0p. M5: 録画キュー・直列保存・先回り計算（2026-11-14）

docs/auto-cut-learning-plan.md §10 M5 を実装した（録画キュー・保存の直列バックグラウンド実行・先回り計算）。

### 入ったもの

| 場所 | 内容 |
| --- | --- |
| `Services/ExportCoordinator.cs` | 保存を 1 本ずつ直列に実行する係。ジョブは録画（パス）ごとに計画・実行結果・強検証の実行 ID を控える。全成功した保存の強検証はジョブの一部としてここで開始する（画面が別の録画へ移っていても削除ゲートの材料が揃う）。再試行の保存は `deletionBlocked` で安全側に倒す。`Cancel` は録画を開き直したあとも効く |
| `Services/PrefetchCoordinator.cs` | 自動化レベル 3（連続確認）で、開いていない録画の索引 → 基礎信号のウォームアップ（`ILearningWarmUp`）→ 提案を 1 本ずつ直列に先回り計算。対応可否の判定は開く側と同じ `IValidatedPacketIndexer.BuildValidatedAsync` に揃え、未対応の理由も控える。対象がアクティブになった・レベルが下がったらその本を取りやめる。失敗しても開く・編集・保存を止めない（I5） |
| `ViewModels/RecordingQueue.cs` | 録画キューの ViewModel。同じフォルダーの録画一覧をファイル名・補足・状態（未処理/録画中/計算中/提案あり/編集中/保存中/保存済み/削除済み/要確認）つきで出す |
| `MainViewModel` | 保存中でも別の録画へ移れる（`UiRules.CanSwitchRecording`・`CanOpenVideo`・`OpenAsync` の閉塞を解除）。移っても保存は coordinator が続け、戻った録画では `RestoreExportJobIfAny` が保存済み画面・検証追跡を復元する。先回り済みの索引は `TryTake` で 1 回だけ引き渡して索引を作り直さない。先回り済みの提案は `SuggestionCoordinator.ApplyPrefetched` で通常の採用・自動配置の流れへ乗せる。進捗は `planId` 照合で古い計画の分を捨てる。元動画の削除でキュー・先回りの控えも消す |
| `Views/MainView.xaml` | 左に録画キューの列を追加（トグル開閉、1120 DIP 未満では右パネルと同じく畳む）。ヘッダーにキューの開閉ボタン |

### 作業中に見つけて直したもの

- **直列チェーンの停止（致命的に近い）**: `RunAfter` の `await previous` が try の外にあり、前のジョブが
  失敗・キャンセルすると以後の保存が全部起きなくなっていた。前の成否に関わらず次を実行するよう修正。
- **契約の変化に追従**: M5 で保存ジョブが録画をまたいで残るため、戻った録画では同じ計画・同じ実行 ID の
  強検証完了は「古い通知」ではなく正規の通知として扱う（別計画・別実行 ID は引き続き破棄）。
  UiHarness の `TestStaleStrongVerification`・`TestOpenBlockedDuringExport` を新契約へ更新
  （後者は「保存中に別の動画を開ける・裏で完了する・戻ると結果を復元する」検証へ）。

### 試験

- ビルド 0 警告 / 0 エラー。
- UiHarness **47 件**（46 → +1: M5 のキュー同期・直列保存・先回り引き渡し・レベル未満は対象外）。
- 単体試験は Core 284 / Media 109 / Storage 156 / Integration 81 を確認
  （Media の mpv タイムアウト試験と Integration の強検証削除試験は並列実行時に 1 回ずつ落ちたが、
  単独再実行では両方とも成功 — タイミング依存のフレークで今回の変更とは無関係）。
- UiHarness の性能測定「再生位置の間引き」は Windows のタイマー量子（約 15.6ms）が 16.67ms の
  間引き境界にまたがるため上限を 80 → 100 回へ根拠つきで緩和（本番の mpv 4.17ms 間隔では 60Hz に収まる。
  間引き自体は <50% の構造検証で担保）。
- **実機の目視確認**: `D:\obs\Replay 2026-06-22 22-33-07.mp4`（245 件の録画がある実フォルダー）で起動確認。
  キュー列が左に描画され「245 件（残り 245 件）」の要約と各行の状態チップが出る。
  開いた録画は「編集中」、他は「未処理」。プレビュー・波形・帯サムネイル・学習チップ
  （収集中・「あと 5 本で提案を始めます」）も正常。狭い幅での畳みは未確認（要 1120 DIP 未満の検証）。

### 残っているもの（M5 続き・次の作業）

- **実素材での評価**（0j と同じ。学習例が実素材で 0 件のため `learn eval` の指標を出せない）。
- 狭い幅（1120 DIP 未満）でのキューの畳み・保存中に次の録画を「開く」動線の実機検証
  （UiHarness では Fake 経路で確認済み）。

## 0q 学習の記録対象外ボタン（2026-03-22）

### 0q.1 要求と判断

- 無関係な録画（練習用・別用途のクリップ）の編集が学習に混ざるのを防ぐボタンを追加。
- 学習パネルに「この録画を学習に使わない」は既にあったが、保存済みの学習例の
  `ExcludedFromTraining` を立てるだけで、**保存前（学習例がまだ無い段階）には効かなかった**。
  要求は「これから保存する編集を記録させない」ことなので、記録自体を止める口を別に設けた。

### 0q.2 変更

- `LearningExampleStore.IsSourceExcluded/SetSourceExcluded` — 除外の記憶を
  `learning/exclusions.json` に残す。キーは録画の実体キー（パス・サイズ・更新時刻。
  `LearningSignalCache.KeyOf` と同じ。SHA-256 は保存時点で未確定なので使えない）。`ForgetAll` でも消す。
- `ILearningRecorder.SetTrainingExcluded/IsTrainingExcluded`（LearningRecorder 実装）—
  除外の記憶を立てる・戻す。既存の学習例があれば `ExcludedFromTraining` も合わせる
  （学習パネルの除外/戻すと同じ扱いになる）。
- `LearningRecorder.RecordCommitAsync` — 対象外の録画は学習例を作らない
  （`EnsureFeaturesPersistedAsync` も抜ける）。失敗しても保存は止めない（I5）。
- `MainViewModel.ToggleLearningExcludedCommand` + `IsLearningExcluded` — 右パネル
  （録画名・末尾N秒の下）にボタン「この録画は学習に使わない / 学習に使う」と
  「学習の対象外です」表示。開き直すたびに記憶から復元する。
- LearningPanel の旧「この録画を学習に使わない」行（ExcludeRow）は**除去**。
  新ボタンの完全な下位互換（既存例のフラグしか立てられず保存前には効かない）で、
  似た文言で挙動が違う口が 2 つある状態は copy/UX の重複と判断。`SourceSha` DP と
  `MainViewModel.SourceSha256` も併せて撤去。`ILearningPanelProvider` の
  Exclude/Include API は残す（テスト・将来の口から使える）。

### 0q.3 回帰試験

- `LearningRecorderTests`: 対象外は保存しても学習例を作らない・記録係を作り直しても残る・
  戻すと記録する・既存の例にもフラグが付く・全消去で消える（5 件追加。Integration 86 全成功）。

## 0r. 実素材で提案が 0 件になる不具合（2026-11-22）

### 0r.1 症状

合成データで学習したモデルを実素材（`D:\obs` の OBS 録画）に当てると、セグメント確率が
全域でほぼ 0 になり、**提案が 0 件**だった（層 B-1 で再現。§0k 時点の層 B-2 は壊れていた
ため、提案 0 件は層 B-1 側の問題として残っていた）。

### 0r.2 原因（実測で裏付け）

録画ごとの信号の水準差がモデル側の標準化で桁外れの z 値になっていた。

- **生の信号列**（計画書 §5.1 は「信号系は録画内で正規化」とあるが、比・率系が漏れていた）:
  `video_key_ratio`（実素材 0.03〜0.9 / 合成 ≈0.02）がモデル側 z = **52〜274**、
  `audio0_packet_log` z ≈ -7、`audio0_band_low` z ≈ +8。合成で学習した基準・尺度では
  実素材が学習分布から大きく外れ、ロジットが深く負へ飛んで確率が全域で潰れた。
- **文脈の窓の列**（0k の時点で正規化済みだったが値域が違う）: 裾の重い比信号は
  録画内正規化しても「どれだけ突出するか」の分布が素材間でずれ、学習側の窓特徴の
  尺度が極端に小さい列では実素材の値がモデル側 z ≈ **-20** に達した。

しきい値・最短長・時間基準は正常だった（確率自体が 0 に潰れていたため後段に届かない）。

### 0r.3 修正

- `FeatureBuilder`: 信号系の**すべて**を録画内正規化へ。`video_key_ratio`・`video_max_ratio`・
  `silence_rate`・`band_low/high`・音声パケットレート（log）を頑健 z 値（`RobustScale`）に変換し、
  列名を `*_z` 系に変更（`video_key_z`・`video_max_z`・`audio0_silence_z`・
  `audio0_band_low_z`・`audio0_band_high_z`・`audio0_packet_z`）。`video_rate`・`audio0_rms` は
  z に加えて録画内順位列（`*_rank`）も併記する。
- 文脈の窓に入れる 6 信号はすべて**録画内順位（0〜1）**へ変更
  （`video_rate_rank`・`video_max_rank`・`audio0_rms_rank`・`audio0_peak_rank`・
  `audio0_flux_rank`・`audio0_band_low_rank`）。順位は分布の形に依らず
  「録画内で上位何%か」を表すので、素材をまたいだ比較が安定する。
  z と順位のハイブリッド（比率系だけ順位）は試したが、生レート z の列が残ると実素材で
  再び 0 件になったため採用しなかった。
- `BaseSignals.FeatureSchemaVersion` 1 → 2。列の意味が変わったので、旧特徴量で学習した
  モデルは読み込み時に無効になる（fail-open。従来どおり提案が出ないだけで編集は止まらない）。
- `RangeDecoder`: `KeepWeight`（w_keep）の掛け先を「残す」側から「捨てる」側へ修正。
  従来は `emissionKeep = -log(p) * w_keep` で、w_keep を上げるほど迷う区間を強く捨てる
  ＝計画書 §5.4「取りこぼしより取り過ぎに倒す」と**逆方向**だった。
  `emissionDiscard = -log(1-p) * w_keep` に直した。

### 0r.4 実測

- 修正前（層 B-1・合成 30 本で学習 → 実素材の小さい録画）: セグメント確率 ≈0（全 69 区間）、
  提案 0 件。
- 修正後（同条件）: **3 件の範囲**が復号される（録画内の音声ピーク位置と整合）。
- 合成データの目標値は維持: 層 B-2（採用モデル）の CV クリップ再現率 **0.963**
  （30 本・seed 777。修正前 0.962 と同等〜微増）。層 B-1 単独は 0.915 → 0.878 に低下するが、
  採用モデルが目標を上回るため許容と判断。
- `cliptrim learn eval`（実素材 20 例・`learn import` 1 件 + 信号ピーク規則ラベル 19 件、
  録画単位 CV）: 採用 層B-1、**再現率 0.222 / 適合率 0.184 / F2 0.213 /
  境界誤差の中央値 4 セグメント**（実クリップ 72・予測 87）。層 B-2 は
  `MinimumExamples = 20` に対し CV の各折が 19 本で学習するため全折スキップ
  （fail-open で recordings=0。評価に載せるには 21 例以上が必要）。
- `learn suggest`（実素材で学習したモデルを未学習の録画へ）: **5 件の提案**が出ることを
  端から端まで確認（一時ディレクトリの学習データに学習 → 保存したモデルで提案）。
- 注意: 実素材のラベルは音声ピーク規則で作った代理ラベル（各録画 3〜10 件に上限）で、
  ユーザー保存の正解ではない。再現率・適合率は「規則との一致度」であり、実運用の精度は
  実保存ラベルが貯まってから改めて測る。

### 0r.5 M6（境界専用モデル）の判断

境界誤差の中央値 4 セグメント（≈7.6 秒）は 1 セグメント超だが、**実装は見送った**。
規則ラベルの境界自体が「ピークの -8 秒 / +4 秒」という任意の引き窓で、誤差 4 セグメントは
この引き窓とほぼ同じ大きさ＝モデルが山の位置は当てているが任意の開始位置を
再現できていないだけ、という解釈が自然。境界の正解が曖昧なラベルで境界専用モデルを
学習・評価しても改善の証明ができない。実保存ラベルが貯まり、かつ誤差中央値が
1 セグメント超で残ることを確認してから要否を再判断する。

### 0r.6 回帰試験

`tests/ClipTrim.Core.Tests/CrossRecordingFeatureTests.cs`（3 件）:

- 水準だけ違う同じ形の録画は信号系の特徴量が一致する（生の比なら一致しないので修正前は失敗）。
- 合成で学習した層 B-1 が「実素材のような水準」の録画でも提案を出す（修正前は確率が
  しきい値に届かず 0 件で失敗）。
- 復号の w_keep が「捨てる」側のコストに掛かること（修正前は逆で、この確率帯を捨てて失敗）。

いずれも修正前コード（stash で退避して実行）で失敗することを確認済み。

### 0r.7 検証

- `.\.dotnet\dotnet.exe build ClipTrim.slnx` — 0 警告 0 エラー
- Core 287 / Storage 156 / Media 109 / Integration 86 — 全成功
- UiHarness — 48 PASS / 0 失敗
- `tools\lint-grid.ps1` — 違反 0
- 実素材は読み取り専用で使用（削除・上書きなし）。学習データ・診断コードは
  `out/temp-learn`・`out/learn-diag`（gitignore 済み）に隔離。

## 0s 障害試験の拡充（2026-11-15）

### 0s.1 追加した試験

全部で **37 件**（合成素材と一時コピーのみ。実素材は一切触れない）。

**Storage `FailureRecoveryTests`（20 件）**

- 容量不足（注入した `DiskFullStream` で書き込み途中・フラッシュ時を再現）:
  既存の原子的 JSON を壊さない・一時ファイルを残さない・新規ファイルを作らない。
  セッション保存・レシート保存・学習例保存・特徴量 `.f32`・partial 作成の各経路で
  失敗として返り、ジャーナルも残骸も残さない。
- 強制終了の残骸: 置換前に落ちた `.tmp` が読み込みを妨げず次の保存も動く・
  セッション/レシート/学習の各領域で一時ファイル残骸が一覧に出ない。
- 破損耐性: 破損したレシートは無いものとして扱う（ファイルは残す）・
  破損した除外設定は空として扱い次の書き込みで復旧する。
- 切断相当: 消えたセッション領域・学習領域は一覧が空を返し次の保存で作り直される・
  出力先がファイルになっていると保存開始は失敗し残骸を残さない・
  保存途中で partial が消えても commit は失敗し Abort で後始末できる。
- 長い日本語パス（全角・空白・絵文字、260 文字超）: 原子的保存と読み込み・
  セッションとレシートの往復・学習データの往復・partial から正式名への保存。

**Media `LongPathAndMissingInputTests`（4 件）**

- 長い日本語パス（🎬・🎞️・全角・空白、260 文字超）で実体識別 + probe + パケット索引。
- 消えた入力は probe・索引が入力エラー、実体識別は `TryRead`=null・`Read`=入力エラー。

**Integration `ExportFailureRecoveryTests`（13 件）**

- 出力先が塞がっている / Begin で容量不足 / Commit で容量不足 →
  失敗として返り、成功出力も残骸も残らない。
- レシート記録後・リネーム前の失敗 → 実行は失敗、元動画は削除不可のまま。
- 書き込み先・入力が途中で消える / 計画後に元が差し替わる → 全クリップ失敗。
- partial + ジャーナル残骸から再起動 → 残骸を掃除して保存できる。
- 長い日本語パス出力先で 保存 → 強検証 → レシート → 元保持。
- 削除の fail-closed: 強検証失敗・元差し替え・元消失のいずれでも削除を拒否。

### 0s.2 追加した注入口（最小限）

- `AtomicJsonFile.TempFileStreamFactory`（internal）+
  `OpenTempFileForWrite` / `FlushToDisk`。実ファイルでは従来どおり
  `CreateNew` + 排他 + `Flush(flushToDisk: true)`。試験では容量不足を起こす
  `Stream` を差し込む。
- `FeatureStore` の `.f32` 一時ファイル、`ExportTransactionFactory` の
  partial ファイルも同じ口経由にした（容量不足を全経路で再現できる）。

### 0s.3 見つけた不具合と原因・修正

| 不具合 | 原因 | 修正 |
| --- | --- | --- |
| 破損したレシートを `TryLoadAsync` が例外にしてしまう | `JsonException`/`IOException`/`UnauthorizedAccessException` を捕まえていなかった | 読めない・壊れたレシートは `null`（無いもの）として返し、ファイルは消さない。削除判定は fail-closed に倒れる |
| 絵文字「🎞️」を含むディレクトリ名で ffprobe の JSON が parse 不能 | ffmpeg 系はパイプへ **UTF-8** で書くが、`ProcessRunner` は規定のコードページ（日本語 Windows では CP932）で読んでいた。UTF-8 の末尾バイトが CP932 の先行バイト範囲（0x81–0x9F）に入る文字（🎞 の `9E`、VS16 の `8F`、一部の漢字）の直後に `\\`（JSON エスケープ済み区切り）が来ると、先頭の `\` が先行バイトの下位バイトとして飲み込まれ `\.` — 不正なエスケープ — になる | `ProcessRunner.CreateStartInfo` に `StandardOutputEncoding`/`StandardErrorEncoding` = UTF-8 を指定。バイナリ読み（サムネイルの rawvideo）は `BaseStream` 経由なので無影響。mpv IPC は最初から UTF-8 で無関係 |

### 0s.4 実測

- ビルド **0 警告 0 エラー**。
- テスト **672 件成功 / 失敗 0**（Core 284 / Media 113 / Storage 176 / Integration 99）。
- UiHarness **48 成功 / 0 失敗**。lint-grid **違反 0**。
- 長い日本語パスは 434 文字のパスで 保存 → 強検証 → レシート → 元保持 まで通過。
- 🎞️ 入りディレクトリで ffprobe JSON が読めることを probe・索引・検証の全経路で固定。

未実施のまま残すもの: **AAC 切れ目の聴感確認**（人の耳が要る）と
**実素材での削除の実機確認**（実機・実素材が要る）は本節でも対象外。

## 0t. 固定バージョン同梱の x64 配布物（P4、2026-11-22）

§12 P4。固定バージョンの FFmpeg/mpv を同梱した自己完結 x64 配布物を作る仕組みを整えた。

### 0t.1 固定バージョンと取得

| ツール | バージョン | アーカイブ | SHA-256 |
| --- | --- | --- | --- |
| FFmpeg（ffmpeg/ffprobe） | 8.1.1-essentials_build（gyan.dev 64bit static） | `https://github.com/GyanD/codexffmpeg/releases/download/8.1.1/ffmpeg-8.1.1-essentials_build.zip`（109,282,242 B） | `6f58ce889f59c311410f7d2b18895b33c03456463486f3b1ebc93d97a0f54541` |
| mpv | 0.42.0（公式 CI x86_64-w64-mingw32-full） | `https://github.com/mpv-player/mpv/releases/download/v0.42.0/mpv-v0.42.0-x86_64-w64-mingw32-full.zip`（65,699,428 B） | `c7d4ff6a67dd33659f71d81efa56335fea2213c7522fd67235f3abf0d9ea1dbd` |

- ハッシュは各リリースの資産情報に記載されたもの。`tools/fetch-media-tools.ps1` が
  `third_party\media-tools\downloads\`（毎回空にする専用ディレクトリ）へ取り込み、
  SHA-256 を検証してから `extracted\` へ展開する。未一致は失敗。
  ダウンロード領域・展開領域からは何も実行しない（実行は配置先のコピーのみ）。
  展開済みでハッシュが一致する場合は再ダウンロードしない（`-Force` で取り直し）。
- FFmpeg は essentials 版を選んだ。本アプリが使うのは `-c copy` の mux・HEVC/AAC 復号・
  `scale/showinfo/hwdownload` フィルタ・PCM 抽出だけで、full_build（ffmpeg.exe 217 MB）
  より essentials（同 97 MB）で十分かつ配布物が約 200 MB 小さくなる。
- mpv 公式ビルドは mpv.exe だけの自己完結（d3dcompiler_43.dll 不要。
  D3D11 シェーダーは Windows 10 以降が持つ d3dcompiler_47.dll を使う。selftest で実測確認）。
  コンソール出力用の mpv.com も同梱する。

### 0t.2 publish-app.ps1 の変更

- 既定で固定版を同梱する（`third_party\media-tools\extracted` が無ければ fetch を自動実行）。
  `-FfmpegPath` 等の明示指定は従来どおりの避難口として残す。
- `src\ClipTrim.Cli` も自己完結で同じフォルダーへ publish し `cliptrim.exe` を同梱
  （配布物だけで probe/index/export が検証できる）。
- `licenses\` に FFmpeg LICENSE（GPL v3）・README・mpv LICENSE.GPL と
  `THIRD-PARTY-NOTICES.txt`（同梱物・バージョン・ライセンス・配布元）を置く。
- `-ZipPath` 指定で `Compress-Archive` による zip を出力する。
- `build-info.json` に同梱ツールのバージョン（配置先の exe から取得）と PinnedTools を記録。

### 0t.3 配布物の実測（2026-11-22）

- `out\dist\ClipTrim\`: **527 ファイル・561.8 MB**
  （ClipTrim.Desktop.exe・cliptrim.exe・tools\ffmpeg\bin\ffmpeg.exe 96.8 MB /
  ffprobe.exe 96.6 MB・tools\mpv\mpv.exe 152.2 MB・licenses\・はじめに.txt）
- `out\dist\ClipTrim-win-x64.zip`: **215.5 MB**
- 最小環境検証（PATH=System32 のみ・DOTNET_ROOT/CLIPTRIM_TOOLS_DIR 無し・
  CLIPTRIM_DATA_DIR を隔離）で `out\dist\ClipTrim` から実行:
  - `cliptrim.exe probe <実素材>` → ffmpeg/ffprobe **8.1.1-essentials_build** を解決、
    eligible=true で JSON 出力、exit 0（開発機の PATH 上 full_build と別物であることを
    バージョン文字列で確認）。
  - `ClipTrim.Desktop.exe --selftest <実素材>` → probe 17 ms / index 12 ms /
    playback mpv **v0.42.0**・hwdec=d3d11va・vo=gpu・位置更新 863 件・state=Paused、exit 0。
- **残課題**: 真のクリーン環境（別 PC・VM）での確認は未実施。代わりに PATH を最小化・
  DOTNET_ROOT を外した環境で、同梱バイナリが解決・実行されることを上記のとおり確認した。

### 0t.4 検証

- ビルド 0 警告 / 0 エラー。
- テスト全成功（Core 284 / Media 109 / Storage 156 / Integration 86）。
- UiHarness 全 PASS、lint-grid 違反 0。

## 0u. 並列改修 Wave 1（2026-11-23）

5 ワークストリームを並列実施し master に統合。安全側の不変条件（強検証+確認なしの削除禁止・
提案のプレビュー経由・学習 fail-open・保存前キーに SHA を使わない）は全変更で維持。

### 0u.1 Desktop/Storage（WS-1: afec7eb）

- `AsyncLogWriter` 新設: 有界チャネルの非ブロッキング書き込み＋終了時 `Log.Shutdown` で吐き切り
- 元動画指紋（SHA-256）先読みを開く・前後切替・キュー・履歴の全経路へ接続
- `--selftest`/`--autotest` の終了コードを `diagnosticExitCode` で正しく返すよう修正。
  失敗時 exit 2 を実機確認（GUI サブシステムのため cmd の ERRORLEVEL ではなく
  Start-Process -Wait で測定）
- 位置引数（シェル関連付け・送る）での起動オープン対応
- `LearningTrainer` の再学習要求 coalescing 取りこぼし・Dispose 競合を修正
- `LearningSignalCache` を LRU 上限＋Dispose 安全化
- 試験: DesktopLifecycleHardeningTests 405 行・AsyncLogWriterTests 169 行

### 0u.2 Media（WS-2: fdeef9c）

- `OutputVerifier` の元動画キャッシュを上限付き LRU 化（連続保存のメモリ増大を解消）
- `ExportProcess` は進捗購読のみの経路で 256KiB stdout バッファを蓄積しない
- mpv タイムアウト試験・強検証削除試験の並列実行フレークを解消

### 0u.3 Core/CLI（WS-3: e1b7570）

- 学習例がちょうど 8/20 本で LOO-CV 各折が下限割れし 0 折になるオフバイワン修正
  （折内は `MinimumExamples - 1` で fitting）
- v1 スキーマ学習例を `BaseSignals` から現行特徴量へ再計算して受理。旧/無効モデルは
  チャンピオン判定で「存在しない」扱いとし、有効な挑戦者を常に採用できるように
- LOO-CV 各折を `Parallel.For` で決定的並列化（結果は折順に集約・再現性維持）
- `cliptrim learn train` 追加（import → train → eval/suggest を CLI で完結。`--force` あり）
- 試験: TrainerHardeningTests・CliLearnTrainTests 新設

### 0u.4 WinUI 協調（WS-4: 2cb5a63）

- `RecordingQueueItem.State` 変更で `StateText` 未通知 → チップ不更新を修正。
  `IsWriting`・サイズ変化も反映、一覧の全再生成を回避
- `PrefetchCoordinator` ロック/Dispose 競合修正・結果を LRU 上限化
- `ExportCoordinator` の CancellationTokenSource リーク・同一パス上書き競合を修正
- 通知帯・タイマー・未完成出力案内を `NotificationCoordinator` へ抽出（MainViewModel 縮小）

### 0u.5 WinUI XAML（WS-5: d12bdbd + ac15d5c）

- 右パネル削除確認をスクロール対応（ボタン押し出し解消）
- 狭幅に KeepLast・学習除外・元動画削除後表示・ヘルプを補完
- 狭幅パネル高は残り高さから逆算（最小 960×640 では 140、余裕時のみ 240）＋1px 揺れ抑止
- キュー現在行の強調（面の段差＋ハーフライン）・切替時自動スクロール
- `CT.ComboBox`/`CT.CheckBox` 新設、生 FontSize を全除去

### 0u.6 統合検証

- ビルド 0 警告/0 エラー
- テスト全成功: Core 296 / Media 119 / Storage 184 / Integration 109
- UiHarness 全 PASS（キュー通知・Prefetch LRU・ExportCoordinator・NotificationCoordinator の
  新規項目を含む）、lint-grid 違反 0
- Integration 並列実行で LearningAsyncSuggestionTests が 1 度だけ時間切れ失敗。
  単独・全体再実行は両方合格（既知の並列タイミング系、要経過観察）
- 残課題は変わらず人/実機依存: AAC 聴感・実素材削除・クリーン環境起動・DPI 目視・実学習評価

## 0v. Rust R0: workspace の骨組み（2026-11-24）

Rust + GPUI への全面移行の第 1 段階（docs/rust-rewrite-plan.md）。C# 側（ClipTrim.slnx）は
無変更。後続の R1（core 移植）・R2（storage）・U1（画面）が衝突しない土台を作った。

### 作ったもの

- ルートに cargo workspace（`crates/*`）。`[workspace.dependencies]` で依存版を一元管理。
  `prototypes/` は workspace に含めない。`rust-toolchain.toml` は prototypes/gpui と同じ
  `1.98.1` / `x86_64-pc-windows-msvc`（gpui-pre の要求）。`Cargo.lock` はコミット対象
  （gpui 系の版が動きやすいため再現性を優先）。
- `cliptrim-core`: C# `ClipTrim.Core` の共有型だけを移植（ロジックは R1）。
  `time`（TimeBase/MediaTime/rescale 床/gcd/lcm/format_clock）、`packets`（PacketFlags/
  PacketEntry/PacketTrack）、`index`（PacketIndex）、`boundary`（SafeBoundarySet）、
  `identity`（SourceIdentity/Timestamp、`key_of` は C# `LearningSignalCache.KeyOf` と同式）、
  `streams`、`eligibility`、`editing`（CutRange/ClipSet/ReviewState/EditResult ほか）、
  `learning`（AutomationLevel/SuggestedRange/LearningStatus）、`progress`（ExportProgress/
  IndexProgress/StorageStatus/StrongVerificationState/SourceRemovalResult）、
  `error`（ClipTrimError/Result）、`serde_util`（i64 を文字列で扱う serde ヘルパ）。
  serde の形は C# の JSON と互換（i64 は `"..."`、time_base は `"num/den"`、enum は名前、
  null は省略、セッション DTO は PascalCase）を単体試験で固定。
- `cliptrim-app`: `backend.rs` に `Backend` trait（design/mock/index.html v3 の全画面が
  必要とする情報をカバー。時間のかかる処理は `start_*` → `JobId` / `job_status` /
  `drain_events` の非ブロッキング設計）、`fake.rs` に合成データを返す `FakeBackend`
  （`FakeBackend::instant()` で全ジョブ即時完了＝試験用）、`theme.rs`（試作から転記）、
  `main.rs` に gpui-kit の最小ウィンドウ。
- `cliptrim-media` / `cliptrim-storage` は空枠（R3/R4・R2 の範囲）。`cliptrim-cli` は
  clap derive で `probe/index/export/verify/learn` の骨格のみ。
- `tools/rust-check.ps1`: build（`RUSTFLAGS=-D warnings`）→ clippy `-D warnings` →
  `fmt --check` → `test` を一括実行。`CARGO_TARGET_DIR` 未設定時は
  `%LOCALAPPDATA%\cliptrim-target`（OneDrive 回避）。ASCII のみで記述
  （PowerShell 5.1 が BOM 無し UTF-8 を読み違えるため）。
- `tests/differential/` 置き場と README。`.gitignore` に `target/`。
- `README.md` に Rust 版の構成とビルド・実行手順を追記（C# 手順は維持）。

### 固定した版

- toolchain `1.98.1`。gpui `=0.9.1`、gpui-component（gpui-kit）`=0.9.1`、
  windows `0.61`、windows-sys `0.59`（いずれも prototypes/gpui と同一）。
- serde 1 / serde_json 1 / thiserror 2 / anyhow 1 / num-bigint 0.4 / num-integer 0.1 /
  num-traits 0.2 / bitflags 2 / uuid 1（v4+serde）/ clap 4（derive）。

### 決めたこと・ハマり

- `TimeBase` の `PartialEq` は有理数比較（1/2 == 2/4、中間演算は i128）。
  `Hash` は導出しない（Eq/Hash 契約を破るため）。
- `rescale` は BigInt 中間演算で端数は床（負方向丸め。C# `MediaMath.Rescale` と同じ）。
- `FakeBackend` の `recording_state` は終端状態（Saved/Deleted/Failed）を Editing より
  優先する。開いたまま保存→削除まで遷移する流れで順序が効いた。
- backend はアプリと同プロセス（サイドカーなし）。学習系の失敗は `Failed` にせず
  「提案無し」として返す（fail-open）。削除は強検証 Ready + 枠外確認の fail-closed。
- sccache 経由の rustc が gpui-component コンパイルで 1 度だけ 0xc0000005 で落ちた
  （再実行で通過。フレークとして記録）。

### 検証

- `tools\rust-check.ps1` 全合格: build 警告 0（`-D warnings`）・clippy `-D warnings` ・
  `fmt --check` ・test 32 件全成功（core 25 + app 7）。

## 0w. Rust R1a: ClipTrim.Core（学習以外）の移植（2026-11-24）

`src/ClipTrim.Core` のうち Learning 以外を `crates/cliptrim-core` へ 1:1 移植した。
学習（AutomationPolicy/BoostedTrees/Trainer ほか）は R1b の範囲で未着手。
C# 側は無変更。

### 追加したモジュール

- `planning`: `CutPlanner`（Sin 床吸着・Sout 天井吸着＋映像終端・境界移動候補・
  `count_frames`・`normalize`）と `packet_selection`（映像の [start,end) 選択・
  音声の重なり unit 選択・priming・`sum_bytes`。映像↔音声の比較は i128 交差乗算で、
  1001/30000 のような分子 1 以外の time_base でも精度を落とさない）。
- `editor`: `ClipListEditor`（ui-spec §4.1 の I/O 4行・§4.2 ドラッグ・§4.3 ◀▶・
  分割・名前変更・削除・Undo/Redo 100件・保存前検査）。対象の切り替えは履歴に
  残さない。提案クリップの範囲が変わる編集は `Pending` へ戻す（不変条件 I2）。
- `export_plan`: `ExportPlanBuilder`（保存計画の固定）。`plan_id` は C# と同じ
  文字列を SHA-256 し先頭16バイトを `Uuid::from_bytes_le` で "D" 形式にする
  （.NET `new Guid(byte[])` の混在エンディアンに一致）。
- `selector`: `ExportableClipSelector`（保存対象の列挙と妨げる理由。未完成・空・
  逆転・境界外・完全重複・未確認提案を外す）。
- `capacity`: `CapacityEstimator`（sample bytes + max(2%,4MiB) + max(256MiB,5%)）。
- `naming`: `ClipNaming`（`元_clipNN.mp4`、禁止文字→`_`、予約名、UTF-16 単位で
  255/100 文字上限、衝突時 `_2` 連番、`read_existing_names`）。
- `verification`: `VerificationLevel`/`VerificationCheck`/`VerificationReport`/
  `OutputReceipt`。
- `abstractions`: core に属する record 型だけ（ProbeResult・Playback*・Thumbnail*・
  WaveformData ほか）。`IMediaProbe`/`IExportService`/`ISessionStore` 等の
  インターフェイスは R3/R4 で trait 化するため未移植。
- `editing` に `CutRange::new`/`ClipSet::new`（C# レコード ctor 対応）と
  `ClipSet::is_learning_eligible`（完成範囲が 1 以下=学習対象。v3: 複数範囲は
  「何を残したか」が一意でないため除外）。
- `progress` に `ExportClipResult`/`ExportRunResult`/`EditingSessionState`、
  `identity` に `Timestamp::now` を追加。

### 依存

- `sha2 0.11.1`（plan_id の SHA-256）、`proptest 1.12.0`（dev: 不変条件検査）。

### 試験（C# → Rust の 1:1 移植 + proptest）

- `tests/common/mod.rs` に C# `TestMedia` を移植（実素材の合成索引:
  映像 1/15360・64tick/f・境界 16000、音声 48kHz/1024sample、movie 1/384000）。
- 移植件数: MediaTime 6/6・CutPlanner 16/16・Capacity 9/10（throws を独立化で +1）・
  ClipNaming 18/18・ExportPlanBuilder 24/24・ClipListEditor 52/52・
  SuggestionReviewGate 35/35。対応表は `crates/cliptrim-core/tests/README.md`。
- `invariants.rs`（proptest 7件）: 吸着は必ず安全境界・希望位置を覆う、
  count_frames＝範囲内フレーム数、計画は境界外/重複/未確認を含まない、
  make_unique は必ず衝突回避、見積もりは sample を下回らない、
  I/O ランダム列でも完成範囲は境界上。

### 決めたこと・意図的な差異

- C# の `checked(...)`/`ArgumentException`/`ArgumentOutOfRangeException` は
  panic（`assert!`/`checked_*.expect()`）で再現。戻り値にしないのは呼び出し契約を
  写すため（lib.rs 頭に明記）。
- `PacketIndex::audio_end` は C# `MaxBy(Seconds)`（f64）ではなく MediaTime の
  有理数比較で max を取る。f64 に丸めて順序が入れ替わる余地をなくす厳密化。
- `Timestamp` は .NET UtcTicks（0001 起点 100ns）の i64。`ClipRangeSnapshot` の
  wire 形式は C# と同一（PascalCase・i64 文字列・GUID "D"・既定値は省略）。

### 検証

- `tools\rust-check.ps1` 全合格: build 警告 0・clippy `-D warnings`・`fmt --check`・
  test 全成功（core 199 件 + app 7 件。内訳: lib 25 + 移植試験 167 + proptest 7）。
- 作業中に sccache 経由 rustc が 0xc0000005 で散発的に落ちた（再実行で通過、R0 と
  同じフレーク）。ビルド中の cliptrim-app.exe 実行によるロックも一度観測。

## 0x. Rust R1b: Learning の移植（2026-11-24）

R1 の学習側（`src/ClipTrim.Core/Learning`）を `crates/cliptrim-core/src/learning/` へ手書き移植。
外部 ML クレートは使わず、浮動小数の演算順を C# と揃えた（決定性の不変条件）。
R1a（編集・保存計画）は別ワークストリーム。C# 側は無変更。

### 移植した構成（C# → Rust）

- `features`: `FeatureBuilder`/`RecordingFeatures`/`RecordingFeatureContext`。
  行は C# と同じ `float`（f32）。0r の修正（信号系特徴の録画内正規化）を再現。
- `models`: `logistic`（IRLS、L2 正則化。`MINIMUM_EXAMPLES=8`）、`trees`
  （勾配ブースティング木、早期打ち切り 15 巡。`MINIMUM_EXAMPLES=20`）、`prior`
  （層 A 位置の癖。FromEnd/FromStart の両帯域カウント）、`shape`
  （ClipShapeStatistics。`NOISE_GUARD_MEDIAN_FRACTION=0.25`）、`matrix`
  （`SegmentMatrix`、層 A は対数オッズ列）、`SegmentScorer` trait ＋ `Scorer` enum。
- `decoder`: 2 状態 Viterbi（w_keep は捨てる側のコストに掛ける向きを 0r どおり再現）
  ＋後処理（最短長・隙間結合・本数上限）。
- `trainer`: `Prepare` → 特徴量 → 層 A 基準選択 → 層 B 候補 → 録画単位 LOO-CV →
  復号格子探索 → 採否（`RejectionMargin=0.02`）。C# の `Parallel.For` は
  out-of-fold への書き込みだけなので直列で同一結果（完全決定性）。
- `evaluation`: `EvaluationMetrics`/`EvaluationAccumulator`/`Compare`/LORO 分割。
- `automation_policy`: 直近実績の集計 → 自動化レベル判定。
- `examples`: `LearningExample`/`LearningRange`/`merge`/`is_trainable`（C# と同じ
  「範囲 1 つ以上＋未除外」。v3 の「範囲 2 つ以上は学習例にしない」は作成入口の判定。
  判定関数は `ClipSet` 側が R1a で置く予定 → **関数名は `has_multiple_ranges` で合わせる**。
  `LearningExample::has_multiple_ranges` に同名で置いて試験で固定済み）。
- `datetime`: .NET `DateTimeOffset` 相当（tick 内部表現。"O" 形式と
  `model-yyyyMMddHHmmss` の ID を C# と同じ文字列で生成）。
- `model_file`（private）: C# `ModelStore` の JSON を serde で読み書き。
  `FeatureSchemaVersion` 不一致・破損は `None`（fail-open）。

### 試験（C# 側を 1:1 移植 + 差分試験）

- `tests/common/`: `dotnet_random`（.NET `new Random(seed)` の減算式互換を厳密移植）
  と `synthetic`（`SyntheticRecording` の移植）を共有。
- `segment_grid_tests`（16）/`decoder_tests`（9 = SegmentGrid + DecoderContract +
  MinimumLength）/`logistic_optimization_tests`（2）/
  `boosted_trees_regression_tests`（4）/`cross_recording_feature_tests`（3）/
  `trainer_tests`（14 = Adoption + Hardening + v3 範囲ルール固定）/
  `automation_policy_tests`（19）/`differential_tests`（4）+ lib 単体試験 28。
  **計 99 件、全成功。**
- C# 差分突き合わせ: 一時の C# 出力テスト（`tests/ClipTrim.Core.Tests` に置いて実行後に
  削除。C# ツリーは無変更）で `SyntheticRecording.Create(30, seed: 777, 120s)` →
  `Trainer.Train` → 推論・復号までの全中間値を
  `crates/cliptrim-core/tests/differential/synthetic_seed777.json`（約 2.9 MB）へ出力。
- 一致したもの: `Random(777).NextDouble()` の列、全 30 録画の特徴量行列（f32）、
  キープマスク、`updatedAt` の tick、学習結果（採用 = BoostedTrees、
  clipRecall 0.9634146341463414 / clipPrecision 0.9875 / TP 79・FN 3・FP 1 / F2 0.9681…）、
  候補 3 種の metrics・decoder、モデルの mean/scale/nodes/treeRoots/treeWeights/
  initialLogit、reasons（日本語文字列含む）、各録画の推論確率・復号範囲・信頼度。
- 許容誤差: 整数・bool・PTS は完全一致。浮動小数は超越関数の 1 ulp 差を想定して
  f64 は 1e-9、f32 は 1e-6（実測ではこれを大きく下回る差で一致）。

### 決めたこと・ハマり

- `serde_json` は `cliptrim-core` の `[dependencies]` へ移動（モデル JSON は lib 側で読む）。
- `DateTimeOffset::civil_local` の時刻計算が 100 倍ずれていた（tick→時の除数
  `3_600*TICKS_PER_SECOND`）— 移植テストで捕捉して修正。
- clippy で `!(x > 0)` が `neg_cmp_op_on_partial_ord` になる。C# の `!(x > 0)` は
  NaN で `x <= 0` と結果が変わる防御的ガードなので、書き換えず
  `learning/mod.rs` のモジュール内 allow（理由をコメント添え）で対応。
  `needless_range_loop`（番号自体が意味を持つ移植ループ）・`too_many_arguments`
  （`from_parts` の C# 引数並び）も同様にモジュール内 allow。
- `TrainerOptions` は record → pub フィールドの構造体＋`Default` 実装に写した。
- worktree に `.dotnet` SDK が無いため、C# 側の実行は本体 checkout の
  `.dotnet\dotnet.exe`（10.0.403、global.json と同一）を使った。

### 検証

- `tools\rust-check.ps1` 全合格: build 警告 0・clippy `-D warnings` ・`fmt --check`・
  test 全成功（cliptrim-core 99 件）。


## 0y. Rust U1: 画面（モック v3）を GPUI で FakeBackend につなぐ（2026-11-24）

design/mock/index.html（v3）の全画面を `crates/cliptrim-app` に GPUI で実装した。Backend は
`FakeBackend`（U2 で本物へ）。core / storage / media には手を入れていない。

### 構成（状態と描画を分けた）

- `model.rs`: 画面の状態と更新（mock の `st` / `RECS` と操作関数）。GPUI にも Backend にも依存しない
  純粋な構造体。外への作用は `Effect`（Open / Export / Volume / Seek / Play / EnterTidy /
  DismissAttention / Delete）として積むだけ。UiHarness 相当の状態遷移試験はここに置いた
  （確認前は保存不可・範囲を変えたら確認し直し・吸着・最短 3 秒・範囲の重なり禁止・3px しきい値・
  Tab/Delete/+・プリセットの押下状態・I/O・音量キー・削除ゲート・録画中は開けない など）。
- `controller.rs`: Model ⇄ Backend。作用を Backend へ渡し、`drain_events` で一覧・索引（安全境界）・
  サムネイル・波形・提案・検証を取り込む。保存が終わったら強検証を始める。FakeBackend::instant() で
  画面全体の流れ（保存→検証→片付け→削除）を試験。
- `ui/`: GPUI の描画と入力だけ。`mod.rs`（ルート・ツールバー・空の状態・通知・ポップオーバー・キー）、
  `side.rs`（サイドバー）、`review.rs`（映像・判定行・タイムライン・操作行・計測）、`tidy.rs`（片付け）、
  `paint.rs`（合成の映像・角の覆い・アイコン・サムネイルの画像化）、`fx.rs`（ホバーの 150ms の色の移り変わり）、
  `perf.rs`（計測）。
- `player/`: mpv を子 HWND に埋め込む（prototypes/gpui から移植）。実ファイルがあれば mpv、無ければ
  画面が合成のプレースホルダー（mock の drawFrame を移植）を描く。
- `theme.rs`: mock の CSS 変数をダーク / ライトとも同じ名前で `Palette` に写した（`--label-2` → `label_2`）。
  mock の CSS に直書きされていた色（映像の黒・閉じるボタンの赤・範囲の白枠など）も名前を付けて置いた。
  `cubic-bezier(.22,1,.36,1)` は Newton 法で解く。システムのライト / ダークに従い、変わったら追従する。

### 決めたこと・モックとの差（意図的）

- **確認は「範囲に紐づく」**: mock は再生（Space）で確認が消えたが、確認した範囲を控え、いまの範囲と
  同じ間だけ保存できる形にした。再生・シークでは消えず、範囲を変えると必ず確認し直し。
  確認前の再生ボタンは「確認再生のやり直し」、確認再生中の Space は停止（表示は一時停止アイコン）。
- **範囲が 2 つ以上なら確認再生は全範囲を順に見る**（mock は選んでいる範囲だけ）。全件確認が済むまで保存は開かない。
- **吸着は索引の安全境界**（FakeBackend は 1 秒ごと）。索引ができるまでは mock と同じ 1 秒刻み。
  枠本体の移動では終わりも境界へ吸着する（mock は長さ保持で端数の終わりになりえた）。
- 「もう一度保存し直す」は保存した範囲から始める（mock は提案へ戻した。保存済みの録画は提案を持たない）。
- 保存中の行は「保存中」と出す（mock は即「保存済み」）。保存前に確認が済んでいない Enter は
  「確かめ終わると保存できます」と通知する。片付けで削除したら「N 本を削除しました・X 空きました」。
- ホバーの色の移り変わり（150ms）と、通知・ポップオーバーの出入り（180ms、8px）は実装。押下の 0.98 縮小は
  GPUI の div に変形が無いので省いた。`--btn-hi` の内側のハイライトも省いた（ダークで 6% の 1px 線）。
- 角丸の切り抜き: GPUI の content mask は矩形だけなので、サムネイル帯・映像・ミニタイムラインの角は
  下地の色の「角の覆い」を重ねて丸く見せる。
- 空域: mpv の子 HWND は GPUI より手前に出るため、映像に重なるホバーのサムネイルとポップオーバーの矩形を
  `SetWindowRgn` で子 HWND から抜いた（映像の角丸 12px も領域で切る）。溜まったシークは IPC スレッドで最後の 1 つにまとめる。
- 学習パネルの棒は「最頻の 6 割以上」を黄色にする（mock の 4〜6 本目と一致）。

### Backend 口への追加（app 内に仮置き。U2 で本物が実装する）

- `Backend::dismiss_attention(path, at)`: 片付けの「不要」を Backend に記録する口が無かった
  （FakeBackend は未確認の盛り上がりがあると削除を拒否するため必須）。
- `ExportRequest::use_for_learning`: 範囲が 2 つ以上の録画を学習から外す指示。
- `LearningInfo::typical_keep_seconds`: 学習パネルの「たいてい 40〜55 秒」。
- 要望（未追加）: `thumbnail_at` の結果のキャッシュ方針（画面側は 0.5 秒刻みで 96 枚まで持つ）、
  強検証の進み具合のイベント、`export_state` の完了を示すイベント（いまは ExportChanged で再取得）。

### 検証

- `tools\rust-check.ps1` 全合格（build 警告 0・clippy `-D warnings`・fmt・test）。試験は app 50 件 + core 25 件
  （app: model 31・controller 7・fake 7・theme 4・mpv 1）。test の段で sccache 経由の rustc が gpui-component
  のコンパイルで 0xc0000005 で 1 度落ちた（R0 と同じフレーク。再実行で通過）。
- スクリーンショット（1440×900、`crates/cliptrim-app/screenshots/`）: 確認中・確認済み・複数範囲・片付け・空 ×
  ダーク / ライト、学習 / キーのポップオーバー、ホバー、実ファイル（mpv）+ 空域の穴あけ。撮影は
  `crates/cliptrim-app/tools/shot.ps1`（wincap = prototypes/gpui/tools/wincap.rs を単独 crate で build）。
- 性能（release、`--bench`、端のドラッグ 180 フレーム + ホバー 180 フレーム、3 回、前面）:
  1 フレームの作業時間 p50 0.9–1.5 ms / p95 1.2–4.0 ms、フレーム間隔 p50 3.5–3.9 ms / p95 5.2–8.0 ms
  （60fps の 16.7 ms に十分収まる）。最初の描画はプロセス生成から 289–348 ms。結果は `screenshots/bench-*.json`。

### ハマり

- 共有の `CARGO_TARGET_DIR`（`%LOCALAPPDATA%\cliptrim-target`）は並行する他の worktree と exe を
  上書きし合う（撮影したら別ブランチの R0 の画面だった）。worktree ごとに別の target を使う。
- Rust 2024 の `impl Trait` は `&mut self` の借用を捕まえるので、描画の部分関数は `-> impl IntoElement + use<>`。
- 位置を測るための `absolute().size_full()` の canvas は `top_0().left_0()` を付けないと、静的位置（内容の後ろ）に置かれる。
- `prototypes/gpui` はルートの workspace の下にあるため単独で build できない（wincap は scratch に複製して build）。

## 0z. Rust R2: cliptrim-storage の移植（2026-11-24）

`src/ClipTrim.Storage` を `crates/cliptrim-storage` へ移植。C# 側は無変更（git status で
確認）。C# が書いた既存ファイルをそのまま読めることが最重要条件。

### 移植した構成

- `atomic_json`: 一時ファイル → flush → 置換の原子的 JSON 書き込み。置換は
  `ReplaceFileW`（既存あり）/ `MoveFileExW`（新規）の使い分けと共有モード・再試行を
  C# と同じに。容量不足注入用に temp stream ファクトリを注入口として残す
  （プロセス全域の静的なので試験は mutex で直列化）。
- `dotnet_time`: .NET `DateTimeOffset` 相当（UTC ticks + offset 分、"O" 書式の
  文字列変換）。`win32`: ファイル実体識別（`GetFileInformationByHandleEx` の
  volume/fileId・`ReplaceFileW`・`MoveFileExW`・`CreateMutexW`）と SHA-256。
- `paths`: `ClipTrimPaths`（`%LOCALAPPDATA%\ClipTrim` 配下、
  `CLIPTRIM_DATA_DIR` 環境変数）。`pathutil`: `Path.GetFullPath` 相当の絶対化・
  大文字小文字を無視したパス比較。
- `session`: バックグラウンド直列化の `save_async`（`SaveHandle`）＋終了時用の
  同期 `save_now`（先行保存を 5s だけ待つ）。ファイル名は
  `SHA256(UTF8(絶対パス)).json` で C# と同じ。
- `receipts`: `OutputReceiptStore`（保存・`try_load`・`load_all`・期限切れ
  cleanup の `ReceiptMaintenanceService`）。
- `journal` + `transaction`: `ExportJournal`（mutex `Local\ClipTrim.Journal.*` 付き
  add/remove/find_residual/prune、読み取り不能時の fail-closed 挙動）と
  `ExportTransaction`（partial 作成 → レシート → リネーム → ジャーナル除去）。
- `learning_store` / `feature_store` / `model_store`: `learning/` 配下の例・
  特徴 `.json`+`.f32` サイドカー・`models/`（`generations.json` 管理、`is_safe_model_id`
  ≤128 文字・`prune(keep=10)`・`try_rollback`）。`exclusions.json` は実体キー
  （パス+サイズ+更新時刻）で引き、除外理由は `Manual`/`MultipleRanges` を区別して保持
  （v3 の「範囲 2 つ以上は学習例を作らない」を recorder 側で使えるように）。
- `cache`（`LearningSignalCache` 相当の容量管理）、`settings`（`settings.json`。
  新規キー `PreviewVolume`（既定 0.8）/`PreviewMuted`（既定 false）を追加、
  キー無しの古い設定は既定値で読む。`AutomationThresholds` は C# と同じ形）、
  `inspector`（StorageInspector 相当）、`scanner`（残骸 partial スキャン）、
  `lease`（読み取り専用ハンドルのソースリース）、`removal`（元動画削除 fail-closed）、
  `log_rotate`/`log_async`（RotatingLogWriter/AsyncLogWriter）。
- ドメイン型は `domain`（receipt/plan/result/session DTO）、`learning_domain`
  （LearningExample/Range/Commit/Outcome、AutomationThresholds）、`model`
  （TrainedModel/TreeSplit/DecoderParameters/EvaluationMetrics、`is_valid` は
  C# と同規則）、`signals`（BaseSignals/SegmentGrid 系。`new_unchecked` は試験用）。

### 試験の対応件数

- C# `ClipTrim.Storage.Tests` 176 件を 1:1 移植し `tests/` 5 バイナリ 175 件
  （atomic_json 4・export_journal 46・inspector_lease_logs 34・learning_stores 39・
  settings_and_sessions 52）＋ `csharp_compat` 2 件＝177 件。lib 内単体試験 3 件。
  容量不足注入・長い日本語/絵文字パス・`.tmp` 残骸・破損ファイルの fail-closed・
  領域消失の再現をすべて含む。
- `csharp_compat`: `tools/StorageRoundtrip`（C# `ClipTrim.Storage` を
  ProjectReference する小さな exe、ソリューションには含めない）を使い、
  同一 fixture を C# が書いて Rust が読む／Rust が書いて C# が読む双方向を確認。
  settings/session/receipt/example+exclusion/features(.f32)/model+journal の
  全ストアで OK。Rust 独自キー `PreviewVolume`/`PreviewMuted` は C# 側で無視され、
  C# が書かない場合は Rust 側が既定値を返すことも固定。exe が無い環境ではスキップ。

### 突き合わせで見つけて直した不具合（実装側の実バグ）

| 不具合 | 原因 | 修正 |
| --- | --- | --- |
| `to_o_string` が ticks=0 で "-1969-03-02" | Hinnant の civil 変換が 0000-03-01 基点のままでエポックずれ補正が無かった | `civil_from_days` に +306 日、`days_from_civil` に -306 日のシフトを追加 |
| `save_now` が容量不足を `Ok(())` で握り潰す | ワーカー応答受信時に内部の `Err` を捨てていた | 内部結果をそのまま返すよう修正（C# と同じく失敗を伝播） |
| `abort` がジャーナル削除失敗を握り潰す | C# は `IOException` を伝播するのに Rust は `Ok` を返していた | 失敗を伝播するよう修正 |
| ログライター系 12 件が file not found | `RotatingLogWriter`/`AsyncLogWriter` が出力先ディレクトリを作らなかった | 書き込み前に `create_dir_all` を追加 |

### Windows 固有で判断したこと

- 置換は `ReplaceFileW`（`REPLACEFILE_IGNORE_MERGE_ERRORS` 等 C# と同じフラグ）と
  `MoveFileExW`（`MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`）を
  対象の有無で使い分け。共有違反は C# と同じ間隔・回数で再試行。
- 260 文字超の長パスは `\\?\` verbatim 形式で開く（std fs が verbatim をそのまま通す）。
  深さ判定は UTF-16 要素数 > 260（UTF-8 バイト長ではない）。
- ジャーナル更新の共有は `CreateMutexW`（`Local\ClipTrim.Journal.<sha>`）。
  タイムアウト・破棄済みを C# と同じ `ExportJournalUnavailableReason` に写像。
- 試験注入の `set_temp_stream_factory` はプロセス全域の静的のため、並列試験が互いの
  注入を消さないよう `INJECTION_LOCK` mutex + `InjectionGuard`（Drop で解除・
  poison 復旧）にした。

### 検証

- `tools\rust-check.ps1` 全合格: build 警告 0（`-D warnings`）・clippy `-D warnings` ・
  `fmt --check` ・test 全成功（workspace 全体 217 件。storage 移植試験 177 + lib 3 +
  core 25 + app 7 + media 0・doc-test 0）。
- C# 側差分ゼロ（`git status` で確認）。`tools/StorageRoundtrip` は追加した
  ハーネスで既存 C# コードは触らない。
- rustc 1.98.1 が増分コンパイルで 1 度 ICE（incremental dep_graph 破損）。
  `CARGO_TARGET_DIR` の incremental キャッシュ削除で解消（コードの問題ではない）。

## 0ab. Rust R3: ClipTrim.Media の読み取り側と CLI probe/index（2026-11-25）

`src/ClipTrim.Media` の読み取り側（probe・パケット索引・ツール解決・実体識別・
索引キャッシュ・録画フォルダ一覧）と `cliptrim-cli` の `probe`/`index` を移植した。
C# 側は無変更。索引の書き込み側（エクスポート・検証）は R4 の範囲。

### 作ったもの

- `cliptrim-media`:
  - `error`（`MediaError`）、`process`（子プロセス起動・stderr/stdout 収集・
    `SetPriorityClass(BELOW_NORMAL)` 相当を `OpenProcess` 経由で）、`tools`
    （`MediaToolLocator` の解決順と `MediaToolIdentity` の実体鍵）、`win32`
    （`Win32FileIdentity`＝FILETIME/サイズ/ボリューム/インデックス番号、
    windows-sys）、`datetime`（`DateTimeOffset` "O" 形式の相互変換。
    キャッシュ JSON の `capturedAt` を C# と同形にするため）。
  - `probe`: `FfprobeProbe`（ffprobe.exe → `FfprobeDocument` → `ProbeOutcome`。
    `movie_time_base`・`codec_config_hash`・適格性は `probe/ffprobe.rs` の
    自由関数に集約し、ネイティブ経路と同じコードで組み立てる）と `NativeProbe`
    （shiguredo_mp4 で moov を直接読み、同じ `FfprobeDocument` 形を作る）。
  - `index`: `FfprobePacketIndexer`（`-show_packets` の CSV(p=0) / JSON 両読み
    `csv_reader`/`json_reader`、長い入力の並行分割と併合検査、メモリ内再利用）、
    `NativePacketIndexer`（サンプル表を直接展開。bitstream::h265 で IDR/IRAP の
    NAL を実バイト列から検証）、`packet`（CSV ドラフトと flags 解析:
    `K`=KEY、`D`=DISCARD）。
  - `native/mp4`: stsz/stsc/stts/stss/ctts/stco(co64)/stsd/elst の展開と
    fail-closed 判定（`elst_shift`・`expand_samples`・hvcC/avcC/esds 読み取り）。
  - `cache`: `MediaIndexCache`（`%LOCALAPPDATA%\ClipTrim\cache\index\*.index.json`
    /`*.probe.json`。**C# と同じファイルを読み書きする**。鍵=ファイル実体+
    ツール実体、原子的置き換え）、`library`: `RecordingFolderService`
    （対応拡張子列挙・`FILE_SHARE_READ` での書き込み中検出・更新時刻の閾値）、
    `fingerprint`（SHA-256）、`document`/`eligibility`（適格性ルールの移植）、
    `traits`（`MediaProbe`/`PacketIndexer`。C# IMediaProbe/IPacketIndexer 相当）。
- `cliptrim-cli`: `probe`/`index` を C# と同じ引数・同じ JSON で実装
  （`CommandLine` 相当の手書き解析、`CliJson` で i64→文字列・null キー省略・
  camelCase・"O" 形式時刻、終了コード 0/1/2、進行表示も C# と同じ stdout 行）。

### 差分試験の結果

- 実素材 `D:\obs` の OBS 録画（23MB, HEVC+AAC, 20500 パケット）で両 CLI を
  同一引数実行し JSON をキー単位で比較:
  - `probe`: 全キー一致。差異は `capturedAt`（実行時刻）のみ。
  - `index`: 全キー一致。差異は `elapsedMs`（実行時間）のみ。
  - 両者とも同じディスクキャッシュを読み書きすることを確認（片方が温めた
    キャッシュをもう片方がヒットする）。
- ネイティブ経路 vs ffprobe 経路（同一プロセス内）: 合成素材
  （ffmpeg 生成 HEVC+AAC、音声 elst `media_time=1024` 付き）で probe 文書の
  構造・索引の全パケット（pts/dts/duration/offset/size/flags）が一致。
  実素材でも適格性・パケット数一致。
- `tests/differential`（cli）5 件: C#/Rust 両 CLI の probe・index 差分、
  日本語・絵文字パス、引数不正の終了コード。
- `ClipTrim.Media.Tests` 対象部分の 1:1 移植 54 件
  （document 7・eligibility 18・index_contract 9・locator 5・long_path 4・
  native_mp4 7・recording_folder 4）。実素材系は `CLIPTRIM_MEDIA_TESTS=1`
  でのみ実行（既定の素材は `D:\obs\Replay 2026-11-07 15-13-25.mp4`、
  `CLIPTRIM_MEDIA_SAMPLE` で上書き可）。素材パス・内容はコミットしない。
- 索引時間（同 23MB 素材、キャッシュ冷）: C# CLI `elapsedMs=235` vs
  Rust CLI `175`。ライブラリ内では ffprobe 経路 105ms に対し
  ネイティブ経路 3.2ms（外部プロセスを起こさないため約 33 倍）。

### 決めたこと・意図的な差異（fail-closed の境界）

- **elst（edit list）**: C# は `HasNoOpEditList` で `media_time==0` の no-op のみ
  受理して他は ffprobe へフォールバックしていた。Rust 版は
  「1 件・media_rate=1.0・`media_time>=0`・全パケットのシフト後開始が編集範囲内」
  まで受理し、`-media_time` の一様シフトとして pts/dts に適用する
  （ffprobe の振る舞いと一致。AAC priming の `media_time=1024` を含む）。
  空編集（`media_time<0`）・複数件・レート変換・範囲外パケットが生じる編集は
  fail-closed のまま。
- **flags**: ffprobe は stss 不在トラック（音声）の全パケットに `K`、elst の
  priming 領域に完全に入るパケットに `D`（discard）を付ける。ネイティブ側も
  「stss 不在=全 sync」「`shifted_dts + duration <= 0` = DISCARD」で一致させた。
- **fail-closed（ffprobe 経路へ落とす想定）**: ctts v1 の負オフセット、複数の
  サンプル記述（stsc の description index が 1 以外）、stsz/stsc/stco の件数不整合、
  壊れた stsz（巨大アロケーション防止: 50M サンプル超・ファイルサイズ超・
  推定バイト超の 3 条件は C# と同じ）、サンプル位置が EOF 超過（書き込み中）、
  stco/co64 不在。
- `full_path` は .NET `Path.GetFullPath` 相当の字句正規化（`\\?\`・UNC・
  末尾区切り・`.`/`..` 除去）を自前実装。長いパス試験で `\\?\` 前置を確認。
- `ProbeOutcome`/`PacketIndex` など共有型は `cliptrim-core`（R0/R1a）のものを
  そのまま使い、media は「取り出し」と「整形」だけを担う形にした
  （`build_outcome` は ffprobe 経路とネイティブ経路で共有）。

### 検証

- `powershell -File tools\rust-check.ps1` 全合格: build 警告 0（`-D warnings`）・
  clippy `-D warnings`・`fmt --check`・test 全成功
  （media lib 2 + 移植試験 54 + cli 差分 5。core/app/storage も含め全緑）。
  `CLIPTRIM_MEDIA_TESTS=1` でも全成功。
- R4/R5 への申し送り: `NativePacketIndexer` はプローブ実体を `build_document` 経由で
  共有しているが CLI はまだ ffprobe 経路のみ（差分試験の正解を残すため）。
  ネイティブへ切り替える際は適格性側の fail-closed 条件を再確認すること。
  `examples/dump_elst.rs`・`bench_index.rs` は検証用に残してある。

## 0ac. Rust R5: ClipTrim.Media（再生・映像・解析）の移植（2026-11-24）

`src/ClipTrim.Media` の Playback・Imaging・Analysis を `crates/cliptrim-media` へ
1:1 移植した（索引・probe は R3 担当）。学習の入力となる信号型は
`cliptrim-core::learning` に追加（R1b 側で利用）。

### 構成

- `error` — `MediaError`（Tool/Input/MpvCommand/Cancelled。C# の
  MediaToolException・MediaInputException・MpvCommandException 相当）。
- `cancel` — `CancelToken`（CancellationToken 相当の同期版。期限切れ
  `MediaError::Tool` と呼び出し側中止 `MediaError::Cancelled` を分ける）。
- `internal` — 子プロセス起動・出力収集・期限つき待機・BelowNormal 優先度・
  JobObject での孤児防止（C# ProcessRunner）。
- `tools` — `MediaToolLocator`（探索順: CLIPTRIM_TOOLS_DIR → アプリ tools →
  %LOCALAPPDATA%\ClipTrim\tools → PATH → Program Files\MPV Player 等の
  well-known。`ParseVersion` も同じ規則）。
- `analysis` — `audio_frame`（16 kHz モノラル・窓 1024・ホップ 800・
  自前の基数 2 FFT・6 帯域エネルギー・スペクトルフラックス）、
  `signals`（BaseSignalExtractor）、`ffmpeg_extractor`（ffmpeg → f32le）、
  `aac`（symphonia-codec-aac 0.6 でのネイティブ AAC 復号 + リサンプラ）。
- `imaging` — `peaks`（バケット最大振幅）、`waveform`（ffmpeg → s16le 8 kHz）、
  `waveform_native`（symphonia 経路）、`thumbnail`（showinfo 解析・
  キーフレーム限定バッチ・SHA-256 キャッシュ・先回り）、`decode`（Auto/
  SoftwareOnly の復号方式切替）。
- `playback` — `options`（MpvLaunchOptions・headless・--wid 引数生成）、
  `ipc`（MpvIpcClient）、`controller`（MpvPlaybackController。load/seek/
  step/speed/**volume/mute**（ui-spec §4 の新規。出力ファイルには無関係）/
  loop/track・observe_property イベント駆動の位置通知・プロセス障害と
  IPC 切断からの自動復旧・10 秒クールダウン）。

### mpv IPC の重要な実装差（発見した問題）

- **同一ファイルオブジェクトの同期 I/O は Windows で並行しない**。
  `File::try_clone` で複製したハンドルに対し、読み取りスレッドのブロッキング
  `ReadFile` が走っていると、書き込み側の `WriteFile`（小さな要求でも）が
  無期限に待たされた（実測でデッドロック）。C# は非同期ストリームなので
  問題にならない点。Rust 版は `FILE_FLAG_OVERLAPPED` でパイプを開き、
  OVERLAPPED + イベント + `GetOverlappedResult`/`WaitForSingleObject` で
  読み・書きを同じハンドルで並行させる方式にした。期限切れの中断も
  `CancelIoEx` で確実に効く（CancelSynchronousIo は取りこぼすケースがあった）。
- 位置通知はポーリングではなく `observe_property`（time-pos / duration /
  speed / pause / aid / track-list）のイベント駆動。読み取りスレッドは
  イベント待ちで完全に寝る。**待機中 CPU は実測 0.00%**（試作の
  30〜50ms ポーリングで約 6% だった点の是正）。
- 期限切れは段階名（書き込みロック待ち / パイプ書き込み / 応答待ち）を
  日本語で含める。書き込み系の失敗は接続を「使用不可」にして即座に
  失敗させ、応答待ちの期限切れでは接続を壊さない（C# と同じ契約）。

### 試験（`crates/cliptrim-media/tests/`）

- `common/mod.rs` — MediaTestEnvironment 相当（CLIPTRIM_MEDIA_TESTS ゲート・
  素材パス）・一時フォルダ・名前付きパイプ偽サーバー（echo / silent /
  StallAfterFirstRead。4 KiB バッファで 1 MiB 書き込みを詰まらせる）・
  NtSuspendProcess/NtResumeProcess・ffmpeg 合成素材フィクスチャ。
- `unit_tests.rs`（22 件、実ツール不要）— AudioFrameAnalyzer（無音・
  440 Hz 正弦波・帯域境界・32 点 FFT・インパルス・非 2 冪拒否・
  フレーム区切り）・build_peaks（最大振幅・空/不正・多バケット・
  従来式との完全一致）・showinfo 解析・ParseVersion・IPC 段階名/期限切れ
  メッセージ。
- `ipc_timeout_tests.rs`（11 件、実 mpv 不要）— echo 応答・request_id 対応・
  応答期限切れ（「応答しませんでした」+ 段階名）・書き込み詰まり
  （パイプ書き込み段階 + 接続使用不可 + 即座の失敗）・応答期限切れでは
  使用不可にならない・呼び出し側キャンセルは Cancelled・接続期限切れ・
  接続のキャンセル。
- `real_media_tests.rs`（17 件、CLIPTRIM_MEDIA_TESTS=1 のときだけ。
  素材は読み取り専用）— サムネイル（キーフレーム境界・非境界の実際 PTS・
  キャッシュ・バッチ）・波形（200/1000 バケット・ffmpeg 経路と symphonia
  経路の数値突き合わせ）・MediaToolLocator・mpv（load/seek/step/speed/
  volume/mute/diagnostics・接続切断の自動復旧・プロセス kill の自動復旧
  クールダウン・NtSuspendProcess による書き込み期限切れ）。

### C# との数値突き合わせ（実測）

- 波形: ffmpeg 経路（C# と同じ出力）と symphonia ネイティブ復号の
  1000 バケットを実素材で比較。**最大差 0.0313**（ピーク 0〜1 スケール、
  全バケットで許容 ±0.05 以内・0 件超過）。差はリサンプル係数と
  ダウンミックスのみ（`analysis::aac`）。波形の symphonia 化は実用十分。
- 音声特徴: analyze は C# と同じアルゴリズム（ハニング窓・同じ帯域区切り・
  同じ dB 換算・FLOOR_DB=-100）。FFT の既知ビン・インパルス・境界周波数の
  帯域帰属・440 Hz の帯域 2 支配を合成データで確認（実素材での
  ffmpeg 経路との対比は学習移植側 R1b で継続確認する想定）。
- mpv 待機中 CPU: 実素材を load してアイドル 5 秒、テストプロセスの
  CPU 消費は **0.0000 秒（1 コア換算 0.00%）**。試作のポーリング方式
  （約 6%）からの改善は実測済み。

### 検証

- `tools\rust-check.ps1` 全合格（build 警告 0・clippy `-D warnings`・
  `cargo fmt --check`・workspace test 全件合格）。
- `CLIPTRIM_MEDIA_TESTS=1` で実ツール試験 17 件を本機で実走・全合格
  （ffmpeg 8.1.1・mpv 0.42・実素材 2560x1440/15360）。

### 申し送り

- U2（画面接続）: media の再生 API は「wid を受け取って mpv を操作する」口まで。
  `MpvPlaybackController::with(options, video_time_base, locator)` →
  `attach_video_host(hwnd)`（`--wid` は u32 として渡す）→ `load`。
  位置通知は `on_position_changed`（PlaybackPosition = video_pts + tb +
  media_seconds）。音量・消音は `set_volume`(0〜100)/`set_mute`（プレビュー専用）。
- R3（索引・probe）: サムネイルは要求 pts をそのまま使い、非境界は
  `actual_video_pts` が手前のフレームへ丸まる。バッチは同じ入力・同じ幅を
  1 回の ffmpeg にまとめる。音声特徴の PacketIndex 入力は
  `analysis::signals` の trait で受ける（core の PacketTrack を参照）。
- 既知の差異: `MpvIpcClient` は `Clone` ではなく `Arc` で共有する設計。
  `try_resolve`/`find_executable` は C# と同じく well-known（MPV Player）を
  見ない（resolve 系だけが見る）。非 Windows ではブロッキング書き込みの
  期限を適用できない（Windows 専用の製品で実害なし）。

### 統合（R3 とのマージで決めたこと）

R5 のブランチは R1b・R2・R3 より前から分かれていたため、同じ責務の型が
2〜3 系統に重複していた。`t3/integrate-rust-r5-media` での寄せどころ:

- **学習の基礎信号は `cliptrim-core::learning` を唯一の正本**。R5 が旧
  `crates/cliptrim-core/src/learning.rs` に独自追加していた
  `SegmentGrid`/`BaseSignals`/`BaseSignalHeader`/`BaseSignalVideo`/
  `BaseSignalAudio`/`DateTimeOffset` は削除し、R1b の同名型（`learning/`）に
  寄せた。R2 が `cliptrim-storage/src/signals.rs` に持っていた 3 つ目の写しも
  削除し、storage（`feature_store`）と試験は core 型を参照する。
  - 寄せに伴い core 側へ足した口: `BaseSignals::{SCHEMA_VERSION,
    FEATURE_SCHEMA_VERSION, MAXIMUM_AUDIO_TRACKS}`（関連定数）、
    `DateTimeOffset::{MIN, utc_now, from_unix_ms_utc}`。
  - API 差の扱い: `segment_count` は i32 → usize、`try_new`/`new_unchecked` →
    `new()`（Result）、`captured_at` は core の `DateTimeOffset`（"O" 形式の
    parse/format は同じ意味）、`SegmentGrid::point_index` は `Option<usize>` →
    見つからなければ -1 の i64（C# の `int` と同じ契約）。
  - C# 互換は維持: .f32 サイドカー・ヘッダ JSON（PascalCase・"O" 時刻）・
    `SCHEMA_VERSION=1`・`FEATURE_SCHEMA_VERSION=2` は不変。
- **エラー型は R3 の thiserror 形 `MediaError` に R5 のバリアントを統合**。
  `Tool(MediaToolError)`・`Input`・`MpvCommand`・`Cancelled` を持ち、
  `Core`/`Io` の `#[from]` は残す。補助は `tool()`/`tool_with_stderr()`/
  `input()`/`mpv_command()`/`is_tool()`/`is_cancelled()`/`mpv_error()`。
- **子プロセス実行は R3 の `process` に統合し R5 の意味論を取り込んだ**。
  `spawn_process`（`SpawnedProcess::finish`）・`run_to_end`・`wait_or_kill`・
  `kill`・`spawn_reader`（mpsc）に加え、`CancelToken` による中断・
  `WaitForSingleObject` 待機・JobObject（KILL_ON_JOB_CLOSE）による孤児防止を
  `attach_kill_on_close_job` で提供する。R5 の `internal` モジュールは廃止
  （呼び出し側は `process::` を使う）。
- **ツール解決は R5 のロケーター形に寄せた**（パスを String で保持）。
  `resolve(kind, &CancelToken)`/`try_resolve(kind, &CancelToken)`/
  `find_executable`/`TOOLS_DIRECTORY_ENVIRONMENT_VARIABLE` を持ち、
  R3 の呼び出し側（probe/index/CLI/試験）は `CancelToken::none()` を渡す。
  `full_path` は CLI の入力解決用に残した。
- **キャンセルは R5 の `CancelToken`（`cancel`）を採用**。期限切れと
  呼び出し側中止を `MediaError` で区別する。
- 試験の `tests/common` は両側の和集合（R3 の probe/index フィクスチャ＋
  R5 の偽パイプサーバー・プロセス制御・`with_watchdog`）。
- `MediaToolKind::Mpv` を列挙に追加（R5 由来）。


## 0ad. Rust R4: ClipTrim.Media の書き出し側と CLI export/verify（2026-11-25）

`src/ClipTrim.Media/Export` 全体と `ClipTrim.Cli` の `export`/`verify` を
`crates/cliptrim-media/src/export/` と `crates/cliptrim-cli` へ移植した。

### 構成（media::export）

- `contracts.rs` — 保存の抽象 `ExportTransaction` / `ExportTransactionFactory` /
  `OutputReceiptSink`（trait）。`CommittedOutput`・`AudioPrimingRoute`・
  `error_codes`（C# `ExportErrorCodes`）。media は storage に依存せず、
  呼び出し側（cli/backend）が組み立てて trait object で渡す。
- `packets.rs` — `ExportPackets`（ffprobe の `-show_packets` 行パーサ、
  `packet|pts|dts|duration|pos|flags|size` 形式）。
- `timings.rs` — `VerificationTimings`（フェーズ計測）と `VerificationPhaseTiming`。
- `priming.rs` — `PrimingAudioWindow`（AAC 直前 access unit の窓計算）。
- `process.rs` — `ExportProcess`（ffmpeg 子プロセスの進捗解析・殺し・待機）。
- `ffprobe.rs` — `ExportFfprobe`（packets/stream probe。locator は `Arc` 共有）。
- `payload.rs` — `PayloadHashing`（payload バイト列の照合・並列 worker 集約）。
- `sample_table.rs` — `Mp4SampleTableReader` を shiguredo_mp4 ネイティブで
  実装（C# の fail-closed チェックはそのまま）。
- `codec_config.rs` — `Mp4CodecConfigReader` 同様にネイティブで。
  `SampleEntry::Unknown` は hvcC スキャンでフォールバック。
- `verifier.rs` — `OutputVerifier`（標準/強検証の全チェック、フェーズ並列、
  ソース・出力キャッシュ）。`verify`（plan 照合）と `verify_structure`
  （plan なし構造検証）の 2 口。
- `exporter.rs` — `FfmpegExportService`（ffmpeg `-c copy`。priming 2 入力 →
  失敗時は単一入力フォールバック、partial + ジャーナル + receipt は
  `ExportTransactionFactory`/`OutputReceiptSink` 経由で storage へ）。
- `strong_verification.rs` — `StrongVerificationService`（全復号照合、
  `OutputVerifier` を `Arc` 共有）。

### storage::verified_removal（削除ゲート、fail-closed）

`VerifiedSourceRemovalService::remove_source` は以下をすべて満たさないと
拒否する（1 つでも欠ければ `succeeded=false` + errorCode）:

1. `user_confirmed` — 利用者の確認を引数で受け取る（ui-spec v4 §12）。
   未確認は `not-confirmed`。
2. `attention_candidates_dismissed` — 枠の外の見逃し候補がすべて「不要」
   済み。未消化は拒否。
3. receipt は保存済み域（`receipts/`）から自分で読む。UI から渡された
   値は使わない。対象 range の receipt が無い/未照合/強検証未通過なら
   `receipt-missing`。
4. 削除直前に実体を取り直して receipt の file id と再照合。
5. 範囲が 2 つ以上の保存は学習対象外（除外理由 `MultipleRanges` を
   使える形。学習側の除外は fail-open で潰さない）。

本体の削除（实体削除・残り処理）は R2 の `SourceRemovalService` が担う。
確認条件の中身が本体より先に立ち、満たさなければ本体を呼ばない。

### cli `export` / `verify`（`export_cmd.rs`）

- 引数・終了コード・JSON の形は C# `ExportCommand`/`VerifyCommand` と同じ。
  64bit 整数は文字列、null は省略、時刻は "O" 形式。
- `export` は `--source/--out/--range/--name/--verify/--plan/--plan-out/
  --data-dir` を受理。`--plan` は C# `PlanFile` と同じ PascalCase JSON で、
  Rust 側も `PlanDto` を serde で同形に読み書きする（schemaVersion=1、
  64bit は文字列、"O" 時刻は自前の roundtrip パーサ）。
- 計画は `FfprobePacketIndexer` → `CutPlanner::snap_*` → `ExportPlanBuilder`。
  `ReviewState::Pending` のクリップは builder が計画から除外し、件数が
  減れば CLI がエラーで止まる（確認済みフラグの強制、I2）。
- 容量見積もりは `CapacityEstimator` の `WORKING_*`、保存先の健全性は
  `StorageInspector`、transaction は `StorageTransactionFactory` を
  `TransactionAdapter` で media trait へ適合させて渡す。
  receipt は `ReceiptSinkAdapter` が core `OutputReceipt`（`Timestamp`）→
  storage `domain::OutputReceipt`（`DateTimeOffset`）に橋渡しする。
- `verify` は plan.json / `*.cliptrim-plan.json` 入りフォルダ / 裸 MP4
  フォルダ（構造検証のみ・合格にしない）の 3 経路を C# どおりに。

### 差分試験（crates/cliptrim-cli/tests/differential.rs）

- `export_verify_fixture_report_matches`: 合成素材を両 CLI で `--range
  1.0-3.0` に保存し、export JSON の `ok`/`totals`/`clips[].succeeded`/
  `errorCode`/`audioPrimingMode` と **検証レポートのダイジェスト**
  （check の code/passed/mismatchCount の列）を比較。その後
  `verify <dir>`（plan 経路）の verdict と checks も比較。
  standard と strong の 2 ケース。
- `export_verify_real_sample_report_matches`: 同じ比較を実素材に対して
  （`CLIPTRIM_MEDIA_TESTS=1` のときだけ。実素材は読み取り専用）。
- この worktree には .NET SDK が無く C# CLI が build できないため、
  本環境では SKIP になる（harness の既存仕様どおり）。比較自体は
  SDK のある環境で動く。

### 試験数・検証

- `powershell -File tools/rust-check.ps1` 相当: build（警告 0）/ clippy
  `-D warnings` / fmt / `cargo test --workspace` すべて合格
  （全テスト ok、0 失敗）。
- 実素材の export/verify 試験は `CLIPTRIM_MEDIA_TESTS=1` が必要。
  削除の試験は合成素材のコピーでのみ行う方針は C# と同じ。
- C# 側は未変更。

### 残課題・U2 への申し送り

- **C# 統合テスト 13 件（ExportFailureRecoveryTests）等の 1:1 移植は
  未着手**。differential.rs の export/verify ケースで同等の検証を
  差分でカバーしているが、復旧系の単体移植は別途。
- Backend（U2/アプリ）に必要な口:
  - `FfmpegExportService::run(plan, progress, cancel)` — plan は
    `ExportPlanBuilder::build` で作る。`ReviewState::Pending` は
    builder が落とすので、未確認拒否は呼び出し側の件数照合か
    clip 抽出時に行うこと。
  - `OutputVerifier::{verify, verify_structure}` — verify は plan 必須。
  - `VerifiedSourceRemovalService::remove_source(plan, report, source_path,
    user_confirmed, attention_candidates_dismissed, cancel)` —
    `user_confirmed` と `attention_candidates_dismissed` を UI から
    明示的に渡す口。確認ダイアログの結果をそのまま渡せばよい。
  - storage の具象 `ExportTransactionFactory` / `OutputReceiptStore` を
    media trait に適合させるアダプタは cli の `export_cmd.rs` に
    `TransactionAdapter` / `ReceiptSinkAdapter` としてある。
    backend でも同じ 2 つが必要（共通化するなら storage 側か
    別 glue crate へ出す）。
- `MediaToolLocator` は `Clone` ではないので `Arc` で共有する
  （`FfmpegExportService::new` / `OutputVerifier` も `Arc`）。
- `export` コマンドの `--data-dir` 既定は `ClipTrimPaths::from_base` で、
  `--plan` 読み込み後の `--out` 上書きは C# どおり plan の
  outputDirectory を差し替える。

## 0ae. Rust R5b: 学習パイプライン（記録・学習・提案・cli learn）（2026-11-25）

学習を「動く仕組み」にする部分を移植した。新クレート `cliptrim-learn` に
サービス層を置き、`cliptrim-cli` に `learn` 副コマンド（status/import/eval/
train/suggest）を C# と同じ引数・同じ JSON で実装した。C# 側は無変更。

### 構成（`crates/cliptrim-learn`）

- `shared_task` — C# のホット `Task<T>` 相当。`SharedTask::spawn`（body +
  on_done）、`wait`/`wait_timeout`/`wait_cancel`（20ms ポーリング）、
  `WaitOutcome::{Done,Timeout,Cancelled}`。
- `signal_cache` — `LearningSignalCache`（LRU 3 件、抽出は単一ランナーで直列化、
  実体キー = パス+サイズ+更新時刻の `key_of`）。抽出は注入クロージャ
  `SignalExtractor`（`Fn(&PacketIndex)->Result<BaseSignals,TaskFailure>`）で、
  media への依存を型の外に出した。
- `recorder` — `LearningRecorder`（C# `LearningRecorder`）。保存成功を
  `record_commit(&ExportPlan, &ExportRunResult)` で受けて学習例を更新・
  特徴を非同期で永続化・提案との差分（`note_suggestion`/`PendingSuggestion`）
  とずれ統計の埋め直し。**範囲が 2 つ以上の保存は学習例にしない**
  （除外理由 `MultipleRanges`。v3 ルール・ui-spec v4 §13.1-12）。
  記録対象外（実体キー）は `set_training_excluded` で尊重。スキップは記録
  しない。全経路 fail-open（失敗しても保存を止めない）。
- `trainer` — `LearningTrainer`（C# `LearningTrainer`）。単一実行 +
  保留 1 件の合体（`train_once` で最新データへ追いつく）、`DataSignature`
  変化検知、採否 → `ModelStore` 保存 → 世代の鎖 append + `prune(3)`。
- `suggestion` — `LearningSuggestionService`（C# `LearningSuggestionService`）。
  `suggest`（`SuggestionTask` を即返す非同期）/`suggest_blocking`/`warm_up`、
  自動化レベル評価と `cap`、除外トグル、`panel()`（LearningPanelView）/
  `current()`（LearningStatus）、`rollback_model`/`forget_all`/
  `invalidate_model`、ログ行とステータス通知。
- `settings` — `AppSettingsAutomationLevels`（`AppSettingsStore` →
  `AutomationLevelSettingsSource` のアダプタ。cap 変更を `changed` フックで
  サービスへ伝える）。
- `prefetch` — `PrefetchCoordinator`（レベル 3 で次の録画を先に計算する
  キュー。索引→基礎信号→推論まで先回り、UI 側は `try_take` で取得）。
- `status` — `learning_summary`（学習本数・収集中か・提案をそのまま保存した
  割合・残す長さの分布と「たいてい X〜Y 秒」の帯 = UI のピル/ポップオーバー用）。
- `export_service` — `LearningExportService`（保存ランナーを包む装飾。
  成功結果を recorder へ渡す口。export 本体は R4 の範囲で、`ExportRunner`
  クロージャを注入する形にして R4 の型に依存しない）。
- `convert` — storage DTO（`LearningExample`/`TrainedModel`/`DecoderParameters`
  等）と core の学習型の相互変換。`DateTimeOffset` は core / storage で
  2 系統あるためここで橋渡しする。

### `cliptrim-cli` の `learn`

`status`/`import`/`eval`/`train`/`suggest` を C# `LearnCommand` と同じ引数・
同じ JSON で実装（`crates/cliptrim-cli/src/learn.rs`）。`train` は
評価 → 採否 → 保存 → 世代の鎖まで CLI で完結（`--force` で採否を飛ばす）。
`import` は sessions+receipts から保存済みを取り込む（他は `learning/` 直下
だけを対象にする）。

### C# とのバイト一致で直した点（`cliptrim-storage::atomic_json`）

System.Text.Json（`WriteIndented = true`）と serde_json の出力差を
`serialize()` の 1 か所で吸収した。すべての原子的 JSON 書き込み
（examples/features/models/generations/sessions/receipts/…）に効く:

- **整数値の浮動小数は小数点無し**（STJ は `0`/`1`、serde_json は `0.0`/`1.0`
  と書く）。`to_value` 後に整数の f64 を i64 として出す。
- **構造上の改行は CRLF**（STJ は Windows で `\r\n`）。文字列値中の `\n` は
  エスケープ済みなので実改行は構造上のものだけ。
- 結果、同じ学習データから学習したモデルファイルが C# と内容一致
  （`CreatedAt` を除き全行一致、`bytes.models` の差分 0）。

### 試験

- `cliptrim-learn` 移植試験 **48 件**（C# Integration の 1:1 対応）:
  `recorder_tests` 20（LearningRecorderTests）、`loop_tests` 5
  （LearningLoopTests）、`async_suggestion_tests` 7
  （LearningAsyncSuggestionTests。`Gate` = Mutex+Condvar で抽出器を塞ぐ）、
  `continuation_tests` 11（LearningContinuationTests。レベル遷移・キャップ・
  単一実行合体・fail-open 例外注入）、`serving_path_tests` 1
  （BoostedTrees の保存→再読込→提案の一致）、`eval_path_tests` 4
  （LearningEvalPathTests）。共通素材は `tests/common/`（`synthetic` +
  `dotnet_random` を core の試験から複写、`helpers` に 6 セグメント
  `signals(seed)` を集約）。
- `cliptrim-cli` **8 件**: `cli_learn_train_tests` 4（CliLearnTrainTests.cs の
  移植。実バイナリを子プロセスで呼び JSON を読む）、`learn_differential` 4
  （下記）。共有の種まき道具は `tests/common/mod.rs`。

### 差分試験（C# vs Rust）

`learning/examples`+`learning/features` をストア経由で同じ内容に種まきし、
C# `cliptrim.dll` と Rust バイナリの出力 JSON をキー単位で比較（揮発キー:
`modelId`/`learningDirectory`/`source`/`capturedAt`/`elapsedMs`）:

- `learn status` / `learn eval`: 同じ `--data-dir` を読むだけ → **全一致**。
- `learn train`: 同じ内容の 2 ディレクトリで学習 → JSON 一致、学習後の
  `status`（`bytes.models` まで）も一致。
- `learn suggest`: 両側で学習したモデル + 合成素材（ffmpeg 生成）で
  `ranges`/`model`/`segments` 一致。
- worktree では `.dotnet`/bin が無いので、`git rev-parse --git-common-dir`
  の親（主チェックアウト）の SDK とビルド済み `cliptrim.dll` に
  フォールバックする経路を足した（`CLIPTRIM_DOTNET`/`CLIPTRIM_KEEP_DIFF`
  の環境変数も用意）。

### 決めたこと・fail-open の確認方法

- **範囲 2 つ以上の保存は学習例にしない**（`MultipleRanges` として除外理由を
  残す）。この版の C# 試験は複数範囲を記録する古い期待を持つので、
  移植では v3 ルールに合わせて期待を書き換えた。
- fail-open は「例外注入」で機械確認: continuation_tests で抽出器・ストアが
  panic/Err を返す経路を植え、提案が空・保存が止まらない・ステータス通知が
  継続することを確認（C# と同じ注入点）。
- `-0.0` が JSON で `-0.0` と出るのを防ぐため `learn status` の丸め
  （`round`）で +0.0 に正規化（C# は `0` と出る）。

### 申し送り

- **U2（画面接続）**: `LearningSuggestionService::new(examples, features,
  models, Some(levels), cache)` + `AppSettingsAutomationLevels::new(store)` を
  組み立てれば Backend の口になる。ピルは `current()`、ポップオーバーは
  `panel()`、先回りは `PrefetchCoordinator::update`/`try_take`、
  「学習データを消去」は `forget_all`、巻き戻しは `rollback_model`。
  状態表示の帯・割合は `status::learning_summary`。
- **R4（export）**: 記録係の口は `LearningRecorder::record_commit(&ExportPlan,
  &ExportRunResult)`（core の共有型。R4 固有型に依存しない）。包み方は
  `export_service::LearningExportService`（`ExportRunner` クロージャを装飾）
  を使うか、保存成功点から `record_commit` を直接呼ぶかのどちらでもよい。
  `note_suggestion` は提案表示時、`set_training_excluded` は実体キーでの
  記録対象外切替時に呼ぶ。
- **差分試験の拡張**: `learn import`（sessions+receipts が必要）と実素材の
  suggest は未対象。`CLIPTRIM_KEEP_DIFF=1` で突き合わせ後のディレクトリを
  残せる（models/generations の手検証用）。

## 0af. Rust R4b: 統合試験の移植と組み立ての共通化（2026-11-25）

0ad の残課題だった C# `tests/ClipTrim.IntegrationTests` の移植と、cli に
閉じていた保存→検証→強検証→削除の組み立てを新 crate
`crates/cliptrim-pipeline` へ移した。

### cliptrim-pipeline（media と storage の両方に依存する glue crate）

- `adapters.rs` — `TransactionFactoryAdapter`（storage
  `StorageTransactionFactory` → media `ExportTransactionFactory`）と
  `ReceiptSinkAdapter`（`OutputReceiptStore` → media `OutputReceiptSink`）。
  cli `export_cmd.rs` にあった `TransactionAdapter` / `ReceiptSinkAdapter`
  の移設で、backend（U2）からも同じものを使う。
- `convert.rs` — core `ExportPlan`/`ExportClip`/`Timestamp` ⇔ storage
  `domain::*` の変換。receipt の core `Timestamp` ⇔ domain
  `DateTimeOffset`（Unix epoch ticks 基準のずれ）の橋渡しもここ。
- `receipt_verification.rs` — C#
  `ClipTrim.Desktop.Services.ReceiptVerificationService` の移植。
  `StrongVerificationDriver` trait（内側の強検証実行体）を差せるので
  試験では制御可能な実装を使う。`SpawnStrongVerification` が実体側。
  receipt 永続化が終わるまで `ready` を出さない fail-closed は C# どおり。
- `services.rs` — `ExportServices`（locator / exporter / verifier /
  receipt store / removal / receipt verification を一括で組み立てる口）。
- cli は `export_cmd.rs` からアダプタと receipt 記録を消し、
  `ExportServices` を呼ぶだけにした。コマンド挙動と JSON は不変
  （差分試験 7 件が一致）。

### 移植した試験（cliptrim-pipeline/tests、52 件）

- `export_contract_tests.rs`（7）— C# `ExportContractTests`。標準検証・
  strong・receipt・partial 後始末・pre-cancel・実素材。
- `export_failure_recovery_tests.rs`（13）— C# `ExportFailureRecoveryTests`。
  `FailingBeginFactory` / `FailingCommitFactory`（InProcTransaction 相当
  のフェイク、crash・disk full の注入）で Begin/Commit 失敗、出力先
  塞がり、receipt 後 rename 前失敗、partial・入力消失、元差し替え、
  partial+ジャーナル残骸からの再起動回復、長い日本語パス。
- `verification_and_removal_tests.rs`（17）— C# `VerificationAndRemovalTests`。
  サンプル表⇔ffprobe 一致・fast path 使用/不使用・標準/強検証・
  audio priming・SourceRemovalService の全拒否理由・削除成功。
- `verified_source_removal_tests.rs`（6）— C#
  `VerifiedSourceRemovalServiceTests`。強検証失敗・元差し替え・元消失・
  未確認・見逃し候補未処理・削除成功。
- `receipt_verification_tests.rs`（9）— C#
  `ReceiptVerificationServiceTests`（Theory 展開込み）。run_id/plan_id
  照合・receipt 引き上げ・fail-closed・listener 差し替え。
- 学習記録係の試験は R5b が並行移植のため対象外。実素材は読み取り
  専用、削除は合成素材のコピーのみ（C# と同じ方針）。

### 見つけた不具合と修正

- `crates/cliptrim-media/src/export/sample_table.rs` の `read_moov` が
  moov ボックスの payload だけを読んで `MoovBox::decode` に渡して
  おり、先頭の `mvhd` で常にデコード失敗（`try_read` が `None`）して
  いた。ヘッダー込みのボックス全体を渡すよう修正。これにより
  サンプル表 fast path が実際に有効になり、標準検証で
  `last_source_packet_source() == "mp4-sample-table"` になることを
  試験で確認した（これまでは無条件に ffprobe へフォールバックして
  おり、結果は同じだが packet 走査の高速化が効いていなかった）。
  `native/mp4.rs` の `read_header` と同じ読み方に揃えた。

### 検証

- `powershell -File tools/rust-check.ps1` — build（警告 0）/ clippy
  `-D warnings` / fmt / `cargo test --workspace` すべて合格。
- 差分試験 `cargo test -p cliptrim-cli --test differential` を
  `CLIPTRIM_DOTNET`（本チェックアウトの .dotnet）+
  `CLIPTRIM_MEDIA_TESTS=1` で実走: 7 件すべて pass、SKIP なし。
  並列実行では dotnet build が obj/DLL を掴み合って SKIP になる
  ことがあるので `--test-threads 1` で確認した。
- 実素材系の試験は `CLIPTRIM_MEDIA_TESTS=1` 必須（C# と同じゲート）。

## 0ah. Rust R6a: Rust 版の配布物（2026-11-25）

計画 §5 R6 のうち、配布物スクリプト部分。C# 版 `tools/publish-app.ps1`
（0t 節）に対応する `tools/publish-rust.ps1` を作った。画面
（cliptrim-app）は U2 が並行作業中のためコードは触らず、ビルドして
入れるだけ。

### 作ったもの（tools/publish-rust.ps1）

手順は publish-app.ps1 と同じ流れ:

1. `cargo build --release --locked -p cliptrim-cli -p cliptrim-app`。
   `CARGO_TARGET_DIR` と sccache の扱いは rust-check.ps1 と同じ
   （未設定なら `%LOCALAPPDATA%\cliptrim-target\<checkout hash>`、
   sccache は `CLIPTRIM_USE_SCCACHE=1` 以外では外す）。
2. 配置フォルダー（既定 `out\dist-rust\ClipTrim`、`-InstallDirectory`
   で変更）へ `cliptrim-app.exe`・`cliptrim.exe` を置く。
   配置先が空でも前回の出力（build-info.json あり）でもなければ、
   誤指定として中断して中身を消さない。
3. `tools/fetch-media-tools.ps1` の固定版（展開物が無ければ自動取得、
   SHA-256 検証は fetch 側）から ffmpeg/ffprobe を `tools\ffmpeg\bin`、
   mpv（+mpv.com）を `tools\mpv` へ同梱。cliptrim-media
   `tools.rs` の解決候補（`tools\ffmpeg\bin`、`tools\mpv`）と同じ配置。
   `-FfmpegPath` 等で個別差し替えも可（その場合 PinnedTools=false）。
4. `licenses\` に FFmpeg LICENSE/README・mpv LICENSE.GPL・
   `THIRD-PARTY-NOTICES.txt`・`RUST-THIRD-PARTY.txt`（後述）を置く。
5. `build-info.json`（作成時刻・win-x64・release・rustc 版・workspace
   版・ツール版・PinnedTools・git rev・SourceTreeDirty）を書く。
6. `-ZipPath` で `Compress-Archive` の zip を出す。最後に
   ファイル数と合計サイズを表示する。

### RUST-THIRD-PARTY.txt

cargo-about は未導入・about.toml も無いため、簡易版を生成する:
`cargo metadata --format-version 1 --locked --offline` の出力から、
パッケージ先頭の固定キー順（name/version/id/license）を正規表現で拾い、
`id` が `path+` 始まりでないもの（= registry/git の外部依存）を
`name version  license` で列挙（全 target・dev 含む網羅版、今回 818 件）。
cargo-about と about.toml が揃えばそちらで生成する経路も残してある。

### はまった点（PowerShell 5.1）

- `param()` の既定値式では `$PSScriptRoot` が空になる。既定の配置先は
  本文で決める（publish-app.ps1 は既定値に LOCALAPPDATA しか使わず
  この問題に当たっていない）。
- `$ErrorActionPreference='Stop'` 下で外部コマンドの stderr を
  `2>$null` にリダイレクトすると、stderr の各行が ErrorRecord 化して
  NativeCommandError でスクリプトごと落ちる。`cargo about` 未導入の
  検出に実行するとこれで止まった。サブコマンドの有無は
  `Get-Command cargo-about.exe` で判定する形にした
  （リダイレクトしない stderr は落ちない。cargo build の "Compiling" が
  通ったのはこのため）。
- `ConvertFrom-Json` は依存数百件の cargo metadata（数 MB）で数分かかる
  ため、上記の正規表現方式にした。
- 日本語を含むので UTF-8 BOM 付きで保存（publish-app.ps1 と同じ。
  rust-check.ps1 の注記参照）。

### 配布物の実測（2026-11-25）

- `out\dist-rust\ClipTrim\`: **13 ファイル・368.7 MB**
  （cliptrim-app.exe 19.8・cliptrim.exe 3.1・mpv.exe 152.3・
  ffmpeg.exe 96.8・ffprobe.exe 96.6・licenses\・はじめに.txt・
  build-info.json）
- `out\dist-rust\ClipTrim-rust-win-x64.zip`: **139.5 MB**
- C# 版（0t.3）は 527 ファイル・561.8 MB / zip 215.5 MB。
  ツール 3 本（約 346 MB）が共通で、差は .NET 10 + Windows App SDK の
  同梱分（約 216 MB）と同程度。

### 自己完結の確認（最小環境）

`PATH=C:\Windows\System32` のみ・`CLIPTRIM_TOOLS_DIR`/`CLIPTRIM_MPV` 無し・
`CLIPTRIM_DATA_DIR` を一時フォルダーに隔離して、配置フォルダーの exe を実行:

- `cliptrim.exe probe D:\obs\2026-11-04 17-54-47.mp4 --no-sha256` →
  ffmpeg/ffprobe **8.1.1-essentials_build**（同梱物、stderr の版表示で確認）
  を解決し、JSON 出力・exit 0。開発環境のツールには依存しない。
- `cliptrim-app.exe --bench <tmp>\bench.json --exit-after-bench` →
  合成シーンを 360 フレーム駆動して JSON を書き exit 0
  （first_paint 665ms・work p50 1.08ms）。`mpv_active=false` — 現在の
  FakeBackend 経路では mpv 埋め込み自体は起きない。

### 検証・残課題

- `powershell -File tools/rust-check.ps1` 全合格。
- 残課題: app が U2 で本物 Backend につながったあと、mpv 埋め込み・
  ffmpeg 書き出しを含む実経路で配布物を再確認すること。
  真のクリーン環境（別 PC・VM）での確認は C# 版と同様に未実施。
  vcruntime 等の VC 再頒布は Windows 標準搭載に依存している
  （必要になったら同梱を検討）。


## 0ag. Rust U2: 画面を本物の Backend（RealBackend）につなぐ（2026-11-25）

`crates/cliptrim-app` を FakeBackend から本物の処理へつないだ。計算（索引・保存計画・保存・
検証・強検証・削除ゲート・学習）は書き直さず、media / storage / learn / pipeline の既存部品を
組み立てるだけにした。FakeBackend は同じ口に合わせて残し、試験と場面づくり（`--fake`）に使う。

### RealBackend の構成（`src/real/`）

- `mod.rs` — 組み立て（`ExportServices`・`FfmpegThumbnailService`・`LearningSuggestionService`・
  `LearningRecorder`・`LearningTrainer`・`AppSettingsStore` 1 つを共有）と `Backend` の実装。
  共有の状態（`State`）を Mutex で持ち、結果を置いて `BackendEvent` を積む。`drain_events` は
  連続する `RecordingsChanged` を 1 つにまとめる
- `media.rs` — 一覧（`RecordingFolderService`）・probe（ネイティブ → ffprobe）・索引
  （`NativePacketIndexer` → だめなら `FfprobePacketIndexer`）・帯のサムネイル（キーフレームだけを
  1 回の ffmpeg で 24 枚）と吹き出しのサムネイル（安全境界すべて、上限 480）・波形（symphonia →
  ffmpeg）・提案（索引を待って `suggest`、45 秒で打ち切り = 提案なし。fail-open）。裏のスレッド
  1 本でフォルダーの見張り（2 秒。名前・大きさ・更新時刻の指紋が変わったときだけ「録画中か」まで
  読む）・一覧の長さ・行のサムネイル・「これから」先頭 3 本の提案の先回り
- `save.rs` — 保存（cli `export` と同じ順序: 索引 → SHA-256 → core の吸着 → `ExportPlanBuilder` →
  空きの確認 → `exporter().run` → 標準検証 → receipt）、強検証（1 本ずつ。
  `ReceiptVerificationService` が receipt を Strong に上げてから Ready）、削除
  （`ExportServices::remove_source`。プレーヤーが閉じきる前の共有違反 `in-use` だけ 300ms おきに
  10 回までやり直す）、保存先（設定、無ければリプレイのフォルダーの Clips。`inspect_storage`）
- `ledger.rs` — 画面専用の控え `app\saved.json`（保存済みの印・範囲・出力・盛り上がり・照合の
  世代・削除済み）と計画 `app\plans\<planId>.json`（`cliptrim_pipeline::plan_file`。C# `PlanFile`
  と同じ形）。C# 版は計画をメモリにしか持たず再起動すると片付けられなかったが、これで再起動後も
  片付けられる。削除の可否は receipt（保存領域）が正本で、控えは根拠にしない
- `attention.rs` — 枠の外の盛り上がり（C# `DiscardReviewCoordinator` の移植）。提案の「残す」確率
  0.5 以上（C# は 0.2。片付けのゲートには多すぎた）、モデルが無い時期は残した範囲のどこより音が
  大きい区間。1 秒以上・最大 5 件

### Backend 口の変更（ui-spec v4 §12・§13.1、U1 の要望）

| 口 | 変更 |
| --- | --- |
| `delete_source(path, &RemovalConfirmation)` | 利用者の確認と、片付け画面が見せた照合の世代（`DeletableRecording::verification_generation`）を渡す。違えば拒否 |
| `dismiss_attention` | 控えに記録（再起動後も残る） |
| `skip_recording` / `RecordingState::Skipped` | 学習には記録しない。「これから」の末尾に「スキップ」 |
| `estimate_kept_bytes(path, ranges)` | 索引の圧縮パケット量（core `CapacityEstimator` の `sample_bytes`）。実素材で保存結果と一致（264,476,070 B ≒ 表示 264 MB） |
| `output_dir()` / `set_last_output_dir` | 保存先の 1 行（既定かどうか・空き・保存できない理由） |
| `LearningInfo` | `enabled`・`histogram_bounds_seconds`（learn の `LearningSummary` に足した）・`is_collecting()` |
| `BackendEvent` | `ExportFinished`・`VerificationProgress`・`SourceRemoved` |
| `ExportRequest.clips[].review` | 範囲ごとの確認済み。**すべて `Approved` でなければ拒否**（手で作った範囲も。§13.1-11） |
| `thumbnail_at` | キャッシュ方針を明記（0.5 秒刻み → 手前の安全境界の 1 枚、ディスクと録画ごとのメモリ。画面は 96 枚） |

`Controller` は `Box<dyn Backend>` を持つ（ジェネリックをやめた）。

### 画面（§13.1 の残り）

- 範囲の最短は安全境界 1 区間（3 秒をやめた）。プリセットの押下は「その秒数で吸着した位置と一致」
  でも判定（OBS の 2 秒ごとのキーフレームで「最後の 30 秒」が 32 秒になっても押下に見える）
- Ctrl+Z / Ctrl+Y（Ctrl+Shift+Z）。いま開いている録画の範囲の編集だけ、50 段、録画を移ると消える。
  押しただけの枠は段に積まない
- 索引ができるまで枠と暗がりを出さず「準備しています」。索引のあと提案を最大 2.5 秒待ってから
  確認再生を始め、遅れて届いた提案は未操作なら置き換えて流し直す
- 失敗は「これから」に戻して行に「保存できませんでした」、保存できない録画は「この録画は保存
  できません」で保存を閉じる、削除済みは一覧から外し、削除が終わってから「N 本を削除しました・
  X 空きました」
- 一覧の見出しの「D:\obs」と、片付けの上の「保存先 …」の 1 行を押すとフォルダー選択。空き不足は
  その行に赤で理由
- 通知のチェックは完了（保存・削除）だけ。録画を開いている画面では操作行の上（下から 84）に出す
- 学習のピルは無効なら出さず、収集中は灰色の点。分布の黄色は「たいてい」の帯と重なる棒だけ、
  軸は分布の両端の秒
- 提案が無い録画では「提案」プリセットを出さない。一覧の行 id は本数ぶん作る（実フォルダーは 60 本）

### mpv

試作の IPC コード（`player/mpv.rs` の自前実装）を捨て、R5 の `MpvPlaybackController` を専用スレッド
1 本で呼ぶ形にした（シークは位置が届くまで待つ同期 API なので、溜まったシークは最後の 1 つに
まとめる）。位置は `on_position_changed`。画面の決まり（`--keep-open` など）は
`additional_arguments` で足した。mpv の場所は `MediaToolLocator::resolve`（`try_resolve` は既定の
場所 Program Files\MPV Player を見ないので使わない）。削除の前に `PlayerCmd::Unload`（mpv `stop`）
で元の録画を閉じる。

### 起動（main.rs）

`RealBackend::open_default()`（`%LOCALAPPDATA%\ClipTrim`、`CLIPTRIM_DATA_DIR`）。前回のフォルダーは
設定の `LastRecordingsDirectory`（storage に追加。C# は知らないキーを無視する）。`--dir` で指定、
`--fake` で合成データ。実機確認用に `--auto-save N` / `--auto-delete`（利用者と同じゲートを通る
自動操作）。`CLIPTRIM_DEBUG_EVENTS=1` で Backend の通知を標準エラーへ。

### core 以外の crate への変更（最小限）

- storage `settings`: `LastRecordingsDirectory` と `preview_volume_setting()`（未設定を区別。画面の
  既定 40% と storage の既定 0.8 が違うため）
- pipeline: `plan_file`（cli `export_cmd.rs` の PlanFile をそのまま移した。cli は呼ぶだけ。JSON 不変）
- learn `status`: `histogram_bounds_seconds`（軸の文字と黄色の棒の判定に必要）
- cli: 上の移設に伴う import の整理だけ

### 実機確認（D:\obs、60 本、1920×1080 120fps HEVC）

実データを汚さないよう、`%LOCALAPPDATA%\ClipTrim` の receipts・sessions（C# 版のデータ）を一時の
データ置き場へ複製し、保存先も一時フォルダーにした。`cliptrim learn import` で C# のセッションから
取り込めた学習例は 1 本だけ（強検証済み receipt と対応するのが 1 本）なので、提案は出ず
「収集中・最後の 30 秒」の fail-open 経路で確かめた。

- 開く → 索引・サムネイル帯・波形 → 確認再生 → 「保存して次へ」→ 保存（264 MB、見積もりと一致）→
  学習に記録（学習 1 → 2 本）→ 強検証 → 片付けの欄「保存を確かめた 1 本を削除すると 264 MB
  空きます」→ 片付け画面（盛り上がり 1 か所で削除は閉じる）まで。実素材は削除していない（60 本のまま）
- 削除まで: D:\obs から小さい 2 本を一時フォルダーへコピーし、別のデータ置き場で保存 → 強検証 →
  片付け → 削除を 18 秒で通した（クリップ 2 本は残る、通知「2 本を削除しました・66 MB 空きました」）
- スクリーンショット: `crates/cliptrim-app/screenshots/u2-*.png`（準備中・確認中・確認済み・照合済み・
  片付け・削除後・学習のポップオーバー、ダーク / ライト）
- 性能（release、1440×900、`--bench` 3 回、`u2-bench-*.json`）: 端のドラッグ中の 1 フレームの作業時間
  p50 2.5–2.6 ms / p95 3.5–3.8 ms、フレーム間隔 p50 3.5 ms / p95 4.6–5.1 ms。最初の描画は
  プロセス生成から 271–287 ms、最初の映像（mpv が最初の位置を報告）593–611 ms
- 待機中 CPU（1 コア換算、30 秒）: アプリ 2.4%・mpv 0.00%。合成データや空のフォルダーでも 1.3%
  （画面の 100ms の見回りと描画側の基礎分）で、通知は起動直後の数件しか出ていないことを確かめた

### 試験

- app: 単体 66（model 47・controller 11・fake 7 ほか。最短 = 境界 1 区間、元に戻す 50 段、索引待ち、
  提案の後着、スキップ、失敗、通知のアイコン、見せた世代の拒否、プレーヤーを閉じてから削除、
  保存先の変更、プリセットの押下、mpv のシークのまとめ、控え、盛り上がり）
- app 結合 `tests/real_backend.rs`: 確認の無い保存・記録の無い削除の拒否と設定の持ち越し（常時）、
  合成素材で開く → 索引 → 見積もり → サムネイル・波形 → 提案なし → 保存 → 強検証 → 再起動 → 世代
  違いの拒否 → 盛り上がりの「不要」→ 削除 → 削除済みは保存し直せない（`CLIPTRIM_MEDIA_TESTS=1`）
- storage 1・learn 2 を追加

### 残課題

- 確認再生は U1 のまま「範囲を 3.2 秒でなぞるシーク」。ui-spec §3.3 の「始まり 3 秒を等速 → 中ほど
  4 倍速 → 終わり 3 秒を等速」の実再生（mpv の速度と位置に従う）にはしていない
- 実データでは学習例が 1 本しか取り込めず、提案ありの経路は合成の試験と FakeBackend でしか見て
  いない（モデルが育てば同じ口で出る）
- 「準備中」（`RecordingState::Preparing`）の行の文言「提案を計算中」は未表示（Rec に状態が無い）
- 待機中 CPU の基礎分 1.3%（100ms の見回り）は U1 から。イベント駆動の起こし方にすれば下げられる
- ~~storage の設定読み込みは BOM 付き UTF-8 の settings.json を読めず既定値で開く~~ → 0aj で解消

## 0aj. Rust R6b: BOM 許容と VC ランタイムの同梱（2026-11-25）

0ag・0ah の残課題を片付ける回。画面側（cliptrim-app の ui/・model.rs・controller.rs）は
別作業なので触っていない。

### UTF-8 BOM の許容

settings.json の先頭に BOM（EF BB BF）があると serde_json が弾いて既定値に戻っていた。
`cliptrim-core/src/serde_util.rs` に `strip_utf8_bom` / `strip_utf8_bom_bytes` を置き、
ファイル由来の JSON 読み込みへ一括で適用した:

- storage `atomic_json::read`（sessions・receipts・saved.json など全ての原子的 JSON が対象）
- storage `settings::load_file`（settings.json）
- pipeline `plan_file::load`（plan.json / `--plan-out`）
- media `cache.rs` の `parse_probe_cache` / `parse_index_cache`（probe/index キャッシュ）

書き込み側は C# と同じく BOM なしのまま。ツール stdout 由来の `from_str` / `from_slice`
（ffprobe・ffmpeg の出力）は BOM が付かないので対象外、`feature_store`・`thumbnail` の読み込みは
バイナリで対象外、と横断で確認した。試験は storage（atomic_json・settings）・pipeline
（plan_file）・media（cache）に BOM 付きで読める・BOM 無しと同じ値になるケースを追加。

### VC ランタイム: 静的 CRT を試して却下し、app-local 同梱にした

dumpbin で release exe を見ると `vcruntime140.dll` への依存があった（msvcp140 系は無し。
`api-ms-win-crt-*` は Windows 同梱の UCRT フォワーダで配布不要）。

まず指示どおり静的 CRT（x86_64-pc-windows-msvc に `-C target-feature=+crt-static`、
`.cargo/config.toml` で target 限定）を試したが、**却下した**。理由: 静的リンクの UCRT
（libucrt）の数学関数は `ucrtbase.dll` と結果が 1 ulp 以上ずれることがあり、cliptrim-core の
differential tests（C# との一致を EPS=1e-9 で見る 4 件中 3 件）が小さな浮動小数点差で落ちた。
同じ試験は動的 CRT に戻すと全合格する。C# と同一の CRT（= OS の ucrtbase.dll）を使うのが
数値一致の前提なので、静的 CRT はこの製品では使えない。

代わりに Visual Studio の再頒布可能 DLL を exe と同じフォルダーへ置く app-local 方式を
`tools/publish-rust.ps1` に入れた。`Resolve-VcRuntimeDirectory` が vswhere →
`VC\Redist\MSVC\<最新ver>\x64\Microsoft.VC*.CRT` を探し（見つからなければ System32）、
`vcruntime140*.dll`・`msvcp140*.dll`・`concrt140.dll`・`vccorlib140.dll` を配布物へ写す。
`vcruntime140.dll` が無ければ publish を失敗させる。バージョンとファイル一覧は
build-info.json の `VcRuntimeVersion` / `VcRuntimeFiles` に残し、THIRD-PARTY-NOTICES にも記載。
再頒布自体は VS の redist 規約どおり（そのままコピー・署名は Microsoft のもの）。

### 配布物の再確認（最小環境）

`out\dist-rust\ClipTrim`（23 ファイル・374.4 MB）を `PATH=C:\Windows\System32` のみ・
`CLIPTRIM_DATA_DIR`=一時フォルダーで動かした。素材は D:\obs の小さい 2 本（23 MB / 43 MB）
を一時フォルダーへコピーしたもの（実素材は削除していない）。

- `cliptrim probe` / `index`: 同梱 ffprobe が exe 隣の tools から解決され、HEVC 2560x1440
  240fps・AAC 48k の解析と 20500 パケットの索引が通る
- `cliptrim export --range 0-8 --verify strong`: **14 チェック全合格**（plan も保存）
- `cliptrim verify <plan.json> --verify strong`: 単体でも Strong 合格
- `cliptrim export --range 10-20 --verify strong`（途中からの切り出し）: 保存は成功・
  Standard は 13 項目合格だが、in-export の Strong で AudioPayload が 470 件不一致。
  これは**仕様どおり**: この素材は音声トラックの編集情報（elst）が提示範囲を変えているため
  `describe_priming_unavailable` が AAC priming の物理保持を諦めて `fallback-single-input`
  へ戻す。計画が priming を要求して出力に無い場合は不合格にする、というテスト固定の判定
  （0t 節・C# の FfmpegExportService と同じ判定・同じ文言）。つまり C# と同じ結果
- `cliptrim-app.exe --dir <素材dir> --open 0 --auto-save 1`（--bench なしで保存まで待つ）:
  索引・サムネイル・波形を生成し、mpv が実際に映像を出し（下記 bench の mpv_active=true）、
  確認再生の完了後に自動で保存。`Clips\sample1_clip01.mp4`（6.45 MB）が作られ、receipt は
  **`VerifiedLevel=Strong`・`Verified=true`**。app の強検証は ReceiptVerificationService が
  実際に書かれた内容（fallback 後の effective clip）を照合するため、fallback-single-input の
  出力でも合格する（保存したものが正しいかの検証で、C# と同じ）

### サイズ・起動時間

- cliptrim-app.exe 23.8 MB / cliptrim.exe 3.11 MB（R6a 時は 19.8 MB / 3.1 MB。app が育った分）
- VC ランタイム DLL 10 本で約 1.75 MB（vcruntime140.dll 他、14.50.35710.0）
- 配布フォルダー合計 374.4 MB・23 ファイル（ffmpeg 約 190 MB・mpv 約 152 MB・licenses 込み）
- 起動（release・最小環境・`--bench` 計測）: main まで 55 ms・最初の描画 381 ms・
  最初の mpv 映像 793 ms・mpv_active=true（`--bench` ではタイムライン端ドラッグ・ホバーの
  フレームも p50 作業 1.6 ms・p95 3.1 ms で、U2 と同程度）

### 残課題

- BOM 許容は読み込み側のみ。書き込みは C# どおり BOM なし（意図どおり）
- 静的 CRT は使えないので `vcruntime140*.dll` の同梱をやめる口は今のところ無い
  （UCRT は OS 同梱、vcruntime は必須。再頒布 DLL 経由が正解）
- AAC priming の fallback-single-input 自体は素材（elst 付き）由来の既知動作で、
  in-export `--verify strong` では AudioPayload が落ちる（仕様）。app 経路の receipt 検証は
  effective clip 基準で合格する
- 0ag の残課題（確認再生の実再生化・Preparing 行の文言・待機 CPU 1.3%・学習例 1 本）は未対応のまま

- storage の設定読み込みは BOM 付き UTF-8 の settings.json を読めず既定値で開く（実機確認の準備で
  気づいた。C# は BOM なしで書くので実害は小さい）

## 0ai. Rust U3: 確認再生を本物の再生にし、待機中の見回りをやめる（2026-11-25）

0ag（U2）の残課題のうち、確認再生・一覧の「提案を計算中」・待機中の見回りを片付けた。変更は
`crates/cliptrim-app` だけ（Backend の口に 2 つ足した）。

### 確認再生（ui-spec v4 §3.3）

- `src/review.rs`（新規。GPUI にもプレーヤーにも依存しない）
  - `Plan`: 1 つの範囲の流し方。20 秒を超える範囲は「始まり 3 秒を等速 → 中ほどを 4 倍速 →
    終わり 3 秒を等速」、20 秒以下は全編を等速（線と文言は 30 / 50 / 20% の区切り。文言は
    「中ほどを再生中」を足した）、端の確認再生は始まりと終わりだけ（中ほどの線は即座に満たす）
  - `Run`: プレーヤーが報告した位置で区間を進める。区間の終わり（1 コマ + 素材の time_base の
    1 tick の手前）に届いたら次へ。前進が「1 秒 × 速度」を超えた（飛ばした）・戻った・3 秒動かない
    ときは中断して済みにしない（C# `ReviewCoordinator.OnPositionChanged` と同じ考え方。刻みは
    索引の time_base とフレーム間隔から取る）。録画の末尾で終わる範囲は、mpv が最後のフレームで
    止まる（`--keep-open`）ので、終わりの 0.5 秒以内で 0.4 秒止まったら着いたとみなす
  - `SimPlayer`: 実ファイルが無いとき（FakeBackend・試験）の模擬の再生。mpv と同じ命令（シーク・
    再生 / 停止・速度）に従い、時間 × 速度で位置を進める
- Model は自分の時計で確認再生を進めなくなった（U1・U2 は 3.2 秒でなぞるシーク）。`tick` に
  渡されるプレーヤーの位置（mpv の `time-pos` の通知、無ければ `SimPlayer`）だけで進むので、
  合成の映像でも実再生でも同じ流れになる。作用に `Effect::Speed`（→ `PlayerCmd::Speed` →
  mpv `set_speed`）を足した
- 確認済みは**範囲ごと**（範囲の値で控える `confirmed: Vec<Range>`）。範囲を足したら足した範囲だけを
  流し、2 つ以上なら選んでいる範囲 → 次の未確認、と順に全部流す。元に戻すで確かめた範囲に戻れば
  確認済みに戻る。端だけを動かしたとき、動かす前の範囲を確かめていなければ 3 段すべてを流す
- 利用者の再生・シーク・コマ送りで中断（プレーヤーを止めて速度を 1 に戻す）、Enter で始め直す
  （U2 までは Enter が「確かめ終わると保存できます」の通知だった）。済んだ確認は範囲を変えるまで保つ。
  音量・消音は確認再生中もそのまま効く（止めない）
- **シークの済みを待つ**: mpv の位置の通知は、シークを送ってから届くまでの間も古い位置（4 倍速で
  先へ進んでいる）を出す。プレーヤーはシークに番号を振り（`Cmd::Seek(t, id)`）、制御スレッドが
  `seek_done` を進めるまで `Player::time()` は None を返す。まとめて捨てたシークも後のシークが
  済めば済み。失敗しても済みにする
- **中ほど → 終わりは区間の頭へ戻す**: 実機で、速度を 4 → 1 にする命令が効くまで約 300ms（4 倍速の
  まま約 1.1 秒）進み、終わりの 3 秒のうち 1 秒が早送りになっていた（終わりの段が 2.0 秒で済んでいた）。
  遅くなる切り替えでは区間の始まりへ正確にシークしてから等速にする。速くなる切り替え（始まり →
  中ほど）は遅れても等速で少し長く見るだけなので戻さない
- 通常再生も位置が 1.5 秒動かなければ止める（mpv は録画の末尾で最後のフレームに止まり、終わりの
  時刻に届かないので、止めないと毎フレームの描画が続いていた）

### 一覧の「提案を計算中」

`Rec::preparing`（`RecordingState::Preparing`）と、開いている録画の提案待ち（`sug_pending`）の
行に「2:59・提案を計算中」（ui-spec v4 §6 の案どおり）。FakeBackend も提案のジョブが動いている
録画を `Preparing` で返すようにした。

### 待機中の見回りをやめた

- Backend の口: `set_waker(Waker)`（通知を積んだら呼ぶ起こし口。どのスレッドからでも）と
  `next_poll()`（通知が無くても次に `drain_events` を呼んでほしいまでの時間。時間で進む
  FakeBackend のジョブ用。RealBackend は None）。RealBackend は `Shared::emit` で起こし口を呼ぶ
- 画面: `async_channel::bounded(1)` の受け手を GPUI の前景タスク 1 つで待ち、起こされたときだけ
  `poll`（通知の取り込み）。時刻の予約（通知の期限・FakeBackend のジョブ・実機確認の自動操作）は
  `schedule_wake` が予約済みより早いときだけタイマーを足す。U1 からの 100ms ごとの見回りは消した
- 待機中（確認が済んで止まっている）に、画面の `poll` も描画も 1 回も走らないことを確かめた
  （起動 25 秒以降 0 回）
- 実測（release、D:\obs、1440×900、背面、確認再生が済んでから 30 秒、1 コア換算、U2 のビルドと
  交互に計測）:

  | | 1 回目 | 2 回目 | 3 回目 | 平均 |
  | --- | --- | --- | --- | --- |
  | U2（100ms の見回り）実録画 | 3.33% | 2.45% | 2.19% | 2.66% |
  | U3（通知で起こす）実録画 | 2.24% | 2.66% | 2.81% | 2.57% |
  | U2 `--fake` | 2.29% | 1.98% | | 2.14% |
  | U3 `--fake` | 1.72% | 2.71% | | 2.22% |

  mpv は 0.00–0.05%。**見回りをやめても計測のばらつき（±0.5%）を超える差は出なかった**。
  U2 の記録の 2.4% から下げることはできていない
- 残る分の正体: スレッドごとの CPU 時間を測ると、待機中に動いているのは 2 本だけで、主スレッド
  （約 2.3%）と GPUI の `VSyncProvider`（約 0.7%）。gpui-pre-windows の vsync スレッドは垂直同期の
  たびに全ウィンドウへ `RedrawWindow(RDW_INVALIDATE)` を送り、主スレッドが `WM_PAINT` →
  `on_request_frame` を受ける（描くものが無くても）。この機械のモニターは 280Hz なので毎秒 280 回。
  アプリ側の見回り（毎秒 10 回の `drain_events`）はこれに比べて小さく、U2 の「基礎分 1.3% は
  100ms の見回り」という見立ては違っていた。これ以上下げるには GPUI 側（描くものが無い間は vsync
  スレッドを止める・無効化を送らない）に手を入れる必要がある

### 実機確認（D:\obs、1920×1080 120fps HEVC）

データ置き場は `CLIPTRIM_DATA_DIR` で一時フォルダー（実素材は削除していない。保存もしていない）。
`CLIPTRIM_DEBUG_REVIEW=1`（`=all` で毎フレーム）で段の移り変わりを標準エラーへ出す。

最初の録画（範囲 47.917–79.350、31.43 秒、提案なしの「最後の 30 秒」）:

| 段 | 再生位置 | かかった時間 | 実効の速さ |
| --- | --- | --- | --- |
| 始まり | 47.917 → 50.933 | 3.29 s | 1×（最初のシークと再生開始の遅れ約 0.3 s を含む） |
| 中ほど | 50.933 → 76.350 | 6.57 s | 3.87×（25.42 秒ぶん。切り替えの遅れで頭の約 0.3 s は等速） |
| 終わり | 76.350 → 79.350 | 3.18 s | 1×（区間の頭へのシーク約 0.2 s を含む） |
| 計 | | 13.04 s | 仕様の 3 + 25.43 / 4 + 3 = 12.36 s |

直す前（速度を変えるだけ）は終わりの段が 2.0 s で、76.43 → 77.55 を 0.3 s で進んでいた。

スクリーンショット（`crates/cliptrim-app/screenshots/`）: `u3-review-head-dark.png`（始まり）・`u3-review-middle-dark.png`（中ほど・4 倍速）・
`u3-review-tail-dark.png`（終わり）・`u3-confirmed-dark.png`（確かめました・保存が開く）・
`u3-review-light.png`（ライト・中ほど）。「提案を計算中」の行は実データでは学習のモデルが無く
先回りがすぐ終わるため撮れていない（単体試験で確かめた）

### 試験

- app 単体 85 件（model 49・controller 10・review 9・fake 8・mpv 1 ほか）。追加・書き直した分:（review 9: 3 段・短い範囲・端の確認・飛ばし・戻り・シーク待ちの古い位置と
  止まり・末尾で止まる・素材の刻み・止め絵の段 / model: 3 段の文言と線と速度・位置に従う・
  合計 14 秒・短い範囲は等速・端の確認は 6 秒・確かめていない範囲の端は 3 段・シークとコマ送りで
  中断して Enter で再開・飛んだら済みにしない・音量は止めない・通常再生は位置が止まったら止める・「提案を計算中」 / controller:
  画面と同じ道筋（作用 → Controller → プレーヤーへの命令 → 模擬の再生）で確認して保存、範囲 2 つは
  順に全部流す / fake: `next_poll` と `Preparing` / mpv: シークの番号のまとめ）
- app 結合: `emits_wake_the_screen`（RealBackend の通知で起こし口が呼ばれる。見張りのスレッドからも）

### 残課題

- 待機中 CPU の残り（GPUI の vsync による毎秒 280 回の `WM_PAINT`）。gpui-pre-windows に手を入れる
  か、上流に描くものが無い間の vsync 停止を求めるかは指揮役の判断
- 提案ありの経路は実データではまだ見ていない（学習例が 1 本。U2 と同じ）
- 確認再生中にウィンドウが最小化されるなどで描画が止まると、戻ったときの位置の差が「飛ばした」と
  判定されて中断する（安全側。もう一度 Enter）

### 検証

`tools\rust-check.ps1` 全合格（build 警告 0・clippy `-D warnings`・fmt・workspace test）。
D:\obs の実素材は 60 本のまま（削除・保存はしていない）。

## 0ak. Rust U4: 待機中の CPU を下げる（GPUI の vsync）（2026-11-25）

0ai（U3）で残った待機中 CPU の正体だった、gpui-pre-windows の `VSyncProvider` が毎 vsync
全ウィンドウへ `RedrawWindow(RDW_INVALIDATE)` を送る動きを、需要があるときだけに変えた。
C# 版と `crates/` のアプリ側コードは変えていない。

### vendor パッチ

- crates.io `gpui-pre-windows 0.3.12`（checksum `7201762420222d5b5ce5bdf0056996199212a3349bfb2457a3a0238c688681f3`）を
  `vendor/gpui-pre-windows` に取り込み、ルート `Cargo.toml` の `[patch.crates-io]` で差し替えた。
  取り込み元のライセンスを残し、手順は `vendor/README.md`、差分は
  `vendor/patches/gpui-pre-windows-idle-vsync.patch` に残す
- 変更は `platform.rs`・`window.rs`・`events.rs` の 3 ファイルだけ:
  - ウィンドウごとに `frame_demand`（AtomicBool）を持つ。GPUI 本体側が用意している
    `PlatformWindow::frame_waker` / `schedule_frame` を Windows でも実装し、dirty・
    次フレーム要求・アニメーションで立てる
  - vsync スレッドは、需要のあるウィンドウか GPU デバイス再作成の要求があるときだけ待ち、
    需要のあるウィンドウだけを 1 回 invalidate する。直前の frame で需要があったウィンドウは
    次の 1 vsync では需要がまだ見えなくても invalidate する。長めの描画の最中にも
    invalid region が残り、従来どおり描画が終わり次第すぐ次の frame に入れる。
    需要が無ければ `thread::park` で止まり、waker が `unpark` する
    （park 前の unpark は次の park を即座に返すので取りこぼさない）
  - `WM_PAINT` の最中に入れ子のメッセージポンプへ入って描画を延期したときは、region を
    validate したうえで frame source を再度起こす（従来の「次の vsync でまた invalidate される」
    振る舞いを需要駆動でも保つ）

### 待機中 CPU（release・変更前後を交互に 3 回）

U3 と同じ条件: 実録画 `D:\obs` は読み取り専用、`CLIPTRIM_DATA_DIR` は一時フォルダー、
1440×900、背面、最初の録画の確認再生が済んで止まってから 30 秒、1 コア換算。
`--fake` も同じ回数。プロセスの CPU 時間をスレッドごとに測った。

| | 1 回目 | 2 回目 | 3 回目 | 平均 |
| --- | --- | --- | --- | --- |
| 変更前・実録画 | 2.917% | 2.708% | 1.771% | 2.465% |
| 変更後・実録画 | 0.156% | 0.156% | 0.104% | 0.139% |
| 変更前 `--fake` | 2.188% | 1.562% | 1.979% | 1.910% |
| 変更後 `--fake` | 0.312% | 0.000% | 0.000% | 0.104% |

スレッド別では、変更前の実録画は main が 1.146–2.135%・`VSyncProvider` が 0.521–0.781%。
変更後の実録画では main も `VSyncProvider` も 0.000%（30 秒で計測できる CPU 時間なし）になった。
残る 0.104–0.156% は `cliptrim-background` が 30 秒に 0.031–0.047 秒だけ動く分で、
GPUI の frame ループではない。`--fake` の 1 回目は main が 0.0938 秒だけ動いて
0.312% だったが、2・3 回目はプロセス全体が 0.000% だった。

### 再生中・ドラッグ中の描画頻度

再生中は `CLIPTRIM_DEBUG_REVIEW=all` の毎フレーム行を、確認再生の安定している
3–12 秒で数えた。実録画ではウィンドウをクリックで前面にして順序も入れ替えたが、
mpv の起動・キャッシュ・フォーカスの影響で run ごとの差が大きい。中央値では低下がない
（変更前 98.83・変更後 201.29 frames/s。5 回ずつ、範囲は前 38.80–231.62・
後 46.23–216.52）。背面（inactive throttle が効く状態）では変更前 29.75・
変更後 29.76 frames/s だった。

ドラッグとホバーは既存の `--bench`（端のドラッグ 180 フレーム + ホバー 180 フレーム、
前面、3 回ずつ）のフレーム間隔 p50 から frames/s を出した。

| | 変更前 | 変更後 |
| --- | --- | --- |
| 端のドラッグ中（`--fake`） | 280.33 / 282.34 / 281.55（平均 281.41）frames/s | 275.33 / 282.89 / 275.04（平均 277.75）frames/s |
| ホバー中（`--fake`） | 平均 283.62 frames/s | 平均 282.26 frames/s |
| 端のドラッグ中（実録画 + mpv） | 282.45 / 281.73 frames/s（起動直後の外れ値 32.39 を除く） | 279.76 / 282.97 / 279.56（平均 280.76）frames/s |
| ホバー中（実録画 + mpv） | 278.09 / 282.97 frames/s（同じ外れ値の run は 239.12） | 285.39 / 279.49 / 283.53 frames/s |

実録画 + mpv のドラッグでは、外れ値を除いた変更前と変更後がいずれも 280Hz 級だった。
主スレッド仕事量 p50 は変更前 2.23–2.27ms・変更後 2.29–2.47ms、フレーム間隔 p95 は
変更前 4.31–4.35ms・変更後 4.37–4.99ms。`video_host_moves` は全実行で前後とも 2 で、
mpv 子 HWND を動かすタイムライン描画が変わらず走っている。

### 動作確認

- 実録画 `D:\obs` の最初の録画（47.917–79.350）で確認再生が「確かめました」まで完走
  （12.98 秒。終わりの位置 79.350）
- 変更後の exe で、最小化 → 復帰、1440×900 → 1000×700 へのリサイズ、別モニターへの移動を
  順に行い、各後のウィンドウを撮影して映像領域・タイムライン・角丸の描画を確認
- 上記の実録画 + mpv `--bench` で、ドラッグ中のフレーム間隔 p95 は変更前 4.31–4.35ms・
  変更後 4.37–4.99ms（起動直後の外れ run を除く）。mpv 子 HWND の移動回数は
  全実行で前後とも 2 回だった
- IME は ClipTrim 側に文字入力欄が無いため実操作ではなく、IME イベントが従来どおり input
  callback・input handler に入り、描画需要は GPUI 本体の invalidator 経路で起こることをコードで確認

### 試験・配布

- `powershell -File tools/rust-check.ps1`: 合格（build 警告 0・clippy `-D warnings`・fmt・
  62 スイート 764 件すべて合格）
- `powershell -File tools/publish-rust.ps1`: 合格。`cargo build --release --locked` が通り、
  `out/dist-rust/ClipTrim/cliptrim-app.exe` ほか 23 ファイル（374.4MB）の配布物を作成

### 残課題

- この差分は上流に出していない。GPUI 本体には idle window の frame source を止められる設計
  （`frame_waker` / `schedule_frame`）が既にあるので、Windows 実装として upstream へ出せる形に
  なっているが、 upstream 側のテスト追加は未対応
- 再生中の描画頻度は低下していないが、厳密には変更前より高い。空の paint が無くなった影響と
  見ているが、再生中 CPU を最適化する段階では別途測る
- 提案ありの経路は U3 と同じく実データでは未確認（学習例が少ない）

D:\obs の実素材は読み取り専用で使い、削除・移動・上書き・保存はしていない。
## 0al. Rust P1: core・learn の整理と高速化（2026-11-25）

対象は `crates/cliptrim-core` と `crates/cliptrim-learn`。C# 側 `src/`・`tests/ClipTrim.*` と、担当外の Rust crate には触れていない。Cargo.lock も変えていない。

### 計測方法

`crates/cliptrim-core/benches/performance.rs` を足し、`harness = false` の手動ベンチにした。wall-clock と、global allocator を包んで数えた割り当て交通量（live bytes ではなく要求 bytes の合計）・割り当て回数を、通常は 3 round の中央値で出す。合成データなので入力は決定的。時間は同じマシン上で他の worktree の cargo build/test が動いていた影響を受けるが、割り当て bytes・回数は入力が同じなら決定的なので、主な判定材料にした。

学習の既定条件は 30 本 × 120 秒、GBDT 200 本上限、復号パラメーター格子 108 点。scaling は 40 秒・GBDT 10 本・格子 1 点で 20/40/80/160 本、wide は GBDT 2 本・格子 1 点で 100/200/400/800 本。wide は 800 本が 152 秒掛かるため 1 round のみ。変更前は並列化が無かったので、変更前の train/scaling は逐次相当、変更後は既定（交差検証あり並列）である。逐次だけの比較は train-default の sequential 行に分けてある。

### 学習時間と割り当て（変更前 → 変更後）

`train_default_n30_s120`（時間 ms / 割り当て bytes / 割り当て回数、1 round あたり）:

| 条件 | 変更前 | 変更後 | 変化 |
| --- | ---: | ---: | ---: |
| 既定（交差検証あり並列） | 8768.639 / 1,792,275,875 / 1,081,507（逐次相当） | 1202.308 / 228,654,647 / 217,984 | 時間 86.3% 減・bytes 87.2% 減・回数 79.8% 減 |
| 逐次オプション | 同上 | 5912.970 / 116,387,461 / 217,584 | 時間 32.6% 減・bytes 93.5% 減 |

`train_scaling_n{本数}_s40_t10`（GBDT 10 本、格子 1 点、変更後は既定の並列）:

| 本数 | 変更前 ms / bytes / 回数 | 変更後 ms / bytes / 回数 | 時間 | bytes |
| --- | ---: | ---: | ---: | ---: |
| 20 | 710.936 / 228,268,940 / 204,295 | 102.774 / 37,136,440 / 21,418 | 85.5% 減 | 83.7% 減 |
| 40 | 2878.749 / 886,005,448 / 667,849 | 389.797 / 84,073,444 / 56,379 | 86.5% 減 | 90.5% 減 |
| 80 | 14481.107 / 3,517,033,168 / 2,371,829 | 1539.893 / 202,680,008 / 165,802 | 89.4% 減 | 94.2% 減 |
| 160 | 67616.336 / 14,013,872,032 / 8,883,429 | 5900.650 / 515,465,712 / 540,609 | 91.3% 減 | 96.3% 減 |

`train_scaling_wide_n{本数}_s40_t2`（変更後のみ、1 round）:

| 本数 | ms | bytes | 割り当て回数 |
| --- | ---: | ---: | ---: |
| 100 | 2369.201 | 264,594,966 | 239,238 |
| 200 | 8896.560 | 654,850,824 | 803,557 |
| 400 | 36,291.328 | 1,672,586,416 | 2,898,483 |
| 800 | 152,325.048 | 4,711,515,568 | 10,944,863 |

本数を 2 倍にすると時間は 3.76×・4.08×・4.20×、割り当て回数は 3.36×・3.61×・3.78×だった。現在の交差検証は各録画を 1 本ずつ抜く leave-one-out で、折数 n × 各折の学習行数 n が効くため、計算量はほぼ O(n²) のままである。bytes の伸びが 2.5〜2.8×に留まるのは、大きな行バッファを worker 内で使い回しているためで、演算量自体が減ったわけではない。800 本でも GBDT 2 本・格子 1 点で 152 秒なので、数千本ではこのままでは実用的でない。グループ化 CV・近似・学習間引きなどは結果を変えるため今回の範囲外とし、残課題にする。

### その他のホットパス（変更前 → 変更後）

| ベンチ | 変更前 ms / bytes / 回数 | 変更後 ms / bytes / 回数 | 結果 |
| --- | ---: | ---: | --- |
| `feature_extract_s180` | 0.960083 / 1,449,712 / 464 | 0.570017 / 1,445,560 / 291 | 時間 40.6% 減・回数 37.3% 減 |
| `position_prior_train_n200_s120` | 0.183050 / 119,904 / 460 | 0.107720 / 123,104 / 462 | 時間 41.2% 減。bytes は差ほど変わらない |
| `proposal_open_warm_s120` | 0.750215 / 1,150,696 / 316 | 0.500495 / 1,150,696 / 316 | 時間 33.3% 減。割り当ては同じ |
| `proposal_score_decode_s120` | 0.124089 / 182,448 / 25 | 0.137148 / 182,448 / 25 | 割り当て不変。時間は悪化幅が計測ばらつき程度なので効果なし |
| `save_plan_static_with_index_clone` | 0.702117 / 4,940,089 / 93 | 0.285013 / 2,471,709 / 65 | 時間 59.4% 減・bytes 50.0% 減 |
| `save_plan_reuse_builder` | 0.003188 / 1,953 / 36 | 0.003082 / 1,953 / 36 | 変化なし（既に十分小さい） |
| `planner_snap_and_count` | 0.000053 / 0 / 0 | 0.000046 / 0 / 0 | 割り当ては元から 0 |

### 変えたところ

- 計測基盤: `performance.rs` を追加。依存は増やさず、global allocator を包んで bytes・回数を取る
- 特徴量と行列: `RecordingFeatures` を `Vec<Vec<f32>>` から行優先の平坦な `Vec<f32>` に、`SegmentMatrix` も平坦な `Vec<f64>` にした。行アクセスは従来どおりスライスで、特徴量の計算式・順序は変えていない
- logistic / GBDT: 学習入力を行ごとの `Vec` ではなく平坦な design matrix として受け取り、標準化を in-place にした。IRLS の行探索・勾配・ヘッセ行列の加算順は変えていない
- GBDT: 残差・ヒストグラム bin・分割用の行 index/scratch・木ノード配列・bin 集計配列を再利用する。bin のメモリ配置だけ feature-major にして連続アクセスにしたが、分裂候補の走査順・加算順は変えていない。分割は安定分割で、従来の左右 Vec と同じ行順に保つ
- 学習器: ラベル（keep mask）を学習全体で 1 回だけ作り、重み計算にも同じものを使う。`PositionPrior` 学習では `LearningExample` / `BaseSignals` を clone せず参照で渡す
- 学習器: fold ごとの平坦な design/target/weight/bin を worker ごとに使い回す。復号格子の探索では `scale_to_unit` を候補ループの外に出し、actual ranges の clone もやめた
- 交差検証: scoped thread と `AtomicUsize` で fold を動的に割り当て、結果は fold 番号の固定位置へ併合する。既定は並列、`TrainerOptions::parallelize_cross_validation = false` で逐次にできる
- `ExportPlanBuilder`: `PacketIndex` を builder と planner で二重に持っていた clone をやめ、planner 側だけにした
- `cliptrim-learn`: 学習に使う `LearningExample` の clone をやめ、入力 fingerprint では `format!` の一時文字列を避けた

### 並列と bit 一致

`trainer_tests` に `交差検証の並列と逐次はbit一致する` を 1 件足した（14 → 15 件）。既存の `直列の交差検証は何度走らせても完全に同じ結果になる` と併せて、直列実行の決定性と並列/逐次一致を固定する。

追加した試験は評価指標だけでなく、採用モデルの係数・木・復号パラメーターまで f64 の bit を比べる。fold は独立に計算し、動的に取り出した順ではなく fold 番号順の固定位置へ書くので、worker 数や進行速度で結果が変わらない。release の `trainer_tests` は 15/15 pass。

### 効果がなかった・採用しなかったもの

- worker 数を 8 に上限設定する試み: n160/t10 で bytes は 515MB → 316MB に減ったが、時間は 5.90s → 7.03s に悪化した。メモリを優先する根拠だけでは一律に決められないので、今回は `available_parallelism` を上限なく使う形に留めた。並列時の割り当て traffic が逐次より多い主因は、worker ごとの design/bin scratch である
- `proposal_score_decode` と `save_plan_reuse_builder` は既に割り当てが小さく、今回の変更で有意な差は出なかった
- 時間の round には他 worktree の cargo によるばらつきがあった。例えば並列 train は 1.13〜1.33 秒程度で動くが、割り当て bytes/回数は round 間で一致したため、性能表では中央値を使った

### 試験・差分試験

`powershell -File tools/rust-check.ps1`: 合格。build 警告 0・clippy `-D warnings`・fmt・workspace test は 62 スイート 765 件すべて pass だった（合格条件の 764 件を下回らない）。release では `trainer_tests` 15/15、`differential_tests` 4/4 pass。

`CLIPTRIM_MEDIA_TESTS=1` の `cargo test -p cliptrim-cli --test differential --release -- --nocapture` は 7 件とも exit 上は pass だが、実際の比較は全件 SKIP だった。この worktree には `.dotnet/dotnet.exe` と `src/ClipTrim.Cli/bin/Debug/net10.0/cliptrim.dll` が無く、system の `C:\Program Files\dotnet\dotnet.exe` には runtime だけで SDK が無い（global.json は 10.0.403 を要求、installed SDKs は 0）。ffmpeg と実素材 `D:\obs` はあるが、C# CLI を用意できないため差分は本体側で再実行が必要。

### 残課題

- leave-one-out CV の O(n²) は変えていない。800 本で GBDT 2 本・格子 1 点でも 152 秒なので、数百〜数千本では根本対応が必要。ただし CV の分割や近似を変えると学習結果が変わるため、今回の bit 一致の範囲では直せない
- 並列時は worker ごとの scratch が効き、割り当て traffic と live memory が逐次より大きい。worker 数・アフォーダンスを入力規模で調整する余地がある
- 学習本体以外では `proposal_score_decode` の割り当ては小さいが、まだ decode ごとに mask/backtracking Vec を作っている。録画を開いたときの待ち時間をさらに削るなら、decoder に再利用バッファを持たせる余地がある



## 0am. Rust P2: media・pipeline の整理と高速化

### 計測条件

実素材は `D:\obs\Replay 2026-06-09 18-29-11.mp4`（1920x1080・120fps・HEVC・AAC 48kHz stereo・179.4s・412MB）を読み取り専用で使った。ffmpeg/ffprobe は 8.1.1-full_build-www.gyan.dev。開時処理は release ビルドの `cliptrim-media/examples/bench_open.rs` で、索引・サムネイル帯 24 枚・吹き出し用境界 63 枚・波形 1200 バケット・ffmpeg 音声特徴を同じ順に測った。サムネイル cache と `CLIPTRIM_DATA_DIR` は毎回新しい一時フォルダーで、OS のファイル cache は温まった状態（3 回とも同条件）。書き出しは release CLI で 150.0-170.0s の 1 区間を `--verify strong` 付きで一時フォルダーへ保存した。

### 計測結果（3 回の中央値、ms）

| 処理 | 変更前 | 変更後 | 差 |
| --- | ---: | ---: | ---: |
| ネイティブ索引 | 4.760 | 5.236 | 誤差範囲 |
| サムネイル帯 24 枚 | 562.436 | 570.186 | 誤差範囲 |
| 吹き出し用 63 枚 | 748.981 | 304.845 | -59.4% |
| サムネイル合計 | 1407.327 | 873.303 | -37.9% |
| 波形（symphonia） | 2598.764 | 278.950 | -89.3% |
| 音声特徴（ffmpeg） | 223.782 | 189.705 | 誤差範囲 |
| 開時処理の逐語合計 | 4235.765 | 1390.385 | -67.2% |
| export + strong verification（wall） | 4955.257 | 4838.525 | 誤差範囲 |

3 回の生値: 開時処理の変更前は total 4235.765 / 4744.942 / 3987.591、波形 2598.764 / 2552.271 / 2611.986、サムネイル合計 1407.327 / 1971.399 / 1142.671。変更後は total 1344.878 / 1390.385 / 1412.487、波形 278.950 / 277.550 / 340.303、サムネイル合計 873.303 / 917.637 / 846.824。export+strong は変更前 4955.257 / 5294.198 / 4058.595、変更後 7649.902 / 4838.525 / 3969.457 で、最初の変更後 1 回はビルド直後の外れ値を含む。中央値でもばらつきを超える差は出なかった。

サムネイルの ffmpeg 復号プロセス数は、d3d11va が使える通常経路で、変更前は帯バッチ 1 回 + 吹き出しバッチ 1 回 + 未命中 63 枚の単発復号で計 65 回だった。変更後は帯バッチ 1 回で範囲内の未要求キーフレームも cache へ残り、吹き出し側は 60/63 が cache 命中、残り 3 件だけ単発復号なので計 4 回。ハードウェア復号に失敗した環境では従来どおりソフトウェア復号へ 1 回だけフォールバックする。

### 変更点

- `analysis/aac.rs`: 48kHz→16kHz/8kHz のような整数比ダウンサンプルでは、窓付き sinc の係数列が全出力サンプルで同じになることを利用し、係数を 1 列だけ計算する。乗算・加算の順序は元のループのまま。非整数比は従来どおり毎回計算する。`integer_ratio_resample_matches_reference_bitwise` で旧アルゴリズムの写しと f32 bit 完全一致を確認するテストを 1 件追加した。
- `imaging/thumbnail.rs`: キーフレーム限定バッチはもともと範囲内の全キーフレームを復号していたが、要求に無いフレームは捨てていた。同じ time base の要求では、その画素列をその PTS の cache として残すようにした。要求分の二重 cache 書き込みも省いた。さらにバッチで取りこぼした件数が 4 件以下なら、広い範囲をもう一度走査するバッチを起動せず、accurate seek の 1 枚経路へ直接回す。どちらも返す画素・PTS の規則は変えない。
- `index/ffprobe_indexer.rs`: `PacketAccumulator` の確定時にトラックごとの packet Vec を clone せず move する。長時間録画で索引構築後の大きな複写を 1 回減らす。
- `cache.rs`: packet 一覧文字列をパケットごとの一時 `String` を介さず cache 本文へ直接書く。C# 互換のファイル形式は変更しない。
- `export/payload.rs` / `imaging/thumbnail.rs` / `probe/fingerprint.rs`: 小文字 hex 変換を 1 実装に寄せ、バイトごとの `format!` 割り当てをなくした。
- `examples/bench_open.rs`: 上記の開時処理を実素材で再現計測する例を追加した。サムネイル PTS が要求した安全境界と一致することも確認する。

### 効果がなかった・入れなかった試み

- export + strong verification では、payload digest の hex 変換と索引確定時の clone は入ったが、wall time はばらつきの範囲だった。20s 区間でも ffmpeg `-c copy`、元動画全体の SHA-256、strong verification の全パケット/復号照合が支配的で、Rust 側の小さな割り当て削減は表に出ない。検証の厳しさやバイト列を変えずにプロセス数を減らせる安全な重複は見つからなかった。
- mpv IPC はイベント駆動（`observe_property`）で polling ではなく、seek 後も位置が収束した時点で確認を終える。往復回数を減らすために命令をまとめると応答性・seek 世代管理に影響するため、今回は変更しなかった。
- `NativePacketIndexer` は release で約 5ms と十分速く、ffprobe fallback との差は主に子プロセス起動だった。アプリ側は同じ録画を session 内で共有するため、media 層へ追加 cache を入れても今回の開時処理では効果がない。
- R3/R5 統合由来の重複は `full_path` や hex など小さな utility に限られ、error/process/tools の子プロセス管理は既に `process.rs` / `tools.rs` へ集約されていた。大きな重複実装は見つからなかった。

### 試験

- `powershell -File tools\rust-check.ps1`: build 警告 0・clippy `-D warnings`・fmt・全テスト合格。テスト件数は 765 件（baseline 764 件 + リサンプラ bit 一致 1 件）。
- `CLIPTRIM_MEDIA_TESTS=1` の差分試験: worktree に `.dotnet\dotnet.exe` が無いため C# 側比較は SKIP。Rust 側の実素材試験は実行し、C# 比較が要るものは指揮役側で再実行が必要。

### 残課題

- 吹き出し用サムネイルは最初のバッチ範囲の外にある境界（先頭・末尾）だけ単発 ffmpeg になる。app が帯と吹き出しを分けて要求する限り完全には消せない。担当外の app を最小変更し、最初から union を 1 バッチで要求すればさらに 3 プロセス減らせるが、今回は範囲外なので触らなかった。
- export の base plan 作成では毎回元動画全体の SHA-256 を読む。検証 report と C# 互換性の根拠になっているので削除していない。plan 再利用時の cache 化は別途検討。
- 音声特徴は learning の数値互換を守るため ffmpeg 経路のまま。symphonia 経路は波形だけに使い、学習用特徴へ置き換えていない。

D:\obs の実素材は読み取り専用で使い、削除・移動・上書き・保存先にしていない。

## 0an. Rust P3: storage・cli の整理と高速化（2026-11-25）

`crates/cliptrim-storage` と `crates/cliptrim-cli` を対象に、実データの写しで起動時に効く読み込みと
学習特徴量の書き込みを測って直した。実データは `%LOCALAPPDATA%\ClipTrim` ではなく、同内容の写し
`%TEMP%\cliptrim-p3-data-67c55d9f`（cache 約 4,150 ファイル・219.8MB、receipts 111 ファイル）だけを使った。
C# 版のソースと `D:\obs` には書き込んでいない。

### 計測

時間は release build、同一 harness（`crates/cliptrim-storage/examples/storage_perf.rs`）の中央値。
Windows のファイルキャッシュとウイルス対策の影響で run ごとのばらつきが大きく、特に小さい JSON と
多数ファイルの読み込みでは外れ値が出た。cache は 2 回以上の暖機後の値、`.f32` 配列と変換は
同じ run に旧形プロトタイプと新形を並べた値。

| 計測 | 変更前 | 変更後 | 効果 |
| --- | ---: | ---: | --- |
| 実データ cache `get_total_bytes` | 143.194ms | 2.961–5.237ms | 約 27–48 倍 |
| 実データ cache `enforce_limit`（上限内） | 138.045ms | 2.870–5.318ms | 約 26–48 倍 |
| 実データ cache `try_put` 128B | 150.002ms | 3.942–6.797ms | 約 22–38 倍 |
| `.f32` 配列書き込み（旧形プロトタイプ / 新形） | 84.372ms | 5.667ms | 約 15 倍 |
| `FeatureStore::save` 1 件 | 71.601ms | 8.965–10.277ms | 約 7–8 倍 |
| `.f32` 配列変換 100 件（旧形プロトタイプ / 新形） | 8.844ms | 2.496ms | 約 3.5 倍 |
| 学習例 100 件 `load_all` を 100 回 | 11.786ms | 3.101–7.575ms | 約 1.6–3.8 倍（ばらつき大） |
| 実データ receipts 111 件 `load_all` | 8.643ms | 4.336–8.274ms | 効果は小さく、ばらつきと同程度の run もある |
| eval 形の学習例 + 特徴量 100 件読み込み | 51.936ms | 15.111–65.462ms | 中央値は改善した run が多いが、I/O 待ちの外れ値が支配的 |

CLI のプロセス起動自体は、変更前は `--help` 8.346ms・実データ写しでの `learn status` 8.420ms
だった。今回の CLI 変更は SHA-256 進行表示コードの集約だけで起動時の仕事は増えていない。
最終計測時は `cmd /c exit` だけでも約 1 秒かかるほどプロセス作成全体が遅く、Rust CLI も
`--help` 約 184ms に見えたため、変更前後の同条件比較としては使わなかった。storage の読み込みが
CLI 起動の主なボトルネックではないことは、空に近い実データ写しで起動が 10ms 前後だった事前計測で確かめた。

### 変更

- `cache.rs`: cache 列挙で `DirEntry::file_type` / `DirEntry::metadata` を使い、Windows で
  1 ファイル余分に行っていた metadata 往復を省く。サイズと更新時刻は同じ metadata から取る。
  symlink は従来どおり `fs::metadata` 側に倒し、metadata が読めない項目は合計 0 扱い・削除対象外の
  従来の振る舞いを保つ。
- `feature_store.rs`: `.f32` 保存で f32 ごとの `write_all` をやめ、little-endian 変換だけを行う
  連続バッファを 1 回で書く。バイト列・temp ファイル・flush・置換の順序は変えない。
  読み込みではゼロ初期化した全配列へ一度コピーしてから行ごとに複製していたのをやめ、
  4 byte chunk から必要な行へ直接 `f32::from_le_bytes` する。負数 count とバイト数の検査は残し、
  count 並びが足りない壊れたメタでも panic せず fail-open で無視する。
- `atomic_json.rs`: JSON 読み込みを `read_to_string` + `from_str` から `fs::read` + BOM 除去 +
  `from_slice` に変え、UTF-8 文字列の中間コピーを省く。BOM 付き UTF-8、空・空白だけのファイル、
  書き込み側の System.Text.Json 互換整形、temp → flush → replace の耐久性は変えない。
- CLI: `probe`・`index`・`learn import` に 3 箇所あった SHA-256 計算と進行表示の同一コードを
  `compute_sha256_with_progress` に集約した。stdout JSON、stderr の文言、終了コードは変えない。
- 計測用に `cliptrim-storage/examples/storage_perf.rs` を追加した。依存追加・`Cargo.lock` 変更はない。
- 追加試験は 3 件: 空・空白 JSON、無効 UTF-8 JSON、count 並びが足りない特徴量メタ。

### 効果がなかった・入れなかった試み

- receipts / 学習例の逐次読み込みをスレッド並列化する試作は 111 件で 3.8ms → 2.0ms 程度だったが、
  絶対値が小さく、ファイル順と学習への入力順を保つための結合処理が増える。今回は複雑さに見合わないので入れない。
- atomic JSON の serializer 最適化は試した計測で 1000 回でも 1ms 未満で、実際の `write` は
  flush + replace に支配されていた（小さいファイルで約 6–9ms）。耐久性を落とさず短縮できる余地は小さいため
  fsync 回数は減らさなかった。
- `feature try_load` 1 件と eval 形の多数読み込みは、変換自体は速くなったが、現在の実データ規模では
  ディスク・ウイルス対策待ちの方が大きい。並列読み込みは上記の理由で残課題とする。

### 検証

- `powershell -File tools/rust-check.ps1`: 合格（build 警告 0・clippy `-D warnings`・fmt・62 スイート 767 件）。
  既存 764 件から 3 件追加。途中で C ドライブの残量不足による LNK1201 / LNK1140 が出たが、
  今回生成した PDB を消して空きを確保し、最終実行はすべて通った。
- `CLIPTRIM_MEDIA_TESTS=1` と主チェックアウトの `CLIPTRIM_DOTNET` を付けた CLI 差分試験:
  `differential` 7 件・`learn_differential` 4 件とも合格。実素材 `D:\obs` は読み取り専用。

### 残課題

- receipts / examples / features の多数読み込みは、順序を保ったまま並列化できる余地がある。
  ただし現状の実データ規模では数 ms なので、効果を実データで確認しながら別段階で判断する。
- `feature save` は `.f32` とメタ JSONで 2 回 flush する。ここを減らすには対になるファイル群の
  クラッシュ時の意味づけを設計し直す必要があり、耐久性を落とす単純な削減はしない。
- CLI 起動時間は今の計測環境ではプロセス作成コスト自体が大きくぶれる。別の安定した時間帯に、
  同一バイナリで 10ms 前後へ戻ることを確認しておきたい。


## 0ao. Rust P4: 画面の整理と高速化（2026-11-25）

`crates/cliptrim-app` だけを対象に、計測で見つかったボトルネックを効果の大きい順に直した。
見た目・コピー・ui-spec v4 の挙動は変えていない。C# 版・他 crate・vendor には触れていない。

### 計測で分かったこと（推測で直さない）

- `--bench`（端のドラッグ 180 フレーム + ホバー 180 フレーム）で、主スレッドの 1 フレーム
  仕事量はドラッグ p50 2.3ms 前後。フレーム予算（実測 280Hz 級で約 3.5ms）の大半を使っていた。
  描画全体は AppView の render が毎フレーム走り、その中でサイドバーの録画行を
  **件数ぶんすべて**組み立てていた。`D:\obs` の 62 本では 64 エントリ、数百本ならその数倍が
  毎フレームの仕事になっていた
- サムネイルは ffmpeg 側の出力も GPUI の画像入力も BGRA なのに、backend に入れるとき
  BGRA→RGBA に全画素 swap し、描画時に RGBA→BGRAへ戻す二重変換だった。swap 2 回と
  余分なコピー・割り当てがサムネイルごとに乗っていた（`to_render_image` は描画の中で
  走るので主スレッドの仕事だった）
- 削除候補（片付け）の検証状態は録画ごとに `receipts().load_all()` で全 receipt を読み直して
  いた。件数 N に対して読み込みが N 回走る。起動時の probe では 62 件規模では数 ms 程度で
  支配項ではないが、件数に線形で効く重複 I/O だった
- mpv の seek は既に coalesce 済み（`player/mpv.rs` の試験がある）。波形の線画を GPUI の
  `PathBuilder` でまとめることも調べたが、既存の描画で主スレッドの支配項ではなく、
  複雑さを増すだけなので入れなかった

### 変えたこと

1. **サムネイルの画素列を BGRA のまま保持**
   （`backend.rs` の `ThumbnailImage`、`real/mod.rs` の `thumbnail_image_of`、`ui/paint.rs`、
   `fake.rs` は生成時の色順だけ入れ替え）。swap 2 回とコピー 1 回をなくした。
   `ImageCache` は画素列 `Arc` の指し先をキーにしているため、キャッシュが元の `Arc` も
   保持するようにし、解放済みアドレスの再利用で別画像と誤認しないようにした。
   GPUI の `image::Frame` がバッファを所有する設計なので、`RgbaImage` へのコピー 1 回は残る
   （なくすには vendor/gpui 側の変更が要り、担当外なので残課題）
2. **リプレイ一覧の行を仮想化**（`ui/side.rs`・`ui/mod.rs`・`ui/fx.rs`）。
   `ScrollHandle` でスクロール位置を取り、見えている範囲 ±120px の行と見出しだけを組み立て、
   上下は高さ分のスペーサーで埋める。行の高さはトークンで固定（行 60px・見出し 48px、
   thumb 40 + padding 16 + border 2 + margin-top 2 で既存レイアウトと一致）なので、
   スペーサーで元の流れと同じ位置にできる。画面外に出た行のホバー状態は
   `HoverFx::retain_rows` で捨て、スクロールで状態が膨らまないようにした
3. **receipt の読み込みを集約**（`real/save.rs`）。`deletable` は receipt を多くて 1 回だけ
   読み、各行にはスライスを渡す。`verification_of` も、台帳に保存済みクリップ
   （parse できる range_id）がある録画だけ receipt を読み、録画が並ぶだけの起動時は
   ディスクを見ない。削除の判定ロジック（強検証 + 利用者確認 + generation の一致、
   fail-closed）は変えていない

### 性能（変更前後・同条件）

release ビルド、`CLIPTRIM_DATA_DIR` は一時フォルダー、`--dir D:\obs`（読み取り専用・62 本）、
dark・1440x900・背面、`--bench --exit-after-bench`。値は render〜paint の主スレッド仕事量 ms。
変更前は 11 回のうちマシンが空いていた 4 回（他の並行ビルドで汚染された run を除く）、
変更後は 7 回。中央値（最小〜最大）。

| | 変更前 | 変更後 |
| --- | --- | --- |
| ドラッグ仕事量 p50 | 2.34（2.31〜2.58） | **1.70（1.56〜2.06）** |
| ドラッグ仕事量 p95 | 2.87（2.72〜4.28） | 2.91（2.09〜3.09） |
| ホバー仕事量 p50 | 2.16（2.08〜2.46） | **1.40（1.33〜1.47）** |
| ホバー仕事量 p95 | 2.94（2.39〜3.71） | 2.43（1.60〜2.79） |
| 最初の描画まで ms | 349.5（279.6〜417.0） | 285.7（253.1〜487.0） |
| 最初の映像まで ms | 701.4（597.0〜752.1） | 623.8（575.1〜868.3） |

- ドラッグ中の p50 は -27%、ホバー中の p50 は -35%。どちらも変更後の最大値が変更前の
  中央値を下回り、ばらつきを超えた改善。行の組み立てが 64 エントリから見える分だけに
  なった効果。ホバーの p95 も改善。ドラッグの p95 はほぼ変わらず
  （スパイクの正体はサムネイル到着時の画像化で、コピー 1 回は残っている）
- 起動（最初の描画・最初の映像）は方向は改善しているが、変更前の分布が 280ms 台と
  417ms 台に分かれるなど run 間のばらつきが大きく、**改善幅はばらつきと同程度**。
  起動パスは元から mpv の起動と索引・サムネイルの準備が支配的で、今回の変更は主に
  描画側なので、起動は「悪化していない」までが正直なところ
- receipt 集約は I/O 回数では N+1 回 → 1 回だが、62 件規模の wall-clock では
  起動時間への効果は測れるほど出ていない（probe でも deletable は 0.02ms 級）。
  件数が増えたときの重複 I/O を断つ予防的な整理

待機中 CPU（確認再生が終わって止まってから 30 秒・24 コア換算・プロセス全体）:
変更前 app 0.002% + mpv 0.004%、変更後 app 0.004% + mpv 0.000%。どちらも 30 秒で
0.03 秒前後の CPU 時間しかなく計測の床と同じで、U4 の状態から悪化していない。

### 見た目（変更前後スクリーンショットのピクセル比較）

同条件（同じ exe 引数・同じ窓位置サイズ・撮影待ち 5 秒・wincap）で変更前後を撮影し、
ピクセル差分を取った。fake の 3 場面は再生位置まで決定的で、**3 場面とも全ピクセル一致**。

| 場面 | 完全一致率 |
| --- | --- |
| ready（dark） | 100.000% |
| ready（light） | 100.000% |
| multi（dark） | 100.000% |
| 実録画（dark） | サイドバー・ヘッダ・片付け導線 100%、タイムライン 99.31%、下バー 99.67% |

実録画の差は確認再生が進行中のため再生位置がずれ（0:47.92 vs 0:56.51）、映像領域と
再生位置テキスト・再生ヘッドだけが違うもので、映像領域を除く UI は一致している。
スクロールを含むサイドバー（62 本で溢れている）が全ピクセル一致なので、仮想化で
行の位置・見え方が変わっていないことが確認できる。

### 試験

- `powershell -File tools/rust-check.ps1`: 合格（build 警告 0・clippy `-D warnings`・fmt・
  62 スイート 766 件すべて合格）。追加した試験は `real::tests` の 2 件
  （BGRA の色順が保たれること・空のサムネイルは画像なし）で、764 → 766 件
- 差分試験 `CLIPTRIM_MEDIA_TESTS=1`: 7 件ともこの worktree では **SKIP**。
  dotnet は PATH 側にランタイムしかなく SDK 10.0.403 が無く、`.dotnet/dotnet.exe` も
  worktree に無いため C# CLI を用意できず、全件が早期 return で pass した
  （比較そのものは指揮役側で回す）
- なおゲート通過までに `cliptrim-learn` の
  `時間切れはnullではなくキャンセルとして伝える`（async_suggestion_tests）が
  他作業者の並行ビルド中だけ 2 度落ちた。cliptrim-app にだけ手を入れた今回の変更とは
  依存方向が逆で無関係。単独再実行では毎回通り、AGENTS.md にある並行負荷時の
  タイミング系フレーク。静かな環境での最終実行はワークスペース全体で一発合格した

### 残課題

- 一覧の仮想化は「行の高さがトークンで固定」に依存している。行が可変高さになる
  デザイン変更をするときは、測った高さでスペーサーを作る方式に変える必要がある
- `to_render_image` のコピー 1 回は GPUI の `image::Frame` がバッファを所有する限り残る。
  なくすには vendor/gpui-pre-windows 側の変更が要る（担当外）
- ドラッグ中 p95 のスパイク（サムネイル到着時の画像化）は残っている。atlas への投入を
  描画の外へ出すには GPUI の画像キャッシュの構造を見る必要がある
- `refresh_recs` は起動時に `list_recordings` と `deletable` を同期で呼ぶ。62 件では
  数 ms で支配項ではないが、数百件規模では録画の切り替え待ちにも効く可能性がある

D:\obs の実素材は読み取り専用で使い、削除・移動・上書き・保存はしていない。

## N1 rust-mux: ネイティブ mux による無劣化書き出し（2026-11-25）

ffmpeg `-c copy` の代替として、shiguredo_mp4 のボックス群を直接組み立てる
ネイティブ mux を実装した（`crates/cliptrim-media/src/export/native_mux.rs`）。
配布物から ffmpeg/ffprobe を外す段階計画（調査レポート §2）の最初の段階。

### 設計

- `Mp4FileMuxer` は `TrackKind` キーのライブ mux 用途で音声トラックを複数持てず、
  チャンク配置も制御できないため使わない。コピー元の情報は全部揃っているので、
  stbl/moov を直接構築する方式（muxer 自体のドキュメントも同じ指針）
- サンプル選択: 保存計画の連続 ordinal 区間を `sample_table`（既存の moov 直読み）で
  引き、位置とサイズで元動画からコピーする。再符号化なし
- AAC priming: 先行パケットを物理保持し、elst の `media_time` で提示から除く。
  ffmpeg 経路のような音声のみの複製（2 入力）は**作らない**。
  `media_time = 共通原点 - 先行パケットの元 PTS` で、提示 PTS の契約
  （出力 PTS = 元 PTS - video_in_pts）をそのまま満たす
- ffmpeg の出力形に寄せる: mvhd timescale=1000、映像にも no-op elst、
  音声に sgpd/sbgp の roll グループ（実素材の ffmpeg 出力と同じバイト列）、
  tkhd/elst の尺は四捨五入（15626.67ms→15627 で実測と一致）
- タイムスケールの違うトラックは出力 DTS の交差乗算（i128）でインタリーブ。
  チャンクは連続する同じトラックのサンプルで区切る
- 前提が合わない入力（サンプル表が読めない・提示を変える編集情報・PTS が尺と
  連続でない・media_time が負など）は `Precondition` エラーで ffmpeg 経路へ
  フォールバックする。保存を失敗させない

### 切り替え口

`ExportWriteMode`（`Ffmpeg` / `NativeMux`）を `FfmpegExportService` に追加。
`CLIPTRIM_EXPORT_WRITE=native` で差分試験の同じシナリオを両経路で走らせられる。
既定は従来どおり ffmpeg（差分試験での一致確認が済んでから既定化する）。

### 検証

- 実素材 priming 付き（10.20-20.10）で mux 出力が Standard 検証 13 チェック合格。
  先頭音声の提示値が ffmpeg 出力と一致（pts=-1488 + skip_samples=1488 = 0）
- exporter 経路でフォールバックせずネイティブが使われ、出力に Lavf メタデータを
  含まないことを固定する試験 2 件（`native_mux_tests.rs`）
- pipeline 統合試験 55 件を両モードで全件合格（`CLIPTRIM_MEDIA_TESTS=1`、
  合成素材・実素材・priming・破損検出・削除ゲートを含む）
- 出力サイズは容器オーバーヘッド差でわずかに小さい（実素材 clip01 で -307 バイト。
  free/udta を書かない分）。パケット列の同一性は検証が保証する
- `powershell -File tools/rust-check.ps1` 合格（build 警告 0・clippy・fmt・全件）

### 実測（実素材 30-50 秒・約 480MB クリップの export 全体）

- ffmpeg 経路: 6.2〜8.1 秒
- ネイティブ: 4.9〜5.0 秒（priming 用の音声複製が要らない分とプロセス起動なしの分）

### 残課題

- 複数音声トラックの実素材が手元に無く未検証。ロジックは汎用で、合わなければ
  検証不合格→ffmpeg フォールバックの fail-closed だが、2 音声の fixture を足して
  固定したい
- ffmpeg 既定化は差分試験の蓄積後。N2（検証読み取りのネイティブ化）で ffprobe
  依存を減らしてから配布物に反映する

## N2: 検証の出力読み取りをネイティブ化（2026-11-25）

verifier が出力ファイルを読む ffprobe `-show_packets` の 2 経路
（物理格納 `-ignore_editlist 1` / 提示内容）を、moov のサンプル表から組み立てる
ネイティブ読み取りに置き換えた（`crates/cliptrim-media/src/export/output_packets.rs`）。

### ffprobe（mov.c）の提示セマンティクス（実測で特定）

- 提示 pts/dts = 物理 - elst の media_time
- 先頭パケットに skip_samples = media_time - 先頭の物理 pts（正のときだけ。
  compact 出力では side data として現れる）
- 終端が media_time 以下のパケットは discard（flags の D。priming パケットがこれ。
  落ちるのではなく残る。AAC は roll 依存で復号に必要なため）
- このセマンティクスは ffmpeg 出力・ネイティブ mux 出力のどちらのファイルにも
  ffprobe が同じように適用する（native 出力で pts=-1488/skip=1488/KD_ を実測確認）

### 検証

- 差分試験 `output_packets_tests.rs`: ffmpeg 書き出し・ネイティブ書き出しの両方で、
  物理/提示のパケット列（pts/dts/duration/pos/size/flags/skip_samples）が
  ffprobe 経路と全件一致。前提が合わなければ ffprobe 経路へ戻る fail-safe つき
- pipeline 統合試験は両書き出しモードで 57 件全件合格
  （検証自体がネイティブ読み取りを使う状態で通っている）
- verification_and_removal スイート 5.68s → 4.41s（パケット列挙が ffprobe 2 パス
  から moov 1 読みに）
- `powershell -File tools/rust-check.ps1` 合格

### 残っている ffprobe 依存

- 出力の document（ストリームのメタデータ。codec config・geometry 照合用）
- 元動画の document と差分試験用フォールバック、強検証・境界復号の ffmpeg 実行

## N3: 検証の復号をネイティブ化（rust_h265。2026-11-25）

verifier の ffmpeg 復号（Standard の先頭 1 フレーム・Strong の全復号）を
rust_h265 によるネイティブ復号に置き換えた（`export/hevc_decode.rs`）。

- hvcC から VPS/SPS/PPS を取り出してデコーダに食わせ、サンプルを
  length-prefixed のまま `parse_hvcc` で復号。表示順 output process で数える
- 判定契約は ffmpeg 経路と同じ「フレーム数とエラー件数」。
  `DecodeRunOutcome` に `native_errors` を足し、ネイティブ経路では
  デコーダのエラー数を使う（`decode_error_count` / `decode_succeeded` に集約）
- ネイティブ経路では映像だけを復号する。音声は payload 照合で出力が
  元動画とバイト一致することが確認済みなので、復号の追加価値は無い
  （一致するバイト列は同じように復号できる）
- 扱えないストリーム（rust_h265 の Unsupported など）は ffmpeg 経路へ戻る
- 実測: 1440p240 素材の全復号は ffmpeg 22.2s（5000 フレーム）に対し
  rust_h265（4 スレッド）18.7s / 2750 フレーム — フレームあたり約 1.5 倍遅い。
  SIMD 未実装の純粋 Rust なので将来の高速化余地がある。強検証は
  バックグラウンド処理なので許容しつつ継続課題とする
- 境界復号（先頭 1 フレーム）は 80ms で実用上問題ない

## N4 調査: サムネイルのソフトウェア復号は速度的に成立しない（2026-11-25）

実測スパイク（`imaging/keyframe_bench.rs`）:

- 実素材 42976 サンプル・172 キーフレーム（250 間隔 ≒ 1秒）。
  rust_h265 シングルスレッドでキーフレーム 1 枚の復号に 71.5ms（1440p）
- 2時間の録画（約 7200 キーフレーム）だと直列 257s、16 並列でも約 32s。
  現行の ffmpeg + d3d11va（録画を開いたとき全体で 1 秒未満）に 20〜100 倍届かない
- キーフレームは独立復号できるので並列化は効くが、総 CPU 仕事量が根本的に
  大きすぎる。スレッド内並列（with_threads）はフレームあたりの wall-clock を
  下げるが総仕事量は変わらない

結論: サムネイルだけは純粋 Rust のソフトウェア復号では現行性能を維持できない。
選択肢:
  1. Media Foundation（Windows OS 標準）でハードウェア復号 — 配布サイズ 0・
     ハードウェア速度。実装はこの移行で最大の単一作業になる
  2. ffmpeg を縮小ビルド（HEVC デコーダ+scale のみ）してサムネイル専用に残す
     — 実装は小さいが 10〜15MB 残る・自前ビルドの保守が要る
  3. ffmpeg をサムネイル用途だけ残す — 97MB 残る。除去の目標に反する
  4. キーフレームを間引いてソフトウェア復号 — 長時間録画で filmstrip が
     粗くなる UX 変更を伴う

## N5: 学習用音声特徴をネイティブ化（symphonia。2026-11-25）

`BaseSignalExtractor::with_native()` を追加し、CLI learn とアプリの両方を
symphonia 経路へ切り替えた。ffmpeg 経路は `with_ffmpeg` として残す
（差分試験の正解。N6 で配布物から外すまで検証用に使う）。

数値互換（audio_feature_parity_tests・実素材 3580 フレーム）:
- フレーム数は完全一致（3580 = 3580）
- rms 差: 中央値 0.005dB / p99 0.468dB / 最大 2.0dB
- peak 差: 中央値 0.0001 / 最大 0.035
- リサンプラの係数差（自前の窓付き sinc vs swresample）由来の誤差で、
  学習の特徴としては無視できる水準と判断。キャッシュ混在（旧 ffmpeg 抽出と
  新 symphonia 抽出）もこの桁なら実害なし

## ビルド基盤: cliptrim-target の肥大化対策（2026-11-25）

%LOCALAPPDATA%\cliptrim-target が 247GB に膨らんでいた。rust-check.ps1 が
チェックアウトごとのハッシュで target を分けていたため、Orca の worktree
（33 個）それぞれに全依存の成果物が複製されていた（内訳: rlib 72.6GB・
pdb 71.1GB・rmeta 27.9GB）。

対策:
- rust-check.ps1 の target 決定を git common dir のハッシュに変更。
  同じリポジトリの全 worktree で 1 つの target を共有する。cargo の
  ファイルロックで並行ビルドは直列化されるため破壊は起きず、依存成果物は
  content-keyed で全 worktree から再利用される
- Cargo.toml の dev プロファイルに debug = "line-tables-only"。
  フルの debuginfo（pdb）がサイズの 3 割を占めていた。panic の
  file:line は残る
- 既存のハッシュ dir と実験用の cliptrim-target-u1/-p1 は全削除（247GB 解放）

運用メモ: 複数 worktree で同時に rust-check を回すとビルドロックで待ちが
発生しうるが、2 回目以降は依存がキャッシュ済みで軽い。総量は 1 コピー +
ブランチ差分に留まる。

## N4 調査続き: Media Foundation スパイクで方式が成立（2026-11-25）

HEVC Video Extension 2.5.48.0 がインストール済みで、HEVC デコーダ MFT は
MFTEnumEx で 1 件登録されている。検証の経緯:

- IMFSourceReader は属性なしでは圧縮サンプルをパススルーし、
  RGB32 への出力タイプ設定は MF_E_INVALIDMEDIATYPE で失敗する。
  MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING=1 を属性に付けると復号が動く
- ただしシーク+1 フレーム読みの方式は 65ms〜1s と不安定（デコーダの
  追いつき復号が入る）で、サムネイル用途には向かない
- 正しい方式: sample_table でキーフレームを引き、Annex B に変換して
  手動でデコーダ MFT に連続投入する（ffmpeg の -skip_frame nokey と同じ
  コストモデル）。VPS/SPS/PPS は hvcC から各キーフレームの前に付ける
- このデコーダ MFT は出力バッファを自分で確保しない
  （MFT_OUTPUT_STREAM_PROVIDES_SAMPLES 無し。NV12 サイズのバッファを
  こちらで確保して ProcessOutput に渡す）

実測（実素材 1440p・30 キーフレーム）:
- MFT 手動投入: **9.23ms/キーフレーム**（NV12 復号のみ。変換・スケール無し）
- 現行本番 ffmpeg+d3d11va: 24.8ms（プロセス起動・スケール・パイプ込みの実測）
- ffmpeg ソフトウェア: 42.7ms

MFT 方式は変換コストを足しても現行より速い見通し。キーフレームは独立なので
複数デコーダインスタンスで並列化も効く。これで N4 を MF で実装する根拠が
揃った（残りの最適化: 出力バッファ使い回し・D3D11 デバイスマネージャ接続で
ハードウェア直通化の検討）。

## N4 実装: サムネイルを Media Foundation ネイティブ化（2026-11-25）

`imaging/mf_thumbnail.rs`。sample_table でキーフレームを引き、Annex B 変換 +
hvcC のパラメータセット前置で HEVC デコーダ MFT に連続投入。NV12 出力を
BT.709 limited としてバイリニア輝度+最寄り色差で BGRA にスケール変換する。

- 寸法は hvcC 内の SPS を shiguredo_mp4 の parse_sps で読む
  （デコーダは入力タイプにフレームサイズが無いと出力タイプを確定できない）
- 実測: 30 キーフレームの復号+変換+スケールで 10.4ms/枚（現行
  ffmpeg+d3d11va の 24.8ms 比 2.4 倍速。変換は CPU・並列化は今後）
- generate_keyframes でネイティブを先に試し、None または空なら ffmpeg 経路へ
  戻る（fail-closed は維持。非対応入力・デコーダ無し環境は ffmpeg に落ちる）
- PTS キーは sample_table の pts（ffmpeg の showinfo pts と一致することは
  output_packets の差分試験で確認済み）

## N6: ffprobe/ffmpeg を配布物から除去（2026-11-25）

保存・検証・probe/index・サムネイル・波形のすべてがネイティブ実装になったので、
配布物から ffmpeg/ffprobe を外した。残る同梱ツールは mpv（再生専用）だけ。

### 経路ごとの最終状態

| 経路 | ネイティブ実装 | ffmpeg/ffprobe |
| --- | --- | --- |
| probe / index | shiguredo_mp4 | 失敗時フォールバック |
| 保存 mux | ボックス直接構築（N1） | 前提不適合時フォールバック |
| 検証パケット読み取り | sample_table（N2） | 同上 |
| 検証復号 | rust_h265（N3） | 非対応ストリーム時フォールバック |
| 検証 document | shiguredo_mp4 | 同上 |
| サムネイル | Media Foundation（N4） | MF 失敗時フォールバック |
| 波形・学習音声特徴 | symphonia（N5） | 差分試験用に残存 |

フォールバック経路はコードに残し、実行ファイルが無い環境では必要になった
時点でだけエラーになる（事前の一括解決は廃止）。ffmpeg の入った環境では
自動的にそちらが使われる。

### 作業の要点

- verifier の document 読み取り（出力・元動画）を NativeProbe 優先に
- CLI の probe/index/export/learn を NativePacketIndexer 優先に。
  probe CLI だけは C# 差分試験の対象なので ffprobe 優先を維持
  （情報フィールド — colorRange・SAR/DAR・averageFrameRate など —
  はネイティブと ffprobe で値が違う。本番利用フィールドは一致済み）
- **ネイティブ mux を既定に翻転**（`CLIPTRIM_EXPORT_WRITE=ffmpeg` で従来経路）
- exporter の ffmpeg 解決を upfront から遅延に。`validate_source` と
  priming 検証の document をネイティブ優先に — ここが ffprobe 直叩きの
  最後の残存で、除染環境での検証失敗の真因だった
- verifier の ensure_tools は ffmpeg/ffprobe 不在でも検証を開始する

### 検証（PATH・tools のどこにも ffmpeg/ffprobe が無い除染環境）

- 配布 CLI で probe/index/export が動作、export は検証 pass（13 checks, Standard）
- **強検証（全復号）も合格** — rust_h265 の全フレーム復号が ffmpeg 無しで通る
- publish 後の配布物: 19 ファイル 184MB（ffmpeg/ffprobe 完全に不在）

### 残る ffmpeg 依存（いずれも開発時のみ）

- パイプライン試験の合成 fixture 生成と diff 試験の正解側 — 開発環境の話なので残置
- mpv は再生エンジンとして引き続き同梱（ffmpeg とは別物）

## N4 残件: サムネイルの ffmpeg 差分検証と色変換バグの修正（2026-11-25）

MF ネイティブサムネイルと ffmpeg 経路の差分試験
（`crates/cliptrim-media/tests/mf_ffmpeg_diff_tests.rs`）を作り、
PTS キー・寸法・画素値を突き合わせた。

### 判明・修正した問題

1. **色変換係数の間違い（実害バグ）**。BT.709 limited range には
   1.7927/0.2132/0.5329/2.1124 が正しいところ、フルレンジ用の
   1.5748/0.1873/0.4681/1.8556 を使っていた。diff 試験が無スケーリング条件で
   B チャンネル +3.3 の系統ずれを捉えて発覚。修正後は無スケーリングで
   全チャンネル mean 1 前後・max 2-3（量子化ノイズ級）に一致
2. **縮小アルゴリズムのエイリアシング**。バイリニア点采样は 1440p→320 の
   大縮小率でエイリアシングが出るため、面積平均（box filter）に実装し直し。
   縮小時の ffmpeg との差は mean 8.1/p99 69 → mean 4.4/p99 19 に改善。
   残差はスケーラ実装差（ffmpeg bicubic vs box。どちらも正しい縮小で
   エッジの滲み方が違うだけ）で、構造的な壊れではない
3. 丸めを truncation から四捨五入に修正

### 検証結果

- PTS キー集合は ffmpeg の showinfo/copyts とサンプル表で完全一致
  （キャッシュキーの対応に影響する最重要項目）
- 寸法は全フレーム一致
- 性能: box filter 化で 10.4ms → 18.0ms/枚に増えたが、ffmpeg 経路の
  24.8ms/枚より依然速い
- 既定モード翻転（N6c）で export_contract_tests のバイトサイズ断言が
  ffmpeg 側を期待していたのを経路別に修正（ネイティブは free/udta を
  書かない分 166 バイト小さい。N1 からの既知の差）
- pipeline 全 59 件合格（既定ネイティブ）+ ffmpeg モード回帰 7 件合格

## 移行後の改善（2026-11-25 後半）

### 強検証の全復号を GOP 並列化

キーフレーム（IDR）で参照が切れることを利用し、GOP 境界で区間分割して
区間ごとに独立した rust_h265 デコーダで並列復号する
（`hevc_decode::decode_video_samples_parallel`）。

- **正しさの実証**: 実素材 5000 フレームで直列と並列のフレーム数・エラー数が
  完全一致（`hevc_parallel_decode_matches_serial_and_is_faster`）
- 速度: 32.6s → 16.6s（**約 2 倍**）。60 秒クリップの強検証は約 98s → 約 50s
- ワーカー数 = min(論理コア数, 区間数)、区間内スレッドは 1-2 に抑える
- 24 論理コア環境でワーカー配分を変えたベンチ（6/12/20/24 ワーカー ×
  内部 1/2/4 スレッド）はすべて 16-18 秒に張り付いた。CPU 並列ではない
  律速（メモリ帯域かデコーダ内部）に達しているのでこれ以上のチューニングは
  行わない。`CLIPTRIM_DECODE_WORKERS`/`CLIPTRIM_DECODE_INNER` で上書き可能
- 直列経路は並列の前提が合わないときの fallback として残す
- ベンチは `bench_parallel_decode_configs`（`--ignored`、手動実行）

### サムネイル変換の並列化

- 面積平均縮小（box filter）は出力行が互いに素なので行バンドで並列化。
  フレーム内並列はバッチが小さいときだけ有効化
- 変換は全フレーム復号後にまとめて行う構造なので、束があるときは
  **フレーム横並列**（フレームごと独立）に切り替える
- 実測 18.0 → 12.4-13.9ms/枚。復号自体（約 10ms/枚）が律速なので
  これ以上はパイプライン化が要るが効果が小さい（1-2ms）ので止めた
- 出力は画素ビット同一（行の計算は変えていない。mf_ffmpeg_diff_tests 合格）

### 10-bit HEVC（P010）のサムネイル対応

調査で判明した事実:

- **rust_h265 は Main/Main10 を完全サポート**（10-bit の検証復号は最初から動く）
- MF デコーダは 10-bit 入力を受けると、最初 NV12 を提示しつつ drain 時の
  ストリーム変更で **P010 出力に切り替わる**。固定の NV12 バッファでは
  フレームが 1 枚も出ず暗黙に失敗していた

対応:

- ストリーム変更を追跡してフォーマットを動的に切り替え、
  フレームごとにフォーマットを記録する
- P010 は上位バイト詰めの 10bit なので `(raw + 128) >> 8` で 8bit に落とすと
  レイアウトが NV12 と同じ → 既存の変換パイプラインにそのまま乗る
- 色行列は BT.2020 limited（Kr=0.2627 Kb=0.0593 → 1.6785/0.1874/0.6504/2.1418）
  を使う。**HDR の伝達関数（PQ/HLG）のトーンマッピングはしていない**ので、
  HDR 収録のサムネイルは構造的には正しいがやや暗く・彩度低く出る。
  本対応が必要になった時点でトーンマッピングを検討する
- 検証: ffmpeg x265 で生成した 10-bit 素材で 6 フレーム健全
  （寸法・分散・輝度）を確認（`native_keyframe_thumbnails_support_10bit`）
- 4:2:2・モノクロ・screen content は rust_h265 が Unsupported を返すので
  従来どおり fail-closed（ffmpeg があれば fallback）

### mpv の配布サイズ（判断の記録）

ffmpeg/ffprobe 除去後の配布物 184MB のうち mpv が 153MB（83%）。
検討の結果**現状維持**:

- ローカル専用アプリなので 184MB は実害がない
- mpv 縮小ビルドは「自前ビルドの永続保守」という ffmpeg と同じ負債を抱える
- 再生エンジンの MF 化はフレーム精度シーク・レンダリングの再実装になり
  費用対効果が合わない

## サムネイル復号の並列化検証（否定結果）とちらつき対策（2026-11-25 夜）

### MF 復号の複数デコーダ分散は無効（実測による否定）

キーフレームは IDR で独立なので複数デコーダ MFT を立てて分散すれば
復号が並列化できるはず、という仮説を検証した。**結果は明確な否定**:

- 4 キーのワーカー 8 並列で、各ワーカーの復号フェーズが 410-440ms —
  直列 30 キーの全体時間と同じ。つまり復号エンジン（GPU の固定機能か
  デコーダ内部）がインスタンス間で共有・直列化されており、スループットは
  並列度に比例しない。むしろ競合のオーバーヘッドが乗る
- 結論: MF 復号は約 10ms/キーフレームがこのマシンのエンジン律速。
  並列分散は撤去し、単一デコーダ直列 + 変換だけ並列化する構成に確定
- なお変換のフレーム内・フレーム間並列化（先行して実装済み）は有効で、
  復号+変換の実測は 18ms → 12-14ms/枚。ffmpeg+d3d11va 経路の 24.8ms/枚と
  比較すると約 2 倍速い

残る復号側の最適化余地（未着手・効果小さめ）: 出力フレームの memcpy
（5.5MB/枚）の排除と MF バッファの再利用。エンジン律速の中で 1-2ms/枚
程度の見込みで、COM 周りのリスクに見合わないので保留。

### ちらつき対策: 映像ホストの背景ブラシ除去

`VideoHost` のウィンドウクラスが BLACK_BRUSH を持っていたため、
移動・リサイズ・領域更新（SetWindowRgn の redraw）のたびに Windows が
黒で消去してから mpv の再描画を待つ構造になり、黒フラッシュの原因に
なりえた。背景ブラシを null にして消去をやめた（前フレームが残り、
mpv の再描画で自然に更新される。Win32 の動画ウィンドウの定石）。

### UI フレーム性能の実測（--bench、1440x900・scale 1.0）

タイムラインの端ドラッグとホバーを 360 フレーム流した実測:

- work（render → paint の作業時間）: p50 0.95ms / p95 1.88ms / max 2.34ms
- interval（フレーム間隔）: p50 3.66ms / p95 9.8ms — 240Hz モニタの
  vsync（4.17ms）駆動と一致
- 起動: main 到達 62.7ms、first paint 229ms

**描画はボトルネックではない**（240Hz のフレーム予算 4.2ms に対し work は
半分以下）。ちらつきは描画速度ではなく映像ホストの消去動作が原因だった
という裏付け。UI 描画の最適化は不要で、残りのユーザー体感は
サムネイル・波形の非同期ロードの待ちと起動時間側にある。

## AAC 復号の狙い読み化（2026-11-26）

### 発見した構造的問題

symphonia のストリーミング demuxer（isomp4）は `next_packet` で
**映像を含む全パケットの実データを順に読み込む**。音声だけが欲しい
波形・学習特徴の抽出でも、ファイル全量（実素材で 2.4GB）を読み進めていた。
音声本体は 128kbps × 179 秒 ≈ 3MB しかないのに。

### 対応

`decode_aac_to_mono_fast`: sample_table で音声サンプルの位置を引き、
対象バイト列だけを seek+read して symphonia の AAC デコーダに直接投入する。
symphonia の probe は codec params と delay/padding の取得だけに使う
（moov の構造読み取りのみで実データは読まない）。

- **正しさ: 出力はビット完全一致**（8,594,432 サンプルで不一致 0。
  同じデコーダに同じバイト列を同じ順で食わせるだけなので当然だが実測で確認）
- 速度: decode 448ms → 131ms（ウォーム 3.4 倍）。波形 end-to-end
  （decode+resample+peaks）は 1.4s → 222ms（**6.3 倍**）
- コールド（ページキャッシュ無し）では差はさらに大きいはず:
  従来は 2.4GB 読み、以後は 3MB だけ読む
- `decode_to_s16_mono` が fast を優先し、前提の合わない入力
  （MP4 以外のコンテナなど）ではストリーミング経路にフォールバック。
  波形と学習特徴の両方がこの経路なので両方に効く
- ついでに per-packet の Vec 二重コピーを `copy_to_slice_interleaved` で
  排除し、出力 Vec を事前 reserve するようにした

残る最適化余地（効果小さめで未着手）: AAC フレーム単位のチャンク並列復号。
直列で 131ms/3分 まで来たので、並列化しても 30ms 程度。複雑さに見合わない。

## 音声解析の高速化（AAC 狙い読み・リサンプル並列化・復号キャッシュ）

### AAC の狙い読み（fast path）

symphonia のストリーミング読み取りは、音声だけが欲しい場面でもコンテナの全パケット
（映像を含む、実素材では 2.4 GB）を順に読み進めていた。sample_table で音声サンプルの
位置だけを引き、該当バイト列だけを読んで symphonia の Packet を手組みする fast path を
`decode_aac_to_mono_fast` として実装。出力はストリーミング経路と**ビット完全一致**
（8,594,432 サンプル中の不一致 0 を実素材で検証）。失敗時はストリーミングに
フォールバックする（中止だけはフォールバックしない）。実測: 復号 448 ms → 131 ms（3.4 倍）、
波形生成エンドツーエンド 1.4 s → 222 ms（6.3 倍）。

### リサンプルの並列化

窓付き sinc の FIR は出力サンプルごとに独立で、係数を乗せる順序も各出力内で完結する
ため、出力を行分割で並列化してもビット一致。整数比（48 kHz → 16/8 kHz）の係数プリ計算
経路を対象に、出力 10 万サンプル以上のときだけ最大 8 ワーカーで分割。
波形生成はさらに 222 ms → 174 ms に縮んだ（元の 1.4 s から約 8 倍）。

### 復号キャッシュ

波形（8 kHz）と音声特徴（16 kHz）は同じファイルを短い間隔に別々に復号していた。
復号は入力レートで 1 回で済みリサンプルだけが消費者ごとに違うため、入力レートの
モノラル復号結果を直近 1 件だけ覚える（キー = パス・トラック番号・サイズ・更新時刻）。
中止した結果は覚えない。メモリ上限として 30M サンプル（48 kHz で約 10 分、約 120 MB）
を超える入力は覚えない — 従来どおり消費者ごとに復号するだけで退化はしない。

### 既知フレークの記録（ipc_timeout_tests）

`クライアントはarcで共有できる` が全スイート並列実行（rust-check）の中で 60 秒超に
張り付くことがある。単独実行ではデバッグ・リリースともに 1 秒未満で全件合格するため、
テスト自体の論理ではなく全スイート並列時の負荷干渉（名前付きパイプの偽サーバーと
他テストのリソース競合）と見ている。未解決。再現したらパイプ名の一意性と
偽サーバーのスレッド終了処理から調べる。

## mpv 代替の調査 — alhazen-core のスパイク検証（不採用）

Rust 製メディアエンジン alhazen-core 0.7.2（生後約 1 ヶ月・単一開発者）を実素材
（1440p240 HEVC）で検証した。アーキテクチャは ClipTrim に理想的
（GPUI 直接描画で子 HWND の合成問題が構造的に消える・Media Foundation GPU 復号・
HDR トーンマッピング対応）だが、現時点では採用できない。

計測結果（スパイクのコードは `%LOCALAPPDATA%\alhazen-spike`）:

- **シーク精度は完璧**: 全目標で pts のずれ 0.00ms・フレームグリッド完全一致
- **240fps 再生が追いつかない**: 実効スループットがリアルタイムの 66-73% 程度
  （10 秒再生で映像スパン 6.6-7.3 秒・ドロップ 1500 フレーム超）。
  出力サイズ 320x180 でも変わらず（変換は律速でない）、キュー深度 64/1024 でも
  73% 止まり — MF バックエンドの復号パイプラインがフレームごとに直列化している
  構造的な制約。CPU は 8-12% と低く、飽和ではなく停滞
- **シーク到達時間 143-927ms・スクラブ後の安定まで 1.2-1.6 秒** — 同じ律速の帰結。
  編集操作の応答として実用に耐えない

mpv（d3d11va）が同じ GPU デコーダで問題なく再生できているので、ハードウェアの限界
ではなくライブラリ側のパイプライン並列度の不足。上流で改善されれば再評価の価値あり。
再評価の条件: MF バックエンドの復号パイプライン並列化が入る・バージョン 1.0 に近づく。

### フォーク修正でリアルタイム再生を達成（スパイク第 2 ラウンド）

律速の構造を特定して修正した（フォークは `%LOCALAPPDATA%lhazen-fork`、
計測ハーネスは `%LOCALAPPDATA%lhazen-spike`）:

- **原因 1**: `Processor::convert` がフレームごとに `CopyResource` 直後にブロッキング
  `Map` を呼び、GPU パイプライン全体を同期待機していた。修正: ステージングテクスチャの
  リング（6 枚）で読み戻しを遅延させ、提出から一周分経ったスロットだけ Map する
- **原因 2**（初回修正で不可となった構造）: 入力の一時的な枯渇ごとに強制回収が発火し
  リングが埋まらなかった。EOF 時にだけドレインするよう eof フラグで制御
- 計測で判明した前提知識: ffmpeg+d3d11va で約 280fps・ソフトウェア復号（8 スレッド）で
  約 330fps — **GPU 復号の天井はリアルタイム（240fps）の 1.17 倍しかない**。
  mpv も同じ天井の上に乗っている

修正後の実測:

| 指標 | オリジナル | フォーク |
| --- | --- | --- |
| 再生レート | 66-73% | **100%+ リアルタイム追従** |
| シーク到達 | 143-927ms | 83-458ms（精度は 0.00ms を維持） |
| スクラブ安定 | 1.2-1.6s | 321-496ms |
| EOF | 未検証 | 末尾 1 フレーム以内に到達・Ended 遷移を確認 |

採用判断は未確定。移行には mpv 埋め込みから GPUI 直接描画へのプレイヤー全面移植が
必要で、音声同期の品質・速度制御・異常入力の耐性は未検証。ライブラリ自体の若さ
（生後 1 ヶ月・単一開発者）とフォーク保守の負債は残る。修正自体は上流に還元できる
性質のもの（還元できればフォーク保守は不要）。

### 第 3 ラウンド — mpv との比較計測とフォーク公開

mpv（アプリ配布版・d3d11va・vo gpu）とフォーク版の比較実測（同じ素材・同じマシン）:

| 指標 | mpv（描画込み） | alhazen フォーク（復号+変換） |
| --- | --- | --- |
| CPU（10 秒再生） | 1 コアの 21.1% | 1 コアの 14-16% |
| メモリ | 138MB | 128MB |
| 再生 | リアルタイム | リアルタイム追従 |

**正直な結論: Rust 化で再生性能は劇的には向上しない** — 両者とも同じ GPU 復号
（約 280fps の天井）を使うため。差が出るのは性能以外: 配布サイズ（184MB → 約 30MB）、
ちらつきの構造的解消（子 HWND 不要）、起動時のプロセス生成コスト、CPU の小幅な削減
（描画が GPUI の合成と共有される）。

移行の障害として新たに判明: **alhazen 0.7.2 には再生速度制御が無い**
（player/speed.rs はデコード速度監視であって再生レート制御ではない）。
ClipTrim は速度制御を使うので、移行にはフォークへの実装追加が必要
（クロックスケーリング + 音声ピッチ保持リサンプル）。

フォークは公開済み: https://github.com/pity-zxcv/alhazen-core （修正コミット ada80d3。
上流 alhazen-rs/alhazen-core 0.7.2 からの正規の fork）。上流への PR は未実施 —
リサイズ時に遅延フレームを捨てるなど上流品質には詰めの余地がある。

## 速度制御の実装（alhazen フォーク 9ac0679、2026-11-26）

移行障害だった再生速度制御をフォークに実装し、実素材で検証した。公開済み:
https://github.com/pity-zxcv/alhazen-core コミット 9ac0679。

### 設計

- **音声は WSOLA 時間伸縮**（mpv の scaletempo と同系）でピッチ保持。窓 18.7ms・
  50% オーバーラップ、窓開始位置を前フレーム末尾との相互相関で ±4.7ms 探索して位相を
  合わせる（クリックノイズが出ない理由）。リサンプラの後段に挿入
- **映像はクロック追従で自動的に同期** — alhazen は音声がクロックを駆動し映像が
  追従する設計なので、伸縮された音声に合わせて映像はフレームスキップ/保持で追従する
  （mpv と同じ振る舞い）
- Clock トレイトに `set_speed` を追加。SystemClock は経過時間を速度でスケール、
  AudioClock は再生済みフレームのコンテンツ時間換算に速度を掛け、変更時にリベースして
  旧速度分の会計を確定させる
- 速度 1.0 ではストレッチャーを噛ませずパイプラインは従来と同一

### 検証（240fps HEVC 実素材）

| 速度 | クロック進行/壁時間 | 映像 pts 進行/壁時間 |
| --- | --- | --- |
| 2.0x | 1.98 | 2.03 |
| 0.5x | 0.50 | 0.55 |

単体試験: 出力時間比は 1/速度の 5% 以内、440Hz サイン波で不連続（クリック）なし。
ライブラリ全 351 試験合格・警告ゼロ。

### 移行判断に残るもの

- 音声同期の主観品質（数値上は同期するが、実際に聴いての確認は未）
- 異常入力耐性・長時間メモリ
- 移行自体はプレイヤー統合の全面書き換え
- 残りの位置ずれ: 速度変更直後はリング済み音声の分だけ位置表示が一瞬ずれる
  （シークで正確にリベースされる。編集用途では無害）

これで移行の技術的障害は「ライブラリの成熟度リスクを受け入れるか」の一点に絞られた。

### スパイク検証の結果（2026-11-26 後半）

- **映像描画は合格** — ユーザー目視で「滑らか」。子 HWND 無しで GPUI 直接描画が機能
- 4 倍速の確認再生でクラッシュ（stretch underflow）を捕捉・フォーク修正済み（720f79f。PR #4 も更新）
- アプリ内 CPU 計測は輸入処理と混ざりノイズが大きく定量比較は不確実
  （alhazen 3.3%・mpv 2.0%+app の別計だが再生区間の同定ができない）。
  制御されたスパイク計測（1 コア比 alhazen 14-16%・mpv 21.1%）の方が信頼できる
- 移行の価値は CPU ではなく配布サイズ（184MB→約30MB）とちらつきの構造的消滅

### 移行の残作業（本番化に必要なもの）

1. シーク完了の厳密追跡（確認再生の判定精度。current_frame の pts で判定する設計）
2. 長時間セッション・異常入力の耐性検証
3. NASM の配布/ビルド対応（rav1d。rust-check.ps1 での PATH 解決か asm 無効化）
4. 速度 4 倍超の扱い（確認再生は 4x ちょうど — クランプ範囲内だが音質は要耳確認）
5. リリースビルドのサイズ実測と mpv 削除の決断

## gpui-fast の評価実験（2026-11-26、ブロック記録）

gpui-kit 作者の GPUI Fast（リテインドモード backend。連続再描画負荷で CPU 40-70%→10-25%
と謳う）を試そうとした。alhazen 移行で再生中は vsync ごとに GPUI 全面再描画になるため、
移行とセットで評価すべき最適化。

結果: **依存解決でブロック**。gpui-fast 0.1.14 が taffy を `=0.15.0` と厳密ピンしており、
gpui-pre 0.3.12 の `^0.15.0`（lock は 0.15.1）と衝突。taffy 0.15.0 への downgrade は
unicode-properties の連鎖衝突で失敗。対処は fork/patch によるピン緩和が必要で、
費用対効果が合わず中断。gpui-fast は生後 7 週間の実験段階 — 上流で依存が整うのを
待って再評価するのが自然。再評価条件: gpui-fast の taffy ピンが緩和されるか、
gpui-kit/gpui-pre 側が taffy 0.15.0 に揃ったとき。feature フラグ 1 つで試せる状態は
維持（gpui-kit 0.9.1 に gpui-fast feature は存在する）。

### alhazen スパイクの本番硬化（2026-11-26 後半）

- **フルゲート合格**: `tools/rust-check.ps1`（build 警告 0 / clippy -D warnings / fmt / test）が spike ブランチで全緑。過程で ps1 のパースエラーを発見・修復（前セッションの Python 挿入で `\n` がリテラル改行に化けていた。NASM はフォークの rav1d asm 無効化で不要になったので壊れたブロックごと除去）
- **メモリ安定性**: 確認再生 60 秒で 269.0 → 268.9MB と成長なし。リークは無い（フレームキュー深さ 4 ≈ 32MB 上限の設計通り）
- **確認再生の端到端検証（alhazen モード・実素材）**: `CLIPTRIM_DEBUG_REVIEW=all` で観測。範囲 47.9-79.4s（31.4s）を 12.6 秒で完走し「確かめました」に到達:
  - 等速の頭 3 秒 → 4 倍速の中ほど（50.9→76.3 を 6.4 秒 = 正確に 4 倍）→ 速度切り替え時のシークバック → 等速の終わり 3 秒、すべて正しく遷移
  - 中断（飛んだ・戻った・止まった）・パニックともにゼロ
  - 終了位置 t=79.350 は範囲の終わりと完全一致（EOF 時に alhazen は clock.pause で位置が凍結し mpv --keep-open と同じ意味論になることをソースで確認済み）
- **シーク完了追跡の整合**: alhazen 側の `pending_seek`（pts が目標の 10ms 近傍に来るまで time() は None）は review.rs 側の `awaiting`（シーク前の古い位置を判定しない）と二重に矛盾なく噛み合う。UI 層は `player.time()` を毎フレームポーリングする設計なのでプレーヤー非依存 — mpv の observe_property イベントの代替は不要だった

残る移行作業: 長時間セッション・異常入力の耐性検証 / 4 倍速の音質の耳確認（ユーザー確認項目）/ OBS 変種でのネイティブ mux 適合性検証（ffmpeg 削除条件）/ mpv 削除の最終決断。

### 耐性検証（2026-11-26 後半・alhazen スパイク）

- **エンジンソーク合格**: 開き直し 40 サイクル・ランダムシーク連打 623 回・速度切替（0.5/1/2/4x）・4 倍速 4 分連続再生の複合で 5.2 分。RSS は前半平均 208.5 → 後半平均 209.8MB と横ばい（リーク無し）、スレッド 85-93 で頭打ち（開き直しごとに正しく掃除される）、ハンドルも安定
- **アプリ側の確認再生サイクル 15/15 合格**: alhazen モードで起動→確認再生完走→終了を 15 回。全回 14-15 秒で完走、ピークメモリ 266.9-271.4MB でサイクル間の増加無し。クラッシュ・タイムアウト・中断ゼロ
- **異常入力はすべて graceful**: 存在しないパス・0 バイト・テキスト・極小切り詰めは open 時にエラーで拒否。半分切り詰め・moov を保持した中段破損は開いて操作もクラッシュ無し（断片化 MP4 なので途中まで再生可能なのは正しい挙動 — 中断録画の救済に効く）。moov 完好で mdat 2MB をゼロ潰しした素材は破損領域の再生通過時に速度は落ちるもののパニック・ハング無く通過して再生が進んだ
- ハーネスは `%LOCALAPPDATA%\alhazen-spike` の soak/abuse/corruptplay。注意: ハーネスの feature に `native`（MP4 デマクサ）が必要 — 無いと「unsupported container format」で全ファイルを弾く（実害は無いが検証が無効になる。asm 無効化済みなので native を入れても NASM は要らない）

残る移行作業: 4 倍速の音質の耳確認（ユーザー確認項目）/ OBS 変種でのネイティブ mux 適合性検証（ffmpeg 削除条件）/ mpv 削除の最終決断と本番移行。

## alhazen 移行スパイク開始（2026-11-26、ブランチ spike/alhazen-player）

上流 PR 2 件を提出済み: alhazen-rs/alhazen-core#3（GPU 読み戻しパイプライン化）・#4（速度制御）。
採用されればフォーク保守の負債が消える。

### 統合の設計（確定事項）

- **alhazen-gpui は使えない** — 公式 gpui 0.2.2 依存だが ClipTrim は gpui-pre 0.3.12 系。
  描画は自前で gpui-pre に統合する。ただし alhazen-gpui は 595 行の薄い層で、やることは
  `current_frame()` を取って RenderImage として描くだけ — サムネイルの既存経路
  （`paint.rs` の `image::Frame::new`）と同じ仕組みが使える
- 子 HWND 方式は消える — ちらつきの根源（合成・place の位置合わせ）が構造的に不要になる
- 命令語彙はそのまま写る: Load→Player::open 作り直し、Seek/Play/Speed/Volume/Unload は
  alhazen API に 1 対 1。Speed はフォークで実装済み（確認再生の 4 倍速はクランプ上限ちょうど）
- alhazen は内部スレッドを持ちハンドルはスレッド安全 — mpv.rs のような専用スレッド不要

### スパイクの現在地（ブランチ spike/alhazen-player）

`CLIPTRIM_PLAYER=alhazen` で命令経路が alhazen に切り替わる。コンパイル検証済み。
注意: ビルドには NASM が PATH に必要（rav1d 依存。%LOCALAPPDATA%\nasm\nasm-2.16.03）かつ
target を OneDrive 外に出すこと（rav1d のビルドスクリプトが日本語パスで壊れる）。

残り: ①画面への描画配線（player.frame() → RenderImage）②シーク完了の厳密追跡
③mpv との実測比較 ④恒久対応（NASM の同梱または rust-check.ps1 での PATH 解決）

## 配布サイズの実態と ffmpeg 削除の調査（2026-11-26）

実測: 配布物 375MB の内訳は ffmpeg 194MB・mpv 153MB・app 23.8MB。**最大要素は ffmpeg**。
alhazen の静的リンクコストは実測 9.4MB（スパイクバイナリ全体）で、移行しても
mpv 削除だけでは 225MB にしかならない。約 30MB の理想には ffmpeg 削除が必須。

ffmpeg の実行時依存の実態:
1. **ネイティブ mux のフォールバック**（本番で生きている）— `NativeMux` は前提の合わない
   入力で ffmpeg `-c copy` 経路に戻る設計（fail-closed）。OBS リプレイという対象入力では
   ネイティブ経路が検証済みだが、変種入力の安全網として ffmpeg が効いている
2. `ffmpeg_extractor`（tools-cli の音声 PCM 経路）— ネイティブ AAC に置き換わったレガシー
3. 差分試験の正解側 — テスト用途は配布に不要

削除の条件: OBS の出力バリアント（レート制御・解像度変更・中断再開など）がすべて
ネイティブ mux の前提を満たすかの検証。満たさない入力への対応方針（エラー表示で
保存不可にするか、前提を拡張するか）は製品判断。alhazen はデコード側なので mux の
肩代わりはできない点に注意。

### 本番移行（2026-11-26）— alhazen が既定の再生エンジン

`cb83ad2` で master にマージ。環境変数なしで alhazen が使われ、`CLIPTRIM_PLAYER=mpv` で旧経路に退避できる。ゲート全緑・既定モードで確認再生の完走を確認済み。mpv のコードと配布物は退避用に残してある — 削除は別の決断（ffmpeg 削除条件の mux 変種検証と一緒に進めるのが効率的）。上流 PR #3・#4 は依然オープンのまま — 採用されればフォーク依存を解消できる。

### 配布物から mpv を除外（2026-11-26）— 375MB → 46.4MB（-88%）

`publish-rust.ps1` で mpv の同梱を `-IncludeMpv` 指定時のみに変更（既定は同梱しない）。ffmpeg は Rust 版配布では元々同梱していなかった（フォールバック経路のみが使う設計）。最終配布物: cliptrim-app.exe（alhazen 静的リンク込み）+ cliptrim.exe + VC ランタイム + licenses = **46.4MB**（従来 375MB から -88%）。publish は PEXIT:0 で完走し、配布バイナリ単体で確認再生の完走を確認済み。退避経路 `CLIPTRIM_PLAYER=mpv` は mpv を別途用意した環境でのみ効く。過程で修正: licenseDirectory の巻き上げ・cargo metadata --offline 用の全プラットフォーム依存の事前取得が必要（alsa 等）・build-info 生成の mpv 依存を条件化。THIRD-PARTY-NOTICES/はじめに.txt の mpv 記述は構造修正のみで文言は未整理。

## native mux: no-op edit list が 1ms 短くなる丸めを修正（2026-11-28）

N1 では「tkhd/elst の尺は四捨五入」としたが、根拠だった 15626.67ms→15627ms の
1 例では四捨五入と切り上げを区別できず、これは誤りだった。ffmpeg 8.1.1 の
`movenc.c` は tkhd・edts/elst・mvhd の movie timescale 換算に `AV_ROUND_UP`
を使う。C# 版は ffmpeg 経路なので、差分試験の正解側も切り上げである。

### 再現（修正前）

- 合成 HEVC（映像のみ・240fps・time_base 1/15360・97 フレーム）を末尾まで
  native mux で保存すると、映像 elst は `segment_duration=404` になった。
  正しくは 6208/15360s = 404.166...ms の切り上げ 405。ffmpeg 入力と
  ffmpeg 経路の再出力は 405。修正前の出力は ffprobe で
  `duration_ts=6205`・0.403971s に短縮して見えた（正しくは 6208・0.404167s）
- 同じ出力の probe/index はどちらも成功し、Standard 13 チェックと
  Strong 14 チェックも合格した。native index は `media_time=0` をシフトなし
  として読み、elst 範囲の検査は最終パケットの開始が入ることだけを見るため、
  末尾 0.166ms 分の不足を利用者向けの失敗としては検出しない
- ただし `sample_table::has_no_op_edit_list` はトラック末尾までを ceil 換算で
  要求するため、同じ出力を再入力すると no-op ではないと判定され、native mux の
  前提検査で ffmpeg 経路へ退避した。video-only の再入力では結果に Lavf
  メタデータが残り、ffmpeg が書き直した 405 に戻ることを確認した
- 境界の依存関係: 240fps/1/15360 で 96 フレーム（400ms 丁度）は修正前でも
  再入力が native mux のまま（Lavf なし）、97・98 フレームでは ffmpeg へ退避。
  240fps/1/90000 の 97 フレーム、60fps/1/15360 の 95 フレームでも同じく
  1ms 不足を再現した
- 実素材 `D:\obs\Replay 2026-11-07 15-13-25.mp4`（読み取り専用）の末尾側
  476 フレームでは、修正前 native mux は video `segment_duration=1983`・
  audio `1967`、同じ計画の ffmpeg 出力は video `1984`・audio `1968` だった。
  つまり音声側の単一 edit list も同じ丸め差を持っていた

### 修正

`presented_movie_duration` の端数処理を最寄りから切り上げに変えた
（`crates/cliptrim-media/src/export/native_mux.rs`）。この関数は tkhd/mvhd/elst
で共有しているが、ffmpeg が 3 箇所とも `AV_ROUND_UP` で書いているため、
共有のまま切り上げる方が C# 版の尺の扱いに一致する。unit test に
240fps/15360 の 96/97/98 フレーム、240fps/90000、60fps、AAC priming 付きの
実素材値（94432/48000s = 1967.333ms → 1968）の境界を追加した。

### 修正後の確認

- 合成 97 フレーム: 出力の video elst は 405、ffprobe でも
  `duration_ts=6208`・0.404167s に戻った。再入力でも Lavf メタデータが無く、
  native mux のまま Standard 13 チェックに合格した。240fps/1/90000 でも同じ
- 実素材末尾 476 フレーム: 出力は video `1984`・audio `1968` で ffmpeg 出力と
  一致し、Lavf メタデータなし。Standard 13 チェック・Strong 14 チェックに合格
- 調査・確認の出力は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\native-mux-editlist\`。
  `D:\obs` の実素材は読み取り専用で使い、削除・移動・上書きはしていない
- `powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test
  all passed。差分試験では `export_verify_fixture_report_matches` と
  `export_verify_real_sample_report_matches` が通り、C# 版との検証レポート一致を確認した

## 0x. 索引・背景処理・フォルダー監視・メモリの軽量化（2026-11-28）

### 変更

- 索引は実体キー（パス・サイズ・更新時刻）の確認と `index_running` 登録を 1 回のロックで行い、同じ録画の同時要求は走っている build に合流する。build 終了時は開始時のキーと今のキーが同じときだけ結果を載せるため、途中でファイルが差し替わった古い結果は残らない。索引自体も 32MiB 上限の LRU 対象にし、現行・直近・実行中は固定した
- 背景処理は「現行 → 次の未処理 → 現行から見える行 → 残り」の順にし、1 巡では先頭 12 行だけを見る。先回りはこの順序で現行と次の 2 本までに限る
- hover サムネイルは全キーフレーム最大 480 個の先行生成をやめ、フォーカス位置の前後 33 境界だけを遅延生成する。上限 480 は残すが、中央から遠いものから落とす
- 録画フォルダーの 2 秒ポーリングをやめ、Windows では `ReadDirectoryChangesW` の変更通知で起きる。通知は 500ms でまとめ、書き込み中の録画がある間だけ 2 秒で再確認し、通常時は 60 秒の保険再走査に落とす。再走査でも名前・サイズ・更新時刻の署名が同じなら共有開きを伴う詳細一覧を省く
- 録画ごとの画像（行サムネイル・帯・hover）は 32MiB 上限の LRU にし、現行と直近を固定して古いものから退避する。帯・hover生成中のものは退避しない
- `tools/measure-footprint.ps1` は process start から 30 秒まで 250ms 間隔で WS/private/peak/GPU dedicated/shared/CPU を採り、初回描画前後と 30 秒時点を JSON に残す。GPU は `GPU Process Memory` の `pid_<pid>_luid_*` を合計する

回帰試験: 索引要求の合流と差し替え時の旧結果拒否、背景順、hover 近傍、画像・索引キャッシュの固定/退避、フォルダー署名の作成・成長検出。

### フォルダーあり 10 分アイドル

`D:\obs`（57 本・約 89.5GB）を開き、30 秒落ち着かせたあと 10 分を測った。初回の通知版は悪化したが、原因は通知そのものではなく背景順の budget が「処理した行」ではなく「見た行」で進んでいたことだった。現行・次・可視行が完成した後も同じ 12 行が budget を使い切り、残りの行は永遠に未完成、500ms ごとに全行の metadata を確かめ続けた。修正版は cache 済みの listing key だけで未完成行を選び、完成した優先行は budget を消費しない。

| 指標 | 変更前（2 秒） | 初回通知版 | 修正通知版 | 修正版と変更前 |
|---|---:|---:|---:|---:|
| CPU 時間 | 6.141 s | 6.828 s | 2.422 s | **-60.6%** |
| 1 コア換算 CPU | 1.023% | 1.138% | 0.404% | **-60.6%** |
| voluntary context switches | 564,728 | 610,408 | 534,737 | **-5.3%** |
| other I/O count | 140,150 | 270,320 | 70 | **-99.95%** |
| other I/O bytes | 7,059,604 | 23,561,440 | 87,740 | **-98.8%** |
| 終了 WS | 476.98 MiB | 472.28 MiB | 459.75 MiB | -3.6% |
| peak WS | 539.32 MiB | 498.60 MiB | 526.21 MiB | -2.4% |
| 終了 private | 620.24 MiB | 660.07 MiB | 655.21 MiB | +5.6% |

### 起動直後メモリの内訳

空データでは ClipTrim の起動直後は WS 約 58MiB だが private は 113MiB まで先に立ち、初回描画後に 132MiB 程度へ増える。GPU dedicated は 1 秒までに 76MiB 程度へ立つ。実フォルダーでは、変更前後の 3 分 probe を同じ手順で取り直すと private は変更前 677.98MiB（5 秒時点）→655.32MiB（185 秒時点）、変更後 676.61→652.09MiB で、5 秒以降はほぼ平坦だった。したがって 620→660MiB の差は LRU 上限到達や時間比例リークではなく、起動直後のプレーヤー/GPUI/D3D/MF 系 high-water と run 差である。修正版は背景の飢餓を直したためディスク cache 件数は 95 件まで進んだが、10 分後の private は 655.21MiB・peak private 655.45MiB で頭打ちだった。少なくとも画像 LRU が 32MiB まで埋まり続けたり、時間比例で private が増えたりする形跡はない。索引は 1 本あたり約 2.5MiB（43k 映像 packet + 8k 音声 packet）で、現行と先回り数本が 32MiB 上限内に収まる。プレーヤーは 1920×1080 BGRA 最大 4 枚の frame queue があり、これだけで約 33MiB、MF/D3D 内部面と GPUI atlas が実フォルダー時の支配的な固定費と見える。

起動測定（空データ、拡張スクリプト。中央値）:

| 指標 | 変更前（旧スクリプト） | 変更後 | 増減 |
|---|---:|---:|---:|
| first paint | 167.58 ms | 149.88 ms | **-10.6%** |
| Working Set | 71.05 MiB | 68.89 MiB | -3.0% |
| Private | 92.07 MiB | 91.89 MiB | -0.2% |
| GPU dedicated/shared | 未測定 | 76.39/2.72 MiB | — |
| peak WS/private | 未測定 | 70.53/131.01 MiB | — |
| idle CPU | 0.00% | 0.38% | — |

### 再生フレーム保持量の削減（2026-11-28）

`D:\obs` の実フォルダーを開き、36 秒間 250ms 間隔で測った中央値（2 run）で、再生エンジンの出力先を固定 1920x1080 から実際の描画矩形へ変えた効果を比較した。停止は `--pause-at 0.5`、再生は `--play-at 0.5`、確認再生後は既定の自動確認再生である。エンジンなし（`--no-mpv`）は WS 約 100MiB・Private 約 130MiB・GPU dedicated/shared 約 78.4/5.7MiB で前後ほぼ不変だった。

| 状態 | Working Set 前→後 | Private 前→後 | GPU dedicated 前→後 | GPU shared 前→後 |
|---|---:|---:|---:|---:|
| 停止中 | 326.8 → 260.0 MiB (**-20.4%**) | 494.0 → 463.9 MiB (**-6.1%**) | 130.2 → 137.0 MiB | 57.4 → 29.0 MiB (**-49.5%**) |
| 再生中 | 271.6 → 186.2 MiB (**-31.4%**) | 394.5 → 331.8 MiB (**-15.9%**) | 143.0 → 132.9 MiB | 61.4 → 33.0 MiB (**-46.3%**) |
| 確認再生後 | 263.7 → 181.2 MiB (**-31.3%**) | 382.2 → 324.6 MiB (**-15.1%**) | 143.9 → 138.9 MiB | 57.4 → 30.0 MiB (**-47.7%**) |

エンジンなしとの差で見ると、再生エンジン側の Private は停止中で約 364→334MiB、再生中で約 264→201MiB、確認再生後で約 252→194MiB になった。GPU dedicated があまり下がらないのは、GPUI/D3D11 側の固定費がエンジンなしでも約 78MiB あり、今回小さくしたのは主に BGRA readback/staging 側だからである。alhazen 内部では BGRA frame pool が最大 8 枚（1920x1080 なら約 66MiB）、Media Foundation の変換 pending ring が 6 枚で、どちらも fork 内の private 定数である。今回はアプリ側から既存の `PlayerConfig::max_output_size` / `Player::set_max_output_size` を使い、描画矩形へ動的に追従させた。シーク中に変換器を作り直すと最初の映像が遅れるため、サイズ変更はシーク完了後へ遅延し、奇数幅・高さは 1px 内側の偶数へ丸める。整理画面へ入るときは `PlayerCmd::Unload` で decoder/player を閉じ、GPUI atlas の映像 entry も `drop_image` で外す。戻るときは従来どおり位置つきで開き直す。

シーク応答の比較（確認再生開始後、再生位置が最初に進むまでの時間。値が小さいほど速い）: before は 251/234/98ms（中央値 234ms）、after は 218/259/159ms（中央値 218ms）で、悪化は見られなかった。

ハイライト側では、再生が自然終了した時点で 3-slot ring・選択済み frame 追跡・retired image を残り 1 枚だけへ縮め、静止画プレビューが届いたら再生フォールバックの最終 frame も破棄するようにした。1920x1080 出力・fast preview（960x540 BGRA 約 2.1MiB/枚）では、retired 上限 16 枚と ring 3 枚で論理上 35MiB 程度の CPU 画像を終了直後に手放せる。ただし process 計測では allocator/OS の high-water と `hl-render` の NV12 FrameStore が支配的で、48 秒測定の Private/WS/GPU dedicated には有意差が出なかった（例: 再生終了後 Private 450.0→457.9MiB、GPU dedicated 349.5→349.3MiB、いずれも run 差の範囲）。2560x1440 ソースの FrameStore は 32 slot で atlas 1 枚あたり約 200MiB に達し、`cache_slots` と compressed predecode 深さは `hl-render` 内の固定値なので、ここを外から調整可能にするのが次の大きな削減候補である。AV sync は boundary 例で `samples: 240`、`max_abs_diff_output_frames: 0.578232`、`within_one_output_frame: true` を維持した。

証拠は `%LOCALAPPDATA%/ClipTrim-dev-artifacts/player-memory/` の `before/`・`after/`・`hlcleanstop-*`・`seek-*.json`、および同 `av-sync-final.meta.json`。

### 残課題

- private memory は allocator/OS に残る high-water 的な値を含むため、live bytes の内訳だけでは説明し切れない。プレーヤー/D3D/MF のフレーム保持を調べるには `crates/cliptrim-app/src/player` 側の変更が必要で、今回の担当範囲外
- `ReadDirectoryChangesW` 自体の結合試験は実フォルダー測定で確認したが、OS 通知を直接起こす自動試験はまだない。署名変化の単体試験で詳細一覧スキップの前提を固定している
## ClipTrim: 確認済み実体の保存照合・削除世代固定・保存完了通知（2026-11-28）

Codex 改善レビューの順位 2・3・5 に対応した。元動画を勝手に消さない、強検証と利用者確認、プレビュー経由、学習 fail-open の不変条件は変えていない。

### 修正

- 保存要求に `ExportApproval` を加え、確認画面を開いた録画のパス・サイズ・更新時刻と正規化済み範囲を controller が束ねる。`start_export`・保存 worker 開始時・exporter がソースを開く直前で同じ実体と範囲を照合し、差し替え・範囲ずれは保存せず開き直しと再確認を求める。範囲は安全境界へ吸着した後の tick でも照合する
- 強検証の `Ready` に plan ID と照合世代を載せ、片付けの確認時に `RemovalTicket` へ固定する。削除 worker は共有違反で再試行するたびに台帳・実体キー・plan ID・検証世代・レシートを読み直し、再保存・元ファイル交換・レシート差し替えがあれば削除しない
- `save_next` は保存開始で完了通知を出さない。元の行は `保存中…`、完了イベントでだけ「保存しました」を出し、失敗した行は「これから」で選び直せる。`start_export` のスレッド起動失敗は失敗状態・失敗ジョブ・完了イベントで終端化し、強検証 worker が終端状態を返さず止まった場合も確認失敗で終端化する。ui-spec v4 §3.4・§7 の文言をこの流れに合わせた

### 回帰試験

- `export_rejects_recording_replaced_after_confirmation`: 確認完了後に同じパスを別内容へ差し替えて保存拒否
- `deletion_retry_refuses_resave_of_same_source` / `deletion_retry_refuses_source_file_swap` / `deletion_retry_refuses_receipt_swap`: 削除待ちの再保存・ファイル交換・レシート差し替えで削除拒否
- `save_exports_suggested_clip_and_verifies` / `export_failure_returns_row_to_selectable_failed_state` / `export_start_rejection_is_terminal_and_not_stuck_saving`: 成功・失敗・起動拒否での通知と行の遷移
- `export_spawn_failure_is_terminal`: spawn 拒否で保存中のまま残らないこと

### 検証

`powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test all passed

## ClipTrim: 複数範囲の再保存の学習除外と台帳保持（2026-11-28）

Codex 改善レビュー（第 2）の順位 4・9 に対応した。元動画を勝手に消さない、学習 fail-open、実体キー（パス・サイズ・更新時刻）の不変条件は変えていない。

### 修正

- 保存成功時は範囲数に関係なく学習記録係へ到達し、記録係が範囲数を判定する。2 範囲以上では実体キーへ `MultipleRanges` を書くとともに、保存後に確定した SHA-256 の既存学習例へ `excluded_from_training` を書く。除外メタだけ書けない場合でも、既存例があれば再起動後の学習入力から外れる。手動除外の `Manual` は自動の `MultipleRanges` で上書きしない
- 学習・提案・学習状態の入力では `is_training_input`（C# 互換の `is_trainable` に加えて範囲数が 1 つ）を使う。旧形式で残った 2 範囲例は保存形式や `is_trainable` を変えずに学習入力から外す
- `saved.json` が未知版・壊れた JSON・空ファイルなどで読めないときは読み取り専用として扱い、元のバイト列を上書きしない。内容ハッシュを付けた `saved.unreadable-*.json` に退避し、再起動でも同じ判定にする
- 台帳の `upsert` / `update` は原子的な書き込みが成功したときだけメモリへ反映する。保存動画そのものは成功として扱いつつ、履歴を書けなかった場合は `BackendEvent::Notice` で利用者へ知らせ、強検証・片付け対象へ進めない

### 回帰試験

- `複数範囲で保存し直すと既存の学習例も外れ再起動後も効く` / `手動除外の理由は複数範囲の保存で上書きしない` / `除外メタの書込失敗でも保存は止めず既存例で再起動後も除外が効く`（cliptrim-learn）
- `旧形式の複数範囲例は再学習の入力に入らない`（cliptrim-learn）
- `resaving_one_range_as_two_ranges_excludes_learning_after_restart`（実保存。`CLIPTRIM_MEDIA_TESTS=1` 時）
- `unknown_version_is_read_only_and_preserves_existing_bytes` / `failed_write_does_not_change_memory_or_existing_file`（台帳）
- `export_success_with_failed_ledger_write_notifies_and_does_not_offer_cleanup`（保存成功と履歴失敗の分離、通知、片付け不可）

### 検証

`powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test all passed。差分試験では `export_verify_fixture_report_matches`・`export_verify_real_sample_report_matches`・`learn_eval_同じ学習データでcsと一致`・`learn_train_同じ学習データでcsと一致` が通り、C# 版との一致を確認した

## ClipTrim: 再生できなかった録画を確認済みにしない（2026-11-28）

astra 第 2 レビューの順位 1 に対応した。提案・自動化は必ずプレビュー経由、全件確認が終わるまで保存ボタンは開かない、という不変条件を再生失敗時にも保つ。

### 修正

- 実録画では再生エンジンを起動できない・ファイルを開けない・位置を取れないとき、模擬時計へ退避せず `Player::time()` を None にする。模擬時計は明示的なデモ・試験口（`--no-mpv`）だけにし、FakeBackend の合成録画を使う場面では main がその口を明示する
- 失敗した録画は `PlayerCmd::Reload` / `Effect::ReloadPlayer` で同じ実ファイルを開き直せる。Enter の再試行では開き直しをシークより先に出し、開き直し後に実位置が届けば通常どおり確認できる
- alhazen の位置はクロックではなく表示された映像フレームの PTS だけから返す。シーク前の frozen frame を新しい位置にしないよう、表示 PTS が変わったか、同じフレーム内の小さなシークとして目標に近いときだけシーク完了とみなす。1 秒後にクロックへ退避する経路は無くした
- 確認再生は位置が来ない間を猶予つきで待ち、長引けば `Abort::Unavailable` で未確認のまま中断する。映像 PTS が止まる場合も保存ゲートは開かず、判定行は「再生できません・Enter で再試行」になる

### 回帰試験

- `mpv_start_failure_does_not_fall_back_to_sim_and_reload_retries` / `alhazen_open_failure_does_not_fall_back_to_sim_and_reload_retries` / `missing_real_file_is_not_simulated`: 起動拒否・open 失敗・欠損ファイルで模擬位置を使わず、再試行が同じ録画を開き直す
- `seek_waits_for_a_new_frame_or_the_correct_same_frame` / `frozen_frame_pts_never_becomes_a_position`: alhazen のシーク待ちが frozen frame の PTS を位置にしない
- `delayed_first_frame_uses_grace_and_can_confirm`: 初フレームが遅れても猶予内なら中断せず、届いた実位置で確認できる
- `missing_position_keeps_gate_closed_and_enter_retry_reloads_then_confirms`: 位置を取れないままでは保存ゲートが開かず、Enter 再試行で開き直し→シークの順になり、その後は通常どおり確認できる
- `frozen_video_positions_do_not_confirm`: 凍った映像位置では確認済みにも保存可にもしない
- `reload_player_effect_is_player_local`: 再読み込み作用がプレーヤー命令へだけ写る

### 検証

`powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test all passed

## ClipTrim: 保存後ハイライト事前解析と共有解析キャッシュ（2026-11-28）

ClipTrim がクリップを保存し終えた直後に、ハイライトエディタと同じ解析条件・同じ cache key で解析結果を `%LOCALAPPDATA%\ClipTrim-dev-artifacts\gui-analysis\cache` へ置くようにした。解析は任意機能（既定オン）で、保存・台帳・学習・強検証へ結果を返さない fail-open の境界である。

### 修正

- `hl-analysis` に解析キャッシュの公開 API（実体キー、既定 cache 先、`analyze_cached` / `analyze_cached_with_cancel`）を移した。形式・場所・パス正規化・FNV-1a key・一時ファイルからの置換は既存 hl-app 実装をそのまま正本化し、利用者の確認状態 sidecar だけは hl-app 側に残した
- `AnalyzeOptions::highlight_video()` を追加し、hl-app の素材解析と ClipTrim の保存後解析が同じ `sample_fps=2.0`・`sample_width=480`・`source_type=replayPov` を使うようにした。音声解析と映像フレーム抽出の前後・フレーム抽出ループに協調取消を入れ、取消時は未完成 cache を書かない
- ClipTrim 側は `highlight-preanalysis` feature（default）の薄い worker に閉じ込めた。保存成功した出力クリップだけを dedupe して 1 本ずつ解析し、worker は Windows の below-normal priority で動かす。エラー・panic・missing file は stderr に落とすだけで保存処理へ返さない。無効化すると待行列と実行中仕事を破棄する
- 確認再生の状態を Model から Controller 経由で Backend へ伝え、確認再生中は事前解析を開始しない。実行中なら cancel し、再生が終わったあと同じ実体を再 queue する。設定は C# 互換の `settings.json` を変えず、画面専用の `ui-settings.json` に保持する。設定 UI はショートカット一覧の下に「クリップを先に解析する」を追加した

### 回帰試験

- `hl-analysis`: cache key がオプションと実体署名で変わること、有効な cache では不正 MP4 を decode せず命中すること
- `hl-app`: 共有 cache を decode 前に使うこと、kill event 名と cache key の互換
- `cliptrim-app`: 確認再生で実行中解析を cancel して再 queue すること、失敗を retry しないこと、無効化で queue を捨てること、確認再生の開始/終了が Backend へ届くこと、`enqueue` が保存完了処理を遅らせないこと

### 測定

4.0 秒・347,526 bytes の `input-av.mp4` で、公開 cache API そのものを通る proxy 計測をした。cache miss で解析してキル候補配列までそろえる冷時は **624.7ms**、同じ実体キーの cache hit では **3.38ms** だった（`measure_analysis_cache`、1 回ずつ。この短い素材に実際のキル候補は無く、候補有無に関係なく同じ解析文書を返す経路の待ち時間として読む）。保存完了処理に足される `enqueue` の測定値は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-u2-preanalysis\preanalysis-enqueue-cost.json` に残し、確認再生開始を待たせないことを試験でも閾値化した。生データは `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-u2-preanalysis\cache-measure\analysis-cache-measurement.json` にある。

## ClipTrim: 学習の効果を直近の数字で見る（2026-11-29）

提案がどれだけ当たっているかを、端末内の記録だけで見られるようにした。外部送信はなく、学習・指標記録の失敗で編集や保存を止めない不変条件は変えていない。

### 修正

- `learning/metrics/` に 1 録画 1 ファイルの指標を追加した。保存ごとに提案範囲・最終範囲・両端の修正秒数・そのまま採用か・プリセット使用らしさ・範囲数・学習対象外理由・モデル世代を残す。2 範囲以上や手動除外の保存は学習例にしないまま、指標には対象外として残る
- 既存の学習例から過去分を復元する。1 計画だけの例では保存範囲をそのまま使い、複数計画の例では残っている保存計画ファイルから各保存時の範囲を読む。計画も無い複数計画の和集合からは推測で埋めない。receipt には範囲 PTS が残らないため復元には使わない
- 「あなたの切り方」ポップオーバーに、提案が出ていた直近の保存の採用率・修正量中央値・修正量の推移（小さな棒）を追加した。採用は黄色、学習対象外は薄い棒で示す。新しい画面や操作は増やしていない
- 学習データの全消去では指標ファイルもいっしょに消す。壊れた指標ファイルは消さず読み飛ばす

### 回帰試験

- cliptrim-storage: 指標 JSON の往復と同じ計画 ID の重複排除、壊れた指標の読み飛ばし、学習例の全消去に伴う指標消去
- cliptrim-learn: 保存時の指標作成（採用・修正・対象外・失敗時なし）、末尾プリセット推定、既存学習例からの復元、計画ファイルがある複数回保存の復元、曖昧な複数計画を推測で復元しないこと
- 集計: 直近 N 本への切り詰め、提案なしを分母へ入れない採用率、修正量中央値、時系列の順序

### 検証

`powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test all passed

## ClipTrim: GitHub Actions の rust-check と CI 試験分類（2026-11-28）

GitHub 非公開リポジトリで、手元の共有 target や GPU・実素材・ffmpeg の有無に左右されない確認を回せるようにした。あわせて、既存の並行保存試験が捉えた本番側の原子的保存競合を直した。元動画を勝手に消さない・提案はプレビュー経由・学習 fail-open・実体キーの不変条件は変えていない。

### 修正

- `.github/workflows/rust-check.yml` を追加した。push / pull_request / workflow_dispatch で windows-latest を使い、`rust-toolchain.toml` の Rust 1.98.1、rustfmt、clippy を入れ、SHA 固定した actions/checkout と Swatinem/rust-cache を使って `powershell -File tools/rust-check.ps1` を実行する。ffmpeg・mpv・.NET は導入しない
- `tools/rust-check.ps1` に CI モードを追加した。`CLIPTRIM_CI=1` では共有 target の lock・checkout 同期をせず、Cargo の workspace target を使う。CI では `cargo test --workspace -- --nocapture` として skip 理由をログへ残す。手元の通常実行では従来どおり共有 target を使い、試験も環境が許すものを実行する
- GPU/D3D11/Media Foundation/AMF、実素材（`D:\obs`）、ffmpeg/ffprobe/mpv、C# 版との .NET 差分に依存する試験へ実行時判定を入れた。`CLIPTRIM_CI=1` では `SKIP: ...` を出して早期 return する。`#[ignore]` は使わず、手元では従来どおり走る。分類の正本は `docs/ci-test-classification.md`
- C# 差分試験は CI では .NET を導入せず skip する。ffmpeg 依存の多くはいずれにせよ実行できず、この workflow は Rust 版独立の確認に限定するため。windows-latest の Visual Studio / Windows SDK を使い、`rc.exe` は rust-check が Windows Kits から解決する
- `hl-app/src/model.rs` の原子的保存では、既存ファイルを `ReplaceFileW` で置換し、`ERROR_ACCESS_DENIED` / `ERROR_SHARING_VIOLATION` を 10・20・30・40 ms 待って最大 5 回やり直す。同時保存では最後に勝った 1 つの完全な JSON だけが残り、一時ファイルは残らない

### 回帰試験

- `CLIPTRIM_CI=1` かつ PATH から ffmpeg を外した状態で `powershell -File tools/rust-check.ps1` を完走: build / clippy / fmt / deslop / test all passed
- 1023 件 passed / 0 failed。GPU・AMF・実素材・ffmpeg/ffprobe/mpv・.NET 差分の実行時 skip 理由が 127 行ログに出た
- `concurrent_saves_leave_one_complete_json_document` が通り、同時保存で完全な JSON だけが残ることを確認した
- actionlint 1.7.12（SHA-256 確認済み）で `.github/workflows/rust-check.yml` を検査し、違反 0


## ClipTrim: 学習の再学習レース解消・実 time_base 指標・評価基準（2026-11-29）

保存成功後の学習記録を、実データがたまる前の段階でも狂わない形に整えた。学習は fail-open、提案はプレビュー経由、録画の実体キーはパス＋サイズ＋更新時刻のままで、SHA-256 を保存前の仕組みへは使っていない。

### 修正

- 保存→特徴抽出→再学習の順序を直した。保存後の再学習要求は、特徴量がディスクにあり、端点ずれのセグメント数の埋め直しまで終わってから発火する。同じ抽出を共有する連続保存でも、保存ごとに抽出完了を待つ。抽出失敗では再学習を始めないが、保存や学習例の記録は止めない
- 学習効果指標の秒換算を 15360 固定から録画の実 time_base へ変えた。特徴ファイルの `video_time_base_*`、完成済みの信号キャッシュ、索引の順で使い、分からない古い経路だけ従来どおり 1/15360 へ倒す。既存の指標 JSON の形式は変えず読み続けられる
- `cliptrim learn eval` に末尾 30 秒固定・末尾 60 秒固定の素朴ベースラインを追加した。開始端は録画の安全境界へ内側へ倒し、評価・集計は学習モデルと同じ録画単位の正解と IoU 規則を使う。JSON の `fixedBaselines` は Rust 側の追加項目で、C# 差分試験ではこのキーだけを追加差分として扱い、共有キーは従来どおり比較する
- `cliptrim learn metrics` を追加した。`learning/metrics` を読み取り専用で集計し、全体・モデル世代別・期間別（day/month）の採用率、修正量中央値、末尾プリセット使用率、学習対象外の割合を JSON と stderr 要約に出す。`--since` / `--until` / `--model` / `--period` で絞り込める
- `cliptrim-media` の Media Foundation サムネイル経路で、`MFStartup` 成功直後に RAII ガードを作るようにした。HEVC デコーダの活性化に失敗しても `MFShutdown` が対で呼ばれる。レビュー #10 が指摘した `hl-render` / `hl-app` の波形チャンク reader 再利用は、今回の変更範囲「`crates/cliptrim-*` に限る」外なので実施しなかった（ClipTrim 側の波形は全体を 1 回で decode しており、チャンクごとに reader を開き直す経路はない）。`alhazen-core` パッチ固定化も今回は見送り

### 回帰試験

- 再学習要求が、試験で遅らせた特徴抽出の完了前には発火せず、完了後には特徴ファイルが存在した状態で発火する
- time_base 1/1000 で 2,000 tick が 2 秒になること、time_base 不明時だけ 1/15360 の後方互換換算になること
- 末尾固定ベースラインが希望開始位置以下の安全境界へ倒れ、録画の実 time_base を使うこと
- `learn metrics` が採用率・修正量中央値・期間別集計・期間フィルタを返すこと

### 検証

`powershell -File tools/rust-check.ps1` を実行し、build（0 warnings）・clippy（-D warnings）・fmt・deslop・cargo test --workspace を通した。テストは最後の Doc-tests まで 0 failed で完走し、追加した再学習レース・実 time_base・末尾固定ベースライン・learn metrics の回帰試験もすべて成功した。

## Highlight v1: 演出の型×拍合わせ・解析 4fps 統一・MCP validation/外部更新（2026-11-29）

### 修正

- **演出の型と拍合わせ（#1）**: `hl-editlist` の共有処理で解くようにした。型適用は slow 頂点を現在のキル出力位置へ固定したまま approach 速度だけを解き、拍合わせは 5 キーの型カーブを認識して同じ拘束で再計算する。型適用→拍合わせと拍合わせ→型適用で timeMap・Impact.at が一致し、非型カーブだけ従来どおり全体速度スケールを使う。GUI と MCP は同じ `apply_style_to_editlist` / `align_clip_event_to_output_time` を通る
- **解析 4fps と cache 統一（#3）**: `AnalyzeOptions::highlight_video()` は `sample_fps=4.0`・`sample_width=480`・`max_duration_seconds=None`・映像 `source_type=replayPov`。GUI と ClipTrim 保存後解析は既にこの関数を使っていたため cliptrim-app 側の変更は不要で、MCP の省略値も同じ実効値へ揃えた。MCP が `sourceType` を省略した場合は映像入力なら `replayPov`、音声だけなら None として GUI 音声解析と一致させる
- 共有解析 cache の正本を `%LOCALAPPDATA%\ClipTrim\cache\analysis` へ移し、`cacheVersion` を 2 にした。旧 dev-artifacts cache と v1 cache は移行せず、次回アクセス時に一度だけ再解析する。キル判定には使わない evidence frame path は cache key に入れず、cache 本文には保存しない。cache hit で呼び出し側の evidence dir に PNG が無い event だけ再抽出し、既にある PNG は再利用する
- **MCP validation_details（#6）**: `ownKillCandidate` が小写 `kill` 照合で落ちる問題を ASCII lowercase 照合で直した。`nearestEventDeltaMs` は analysis event のソース時刻を clip.timeMap で出力時刻へ変換し、`nearestBeatDeltaMs` は解析音声拍ではなく EditList marker（出力タイムライン座標）を使う
- **外部更新検知（#6）**: hl-app は開いた/保存した EditList バイト列の fingerprint を持ち、MCP などによる外部変更を検知する。通常保存は上書きせず中断し、GUI は「上書きして保存 / 外部版を開き直す / キャンセル」を出す。開いている間も 1 秒間隔で監視し、外部変更へ遷移したときだけ通知する。明示上書きと開き直しは利用者操作だけに限定した

### 回帰試験

- `style_application_and_beat_alignment_commute_at_the_kill_instant`: 両順序で timeMap/effects が一致し、キル出力位置・Impact.at・slow key が目標拍に残る
- hl-editlist: style カーブの Impact がキルへ追従し、既にキル位置にある Impact は二重移動しない
- hl-analysis: cache key がオプション・実体署名で変わること、v2 cache 命中で decode しないこと、cache 本文から evidence path を落としても event を残すこと
- hl-mcp: `beat_event_alignment_uses_timemap_output_time_with_speed_changes` で ownKillCandidate・timeMap 変換・marker delta を固定
- hl-app: 外部変更で通常保存を止め明示上書きだけ通すこと、開いた model が外部の不正 JSON 置換も検知すること

### 計測・評価

ClipTrim 保存後解析に相当する公開 cache API を、`D:\obs\sample-14.mp4` で 2fps/4fps に変えて測った（evidence 出力なし。cold は cache miss 解析、warm は cache hit、各 1 回）。cold は 2fps **53,423.7ms**・4fps **45,067.2ms**、warm cache hit は 2fps **7.52ms**・4fps **6.43ms** だった。4fps でフレーム数は倍でも、この素材では音声解析と cache/デコード warmup が支配的で、単発測定では保存後解析時間の増加は観測できなかった。cache hit は数 ms級のままなので、事前解析済みクリップを開く待ち時間には増分が出ない。結果は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v1-review\fps-pure\` にある。

キル検出 6 本は 480px/4fps で評価した。5 本は素材から再解析し、`sample-15.mp4` は `D:\obs` に素材が残っていないため、同一 480px/4fps 条件の既存解析 artifact を再採点に使った（検出器はこの変更で触っていない）。生 JSON は `%LOCALAPPDATA%\ClipTrim-dev-artifacts\hl-v1-review\eval4fps\` にある。

| group | rows TP/FP/FN | rows P/R/F1 | own TP/FP/FN | own P/R/F1 |
|---|---:|---:|---:|---:|
| five | 80/2/4 | 0.9524/0.9756/0.9639 | 21/1/1 | 0.9545/0.9545/0.9545 |
| six | 101/4/3 | 0.9619/0.9712/0.9665 | 28/1/2 | 0.9655/0.9333/0.9492 |
| holdout | 21/0/1 | 1.0000/0.9545/0.9767 | 7/0/1 | 1.0000/0.8750/0.9333 |

`sample-13.mp4` に残り誤差が集中し、rows は TP18/FP4/FN2（F1 0.8571）、own kills は TP6/FP1/FN1（F1 0.8571）。他の 5 本では rows FP は 0 だった。

### 検証

`powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test all passed

## Highlight: dogfood 2 の製品側修正（2026-11-30）

1 つの保存済み Edit から横・縦の両方を書き出す導線、書き出し中の状態表示、MCP の構造化 project 編集、proxy segment の transition 写像、パス正規化、自動下書きの候補一覧を整えた。提案はプレビュー経由・学習 fail-open・実体キーなどの不変条件は変えていない。

### 修正

- 書き出し確認に「現在 / 16:9 / 9:16 / 両方」の形式選択を追加した。各形式は保存済み EditList を clone した job 専用 EditList へ出力解像度と delivery を写し、現在の model や保存済み JSON を変更しない。「両方」は `<名前>-16x9.mp4` と `<名前>-9x16.mp4` を順に書き、既存ファイルがある場合は従来どおり preflight で止める。縦出力は 1080x1920 + `delivery.aspect=9:16`、縦から横へは対応する横解像度へ戻す
- 書き出し中は書き出しボタンを無効化し、段階・全体百分率・複数 job では `1/2・16:9` のような job 位置をツールバーへ表示する。失敗時は失敗した job 名を理由へ含める。自動化用 `--export` は従来どおり非対話で現在設定のみを書き出す
- MCP に `add_audio_track` / `set_project_output` / `set_lut` を追加した。いずれも既存の transaction receipt・typed readback・構造化エラーへ乗り、`set_editlist` の JSON 手編集なしで音声 track、output 解像度/fps/codec/bitrate/encoder/bitDepth/transfer/delivery、project LUT / clip LUT を変更できる。空 scaffold への音声追加だけは video clip 必須エラーを intermediate document として許し、それ以外の validation error は従来どおり write 前に止める
- MCP `render_proxy_segment` は segment 用 clip id (`<id>-segment-<n>`) へ transition の `afterClipId` を写し直し、重なり区間と要求区間の交差だけを残す。区間外 transition は落とし、部分重なりでは duration を切り詰める。映像区間は出力 fps の frame 境界へそろえ、audio/SFX/marker も同じ実効区間で切る
- Windows の canonical verbatim path (`\?\C:\...` / `\?\UNC\...`) を EditList 保存表記では `C:/...` / `//server/share/...` へ正規化する共有関数を `hl-editlist` に置いた。GUI の素材・音声・LUT dialog、model 追加経路、MCP scaffold/構造化 tool、EditList path resolve/rebase/absolutize が同じ表記を使う。大文字小文字は意図的に畳まない
- 自動下書きの見送り候補は 3 件で切らず全件を list role の縦 scroll 領域（最大 280px）へ入れた。16 件級でも「ほかに N 件」で隠れない

### 回帰試験

- hl-editlist: verbatim path / UNC path / 通常 path の正規化
- hl-mcp unit: 空 scaffold への `add_audio_track`・`set_project_output`・`set_lut`、canonical path の verbatim prefix 除去、proxy segment で 0.5s crossfade の 0.25s 部分重なりを segment clip id へ写像すること
- hl-mcp stdio integration: tools/list に 3 tool があること、実 MCP 呼び出しで音声 track・1080x1920+9:16 delivery・project LUT を書けること
- hl-app: 「両方」job が別 output path を使い source EditList を変えないこと、縦から横の解像度往復、書き出しボタン有効条件、複数 output preflight の衝突検出、見送り候補 16 件が truncate されないこと、model 境界での verbatim path 正規化

### 検証

`powershell -File tools/rust-check.ps1` を実行し、build / clippy / fmt / deslop / test の結果を確認した（最終ログは報告参照）。

## Highlight: proxy segment の素材末端クランプ（2026-11-30）

### 原因と修正

`apply_style` 後の非線形 timeMap では、クリップの出力長が出力 fps の整数 frame に一致しないことがある。`render_proxy_segment` は segment 範囲を frame 境界へ切り上げるため、frost-velocity 適用済み 2.0s クリップでは出力長 2.114375s が 127 frame（2.116667s）へ広がり、末端速度 1.6 の区間で 2.003667s まで source を消費する segment EditList を作っていた。キル時刻の遅延やクリップ作成時の範囲ではなく、proxy segment 用の frame 丸めが素材長を超える direct cause だった。

segment clip の sourceRange を、元クリップ範囲と素材 duration の両方へクランプするようにした。timeMap の frame 写像は変えず、metadata 上の範囲だけを素材内へ収める。MCP stdio 試験の LUT fixture も、renderer が実際に受理する 17^3 エントリの `.cube` へ直した。

### 回帰試験

- `proxy_segment_clamps_frame_rounded_style_consumption_to_source_end`: frost-velocity 後に frame 境界へ丸めると source 2.0s を超える条件を再現し、segment validation が通り source end が素材内に収まることを固定
- `stdio_server_runs_required_tool_flow`: 実 MCP tool flow で apply_style → render_proxy_segment → get_rendered_frames を通す

## Highlight x2: キル確認・訂正の導線と正解候補蓄積（2026-11-30）

キル検出ルールは変えず、候補の確認・訂正を GUI/MCP 共通の metadata に寄せ、人の判断を正解候補として蓄積する経路を足した。学習・ラベル保存は fail-open で、保存失敗は編集操作を止めない。録画の実体キーはパス＋サイズ＋更新時刻のまま。

### 修正

- 手動キル追加を素材再生へ広げた。タイムラインに未配置でも bin 選択素材を仮の全幅 EditList で試聴し、K で確認付き manual kill を足せる。manual kill は検出イベントへ重複しない範囲で候補行へ出て、自動下書きでは own-kill 扱いの信頼済み候補になる
- GUI の KillReviewStore を `hl-analysis` の共有 review store へ移し、MCP も同じ `<shared-cache>.user.json` を読み書きするようにした。確認・hold・却下・時刻修正を保持し、`draft_edit` は confirmed の信頼度補正、correctedTime、rejected の skip、manual kill の追加を GUI と同じ規則で planner へ渡す。MCP に `get_kill_review` / `set_kill_review_status` / `add_manual_kill` を追加した
- 候補行に evidence frame と ±0.5s の contact strip を出す。cache 本文には evidence path を残さず、cache hit 時に呼び出し側 evidence dir で欠けた PNG/contact strip だけ再生成する。行ごとのループ試聴は従来の候補行操作を維持し、未配置素材では仮 EditList の出力位置を素材時刻へ戻す
- 採用・却下・手動追加・時刻修正を `%LOCALAPPDATA%\ClipTrim\cache\analysis\label-candidates` へ素材ごとに追記する。既存 fixture に近い time/kind/certainty/note へ action・sourceTime/sourceKind・manual を足した形式で、同じ候補への繰り返し修正は最新へ置き換える。UI の候補数表示と CLI で件数を確認できる
- `hl-analysis` example `hl_killfeed_labels` に `count` / `promote` / `export-crops` を追加した。`promote` は人が確認した正解候補を既存 killfeed fixture 形式へ書き、`export-crops` は将来の shadow model 用に行単位 crop PNG と labels JSON を書き出す。学習自体は行わない

### 回帰試験

- hl-analysis unit: label identity が path+size+mtime で安定すること、crop、promote の fixture 形状、contact strip 連結、cache が evidence/contactStripPath を保存せず cache hit 時に再生成すること
- hl-app unit: feed/own/confirmed grouping、manual occurrence、unplaced source audition の素材時刻写像、clip 内 audition が線形 source 写像を名乗らないこと
- hl-mcp stdio integration: manual kill 追加、confirmed/correctedTime/rejected の review sidecar、draft candidates への manual/corrected/rejected 反映、label count、preview token 付き draft adoption

### 検証

`powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test all passed。MCP 操作証跡と `hl_killfeed_labels count/promote/export-crops` 証跡は `%LOCALAPPDATA%/ClipTrim-dev-artifacts/hl-x2-kill-review/` に保存した。

## Rust Ledger のパス索引化（2026-11-30）

- `Ledger.records` を `LedgerState { records, by_path }` にし、ASCII 大小文字を畳んだパスから先頭レコード位置への `HashMap` を持つ。`get` / `get_by_path` は件数比例の線形走査ではなく索引で候補を 1 件に絞り、`get` は従来どおりサイズと更新時刻を検査する
- `upsert` / `update` は従来どおり全体を原子的に保存できたときだけメモリへ反映し、その後に索引を作り直す。保存失敗時にメモリとファイルがずれない不変条件は変えていない
- 追加試験: 大文字小文字だけが違う重複レコードで、従来の線形 `find` と同じく先頭レコードが選ばれることを固定した。既存の upsert/reload/unknown-version/failed-write 試験もそのまま通す
- 計測上の計算量は 1 件参照あたりレコード数比例からほぼ定数へ変わる。永続化は原子性を優先して従来どおり全体書き換えなので、書込みコストは変えていない

## ClipTrim z1: 元動画削除の台帳 TOCTOU 閉塞（2026-11-30）

### 修正

- 画面専用 `Ledger` に path 単位の書き込み排他を追加し、`upsert` / `update` を同じ録画で直列化した。削除 worker は臨界区間へ入ってから計画 ID・照合世代・実体キー・強検証 Ready・盛り上がり確認を読み直し、receipt・出力・元動画の照合と削除、`deleted=true` の記録まで同じ path lock で行う。`in-use` 再試行の sleep は lock の外なので、待ち中の台帳更新は止まらず、次回試行の再照合で拒否される
- 削除と並走していた保存の `upsert` が削除後に走った場合は `deleted=true` を引き継ぐ。消えた元動画を未削除へ戻さず、遅れた強検証完了の更新も従来どおり `deleted` を見て適用しない
- 削除経路を確認した。GUI の手動削除と `--auto-delete` はどちらも `Model::tidy_delete` → Controller → `Backend::delete_source` → `real::save::remove` の同じ経路で、CLI は probe / index / export / verify / learn だけで削除口を持たない。production で pipeline / storage の `remove_source` を呼ぶのはこの経路だけで、同じ台帳隙間を持つ別経路はなかった

### 回帰試験

- `deletion_retry_refuses_resave_of_same_source` / `deletion_retry_refuses_source_file_swap` / `deletion_retry_refuses_receipt_swap` は、共有違反と sleep のタイミングに頼らず、照合直後・削除直前へ同期 hook で台帳更新・元ファイル差し替え・receipt 差し替えを差し込む形へ変えた。必ず拒否され、実体が残ることを固定した
- `upsert_after_delete_keeps_deleted_marker`: 削除後に走った再保存の `upsert` が `deleted` を維持し、世代だけ進めることを固定した

### 検証

`powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test all passed。cliptrim-app 125 件と real_backend 5 件を含む workspace test は 0 failed で、C# 差分試験 `export_verify_fixture_report_matches` / `export_verify_real_sample_report_matches` / `learn_eval_同じ学習データでcsと一致` / `learn_train_同じ学習データでcsと一致` も通った

追加修正（同日）: `deleted` の引き継ぎは path 一致ではなく、サイズと更新時刻も一致する同一実体の再保存だけに限定した。削除後に同じ path へ別実体が置かれた場合は新しい控えとして `deleted=false` から始める。`upsert_after_delete_with_different_entity_key_starts_undeleted` がサイズ違いと更新時刻違いの両方を固定する。この修正後の `powershell -File tools/rust-check.ps1` も末尾 `OK: build / clippy / fmt / deslop / test all passed` で完走した

## ClipTrim z2: 確認再生の早送りをやめ全編等速へ（2026-12-03）

利用者の判断で、確認再生の中ほどの 4 倍速をやめた。長さにかかわらず範囲を全編等速で流す
（auto-cut-learning-plan.md §10-1 の代案「常に全編等速（確実だが遅い）」の採用）。
38 秒の範囲の確認は 14.5 秒から 38 秒へ伸びる代わりに、中ほども等速で確かめられる。
正本は ui-spec v4 §3.3。C# 版は差分試験の正解なので変えない。

### 修正

- 確認再生の計画を単一区間に統一した。早送り用の 3 区間（始まり 1x・中ほど 4x・終わり 1x）は
  速度が均一になった時点で再生上の区別が無くなり、進みの線と文言は短い範囲と同じ時間の割合
  （30% / 50% / 20%）にそろった。文言「中ほどを早送り中」は「中ほどを再生中」
- 端の確認再生（始まり 3 秒 + 終わり 3 秒、中ほどの線は即座に満たす）は変えていない。
  20 秒以下の範囲は端だけの確認でも全編を流すのも従来どおり
- 速度の機構を画面側から外した。`Effect::Speed` / `PlayerCmd::Speed` / mpv の `Cmd::Speed` /
  alhazen ラッパーの `set_speed` / `SimPlayer` の速度を削除。確認再生に速度の概念が無くなり、
  残すと全部 1.0 のままの死んだ配線になるため。alhazen フォーク側の速度制御
  （WSOLA 伸縮。2026-11-26 の節）はライブラリの機能として残るが、ClipTrim からは呼ばない。
  cliptrim-media の mpv IPC `set_speed` / `get_speed` は汎用の口として残し、自分の統合試験はそのまま
- 速度の切り替え遅れに備えた「終わりの区間の始まりへ正確に戻す」シークは不要になり、
  確認再生の途中でプレーヤーへ出す命令は端の確認再生のシークだけになった
- 飛ばし判定の前進上限は等速の 1 秒（従来の始まり・終わりと同じ幅）に統一

### 回帰試験

- review: 長さにかかわらず 1 区間を等速で流すこと、端の確認再生は始まり・終わりだけで
  中ほどの線が即座に満たすこと、飛ばし・戻り・停滞の中断は従来どおり
- model: 38 秒の範囲の確認が 38 秒＋400ms で終わること、文言が時間の割合で
  「始まりを再生中」→「中ほどを再生中」→「終わりを再生中」と進むこと、
  端の確認再生は 6 秒のままであること、音量は確認再生を止めないこと

### 検証

`powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test all passed
（cliptrim-app 124 件を含む workspace test 0 failed）。

## 2026-12-03 — 背景の霞がカクつく（2 fps 止まり）のを直す

### 症状と原因

再生中、窓の背景の霞（映像をぼかして敷く ambient）が 1 秒に 2〜3 回しか変わらず
カクついて見えた。原因は `ui/background.rs` の作り直し判定で、鍵を再生位置の
0.5 秒単位の丸めにしていたこと。モック正本（frost-v2.html）は映像を毎フレーム
霞に写す設計で、2 fps への量子化は移植時の劣化だった。出力画素ごとに 11×11 の
ブラーを読み直す焼き付け（1 枚あたり百万回の読み出し）が重く、そのコストを
量子化で抑え込む構成だったと思われる。

### 修正

- 焼き付けのブラーを分離・滑走窓の箱型ブラーに変え、映像 1 枚を先にぼかしてから
  出力画素では 1 回読むだけにした（1 枚あたり 0.1〜0.3ms 程度）。範囲外は端の画素に
  吸着する。モックでは霞は窓より 1.24 倍広く映像全域が敷かれるので、端にも映像の色が
  出るほうが正本に近い
- 作り直しの鍵を、実映像ではフレームの pts（1/30 秒単位に丸め）に変えた。
  再生中は映像に追従して滑らかに変わり、停止中は鍵が変わらないので作り直さない。
  従来は位置だけを見ていたため、シーク直後の古いフレームで焼いた霞が更新されずに
  残ることがあったが、pts だと届いた新しいフレームで必ず作り直される
- 仮想映像（実フレームの無いときの合成シーン）は従来どおり時刻を鍵にする（30 Hz に引き上げ）

### 検証

`powershell -File tools/rust-check.ps1` 完走: build / clippy / fmt / deslop / test all passed。

## 確認画面の「削除」（ごみ箱へ移す軽い口）

### 経緯

「どうでもいい動画だった時」に、その場で録画を捨てる口が無かった。片付け画面の
削除は強検証（照合）の成功とユーザー確認の両方が要る重い口で、保存しない録画には
辿り着かない。ごみ箱へ移すだけなら復元できるので、強検証を待たない軽い口を
確認画面に足した。

### 実装

- 操作行に地なしボタン「削除」。1 度押すと 4 秒の間だけ危険ボタン「ごみ箱に移す」に
  変わり（`TRASH_ARM_MS`）、そのうちにもう一度押すと実行。誤タップ 1 回では動かない
  2 段階で、キーは割り当てない（Delete は範囲を外すに使用中）
- model は `trash_press` で武装→実行を進め、実行時に `Effect::Trash` を出して
  `Deleted` 状態で次へ進む。`next_deadline_ms` に武装の期限を載せ、切れたら元に戻す
- controller は `PlayerCmd::Unload` を先に出してから `trash_source` を呼ぶ
  （mpv が掴んでいると Windows ではファイルを移せないため）。完了時だけ通知
  「ごみ箱に移しました」
- backend の `trash_source` は `delete_source` と同じジョブ配管を使うが、強検証・
  照合・保存の記録は確かめない。一覧にある録画だけを受け付け、録画中（mtime が
  直近）は拒否する。実体は `trash` クレート（5.4.0）で OS のごみ箱へ移す。
  移せなかったら何も消さずに失敗を返す（fail-closed。完全削除への逃げはしない）
- 保存済みの録画からは出さない（`status.is_todo()` のときだけ）。片付け画面の
  重い削除はそのまま残る

### 検証

model / controller の単体テストに加えて、実バックエンドの統合テスト
（`real_backend.rs` の `trash_moves_listed_recording_out_of_the_folder`）で
実際にファイルがごみ箱へ移り一覧から外れることを確かめた。

## 監査修正バッチ（2026-12-18・ux#1/#2/#3/#4/#8・perf#1）

Codex（gpt-6.3-astra）4 ワーカーによる静的監査（`docs/audit/2026-12-18-*.md`）の
優先度「高」から着手した第一バッチ。

### perf#1 検証状態の初回取得での自己デッドロック（real/save.rs）

`deletable()` が `match s.st.lock()...verify.get(...)` の形で、マッチのガードを
持ったまま `verification_of_uncached` が同じ Mutex を取り直していた。Rust 2024 でも
スクラティニーの一時オブジェクトはアーム実行中に生きる（検証プログラムで確認済み）。
`let cached = ...;` を先に束縛してから分岐する形に直した。

### ux#1 開けなかった録画で前の映像を残さない

開けない録画でも直前の映像が映り続け、そのまま削除できてしまう状態だった。
model に `open_failed` を追加し、失敗時は `PlayerCmd::Unload` で映像を降ろし
「録画を開けません・Enter で開き直す」を出す。開けない間は削除・保存・範囲操作を
止め、Enter で開き直す。

### ux#2 索引の失敗で「準備しています」が終わらない

索引ジョブの失敗は誰も拾っていなかった。controller が索引ジョブを録画ごとに追い、
失敗で model の `index_failed` を立てる。画面は「録画を準備できません・Enter で再試行」。
Enter は `Effect::RetryIndex` で索引だけを作り直す（映像は開いたまま）。即座に失敗する
ジョブも `track_index_job` で見落とさない。

### ux#3 編集中の行を押し直しても範囲を初期化しない

選択中の行をもう一度押すと `open()` が範囲と保存状態を初期化していた。同じ録画では
早期リターンし、編集を保つ。

### ux#4 保存中の録画で「保存済み」と再保存を出さない

`RecStatus::Exporting` の間は状態行を「保存中…」とし、「もう一度保存し直す」を隠す。
進捗の本数は保存済みだけを数える。

### ux#8 照合失敗を「確認中…」「問題なし」と区別する

backend の `VerificationState::Failed` を真偽値に潰さず `Rec.verification_failed` まで
届ける。片付けの行は失敗なら「照合できません・元の録画は残ります」、「問題なし」は
照合済みで候補も無い行だけ。サイドバーの片付け欄に「照合できなかった録画が N 本
あります」を出す。削除対象は引き続き照合済みに限る（fail-closed は変えない）。

### 試験の土台

`FakeBackend` を `Arc<Mutex<Inner>>` 共有の Clone にし、Controller に渡したあとも
失敗の注入を操作できるようにした。索引の失敗は `fail_index` / `fail_index_clear`。

## perf#7 MF 原寸フレームを全枚数ためず順次縮小する（2026-12-18）

`mf_thumbnail.rs` は範囲内の全キーの原寸フレームを `Vec<u8>` で保持してから
変換していた。1440p で 90 キーあれば NV12 で約 475 MiB・P010 で約 949 MiB の
一時保持になり得た。`drain_output` がロックした MF バッファの画素列から
**コピーせず直接**縮小・変換し、小さい結果（BGRA・最大幅まで縮小済み）だけを
残す形に変えた。原寸の `Vec` は作らないので、ピークは変換中の 1 枚分だけ。
P010→NV12 の 8bit 化だけフレームごとの一時コピーが残るが、変換後すぐ捨てる。
対応付け（キーと pts）は従来どおり復号順のジップで、件数不一致・変換失敗は
従来どおり ffmpeg 経路へ退避する。`mf_thumbnail_tests`（8bit/10bit）と
`mf_ffmpeg_diff_tests`（ffmpeg との一致）で動作確認。実メモリ削減量の計測は
今後の検証事項。

## 監査修正バッチ 2（2026-12-18・perf#2/#3/#4/#6/#9 一部）

### perf#2 デコーダの終了・起動を UI スレッドから外す

alhazen の open（プローブ・コンテナ判定）と Drop（終了待ち、最大 500ms）が
録画の切り替えごとに UI スレッドに乗っていた。alhazen 自身の文档も open は
UI スレッド外でと案内している。`player/alhazen.rs` に直列のローダーワーカー
（alhazen-loader スレッド）を設け、開く・捨てるをすべてそこで行う。
開く要求は世代番号つきで、完了時に世代が古ければワーカー側で捨てる
（UI スレッドで AzPlayer の Drop は走らない）。開いている途中に届いた
シーク・再生状態は開き終わりで反映する。`playing()` は opening 中も true
を返す（描画ループが止まると完了の取り込み自体が遅れるため）。
trash/delete は共有違反のリトライ（300ms×10）を既に持っており、非同期の
解放と整合する。詳細は docs/audit/2026-12-18-cliptrim-perf.md #2。

### perf#3 学習情報の全件読み込みを初回描画前から外す

起動時と LearningChanged のたびに学習例・効果記録を全件読んでいた
（500 件なら約 1,000 JSON）。`Shared.learning_info` に集計キャッシュを設け、
裏スレッド（learning-info）で世代ごとに 1 回だけ集計する。`learning()` は
直近の集計を返し、未取得・陳腐化のときは集計を起こして手元のものを返す。
集計が終わると LearningChanged を出して画面に取り込ませる。提案ごとの
典型秒数もキャッシュを使う（提案 3 本で 1,500 件読みうる経路を潰す）。

### perf#4 FFmpeg の解決を必要になるまで待つ

起動ログは `try_resolve`（未解決なら `-version` プロセスを同期で待つ）を
初回描画前に呼んでいた。パスだけ分かればよいので `find_executable` に。
サムネイルのバッチでも MF を試す前に ffmpeg を解決していたのを、MF が
失敗した後だけ解決するようにした（非同梱の配布環境では resolve の失敗で
MF まで届かなかった）。

### perf#6 MF の出力待ち・形式変更でも COM 参照を解放する

`drain_output` は成功時だけ pSample を回収し、pEvents は一度も回収して
いなかった。ProcessOutput 直後に両フィールドを所有する Rust 変数へ移し、
全分岐で解放する（alhazen mf/win/mft.rs と同じ型付け）。

### perf#9 一部: 帯とホバーで画素を共有する

サムネイル帯とホバー用で `thumbnail_image_of`（画素コピーを伴う）を
2 回呼んでいたのを 1 回にし、同じ Arc を入れる。1 録画あたり約 1.9 MiB
の削減。画面側の保持量の制限・退避再生成の条件（#9 残り・#10）は別バッチ。

## 2026-12-18 学習精度監査の実装（learn#1-#4、Codex 監査 docs/audit/2026-12-18-cliptrim-learn.md）

### learn#1 画面・CV・採用判定を同じ 1 件にそろえる

- `cliptrim-core/src/learning/decoder.rs` に `select_primary` を追加。復号候補から
  信頼度最大（同点は末尾寄り）の 1 件を選ぶ。列挙順に依らない決定的な選択
- 適用箇所: CV（trainer.rs の evaluate_kind / evaluate_baselines / アンカー比較の 3 箇所）、
  提案（cliptrim-learn/suggestion.rs）、CLI suggest（learn.rs）。保存時の控えは
  提案が 1 件になったことで自然にそろう（recorder/metrics は変更不要）
- 効果: 見せていない候補が当たっていても合格になる過大評価を解消。
  CV の再現率は「ユーザーが実際に見る 1 件」の正直な成績になる

### 合成試験データを製品実態に合わせた

- 従来の `synthetic::create` は 1 録画に複数の保存範囲を持ちえた（24 本中 18 本が複数範囲）が、
  製品では 1 録画 1 範囲。`create_end_trimmed` を追加: 複数の見せ場があるとき末尾寄りの
  1 つだけをユーザーが選んだことにする。信号は全イベントで立つので「末尾寄りの熱い場所を
  1 つ選ぶ」実際の判別問題になる
- 品質試験（boosted_trees の再現率試験・decoder の CV 目標試験）はこちらに切り替え。
  両方とも従来の閾値（0.7 / 0.9）を正直な測定のまま通過することを確認
- C# パリティ試験（differential）は入力を合わせるため `create` のまま

### C# 差分試験の意図的な分岐

- learn#1（CV の 1 件採点）と learn#4（重み修正）は学習・評価の意味づけを変えるため、
  C# 版が出したフィクスチャとは学習結果・推論確率が合わなくなる。C# 版は凍結済みで
  フィクスチャを再生成できないため、differential_tests の下流 2 試験
  （学習結果とモデルが一致する・推論確率と復号範囲が一致する）は ignore で保留。
  上流（乱数列・特徴量・ラベル）は引き続き完全一致で検査中
- 今後の learn#5-#8 も同じ方向の分岐であり、フラグでの両立は保守できないと判断

### learn#2 CLI でも複数範囲を学習・評価から除外

- `cliptrim-core/learning/examples.rs` に `is_training_input`（is_trainable かつ単一範囲）を追加
- CLI: status / load_paired / prior 構築の 3 箇所で選別をそろえた。import は複数範囲を
  スキップ（`skippedMultiRange`、サマリ「複数範囲 N 本」）
- core trainer 内での再除外は行わない: 入口（app・CLI）で選別済みの入力を信じる設計。
  二重に適用すると合成試験データ（複数範囲を含む）が崩れ、製品上の効果も無いため

### learn#3 収集中のモデルは提案しない

- AutomationLevel::Collecting（3-4 本）では SuggestionOutcome::Done(None) を返す。
  設計（ui-spec 5.7）どおり「記録のみで提案は出さない」。初期の偏りが無修正保存を通して
  学習を強めるループを防ぐ

### learn#4 新しさの重みは時刻順位で一度だけ

- build_weights で列挙位置（ディレクトリ列挙順 = 内容と無関係な順序依存）に掛けたうえ
  時刻順位で再度掛けていた二重適用を解消。時刻順位で一度だけ掛ける

## 2026-12-18 ハイライトエディタ監査の実装（hl#17/#9/#2/#1、Codex 監査 docs/audit/2026-12-18-highlight-editor.md）

### hl#17 10bit 色差の振幅を設計値に戻す

- 設計: P010 限定レンジの色差は中心 512・範囲 64..=960（±0.5 単位 ↔ ±448、全幅 896）
- 入力（yuv_range）も出力（output_yuv_encode_params）も係数が 448 で、
  外部素材の色差は倍に・出力は 288..=736 に縮んでいた。内部往復で相殺されるため見逃されていた
- 両方を全幅 896 に統一。8bit（224）は元々正しいので変更なし
- 検証: color.rs に基準色テスト追加（青の Cb・赤の Cr が 960、無彩色 512、
  復号はフルスイング ±0.5）。render_hdr の E2E も通過。
  実機の外部 Main10 素材での目視確認は今後の検証事項

### hl#9 解析画像の保存先を Windows で有効な名前に

- 実体キー（v1|パス|…。縦棒・コロンを含み Windows 名に使えない）をそのまま
  evidence フォルダー名にしていたため PNG 保存が必ず失敗していた
- 解析オプションを含む既存の 16 進キャッシュキー（cache_key。evidence_dir は
  ハッシュに含まれないので循環しない）をフォルダー名に使う
- 画像保存の失敗で解析全体を止めないようにした（時刻・候補・拍は使える）。
  警告チャネル（AnalysisDocument への warnings 追加と UI 表示）はスキーマ変更を伴うため後送り

### hl#2 素材を切り替えたら前のキル選択を解除

- validate_kill_selection を追加: 選択行の source_index と実体キーが
  現在表示中の素材と一致しなければ選択を解除
- select_bin（素材切替）と、確認・却下・時刻補正・試聴・クリップ生成の各実行直前に通す。
  素材の並べ替え・差し替えでも実体キーで誤適用を防ぐ

### hl#1 素材だけで保存した編集を再び開けるようにする

- hl-editlist に ValidationMode（Editing / Export）を導入。
  編集中は正しい動画トラックが 1 本あればクリップ 0 本を許し、書き出し用は従来どおり拒否
- 読込（persistence）・下書き生成・演出適用は Editing モードに
- MCP の英文エラー文字列による例外判定（allow_empty_video の retain）を
  モード選択に置き換え
- 回帰テスト: materials_only_edit_saves_and_reopens（保存→再開・両モードの検証結果）
- 書き出し前チェック（preflight）に Export モードの構造検証を追加。素材だけの編集を
  書き出そうとすると「編集の構造: クリップがありません」で止まる（書き出しは従来どおり止める）。
  素材だけの編集が保存・再開できるようになった分、ここで明示的に止める必要があった

## 監査対応: hl#14 先頭トリム後も速度カーブと演出位置を保つ（hl-app / hl-editlist）

- 従来 `trim_clip_output_edge_no_record` の先頭トリムは「先頭速度 × 出力秒」の線形近似で
  ソース開始を進め、速度カーブも演出も無調整だった。加速区間では消費量を過小に取り、
  カーブと演出の位置がずれていた
- 短縮: `map_output_time` の積分で正確な消費量を求め、`output_offset` を進めて窓だけ
  ずらす。キーは残すので履歴が保たれる。切り捨て区間の演出は落とし、残りを前へずらす
- 延長: まず保存された履歴へ `output_offset` を戻し（往復で元に戻る）、足りない分は
  `TimeMap::prepend_fill` で先頭速度の等速埋めを挿入する。キーをずらして t=0 に同速の
  キーを打つので、検証の「最初のキーは出力時刻 0」と接続点での速度連続を両立する。
  消費量は変換後のカーブの積分で求め、素材先頭で止める。演出はすべて後ろへずらす
- 検証: `trim_start_with_speed_ramp_consumes_integrated_source`（監査の例 1x→3x で
  1 出力秒 = 2 ソース秒）、`trim_start_then_extend_restores_curve_and_positions`（往復で
  カーブ分布が一致）、`trim_start_drops_and_shifts_effects`、
  `extend_start_beyond_history_fills_at_head_speed`。model_tests 39 件通過

## 監査対応: hl#15 削除・移動・分割後に遷移の接続先を更新（hl-app / hl-editlist）

- 遷移は「after_clip_id のクリップとその次のクリップの接続」を表すのに、削除・並べ替え・
  分割が接続を壊しても参照を無調整で残し、検証落ちや別クリップへの意図しない残りが
  起きていた
- 編集前に各遷移の接続先（次クリップの id）を記録し、編集後も同じ接続が残るものだけを
  残す剪定を delete / reorder に入れた。削除では前後両方の接続が解除され、無関係な
  接続は残る
- 分割では出口の遷移を後半クリップへ付け替える（入口側の接続は変わらないので残る）
- 下書きの再生成はクリップを全入れ替えするので、以前の接続の遷移を持ち込まない
  （draft.rs で生成開始時にクリア）
- 検証: delete_clip_disconnects_transitions_touching_it / delete_clip_keeps_unrelated_transitions /
  split_clip_moves_exit_transition_to_second_half / reorder_clip_disconnects_broken_transitions

## 監査対応: hl#4 下書きの修正をまとめてから最終版を確認（hl-app）

- 従来は型を 1 回変えるだけで確認状態が消え、候補行一覧ごと隠れていた。記録にある
  十数回の連続修正が事実上不可能だった
- 「初回確認後に開いた一覧の表示状態」（list_open）と「現版を最後まで確認した状態」
  （confirmation）を分離。確認が成立した時点で一覧は開き、型変更・除外・主キル変更で
  確認が消えても一覧とスクロール位置を保つ（要素がアンマウントされないので
  gpui のスクロール状態も自然に保たれる）
- 見出しに確認チップを追加: 現版確認済みなら「確認済み」、修正後は「変更あり・再確認」
- 採用は従来どおり現版の自然終了（completed && フレーム描画済み）でのみ有効。
  修正で rebuild されると confirmation は消えるので、最終版の再確認なしに採用できない
- 検証: auto_draft_list_stays_open_across_modifications /
  auto_draft_list_open_requires_first_natural_completion（lib tests 59 件）

## 監査対応: hl#6 書き出しの確認と再試行を元の編集に固定（hl-app）

- 従来、確認時に EditList は複製するが基準ディレクトリは実行時にモデルから取り直した。
  A の失敗後に B を開いて再試行すると、A の相対パスを B のフォルダーから解決し得た。
  また確認中に Undo しても古い版がそのまま出力された
- `ExportJobPlan` に基準ディレクトリを計画時点で固定。実行スレッドと再試行は
  ジョブの基準を使い、開き直したプロジェクトの影響を受けない
- 確認（PendingExport）にプロジェクト世代と編集版を記録。表示と確定のたびに
  ずれを検査し、編集が変わっていれば出力先と形式を保ったまま現在の編集で
  確認内容を組み直す（Undo 中に古い版を出さない）
- 実行状態にプロジェクト世代を記録し、再試行は同じ世代でのみ有効。新規・開くで
  未確定の確認と終わった実行状態を切り離す。実行中のジョブは固定済みなので
  進行表示は残る

## 監査対応: hl#16 映像・ゲーム音・拍の配置を同じフレーム境界に揃える（hl-editlist / hl-render）

- 従来、映像はクリップ長と重なりを出力フレームに丸めるのに、音声・画面上の開始位置・
  効果音は端数を含む秒を累積していた。240fps 由来の 241 フレームのクリップを 60fps
  出力で 8 本並べると、9 本目は映像 8.0 秒・音声約 8.033 秒へずれた
- `clip_start_times` / `timeline_duration` を `timeline_frame_layout` のフレーム位置から
  秒へ直す形に統一。音声側もクリップの終端と重なりを同じ格子から求める。クリップ内部の
  時刻写像は連続のままなのでクリップ内の精度は保つ
- 丸めた両側の遷移が中央クリップを食い尽くす場合の検査を追加（フレーム丸めは
  端数より大きくなることがあるため、2 層合成の前提をフレーム格子でも検査）
- 配置計算を `hl_editlist::layout` モジュールへ分離（validate → operations → style →
  validate のモジュール循環を断つため）
- 検証: `clip_starts_follow_the_output_frame_grid_not_fractional_accumulation`（監査の
  240fps シナリオを再現）。hl-mcp のプロキシ切り出しテストはフレーム正確な長さに
  前提を更新

## 監査対応: learn#6 現行モデルと新候補を同じ録画で比較（cliptrim-core）

- 従来の採用判定は、新候補の CV 成績と現行モデルに保存された過去の成績を比べていた。
  以前の容易な録画で再現率 1.00 が付いていると、現行方式も今のデータで悪化している
  可能性を確かめずに新候補を退けた
- 現行モデルの種別を今回のデータで同じ外側分割・再学習した CV 成績を基準にする。
  その種別を今回評価できないときだけ保存値へ戻す（フォールバックはコードに記録）
- 境界仕様の修正: 計画書 §5.5 は「0.02 以上下回ったら不採用」なので、ちょうど 0.02 の
  差でも不採用にする（従来は未満のみ不採用だった）
- 検証: `同じ分割で比べるので保存された成績の水準は採用判定に効かない`、境界ケース
  （ちょうど 0.02）追加

## 2026-12-18 監査対応 learn#6・learn#7（学習の採用判定と位置分布の世代整合）

### learn#6 新旧モデルの同分割比較（crates/cliptrim-core）

- 監査の指摘: 採用判定が「現行モデルに保存された成績」と比べていた。現行モデルの成績は
  そのモデルの学習時点のデータで測った値なので、新しい記録が増えるほど判定が歪む
- 修正: `train` で現行モデルをチャレンジャーと同じ分割で評価し直してから比較する。
  現行が評価できない（種がデータ不足で層に出ない・無効・旧スキーマ）ときだけ
  保存された成績へフォールバックする。据え置きの余裕は設計どおり 0.02（境界を含む）
- 影響: 試験用に保存値を盛ったモデルでは据え置きが起きなくなった。層のテストは
  BoostedTrees 種（20 本未満で同分割評価に出ない）のチャンピオンでフォールバック経路を
  そのまま検証する形に更新（trainer_tests・cli_learn_train_tests・continuation_tests）

### learn#7 位置分布の世代整合（crates/cliptrim-learn, crates/cliptrim-app）

- 監査の指摘: 層 A の位置分布を現在の全対象例から組み直していたため、不採用・巻き戻し・
  再起動で予測が変わり得た。複数範囲への変更で既存例を除外する経路は再学習通知に届かず、
  パネルからの除外でも再学習は予約されなかった
- 修正1: `prior_for` は採用モデルの世代（`source_sha256` 一覧）に属する例だけで分布を作る。
  キャッシュはモデル id に紐付け、世代とずれた再利用を防ぐ。世代に無い新しい例は
  採用済みモデルの予測を変えない。除外された例は世代内でも使わない（除外条件を優先。
  旧世代への巻き戻し時も同じ）。有効例が下限（3 本）を割ると学習不足となり、
  再学習が済むまで通常の末尾範囲へ戻る
- 修正2: 再学習の予約。複数範囲への変更で既存例を除外する経路（recorder）と、
  パネルからの除外・復帰（service の `on_retrain_requested` 新設）でも再学習を通知する。
  アプリ側は recorder と同じ配線で trainer へ繋いだ
- 設計とのずれの記録: 監査提案は分子・分母をモデルへ固定する方式だったが、モデルは
  学習対象の sha 一覧（＝対象データの版）を既に持つため、そこからの再計算で等価な
  固定を実現した（スキーマ変更なし・旧モデルとの互換を維持）。例と特徴は不変なので
  再計算は決定的で、不採用前後・再起動で予測は変わらない

## 2026-12-19 監査対応 learn#5（未使用の録画でモデル選択後の成績を測る）

- 監査の指摘: 従来の交差検証は評価対象の正解が基準位置・長さ制約・復号条件の選択に
  参加していた（選択漏洩）。少数例で偶然当たる組合せほど採用・昇格の根拠になりやすく、
  予測できない折は分母から落ちていた
- 実装: `trainer::nested_evaluate`（crates/cliptrim-core）。外側で録画を留保し、
  内側では `train` をそのまま呼ぶ — 基準位置・形状分布・モデル種・復号条件はすべて
  内側の学習データだけで決まり、選び方は本番と同じ手順。層 A は内側の例から組み直す
  （learn#7 の世代整合と同じ考え方）。本番の設定（木の本数・学習率）は各折にそのまま渡す
- 重複例の漏洩対策: 同一 SHA-256 は `evaluation::leave_one_recording_out` で必ず
  同じ外側の折に入れる（従来の内側 CV は添字単位のまま。二重検証側だけグループ分割）
- 欠測折: 内側が下限に届かず学習できないときは本番の代替動作（末尾 30 秒固定）で採点し、
  `fallback_recordings` に件数を出す
- 出口: `cliptrim learn eval --nested`。重い（外側の折ごとに本学習）ので指定時だけ。
  JSON の `nestedEvaluation` と stderr の「選択後の正直な成績」に出る
- 検証: trainer_tests に 4 件（決定性・学習済み採点・全折代替・重複のグループ分割）

## 2026-12-19 監査対応 learn#8（再保存による短縮を教師データと修正履歴に反映）

- 監査の指摘: 保存範囲を和集合にしていたため、短縮の保存し直し（例: [60,120) → [80,120)）
  でも教師は [60,120) のままだった。逆に後から広げると、初回に完全採用した提案にも
  ずれが付き得た。コミットには保存時点の最終範囲が無かった
- 実装1: `LearningCommit` に `ranges`（その保存で確定した範囲）と `is_resave` を追加し、
  保存計画 ID に結び付けて固定する。旧形式の記録は空・false で読み、ずれの復元は
  従来どおり和集合で行う（復元可能な分だけ使う）
- 実装2: 教師の更新規則。開き直しの訂正（`is_resave`）で新しい範囲も既存の教師も
  1 つの場合に限り、教師は直近の確定範囲に置き換わる。それ以外は従来どおり和集合
  （追加保存の意味を残す）。複数範囲の除外は従来どおり優先される
  - `is_resave` の定め方: この製品で同じ録画の学習例が既にあるときの保存は
    「もう一度保存し直す」の経路だけなので、例の存在をもって訂正とする
    （明示フラグの配線と到達可能な全経路で等価。コミットには保存されるため
    データ自体が意味を持つ）
- 実装3: ずれの計算を各コミットの保存時点の範囲で固定。後からの短縮・拡張で
  過去の提案にずれが付いたり消えたりしない
- 検証: recorder_tests に 2 件（短縮で教師が置き換わる・ずらしは和集合にしない）

## 2026-12-19 監査対応 ux 小物（#18/#21/#6/#20/#14/#15/#17/#9）

### ux#18 危険ボタンの明暗差（crates/cliptrim-app/src/theme.rs, ui/mod.rs）

- 監査の指摘: `Btn::Danger` は文字色の赤（`p.red`）を背景に流用していて明暗差が足りない
- 修正: 専用の危険背景色を両テーマに追加（明 #bc3039・暗は同系統。白字で 5.8:1 以上）し、
  `Btn::Danger` はそちらを使う

### ux#21 学習の説明文を実態に合わせる（crates/cliptrim-app）

- 監査の指摘: 0 件でも学習が動く・複数範囲でも使うような文面だった
- 修正: 件数 0 の表示・採用率の言い回しを実態どおりに。範囲の追加・除外の通知から
  「学習に使います」の文言を外した（複数範囲は学習に使わないため）。
  複数範囲のチップ「複数の範囲・学習には使いません」は実態どおりなので残す

### ux#6 最後のスキップは全件確認と重ねない・失敗は件数を示す（crates/cliptrim-app/src/model.rs）

- 監査の指摘: 1 本だけの録画を確認前にスキップしても「すべてのリプレイを確かめました」と出る。
  失敗が残っていても分からない
- 修正: `go_next` で、最後の送りがスキップ由来なら完了の文言を出さない
  （スキップの通知を残す）。保存できなかった録画が残るときは
  「保存できなかった録画が N 本あります」を優先して出す
- 検証: 回帰テスト 2 件（最後のスキップはスキップ通知のまま・失敗件数の表示）

### ux#20 エラーの通知（crates/cliptrim-app/src/controller.rs, ui/mod.rs）

- 監査の指摘: 「保存できませんでした」が二重に付く・角丸が Frost と違う
- 修正: 失敗理由がすでに失敗の文言を含むときは接頭辞を重ねない。
  通知の角丸を 12 → 20（Frost）に。録画変更・容量不足の文言統一と
  内部詳細の整理は未対応（次のバッチへ）

### ux#14 範囲を切り替えたら確認再生を止める（crates/cliptrim-app/src/model.rs）

- 監査の指摘: 別の範囲へ切り替えても前の範囲の確認再生が続き、どちらの確認か分からない
- 修正: Tab / 別の枠のクリップの手動切替では、確認再生とその予約を解除してから
  選んだ範囲の先頭へ移る。確認済みの範囲は確認済みのまま残る。
  完走後の自動送りには適用しない（手動の切替だけ）
- 検証: 回帰テスト 2 件（Tab 切替・別枠クリックで preview と予約が止まる）

### ux#15 つまみに触れただけでは「手で調整」にしない（crates/cliptrim-app/src/model.rs）

- 監査の指摘: つまみを押した時点で再生が止まり、離すと無条件に手動扱いだった
- 修正: 押下ではつまみの選択だけを記録し、吸着後の端が初めて変わった時点で再生を止める。
  確定時に元の範囲と違う場合だけ手動扱い（確認のやり直し・やり直し履歴）にする。
  I / O キーにも同じ比較を使い、吸着で変わらない操作は手動扱いにも確認の停止もしない
- 検証: 回帰テスト 3 件（バケツ内の移動は非手動・再生は変化時点でのみ停止・
  変わらない I は確認を保つ）

### ux#17 音量の操作領域を広げる（crates/cliptrim-app/src/ui/review.rs）

- 監査の指摘: ホイールは高さ 20px のスライダーにだけ効き、アイコンや数値の上では効かない
- 修正: ホイール処理を音量欄の親へ移し（二重処理を防ぐため内側からは除去）、
  スライダーの当たりを 32px に広げた。溝の見た目は 4px のまま中央に描く。
  読み上げ名の整備は未対応

### ux#9 枠外の候補は残り件数と対象時刻を示す（crates/cliptrim-app/src/ui/tidy.rs）

- 監査の指摘: 「枠の外に盛り上がり 1 か所」で固定なので、連続する候補で「不要」を押しても
  見た目が変わらなかった
- 修正: 「枠の外 2:14・残り 3 件」のように現在の候補の時刻と未確認の件数を出す。
  「不要」は従来どおり先頭の 1 件だけ進むため、押すたびに時刻と件数が更新される。
  既存の削除制限（最後の候補まで確かめないと消せない）はそのまま

- 追加修正（ゲートで捕捉）: 単一範囲でも重ならない保存は訂正ではなく追加なので、
  置き換えは新しい範囲と既存の教師が重なる場合に限る。不変条件
  「同じ録画の追加保存は範囲を増やす」を維持（recorder_tests 全 35 件で両立を確認）

### ux 小物の検証メモ

- ux#6/#14/#15/#17/#9/#18/#20/#21 は cliptrim-app ユニットテスト 140 件に回帰を追加済み。
  ux#20 の文言統一（録画変更・容量不足）と ux#17 の読み上げ名は未対応で次バッチへ

## 2026-12-19 監査対応 ux#5・ux#7

### ux#5 保存失敗後は直前の範囲からやり直す（crates/cliptrim-app/src/model.rs）

- 監査の指摘: 保存に失敗した行を選び直すと初期範囲が代入され、帯に見えていた調整が消えた
- 実装: `FailedAttempt`（依頼時点の範囲・選択番号・手動調整の有無）をパスとサイズの組で
  セッション内に保持し、失敗した同じ実体を開いたときだけ復元する。復元した録画は
  遅れて届く提案で上書きしない（`restored_failed` で untouched 判定から外す）。
  復元後の確認し直しは従来の仕組み（範囲が変わると未確認に戻る）に乗る
- 既存の挙動は維持: `set_recs` は is_todo（失敗を含む）の範囲を画面側で保つため、
  帯の表示は従来どおり保たれる
- 検証: 回帰テスト 2 件（依頼時点の範囲へ戻る・遅れた提案で上書きしない）

### ux#7 開ける録画がない理由を示す（crates/cliptrim-app）

- 監査の指摘: 一覧取得エラーも空配列になり、空フォルダーと区別できなかった
- 実装: `read_dir` を Result にし、失敗は前の一覧を残して `listing_error` に記録。
  Backend トレイトに `listing_failed`（既定 false）を足し、controller が model へ運ぶ。
  `Model::empty_message` は「フォルダーを開けません」（取得失敗）/「録画が終わると開けます」
  （録画中のみ）/「リプレイがありません」（空）を区別し、確認画面の中央に出す。
  選び直す場所は一覧上部の既存のパス行のまま（新しい口は足さない）
- 検証: 回帰テスト 1 件（3 状態と非表示の区別）

## 2026-12-19 監査対応 ux#13（キーボードで初回のフォルダー選択から片付けまで）

- 監査の指摘: ルートで Tab を止めるだけで部品のフォーカスが無く、初回のフォルダー選択や
  片付けにキーボードだけで進めなかった。優先度「高」
- 実装（crates/cliptrim-app/src/ui）:
  - 部品のフォーカスを id で持ち（`kbd_focus`）、画面ごとの初期フォーカスは
    初回「フォルダーを選ぶ」・確認はタイムライン・片付けは「あとで」
  - Tab の順序は描画の並びどおりに導出する（`focus_order`）。複数範囲のタイムラインに
    フォーカスがある間だけ Tab は範囲切り替え、それ以外はフォーカス移動。
    Esc でタイムラインのフォーカスを抜ける
  - Enter / Space はフォーカスの載った部品の動作を優先。オートリピート（`is_held`）では
    動かないので、長押しで削除の 2 段階を進まない
  - フォーカスの輪は太さ 2px・--label。タイムラインはクリックでフォーカスが載る
- 設計との差異の記録: 輪は border-box の内側に入る（配置を動かさないため）。
  ui-spec の「外側 2px」のオフセットは未対応。音量スライダー・再生ボタンは
  既存のキー（↑↓ / M / Space）が効くので Tab 順に含めていない
- 検証: cliptrim-app 全 143 件。画面側はハーネスが無いためゲート + 手動確認

### ux#20 残部（文言統一とトーストの簡潔化）

- 録画変更を「録画が変わりました・開き直してください」に統一（世代の食い違い・
  開いている間の変更・fake の文言も同じに）
- 前提の拒否（`ExportRejected` / `RemovalRejected`）は接頭辞を外して対処を先に出す
- 実行失敗のトーストは 40 字以内かつパスを含まない短い文言だけを出し、
  長い内部詳細は汎用の「保存できませんでした」に（行の失敗表示は従来どおり）
- 未対応: 詳しい理由を該当行に残す表示（行は汎用の文言のまま。次のバッチへ）

### ux#17 読み上げ名は保留

- 音量スライダーの読み上げ名は accesskit の配線がアプリ全体に無く
  （platform 側は空のルートだけ）、専用のアクセシビリティ基盤の仕事になるため
  このバッチでは見送り。監査のコスト見積もりは基盤がある前提と判断

### perf#10 退避した行画像を裏処理が再生成し続ける条件をなくす

- 退避で `row_thumb_tried` を戻さないようにした。これまでは戻すたびに裏の巡回が
  未処理と見なして再生成し、その生成が別の行を退避させる巡回が起き得た
- 退避済みの再取得は可視範囲に入ったときだけ行う:
  backend に `request_row_thumb` を新設し、サイドバーの描画で可視行のうち
  行の絵を持たないものだけ要求する。失敗しても 60 秒に 1 回まで（Instant で制限）
- `background_order` の `Vec::contains` による二乗の比較をビット列にした
  （600 件で 1 回あたり約 18 万要素の比較 → 600 回のフラグ参照）

### perf#9 帯とホバーの画素の重複計上をなくし、画面側の保持を制限

- `entry_image_bytes` は画素の Arc を実体単位で数える（帯とホバーで共有する
  同じ Arc は 1 回だけ）。これまで 2 重に計上して 32 MiB 制限に早く達し、
  必要以上に退避が起きていた
- 画面側の強参照に上限: 帯 8 本分・波形 8 本分・行の絵 48 件
  （`Assets::cap_images`。現行の録画は捨てない）。取り込みのたびに適用し、
  フォルダー変更時は旧世代をすべて破棄する

### perf#8 片付け画面の画像生成と描画を可視行に絞る

- 行を固定高（64px・隙間込みの歩幅 72px）にして、スクロール位置から可視行と
  前後だけを組み立てる（サイドバーと同じ仮想化）。全行の構築で画像変換キャッシュ
  （256 件 FIFO）があふれ、描画ごとに全件コピーが走るのを止める
- 帯の作成は可視行から始める: `enter_tidy` では最初の 8 行だけ先回りし、
  残りは行が可視になったとき `ensure_tidy_strip` が始める。backend に残って
  いる帯は作成せずに写すだけ
- backend の帯の作成に完了・失敗の状態を持たせた（`strip_done`/`strip_failed`）。
  失敗した録画で可視のたびにスレッドが起きない。退避では strip_done を戻すので
  可視トリガーで取り直せる。書き込み中の録画はキー（サイズ・更新時刻）の変化で
  エントリが作り直されるため、完成後に開けば失敗状態は残らない
- 検証の全件列挙・削除可否の判定は従来どおり表示範囲と無関係（分離済み）
- 残課題: MF への疎なキー集合（表示用 5 点の間の全キーを読まない decoder 側の
  最適化）は未対応。帯は 24 点を従来どおり等分で取る

### hl#3 素材一覧のキル数をレビュー行と揃える

- 素材一覧の「キル N」はイベントの生数（シーン変化を含む）だったのを、
  レビュー行と同じ候補一覧（`kill_rows_for_source`）の総数に揃え
  「キル候補 N 件」とした。解析の見出しも同じ総数を使う
- フィルタのチップ行に「表示 / 全体」の件数を添えた（例: 3 / 7 件）
- 「要確認 N 件・採用は利用者が決めます」は「要確認 N 件」に縮めた

### hl#7 未使用の素材が見つからなくても書き出せるようにする

- 事前確認が必須とする素材を、書き出し対象のクリップが参照する sourceId
  のものだけに絞った。下書きで使わなかった素材は別の場所に移っていても
  書き出しを始められる
- 未使用の欠損は「使用していない素材が N 件見つかりません」の警告として
  折り畳んで示す。使用中の素材の欠損は従来どおりエラー
- 既存テストは未使用の欠損で止まる旧仕様を前提にしていたため、使う素材を
  クリップで参照する形に直し、警告経路のテストを追加した

### hl#5 除外したクリップの復元（一部）

- 除外中の行は先頭 4 件・一律「除外中のクリップ」だったのを、クラスタ単位で
  全件出し、主キル（クラスタ先頭候補）の素材名と時刻を付けた
  （「除外中・素材名・0:42」）。戻す操作は従来どおりクラスタ単位
- 見送り行にも素材名を付けた（「素材名・0:42・0.85・低確度」）
- 残課題: 「追加」が同じクラスタの除外指定に後段で負ける問題（hl-editlist 側）、
  生成失敗中は古い案の再生・採用を止めるゲート。5 件以上・全除外の回帰テストも
  これらと併せて行う

### hl#5 続き — 「追加」が除外に負ける問題の修正

- 強制候補（force_event_keys）を含むクラスタは excluded_cluster_keys にあっても
  除外しない。除外はクラスタ単位・追加はイベント単位なので、利用者が個別に
  「追加」した候補は必ず戻る。回帰テスト: 除外済みクラスタ内のイベントを強制
  すると復帰し、hero として採用される
- 残課題: 生成失敗中は古い案の再生・採用を止めるゲート（UI 側）

### hl#5 続き — 生成失敗中は古い案の再生・採用を止める

- 再生成に失敗したとき `AutoDraftUiState.generation_failed` を立て、成功で
  解除。失敗中は前回生成の古い案が残っていても「プレビュー」「この案で作る」
  を状態側（`preview_auto_draft` / `adopt_auto_draft`）で拒否し、ボタンも
  無効表示にした。失敗の案内と併せて、古い案を完成品と誤認して採用する
  経路を塞ぐ

### hl#8 AV1 とソフトウェアの無効な組み合わせを塞ぐ

- 形式×実装の対応表を hl-render に置いた（`mf_supports_codec`: MF は
  H.264 / HEVC のみ）。事前確認・フォールバック・設定画面・MCP で共用
- 事前確認: AV1+ソフトウェアは「AV1 はソフトウェアでは書き出せません」で
  エラー、AV1 で AMF runtime が無い環境は「AV1 を使えません。H.264 または
  HEVC を選択」でエラー（どちらも開始前に止まる）。従来は「MF 使えます」
  と出しつつ MF が AV1 を受け付けず音声準備の後に失敗していた
- レンダラ: AMF 初期化に失敗したとき MF が受けない形式（AV1）では
  フォールバックせず、元の AMF エラーをそのまま返す
- 設定画面: AV1 選択中は SW ボタンを無効化。SW 指定のまま AV1 に切替えた
  ときは実装をハードウェアに合わせる（`set_output_codec`）
- MCP `configure_output`: AV1+ソフトウェアになる変更は適用せず、選べる
  組み合わせ（av1+hw / h264+hw/sw / hevc+hw/sw）をエラーで返す

### hl#11 解析完了を 2 秒刻みの待機から切り離す

- 進捗通知スレッドを recv_timeout 方式に変え、解析完了時に sleep の満了
  （最大約 2 秒）を待たずに完了通知を送る
- キャッシュ命中時の証拠画像の再生成は中止・進行率つきの抽出に切替え、
  進行率 100% は再生成の完了後に送る（従来は再抽出の前に 100% を送り、
  画面だけ見ると終わったように見えた）

### hl#22 下書きの拍に別の曲の解析を混ぜない

- 指定した音楽解析に一致するトラックがないとき先頭トラックへ代替していた
  のをやめ、通常の拍取り込みと同じ照合に揃えた。一致なしは
  audio_track_not_found と候補 id を返す。同じ曲を複数配置している場合は
  musicAudioTrackId で対象を指定でき、id 未指定なら一致した全配置へ写す

### hl#24 プレビューの有効期限をサーバーの稼働中も守る

- メモリに残る案も採用時には保存記録の期限・存否を確かめる。期限切れ・
  記録削除ではメモリ側を破棄して再確認を促し、再起動の前後で同じ
  トークンの採否が変わらないようにした

### hl#25 書き出しワーカー異常時にも MCP の待機を終える

- spawn_blocking のタスク自体が異常終了したとき、外側に残したジョブと
  項目番号で当該項目を failed に更新する（異常内容と再試行可否つき）。
  従来はログだけが残り wait=true の待機が終わらなかった

### hl#18 ゲーム音を消しても効果音はプレビューで鳴らす

- 音声の有無の判定を hl-editlist の `editlist_has_audio` に集約し、
  書き出し側の合成・プレビュー側のタイムライン構築・再生開始待ちの
  3 か所で共用。ゲーム音ミュート+曲なしでも効果音だけある編集は
  プレビューで音が鳴り、確認時に聞いたものと完成品が一致する

### hl#23 別フォルダーの下書きでも採用時と同じ素材を参照する

- draftPath へ書く確認用の複製にだけ rebase_editlist_paths を適用し、
  相対参照の基準を写し先のフォルダーへ付け替える。採用用の原本と
  ハッシュは元の基準のまま維持し、同名の別素材があるフォルダーでも
  確認時と採用後で映像が変わらないようにした

### hl#12 音声ミックスで毎サンプルのキー複製と全区間走査を省く

- `TimeMap::prepare()`（PreparedTimeMap）を新設 — ソート済みキーと各キー
  境界の累積消費量を一度だけ作り、速度は二分探索・積分は累積値+部分区間で
  求める。呼び出しごとのキー複製・整列と先頭からの積分走査を解消
- ミックスのループを標本×全区間から区間×所属標本へ組替え。PCM 参照と
  準備済み写像は区間ごとに一度だけ引く。標本ごとの加算順は区間番号順の
  まま変わらず、累積値の加算順も従来の積分と同じなので PCM は一致する
- 検証: 多様なキー列（不連続・Smooth 込み）で prepare() と従来の
  speed_at/map_output_time が 360 点以上で一致する等価テスト、
  hl-render の音声テスト 11 件・hl-editlist 63 件が全緑

### hl#19 同時に出た別のキルを個別に確認できるようにする

- 候補の安定キー `kill_candidate_key`（種別・検出レーン・検出時刻）を
  hl-analysis に新設し、行の構築・選択判定・UIA キー・確認メタ・下書きの
  候補キーで共有。時刻を補正してもキーは変わらない
- `KillCandidateMeta` に `key` を追加。キーつき参照（meta/status/set/
  correct）はキー一致を優先し、キー無しの旧メタは時刻・種別の対応が一意の
  ときだけ引き継いでキーを刻む。一意でない旧メタは未確認扱い（誤って両方に
  同じ状態を適用しない）
- 回帰テスト: 同時刻・同種別でもレーンが違えば独立、旧メタの一意/非一意の
  引き継ぎ、補正後もキー不変（hl-analysis keyed_tests 3 件）
- 残課題: MCP のレビュー操作（review_tools）は時刻+種別のままで、同時刻の
  同種候補は区別できない。自動化がレーンを知る入口の設計が要る

### テスト基盤 — concurrent_index_calls_join_one_build のハング防止

- 高負荷時に joiner スレッドが 100ms 以内に入らないと、2 回目のビルドが
  解除信号なしで永久にブロックし、ゲート全体がハングしていた。ビルダーの
  待機を recv_timeout(10s) にし、最悪でも失敗として見えるようにした
  （ハングは原因の特定を遅らせ、並行する他作業のロックも占有する）

### 保存の並行競合をプロセス内で直列化

- 同じパスへの同時保存で Windows の置換リネームが片方だけ「ファイルが
  見つかりません」で失敗しうる（concurrent_saves テストが高負荷時に
  落ちた）。パスごとの mutex で temp 作成から置換までを直列化し、
  両方の保存が成功するようにした。最後の書き手が勝つ規則は変わらない

### 監査 hl#10 — 再生中の素材一覧と下書きの再計算を減らす

- 素材の実体キーは登録・更新時（push_bin_unique）にだけ stat して
  media_keys キャッシュへ保持し、描画では保持値を使う。bin 行の
  縮小画像要求と行生成で 1 行 2 回・毎フレーム行っていた fs::metadata を
  なくした。cached_media_key / analysis_key_for_text は登録時と同じ
  正規化（resolve_media_path → normalized_path_text）でトークンを引く。
  再プローブ時は remember_media_key が再 stat して更新するので、
  録り直しへの追従は従来どおり。
- 下書きの AutoDraftPlan は不変なので Rc で共有し、plan() は参照カウントの
  複製だけを返す（従来は EditList ごと毎フレーム深い複製していた）。
  候補の整列と行生成は一覧を開いている（list_open）ときだけ行う。
- 回帰テスト: plan() の共有（Rc::ptr_eq）、resolve_media_path の冪等性
  （登録時と描画時のトークン一致の前提）。

### 監査 hl#21（音声床のみ・遷移は未対応）— 部分プロキシで音量の途中経過を保つ

- 区間プロキシで音声床の減音がずれフェードがかかり直す問題を直した。
  抽出（segment_editlist）は音声トラックを元の出力時間軸のままコピーし、
  start/sourceStart/ducking をずらさない。duration 省略のトラックは
  「ファイル終端または出力終端まで」の規約どおり、元のタイムライン終端で
  duration を確定させる（区間の長さでフェードアウトがかかり直すのを防ぐ）。
- 描画側は RenderOptions.output_time_offset_seconds（区間の量子化済み開始秒、
  フレーム格子）を受け、mix_music_track と music_source_range で時刻を戻す。
  負になった output_start は区間開始前から鳴っていることを意味し、
  フェードインの経過・ソース位置が正しく再現される。ダッキングも同じ offset で
  戻すので、ランプ途中で切れた区間でも gain が連続する。
- mix ではフェードアウトの実効終端（fade_end）とループの打ち切りを分離。
  実効終端が区間の外にあってもフェードが正しく評価される。全体出力では
  duration 省略時の利用長を output_duration - output_start で確定するため
  従来と同じ終端になる。
- 検証: 全体出力と区間出力の PCM を同時刻でサンプル比較する等価テスト
  （フェードイン途中・ダッキング跨ぎ・フェードアウト手前を含む区間で ±2 LSB）、
  抽出の回帰テスト（時刻不変・duration 確定・区間外トラックの除外）。
- 残存: マスタリングのラウドネス正規化は区間の内容で変わりうるが、
  プレビュー用途なので対象外とした。

### 監査 hl#21（遷移）— 区間プロキシで遷移の途中経過を保つ

- 区間の端で重なりが切り詰められた遷移は、区間の幾何では位相が 0% から
  始まってしまう。TransitionEdge に任意項目 segmentProgress（weightScale・
  weightOffset・originalDurationSeconds）を追加し、区間の重み w に
  scale·w + offset を適用すると元の位相を再現できるようにした。
- 補正は抽出時に元のレイアウトと区間のレイアウトの実測から求めるので、
  クリップ長による重なりの clamp やフレーム丸めのずれも係数に吸収される。
  重なりが区間に完全に含まれる遷移は恒等になるため付けない。
  duration は検証どおり切り詰めたまま保ち、シェイクの時間基準だけ
  originalDurationSeconds を使う（evaluate_transition 側で参照）。
- 補正の適用は重み計算の 3 箇所（本レンダリング・停止画・再生プレビュー）で、
  混合比と impact の包絡の両方に効く。通常の編集では segmentProgress が
  ないので従来とまったく同じ計算になる。
- 検証: 区間の全フレームで補正後の重みが元の同時刻と一致するテスト
  （±1e-6）・切れていない遷移に補正が付かないテスト・JSON 往復で補正が
  残るテスト・スキーマ JSON 再生成と文書化。

### 監査 hl#13 — 停止画のシークで GPU と変換処理を使い回す

- 停止画は従来、1 枚ごとに編集を JSON 化して別スレッドで復元し、GPU・
  入力・合成器を作り直したうえ、FP16 → NV12 → CPU 全画素変換で BGRA を
  得ていた。これを専用ワーカースレッドに置き換えた。ワーカーは型付きの
  EditList（複製）と TimelinePreviewRenderer を保持し、編集の世代・
  リビジョン・基準フォルダが変わったときだけ作り直す。
- 合成は再生プレビューと同じ TimelinePreviewRenderer を全品質で使う。
  NV12 量子化を通らず合成結果の FP16 面から直接 BGRA を読むため、
  色・LUT・遷移が再生と一致し、従来の NV12 経路より忠実になる。
- シークは render_frame_at に集約: 前進 12 フレーム以内はデコーダーを
  開き直さず順送りで消化し、後退と遠距離だけキーフレームから再オープン
  する。既存の最新要求優先キュー（PreviewQueue）の意味論は変えない。
- CPU 変換の係数も修正: read_nv12_bgra / save_nv12_png は輝度だけを
  伸張し色差の 255/224 倍を省いていた。nv12_limited_pixel_rgb に共通
  係数を集約し両方を直した。Phase 0 の計測経路は旧測定条件のまま残す
  （監査の指定どおり区別）。
- 検証: render_frame_at_reuse_matches_cold_renders — 遷移+LUT ありの
  タイムラインで ±1 フレーム・閾値内前進・遠距離往復の列を、保持
  レンダラーと冷態レンダラーで画素一致を照合。所要時間も計測出力する。
  再生パイプと停止画の一致性は既存テスト
  playback_preview_full_quality_matches_still_preview /
  playback_preview_composites_transition_overlap_like_still_preview が
  引き続き担保する。

### 監査 hl#20 — 確認メタと解析キャッシュの原子的な置換処理を共有する

- cliptrim-storage の一時ファイル作成・同期・置換・後始末を
  `atomic_json::write_bytes`（バイト列用）に切り出し、4 か所にあった
  Windows ファイル置換の重複実装を統一した。
  - `atomic_json::write`（JSON）は write_bytes へ委譲する薄い皮になった
  - hl-analysis の解析キャッシュは write_bytes を使い、他プロセスが先に
    解析結果を置いた場合の検査だけ呼び出し側に残す
  - 確認メタ（save_kill_review）と編集の保存（hl-app の
    write_json_atomically）も同じ経路に統一。hl-app 側の独自 retry・
    排他一時ファイル・atomic_replace モジュールは削除
- 耐性の違いは最も強い側に揃えた: 置換 retry を 5 回から 20 回へ
  （10ms*attempt の backoff で計約 2 秒）。スキャナーや同時置換の
  一時的な掴みに全保存対象が耐える。出力動画の上書き禁止処理は
  監査どおり別のまま（move_file_no_overwrite は触らない）。
## 2026-12-21 監査対応 ux#17 残部（読み上げ名とアクセシビリティ基盤）

- 監査の指摘: 音量スライダーの読み上げ名「プレビューの音量」は ui-spec §4 の指定だが、
  accesskit の配線がアプリ全体に無かった（platform 側は空のルートだけ）
- 実装（crates/cliptrim-app/src/ui）:
  - 音量スライダー（#vol）: `Role::Slider`・名前「プレビューの音量」・値 0-100
    （消音中は効いている音量として 0）・1 段 5%（ホイールと同じ）・横方向。
    SetValue / Increment / Decrement の a11y アクションを配線し、
    スクリーンリーダーからの値の変更がモデルに届く
  - 消音ボタン（#vol-btn）: `Role::Button`・名前は状態で「消音」/「音を出す」・M のキー hint
  - 再生ボタン（#play）: `Role::Button`・「再生」/「停止」・Space のキー hint
  - 共通ボタン（`button()`）: すべて `Role::Button` + 表示文言をそのまま名前に。
    キー hint は aria_keyshortcuts へ。無効なボタンは空の Click ハンドラで
    フォールバック（ノード中心へのマウス合成）を抑止し、見た目どおり押せない
  - pill（学習・?）: 引数で名前を必須化（「学習の説明」「ショートカットの一覧」）
  - 各部品に `.test_support()` を登録 — 製品ビルドでは型ごと無変換の no-op。
    gpui-base のヘッドレス観測にそのまま載る形
- Click の配線は gpui のフォールバックに任せる: on_click 済みの部品は
  アクション要求が来るとノード中心へマウス合成されて既存のハンドラが動く
  （vendor/gpui-pre/src/window.rs handle_a11y_action）
- 検証と限界:
  - ヘッドレスの回帰テスト（gpui_kit::test ハーネスでラベル・役割を照合）を
    試みたが断念: test-support feature は弱依存の伝播で gpui-fast を解決グラフに
    引き込み、gpui-fast 0.1.14 系の厳格ピン（taffy =0.15.0、unicode-properties =0.1.3 等）が
    vendored gpui-pre の緩いピンと衝突してワークスペースの依存解決自体が不可能になる。
    gpui-fast 側が直るか vendor 側を exact pin に寄せるまでは使えない
  - 代わりにゲート + 手動確認（Narrator / NVDA を付けて名前と値が読まれること）
  - a11y ツリーはスクリーンリーダーがアダプタを起動したときだけ構築される
    （`window.a11y.is_active()`）。ツリーが無い環境ではオーバーヘッド無し
- 残課題: サイドバーの録画行・片付け行・タイムライン・ポップオーバーの読み上げは
  未配線（基盤は同じ手順で足せる）。無効状態のネイティブな disabled 報告は
  gpui-pre に API が無い（AriaProperties に disabled が無い）ため空ハンドラで代用

## 2026-12-21 監査対応 ux#22（保存できない録画では調整できるように見せない）
- 監査の指摘: 形式の理由で保存できない録画（`model.blocked`）でも、つまみ・I / O・
  範囲の追加は開いたままで、調整できても保存には進めなかった。マウスだけでは
  無効ボタンから理由を読み取れない
- 実装:
  - `Model::editable()` に `self.blocked.is_none()` を追加 — 端のドラッグ・I / O・
    範囲の追加・プリセット・undo / redo は editable() に一本化済みのため、
    この 1 箇所でそろえて閉じる。再生・シーク・スキップは editable を見ないので従来どおり使える
  - タイムライン描画側（`ui/review.rs`）の editable 判定にも同じ条件を追加 — 
    つまみが描かれずポインタカーソルにもならない
  - 理由の提示は既存どおり: 状態欄「この録画は保存できません」+ 主ボタン押下で
    具体的理由（eligibility の blocking メッセージ）をトーストに出す
- 検証: `blocked_recording_closes_editing_but_keeps_playback_and_skip` —
  blocked 下で I / O / Plus / undo が範囲を変えないこと、シーク・再生・スキップが
  残ること、blocked でない録画では範囲追加を試せることを固定
- 提案がないだけの録画には制限を掛けない（blocked は適格性の失格でのみ立つ）

## 2026-12-21 監査対応 ux#11（まとめて削除した結果に失敗分も含める）
- 監査の指摘: 3 本中 1 本だけ失敗しても緑のチェックと成功本数だけが出て、
  処理中の再押下で先のバッチの追跡が置き換わり失敗通知を取りこぼし得た
- 実装:
  - `DeleteBatch` に失敗本数 `failed` を追加。即時の拒否（世代違いなど）と
    実行時の失敗（SourceRemoved の removed=false）の両方を数える
  - 完了時の通知: 全成功は従来どおり緑チェック。混在は「N 本を削除・M 本は
    削除できませんでした」（緑チェックにしない）。全失敗は従来どおり最初の理由
  - 行に理由を残す: controller が `delete_errors`（パス→短い理由）を保持し、
    Rec 再構築時に `delete_error` へ注入。片付けの行の詳細に
    「削除できませんでした・理由」を出す。理由は ux#20 と同じ規則で畳む
    （40 字以内・パス区切りを含まないものだけ）
  - 再受付の停止: Model に `deleting` を追加し、受付（pending あり）から
    バッチ完了まで `can_delete` を閉じる。ボタンは「削除中…」表示。
    controller 側でも実行中の依頼は捨てる（二重の防御）
  - 再実行は押した時点の世代で照合し直される従来どおりの仕組み（利用者の操作を待つ）
- 検証: `mixed_delete_counts_failures_and_keeps_reason_on_row` —
  世代違いで 1 件だけ即時失敗させ、混在の文言・緑でないこと・行の理由・
  削除中のゲート・完了後の再受付可能を固定。既存の tidy 系テストも全緑

## 2026-12-21 監査対応 ux#20 残部（失敗の理由を一覧の行に残す）
- 残っていた最後の件: 保存失敗の行は汎用の「保存できませんでした」のままで、
  短い対処の文言（空き不足・書き込み失敗など）が行から読めなかった
- 実装:
  - Rec に `save_error`（短い理由だけ）を追加。controller が `save_errors`
    （パス→理由）を保持し、ExportFinished の失敗で message を ux#20 の規則
    （40 字以内・パス区切りなし）で畳んで残す。Rec 再構築時に注入するので
    バックエンドの再読み込みで消えない
  - 一覧（side）の失敗行は「保存できませんでした・理由」。理由が長い内部詳細
    だけのときは従来どおり汎用の文言
  - 保存をやり直す（export 開始）と前の理由を行から外す
- 検証: `export_failure_returns_row_to_selectable_failed_state` に
  行の理由（"出力を書けませんでした"）の断言を追加

## 2026-12-22 監査対応 ux#10（片付けの「見る」から範囲を直すときに候補位置を保つ）
- 監査の指摘: 枠外の場面を残そうと「もう一度保存し直す」を押すと、400ms 後の
  自動確認再生で元の範囲の先頭へ移され、目的の場面から離れてしまう
- 実装（crates/cliptrim-app/src/model.rs）:
  - `look_pause` フラグを追加。`tidy_look`（「見る」）で立て、`open` で下ろす
  - `reopen` は `look_pause` が立っているときだけ `preview_at` を予約しない — 
    候補の場面に止まったままになる。確認再生は端の変更（I / O・ドラッグ）または
    Enter で始まる（既存の経路そのまま）。通常の再保存は従来どおり自動再生する
  - 「見る」の案内を「残すなら『もう一度保存し直す』で範囲を変更」に修正 — 
    保存済みは端を動かせないのに「端を広げます」とだけ言っていた
- 検証: `look_then_reopen_pauses_at_scene_until_enter`（場面に止まる・自動再生
  しない・Enter で始まる）、`plain_reopen_still_autoplays_review`（通常経路は
  自動再生のまま）

## 2026-12-22 監査対応 ux#12（ごみ箱への移動待ちは録画ごとに追い、画面を離れたら確定待ちを解除する）
- 監査の指摘: 4 秒以内に別の行から戻ると次の 1 回で確定し得た。2 本続けて
  移すと後の依頼が前のパスを上書きし、先の失敗通知を取りこぼし得た
- 実装:
  - 1 回目の押下の取消し: `open`（選択変更）・`enter_tidy`（片付けへの移動）・
    Esc で `trash_armed` を下ろす。2 段階と 4 秒の期限は維持
  - controller の `pending_trash` を HashSet 化し録画ごとに完了を追う — 
    連続して頼まれた分も個別に通知する
  - 失敗時は対象を示す「15:19:02・ごみ箱に移せませんでした・理由」。
    行は実体が残るので再読み込みで一覧に戻る（楽観の Deleted は Backend の
    状態で上書きされる）
- 検証: `trash_arm_clears_on_navigation_escape_and_tidy` — 選択変更・Esc・
  片付けへの移動で確定待ちが解け、戻ってからの 1 回目が実行にならないことを固定

## 2026-12-22 監査対応 ux#16（最小幅では確認の進み具合を独立した行に移す）
- 監査の指摘: 最小幅 960 では操作行に残る約 596px に時刻・音量・進捗・状態・
  3 ボタンが収まらず、競合する（ドック外は切り取られる）
- 実装:
  - 幅の段を決める純粋関数 `actions_layout`（ui/review.rs）— 利用幅 =
    窓 − 余白 24 − 一覧 288 − 間隔 12 − 面の内余白 40。820 未満で Narrow、
    600 未満で Tiny（最小幅 960 では 596 → Tiny）
  - Narrow: 進捗と状態を操作行の上の行に分け、音量スライダーを 96 → 64px
    （Frost の指定値）に縮める
  - Tiny: さらに再生系（再生・時刻・音量）とボタン行を上下に分ける
  - ボタンの並び順はどの幅でも変えない — 削除の 2 段階で「スキップ」と
    主ボタンの位置を覚え直させない（監査の指定どおり）
- 検証: `minimum_window_width_separates_status_row`（最小幅で独立行になる
  ことを固定）・`layout_tiers_widen_back_to_single_row`（段の境界）。
  描画の見え方はレイアウトのハーネスが無いため手動確認の余地あり

## 2026-12-22 監査対応 ux#20 残部（エラー通知の文言統一）
- 監査の指摘: 同じ失敗でも即時の拒否は対処の文言だけ、実行時の失敗は
  「保存できませんでした・」を重ねて出していた。削除系は enum の内部接頭辞
  （「削除の前提を満たしていません: 」）が通知と行に漏れていた
- 実装:
  - 文言を共有定数化（backend.rs の `REASON_SOURCE_CHANGED`・`REASON_NO_SPACE`）
    — real/save.rs の 3 箇所が同じ文字列を使う
  - 実行時の保存失敗でも、録画の変更・空き不足は前置きを足さず決まった文言
    だけを出す — 即時の拒否と同じ文言に統一
  - `rejection_reason` で enum の接頭辞を剥がす処理を共通化し、削除・ごみ箱の
    通知と行の理由にも適用（「確かめた内容が変わりました」だけが出る）
  - `short_reason` の畳み文言を呼び出し側で分ける — 長文・パス入りの保存失敗が
    行に「削除できませんでした」と出る誤りを修正（「保存できませんでした」）
  - 通知の角丸は 20（Frost）で済んでいることを確認
- 検証: `source_changed_failure_toasts_action_first_without_prefix`・
  `no_space_failure_toasts_unified_copy`（前置きなしの統一文言）、
  `long_save_failure_folds_row_reason_to_save_wording`（畳み文言の種類）、
  世代違いの削除拒否テストの期待値を接頭辞なしに更新

## 2026-12-22 監査対応 perf#8 残部（MF には疎な要求のキー集合を直接渡す）
- 監査の指摘: 帯の生成は表示に使う 5 点だけでよいのに、要求の最小〜最大の窓に
  入るキーフレームをすべて復号していた。長い録画では 5 点の間に数百のキーが
  挟まり、表示しないキーの復号・変換が支配的なコストになっていた
- 実装:
  - `decode_sparse_keys_native`（mf_thumbnail）— 要求時刻ごとに最も近い
    キーフレームを 1 つだけ選び（`select_sparse_keys` に純粋関数として切り出し）、
    重複を外して昇順で復号に回す。間のキーは読まない
  - 復号本体は `decode_selected_keys` に集約し、従来の窓指定
    `decode_keyframes_native`（ffmpeg との差分試験が参照）と共有
  - thumbnail.rs は pending 要求の時刻列を疎に渡す。要求はキーフレームに
    揃っているため最近傍キーは要求そのものに一致し、外れ値は従来どおり
    1 枚経路に落ちる（挙動の回帰なし）。ffmpeg 側は `-skip_frame nokey` で
    復号自体はキーのみのため従来のまま
  - 副次効用の「窓内キーを全部キャッシュに残す」は縮む — 監査の意図どおり
    （吹き出しは表示時のバッチで必要なキーだけを取る）
- 検証: `sparse_selection_picks_only_nearest_keys`（間のキーを含まない）・
  `sparse_selection_dedups_and_sorts`・`sparse_selection_empty_when_no_keys`、
  統合テスト `sparse_keys_decode_only_nearest_and_match_windowed`（実素材で
  疎 3 キーが窓 20 キーと画素一致・件数は要求分だけ）
- 重要な発見: 疎に投入すると MF の HEVC デコーダーは出力の順序と時刻を
  混線させる（3 キー投入で出力時刻が [9s, 5s, 9s 重複] と入れ替わることを
  実測）。従来の位置での対応付け（zip）はこの条件で壊れていた。
  対処として**キーごとに独立したデコーダー MFT を立てる**方式に変更 — 
  キーフレームは IDR で独立なので結果は同じで、混線の余地が構造的にない。
  出力サンプルの時刻とキーの対応付けも時刻一致で検証し、合わなければ
  ffmpeg 経路へ戻す。コストはキーあたり約 10〜18ms で、必要なキーだけに
  比例する（従来は窓内の全キー）

## 2026-12-29　Rust 版の確認再生・保存・削除のレビュー

- 実録画では計測用の `--play-at` が未確認の範囲を承認しないよう通常再生を分離した。
  模擬時計と `--auto-delete` は合成データだけで有効。実録画で `--auto-save` を使っても確認再生と手動の片付けが必要。
- 確認再生で区間の開始時刻と実際の経過時間を比較する。開始直後の古い終了位置や、途中の停止を確認完了にしない。
  録画末尾の最終フレームで停止する場合だけ、区間内での前進を条件に末尾の猶予を認める。
- 保存履歴と学習への登録には、取り消されておらず計画の全範囲が一度ずつ成功した実行結果を使う。
  学習記録用のスレッドが起動できなくても保存の完了処理を続ける。
- ごみ箱への移動は開いた録画のパス・サイズ・更新時刻を一覧と実体に照らし、共有違反の再試行時も検査する。
  Windows のごみ箱 API はパス指定のため、最終検査と OS の移動操作は一つの原子的な処理にはならない。
- 完全削除では台帳・計画の元動画、実行結果の計画 ID・範囲・出力パス、強検証記録の編集版と元動画の SHA-256 を照合する。
  元動画の指紋が欠けた古い記録では完全削除を拒否する。出力の実体と内容は同じハンドルで読み、削除確定まで保持する。
- 合成素材の再保存試験は録画中の保護期間と非同期の除外記録の完了を待つ。実素材を削除試験に使用しない。

### ごみ箱への引き渡しと構造検査の追加対策

- 確認時のボリューム番号・ファイル ID・サイズ・更新時刻を、再解析ポイントをたどらずに開いたハンドルと比較する。
  書き込みと削除の共有を許可せず、同じハンドルで同じフォルダー内の一意名へ改名する。
  Shell には一意名だけを渡すので、OBS がすぐ元の名前で録画を始めても、その録画が移動対象になることはない。
- ごみ箱へ移せなければ同じ実体を元の名前に戻す。元の名前が使われていれば一切上書きせず、一意名を通知する。
  Windows Shell はパス指定のため、改名とごみ箱移動をまたぐトランザクションはない。
  途中でプロセスが停止した場合は録画フォルダーかごみ箱で元の名前に「 (ClipTrim-識別子)」が付いた動画を探せる。
- 片付け画面ではボタンを押した時点で重複受付を止め、全件の即時拒否を含めて結果通知時に解除する。
- キャンセルの待機条件をロック内で検査し直す。テストの時刻由来の名前を UUID に切り替え、
  状態遷移をチャネルや条件変数で同期する。実測と外部処理の再試行はテスト専用の cliptrim-test-support に集約した。
- deslop-please 0.3.0 を使用。CI でもインストールし、ローカルでツールが見つからない場合に全検査合格と表示しない。
  既存の許可項目から該当しなくなった 13 件だけを削除した。新たな例外は追加していない。
  その後、残る指摘もすべて直して許可ファイルを廃止した。検査は例外なしで全件が対象。

### 実動画での画面検証と、再起動後の強検証の修正

- 2560×1440 240fps の実録画の複製で、再生・一時停止・ライト/ダーク・960×640・保存・片付けを確認した。
  データ置き場は `CLIPTRIM_DATA_DIR` で普段の環境から分けた。
- 音声の先行サンプルを保持できず単一入力へ戻した保存は、実際の構成（`effective_clip`）がメモリーにしか無かった。
  強検証の前にアプリを閉じると、次の起動で正しいクリップが「照合できません」になり片付けられなかった。
  控える計画を実際に書き出した構成にした（`plan_as_exported`）。元の録画とクリップには影響しない（fail-closed 側の誤り）。

## 2026-12-30　Rust 版の再レビュー（保存中に閉じる・確かめの再開・片付け）

- 保存中に窓を閉じると書き出しが失われた。1 度目は「保存が終わると閉じます」と出して待ち、終わると自動で閉じる。
  待つ間にもう 1 度閉じればすぐ閉じる。
- 強検証の途中で閉じた録画は、次の起動で確かめる処理が始まらず片付けられなかった。
  フォルダーを開いたときに、保存済みで未検証の録画の確かめを再開する。失敗した録画も再試行できる。
- 書き出し中の録画は、ごみ箱への移動も完全な削除も拒否する。
- ごみ箱へ移している間・移した直後の録画が一覧に戻って見えることがあった。移動中は行を隠し、成功時にすぐ一覧から外す。
- 強検証の結果を台帳に書けないと「確認中」のまま止まった。失敗として終わらせ、理由を出す。
- 押しっぱなしのキーは移動（矢印・Tab）だけ繰り返す。保存や削除は 1 回の押下で 1 回だけ動く。
- 強検証の並列復号は優先度を下げ、再生や OBS の録画を優先する。
- 実録画の複製で確認: 書き始めに閉じても、保存を終えてから閉じた。再起動すると操作なしで強検証が Strong に達した。
- 画面の新しい案は `design/mock/clear.html`（窓はデスクトップを、浮くパネルは映像を、全体が一様に柔らかく透かす1枚のガラス。利用者が見た目で選んだ版。前の案は `plain.html`（unslop の手法・ガラスなし。https://github.com/heydamir/unslop, CC BY 4.0）・`liquid.html`・`natural.html`・`glass.html`・`simple.html`・`decide.html`）。案の段階で、本体と ui-spec には反映していない。
- 既知の揺れ: `hl-render` の `parallel_encode_concatenates_all_frames_in_order_and_keeps_audio_continuous` が全検査の中で 1 回だけ落ちた
  （5 秒の合成動画に対し、GPU デコーダーが 5.32 秒の時刻を返した）。単独では 5 回とも成功。原因は未特定で、コードは変えていない。

## 2026-12-30　ガラスの画面を既定にした

- 録画の一覧・元に戻す・容量を空ける・終わりの画面・設定・初回の画面・切り替えのクロスフェードを Rust 版に実装した。
  画面は `ui/clear.rs`・`ui/sheets.rs`・`ui/ending.rs`、面と動きは `ui/glass.rs`。従来の画面は `--look frost` で残した。
- `CLIPTRIM_PLAYER=mpv` のときは子ウィンドウが映像の上の操作パネルを隠すため、自動で従来の画面にする。
- ごみ箱からの復元は、移すときに付けた一意名で探し、同じ録画だと照合してから元の名前へ戻す。同名のファイルがあれば何も動かさない。
  実際のごみ箱との往復を `tests/real_backend.rs` で確かめる。
- 確認: 合成データで全画面と最小サイズ 960×640、元に戻すボタンの往復。実録画では閲覧・保留・切り替え・一覧だけを確認し、保存・ごみ箱・削除はしていない。
- 未確認: 透明効果オフの実表示、実際のデスクトップの透け方。
- `hl-render` の `parallel_encode_concatenates_all_frames_in_order_and_keeps_audio_continuous` は単独でも 3 回に 1 回落ちた。今回の変更とは別で、原因は未特定。

### 光を通すガラス

- 白 60% の塗りを重ねていたため、後ろの光まで白く濁っていた。塗りをやめ、`shaders.hlsl` の backdrop に
  「明るさの下限を持ち上げ、色みは残す」処理を足した（`BackdropFilter::glass` の 2・3 番目 = 下限・色の強さ。0 なら従来どおり）。
- 縁の屈折と光、薄いボタン、帯の範囲外の膜の薄さも合わせた。文字の下地との対比は実録画と合成データで 6 以上（暗いほうから 15% の点）。

### 公開版の参照音と評価用データ

- 参照音はアプリ起動後の初回解析時に端末から読み込む。既存の全 16 波形を元の順序で移行した場合は解析キャッシュと確認記録を引き継ぎ、別の辞書を使うときはキャッシュを分ける。
- キル確認音の辞書がない端末では、映像上の自キル候補に近い持続音を補助候補とする。過去の検出率は当時の辞書での測定値であり、辞書なしの精度を表さない。
- 評価ラベルは匿名のサンプル番号で対応づける。公開版に録画、参照音、実録画の画面キャプチャは含めない。

### Radeon ReLive などの MP4 入力

- 録画ソフト名に依存せず、HEVC に加えて avc1 の SPS からプロファイルと画素形式を判定する。H.264 の切り出し境界は同期サンプル表と IDR の両方で確認する。ffprobe のキーフレーム印だけでは許可しない。
- フレーム間隔が変わる録画は、各フレームの長さと次の PTS・DTS までの差が一致する場合に扱う。保存後は選択範囲から平均 fps を計算し、各フレームの時刻と長さ、圧縮データ、映像設定を照合する。
- 音声の先頭に空編集があり、続く等速の編集が全サンプルを含む場合は開始の遅れを索引と出力に反映する。先頭から切り出す場合も共通の時間軸で音声の開始位置を検証する。
- CLI の `--verify strong` と `--plan-out` は、実際に書き出した構成（`ExportRunResult::plan_as_exported`）を使う。以前は先行音声を単一入力へ戻した出力を元の計画と照合し、正しい出力を音声 1 パケット不足と判定していた。アプリ画面はもとから書き出した構成を使う。
- H.264 は FFmpeg で境界と全区間を復号検証する。合成素材で可変間隔、音声の開始遅延、IDR 判定を試験する。

## 2026-12-31 全体コード監査（全クレート）

- **間欠不具合の原因を除去**: AMD ハードウェアデコーダーが出力サンプルの時刻を壊しても、提示順の
  未回収フレームへ割り当てる（`hl-render/render/stream.rs`・`hl-analysis/video.rs`）。
  旧時刻へ壊れた場合も消費済みフレームを捨てず次へ進む。`render_parallel` を 20 回連続で確認。
- **壊れた MP4 で落ちない**: `native/mp4.rs` のヘッダーはファイル末尾・256MiB 上限を確認してから
  確保し、stts/ctts は stsz 件数を超える前に失敗、時刻加算は checked にする。回帰試験を追加。
- **境界・キーフレーム**: native の HEVC 先頭キー判定が境界確認を見るようにし、ffprobe 経路でも
  HEVC/H.264 の K 印を NAL 実体（IRAP/IDR）で検証する（先頭非 IRAP の試験を追加）。
- **確認ゲート**: `Suggested` の `Approved` 以外（欠落・未知・NotRequired）を未確認として扱い、
  重複 ID のクリップを計画へ二重に入れない。`add_clip`/`add_suggested_clip` は吸着前に空・逆転を拒否。
- **強検証の競合**: 検証開始時の receipt 写しを持ち、Strong 化は同じロック内で現在の receipt と照合して
  CAS 的に書く（検証中の再保存で別出力の receipt を Strong にしない）。receipt のファイル名と内部 ID を照合。
  保存計画は原子的に書く。Windows ではファイル名の output 名を CLI で検査する。
- **学習**: 再学習・モデル変更時に提案控えを消し、モデル差し替え後の古い提案を捨てる。壊れた特徴キャッシュは
  再抽出して保存し直す。同一秒のモデル ID 衝突を連番で回避。ffprobe JSON の skip_samples を補完。
- **アプリ/UI**: 2 段階ごみ箱の期限 wake を時計へ反映し、隠れた部品のフォーカスを解除。保存失敗後の
  旧 Saved 復帰を防ぎ、未検証行の盛り上がりを削除ゲートに数えない。容量表示を正味にし、保存時の映像
  time_base を確認時の範囲から取る。マウスドラッグ・音量スライダー・非アクティブ化の残留を解除。
- **hl-editlist**: 範囲外イベントでのドラフト panic を防ぎ、align 後に遷移長を再検査。smart render の
  フレーム境界許容をマイクロ秒精度に合わせ、10bit/HDR・SFX・フレーム数超過をコピー不可にした。
  クリップ/トラック ID の空・重複と 7 日超の素材尺を検証で拒否。
- **hl-render / hl-analysis**: マスタリングのルックアヘッド期限判定と BS.1770 のチャンネル加算を修正。
  AV1 の colr 読み取り、16bit 未対応画像化経路の制限、smart render の AV1 プローブ回避。
  mpv 軽量再接続で旧クライアントを手放し、timeout をキャンセルと区別する。
- **hl-mcp**: 下書きパスと EditList の正規化比較、プレビュー Token のデッドロック・TTL 迂回・
  保存レコード改竄の再検証、解析 outputPath の入力/既存ファイル上書き拒否、copy_artifacts の宛先重複拒否。
- 検証: `tools/rust-check.ps1` が build / clippy -D warnings / fmt / deslop / 全 workspace テストに合格。
  個別回帰: 異常デコーダ時刻の 20 回連続、native MP4 の巨大サイズ/stts、非 IRAP 先頭、receipt 競合。

## 2027-01-01　再監査の12件に対応

- **01・02　出力先の保護**　CLI の `--plan-out`、MCP の `draftPath` と `scaffold_editlist` は未使用の `.json` に限定した。事前確認の後も、最終配置で既存ファイルを置き換えない。`set_editlist` で既存の JSON を更新できるのは、同じスキーマ版の EditList を読み戻せる場合に限る。
- **03・11・12　保存計画**　音声の実際の選択と確定ファイル名を計画に反映し、CLI の結果と再検証先を揃えた。計画読み込み時に重複した範囲 ID を拒否する。表示尺は映像の時間基準で求め、取得できない場合は「不明」とする。
- **04・06　再保存と強検証**　同じ録画の再保存前に `pendingResave` と照合世代を台帳へ書く。この書き込みに失敗した場合は再保存を開始しない。中断や履歴書き込み失敗の後も、次の保存履歴が確定するまで旧計画を片付けに使わない。検証キュー、進捗、失敗、完了はパス・計画 ID・世代を照合する。
- **07　保存記録**　個別取得と一覧取得でスキーマとキーを確認する。削除前に各範囲の正規ファイルを読み直し、別名の控えを根拠にしない。
- **05・09・10　学習**　モデル変更時に提案処理が同じロックを再取得する経路を除去した。先読みと通常要求で実行権の取得を共通化し、録画とモデルの世代を照合したうえで画面と学習用の控えを同時に更新する。再取得した索引が録画の実体キーと異なる場合は、特徴抽出と時間情報の利用を見送る。
- **08　MP4 解析**　空、先頭が 1 以外、またはチャンク番号が昇順でない `stsc` は、サンプルを展開する前に解析エラーとして返す。
- 回帰試験では合成素材と一時ストアを使い、同名出力、保存直前の競合、容量不足、再起動、旧世代の通知、学習中のモデル消去、壊れたサンプル表を検査する。
- `tools/rust-check.ps1` はビルド、Clippy、書式、構造、ワークスペースの全検査に合格した。Windows の仮想メモリ不足による FFmpeg 起動失敗の後、最終実行はビルドを4並列、テストを3並列にした。Cargo の集計は1,322件成功、失敗0件、ベンチマーク1件無視。環境条件で早期終了する試験も成功件数に含まれる。別途、合成素材による保存契約6件を有効にして合格を確認した。

## 2027-01-01　再監査の追加16件への対応

- **01・04・05　出力先**　MCP の検証詳細は新規 JSON に限定し、省略時にも一意な名前で発行する。ハイライト編集の保存先は JSON に限定し、素材・解析参照との衝突や、別名保存による無関係な既存 JSON の置換を拒否する。MCP のレンダーは出力先を正規化して重複を検出し、上書き指定時は同じディレクトリに完成品ができてから置換する。置換単位はバリエーションごと。
- **02　中断ファイル**　自動整理はジャーナルの保存先、範囲 ID、生成時の名前、実行中リースを確認する。排他ハンドルでボリュームとファイル ID を照合し、そのハンドルで削除を予約する。記録のないもの、実体が変わったものは残す。検証側も部分文字列だけで文書や完成品を残骸に数えない。
- **03　元動画**　Windows で読み取り共有に限定したハンドルを開き、そこから実体と指紋を照合して、保存の全クリップ確定まで保持する。単独検証と強検証も計画ごとに元動画を保持し、実体や指紋が異なるときは不合格とする。削除前の再確認は従来どおり別途実施する。
- **06・07・09〜11　保存計画**　CLI は全件成功した場合だけ完了計画を発行し、フォルダー内に複数の計画がある場合は個別指定を求める。保存記録のキーを実行前に予約し、既存記録や並行実行と衝突したときは新しい計画 ID を使う。読み込み時に計画 ID、パケット区間、PTS と合計容量を検査する。
- **08　片付けと保存**　ごみ箱移動・完全削除はワーカーを起動する前に同じ録画の処理を予約し、保存側も共通のロック内で予約を確認する。失敗や中断でも予約を解除する。
- **12〜15　学習の並行処理**　実際に特徴量を取得できた録画を記録して再学習の要否を判断し、終了処理が次の学習状態を消さないようにした。抽出失敗時にキャッシュから外すのは同じタスクだけ。抽出器がパニックした後も後続の録画を処理できる。
- **16　学習履歴**　映像の 1 tick の秒数を任意項目 `SecondsPerTick` として保存する。特徴量がなくてもアプリが保存時に確定した時間基準を使い、特徴抽出後には未設定分を補う。旧記録で情報がない場合のみ従来の 1/15360 換算を使う。
- **検証時の修正**　`MpvIpcClient::drop` の `CancelIoEx` が読み取りスレッドの `ReadFile` 発行前に走ると `read_thread.join()` でデッドロックする競合を、手動リセットの `StopEvent` と `WaitForMultipleObjects` による同時待機（終了時は `CancelIoEx` 後に `GetOverlappedResult` で取消完了を待機）で解消した。`settings_and_sessions` の破損セッション試験は一時パスが Windows の MAX_PATH を超えないようサブディレクトリ名を短縮した。
- **検証結果**　`tools/rust-check.ps1`（`cargo build --workspace --all-targets` 警告 0、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`deslop-please`、`cargo test --workspace`）がすべて合格。

## 2027-01-01　Claude Opus 5.6 監査指摘（H-1〜H-2・M-1〜M-6・改善提案）への対応

- **H-1　MCP の上書き保護**　`synthesize_bgm` の出力を `.wav` に限定し、`overwrite=true` でも既存ファイルが RIFF/WAVE ヘッダーを持つ WAV のみ上書き許可・原子置換に変更。`render_export` の入力衝突検査に `edit.audio_tracks[].path` を追加。`copy_artifacts` は同ディレクトリの一時ファイル経由で原子コピーし、source と destination の同一パスを拒否。
- **H-2　mpv IPC 書き込み取消の完了待機**　`write_with_timeout` の `CancelIoEx` 後に `WaitForSingleObject` が期限内に終わらなかった場合、`GetOverlappedResult(..., TRUE)` で完了を待ってからスタック上の `OVERLAPPED`/バッファを解放するように修正。
- **M-1　ワーカー panic 保護**　保存・ごみ箱移動・元に戻す・完全削除の各ワーカースレッドを `catch_unwind` で保護し、panic 時も予約解放・失敗終端化・UI 通知を確実に実施。
- **M-2　ごみ箱移動の途中中断リカバリ**　改名前に元パスと実体 ID を `app/recycle-pending/{id}.json` へ記録し、起動時に `recover_interrupted` で実体照合のうえ元の名前へ自動復元する（回帰テスト追加）。
- **M-3　強検証の中止と解放待ち**　`StrongVerificationService::cancel` を追加し、ごみ箱移動・再保存時に同一録画の待機・実行中強検証を中止して元動画ハンドルの解放を待つ。`verify_one` の終了検知直後に `rx.try_recv()` で最終通知を取りこぼさないように修正。
- **M-4　削除リトライの効率化とエラー分類**　`SourceRemovalService::remove_source` で重い出力 SHA-256 計算より先に元動画を開いて実体照合し、Win32 エラー 32/33 のみ `in-use` として返すように変更。
- **M-5　モデル更新時の提案控え保持と再計算**　現在画面に表示中の録画の提案と学習控えはモデル更新時も維持し、計算中に世代が進んだ提案は最新世代で 1 回再計算する。
- **M-6　mpv 再接続の ABA 対策**　壊れた接続の識別を `Arc::as_ptr` の整数比較から `Weak::ptr_eq` へ変更。
- **その他改善**　保存ワーカーの `export_gate` による直列化、元動画 SHA-256 計算のキャンセル対応（`compute_sha256_cancellable`）、`native_mux` の負の `media_time` 丸め往復一致許可、`export/process.rs` のバイト長上限と lossy 行読み取り、CLI 強検証エラー時の結果 JSON 出力、未使用 `.cliptrim-active-*.lock` の掃除（起動時・lease 検査時）、設定保存の世代管理による終了直前の保存漏れ防止、`with_media` のロック外 `file_key` 実行を反映。

## 2027-01-01　モデル学習の重点監査・改善および学習除外スイッチの追加

- **OOF 層 A スタッキング（H-1）**　`trainer::build_matrices` で全録画に当てた `PositionPrior` ではなくグループ単位の out-of-fold `PositionPrior` 対数オッズを層 B の入力列に使うよう修正し、学習時のターゲットリークを解消した。
- **GBDT の OOF 最適木数・ノード切り詰め・境界一致（H-2・L-1）**　`BoostedTrees` の LOO-CV で木本数ごとの out-of-fold 対数損失を集計して最適本数を決定し、本学習へ引き継ぐ。早期打ち切り時に未使用ノード配列も同時に `truncate` する。学習中の `TreeBuilder::evaluate` も `standardized_threshold` 比較に統一した。
- **チャンピオン比較・録画時刻・層 A 改善（M-1〜M-3）**　`compare_on_unseen_recordings` は未見録画が 5 本以上のときのみ適用し、1〜4 本の逐次追加時は同一分割の LOO-CV で比較する。`TrainingInput::from` は `header.captured_at` を優先。`PositionPrior` に半減期 30 本の新しさ減衰と隣接 ±2 帯のガウスカーネル平滑化（KDE）を導入した。
- **ロジスティック回帰の L-BFGS 化（M-4）**　`LogisticModel::train_flat` を対角ヘッセ近似から決定的な L-BFGS（履歴 m=8 + バックトラッキング行探索）へ刷新し、99 次元相関特徴での収束精度を高めた。
- **マルチトラック音声文脈・単一区間救済 DP**　`features::build` の音声文脈窓を有効な全音声トラックの最大順位で統合（1 トラック時は従来と同一）。`decoder::decode_ranges` で Viterbi 後処理が空になった場合、累積和 DP で条件を満たす最良の単一区間を救済する。
- **保存前の学習除外スイッチ**　ガラス画面の確認パネル（`clear.rs`）の保存ボタン横に「学習: ON / OFF」トグルを追加。`Model::exclude_from_learning`（録画切替で自動リセット）と `ExportRequest::exclude_from_learning` を通じて、オフにした保存は学習例へ記録せず既存例があれば除外する（SHA 未確定の保存前に動作）。
- **上部一覧ボタンのテキストずれ修正**　`look_top` の左右対称化と、`list-panel` を閉じているボタンの実測 `Bounds` 基準で展開する修正を反映。

## 2027-01-02　アプリアイコンの追加

- **絵**　録画の帯の末尾だけを黄色いトリム枠で残す図。色は `theme.rs` の `trim` / `trim_fg`。正本は `tools/make-icon.py`（要 Pillow）で、`crates/cliptrim-app/resources/` の ico（16〜256）と png を生成する。16〜32 px は線の太さをサイズごとに決めて描く。
- **埋め込み**　`crates/cliptrim-app/build.rs` が `embed-resource` で exe に入れる。GPUI の `load_icon` が番号 1 のアイコンをウィンドウに使うため、番号は 1 から変えない。
