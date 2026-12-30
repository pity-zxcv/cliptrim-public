# カット位置の学習・提案・自動化 実装レポート（実装担当 LLM 向け）

作成日: 2026-11-12 / 対象コミット: `5274db8` / 対象: ClipTrim（WinUI 3 / C# / .NET 10 / x64）

この文書だけで実装に着手できるように書いている。行番号は対象コミット時点の目安で、ずれていたらシンボル名で探すこと。
しきい値・既定値は「提案」と明記したものは実データで調整してよい。「不変条件」は変更不可。

> **進捗（2026-11-22）: 実素材で提案 0 件の原因を解消。**
> 原因は信号系特徴の録画間の水準差（生の比・率がモデル側 z = 52〜274 / 文脈列で z ≈ -20 に
> なり確率が全域 0）。`FeatureBuilder` で全信号を録画内正規化（z）し、文脈の窓は録画内順位へ
> 変更。`FeatureSchemaVersion` 1 → 2（旧モデルは無効化、fail-open）。併せて復号の w_keep が
> 意図と逆向き（残す側に掛かっていた）のを「捨てる」側へ修正。
> 修正後、合成学習モデルは実素材に提案を出す（層 B-2 の合成 CV 再現率 0.963 を維持）。
> 実素材 20 例（`learn import` + 音声ピーク規則ラベル）で `learn eval`: 再現率 0.222 /
> 適合率 0.184 / 境界誤差中央値 4 セグメント（代理ラベルとの一致度。実保存ラベルの
> 精度ではない）。M6 は「境界の正解が曖昧な代理ラベルでは改善を証明できない」ため見送り。
> 詳細は [implementation-notes.md](implementation-notes.md) §0r。
>
> **進捗（2026-11-13）: M0〜M4 完了。M5（連続確認のキュー）と M6（任意）は未着手。**
> §8 の合成データの目標（CV クリップ再現率 ≥ 0.9）を満たした。実測 **再現率 0.915 / 適合率 0.962 /
> 境界誤差の中央値 0.00**（録画 30 本・seed 777・120 秒）。録画 60 本では 0.920 / 0.974 / 0.00。
> 到達までに「IRLS の発散」「合成データの信号窓が正解より狭い」「復号の最短長が実クリップを捨てる」
> の 3 つを直した。回帰は `tests/ClipTrim.Core.Tests/DecoderMinimumLengthTests.cs` で固定。
> **未着手の残り**: 実素材での評価（実素材で保存を 8 本以上繰り返して学習例を貯め、
> `cliptrim learn eval` で測る。合成データのモデルを実素材に当てると提案 0 件になる）、M5、M6。
> CLI は `learn status / import / eval / suggest` が揃った（§8 の CLI 行）。
> 詳細と実測は [implementation-notes.md](implementation-notes.md) §0k。
>
> **進捗（2026-11-12）: M0 完了。M1 以降はこの行の下。**
> M0 で入ったもの: Core の保存ゲート（§6.1）、`ClipRangeSnapshot` の任意項目、A3・A5・A6 の修正、
> `ClipTrimPaths.LearningDirectory`（§4.1 の4ディレクトリ）、画面側の未確認ゲート（`UiRules.PendingReviewReason`）。
> 確定した公開 API: `ClipListEditor.AddSuggestedClip(startPts, endPtsExclusive, suggestionId)` / `SetReview` /
> `PendingReviewCount`、`ExportableClipSelector` は未確認を除外、`ISourceRemovalService.RemoveSourceAsync` は receipts を取らない。
> 詳細と実測は [implementation-notes.md](implementation-notes.md) §0j。
> **M0 の時点では学習データは1件も貯まらない**（記録は M1）。

---

## 0. 実装担当への指示（最初に読む）

1. 先に `README.md` → `docs/design.md` → `docs/technical-spec.md` → `docs/ui-spec.md` を読む。既存の契約（無劣化・検証・削除ゲート）が正本。
2. ビルド・テスト・計測は README の手順（リポジトリ内 `.dotnet/` の SDK、`tools\measure.ps1`、`tools\lint-grid.ps1`、UiHarness）に従う。
3. マイルストーン（§9）を **M0 → M5 の順**に、1 つずつ「ビルド 0 警告・全テスト成功・UiHarness 成功」を確認してからコミットする。
4. 新機能のロジックを `MainViewModel`（3,423 行）へ直接足さない。既存の `EditingSessionCoordinator` / `ThumbnailCoordinator` / `OutputPlaybackCoordinator` と同じ「担当クラスへ切り出し、VM は薄い委譲」の形にする。
5. 仕様を変えたら `docs/ui-spec.md` と `docs/technical-spec.md` も同じコミットで更新する（現状すでにずれがある。§2 の A9）。
6. 判断に迷う点は §10「ユーザー確認が必要な判断」の既定案で進め、コミットメッセージに既定案を採ったと書く。

### 不変条件（破ったら不合格）

| # | 不変条件 |
| --- | --- |
| I1 | 再エンコードしない。保存経路（`ExportPlanBuilder` → `FfmpegExportService` → `OutputVerifier`）と検証を弱めない。 |
| I2 | 提案は、ユーザーが **そのクリップのプレビュー再生を最後まで流し、承認操作をした後** でなければ保存対象にならない。UI のボタン制御だけでなく Core（`ExportableClipSelector`）でも止める。 |
| I3 | 保存の開始と元動画の削除は、どの自動化レベルでも必ず人の明示操作。自動保存・自動削除の経路を作らない。 |
| I4 | 元動画の削除前に「捨てる部分の確認」（§6.4）を通す。既存の強検証・receipt 照合のゲートはそのまま残す。 |
| I5 | 学習・提案の失敗（例外・破損・タイムアウト）で、開く・編集・保存を止めない（学習は fail-open）。削除ゲートは従来どおり fail-closed。 |
| I6 | 学習データとモデルは端末内のみ。ネットワークへ送らない。 |
| I7 | 学習データを `cache/` に置かない（`CacheManager` が容量上限で古いものから消す）。専用の `learning/` に置く。 |

---

## 1. 目的と結論

**目的**: ユーザーが数回〜数十回クリップを切る様子から切り方を学び、切り取り位置を提案し、十分に当たるようになったら下書きを自動配置する。使うほど精度を上げる。

**このアプリで学習問題が単純になる理由**（現状コードから確認）:

- 切れる位置は安全境界（`PacketIndex.SafeBoundaryPts`、実素材で約 1.04 秒間隔・172 個）だけ。
  したがって「隣り合う安全境界に挟まれた区間（以下 **セグメント**）ごとに、残す/捨てるの 2 値」を当てればよい。
- 保存に成功した `ExportPlan` の `ExportClip.VideoInPts / VideoOutPtsExclusive` が、そのまま誤差ゼロの正解ラベルになる。ラベル付け作業は不要。
- 179 秒の録画 1 本で約 171 セグメントのラベルが取れる。ただし同じ録画内のセグメントは強く相関するので、実質の標本数は「クリップ数」。低容量のモデルと強い事前分布を使う。

**結論（採用する設計）**:

1. **3 層の予測器**。A: 位置の癖（末尾から何秒前〜何秒前を残すか）、B: 信号特徴（音量・映像ビットレート・場面変化）＋小さな教師ありモデル、C: 任意の埋め込み特徴（評価で頭打ちになったときだけ）。
2. **純 C# 実装・依存追加なし**から始める（ロジスティック回帰 → 小さな勾配ブースティング木）。`ClipTrim.Core` は現在パッケージ依存ゼロなので維持する。
3. **「学習できた」を数値で判定**する。録画単位の交差検証（leave-one-recording-out）の成績で自動化レベルを上げ下げする。
4. **プレビュー確認を構造で強制**する。提案由来クリップは `ReviewState=Pending` を持ち、Pending が 1 件でもあれば Core が保存計画を拒否する。
5. **継続学習**は保存成功のたびに全データで再学習（データが小さいので数百 ms〜数秒）。新モデルは旧モデルより悪くなければ採用、悪ければ据え置き。

**正直な見込み**: 3〜5 本の時点で信頼できるのは A（位置の癖）だけ。B が効き始めるのは 10〜15 本前後から、という見立てだが保証ではない。
切る理由が音量や動きに現れない場合（会話の内容など）は B でも頭打ちになる。その判定は §5.6 の評価で出るので、数値を見てから C に進む。

---

## 2. 全体監査（現状コードの所見）

既存レビュー（`docs/code-review-2026-11-11.md`、`docs/improvements.md`）で保存・検証・IPC は手厚く固められている。以下は今回新たに確認した点と、新機能の前提になる点。

### 維持すべき良い点

- 保存計画は Core の `ExportPlanBuilder` だけが作り、UI は範囲を渡すだけ。提案のゲートを Core に置けば迂回されない。
- 削除は `VerifiedSourceRemovalService` が receipt を保存領域から読み直し、強検証済みでなければ拒否する。UI が渡す receipt を信用していない。
- 「全完成クリップが保存済み」でなければ削除できない（`MainViewModel.CanRequestDelete`、`_savedClipKeys`）。
- 担当クラスの切り出しパターンと UiHarness（40 件）があり、UI ロジックをヘッドレスで検証できる。

### 所見一覧

| # | 重要度 | 所見（根拠） | 対応（マイルストーン） |
| --- | --- | --- | --- |
| A1 | 高 | **切り方の履歴が残らない。** セッションは録画 1 本につき 1 ファイルで上書きされ、元動画の削除時に `Session.ForgetAsync` で消える（`MainViewModel.ConfirmDeleteAsync`）。`OutputReceipt` には範囲（PTS）が無い。学習に使える記録が現状どこにも蓄積されていない。 | 専用の学習記録を追加（M1）。**元動画を消す前に特徴量を保存**する。 |
| A2 | 高 | **`MainViewModel` 3,423 行 / `MainView.xaml.cs` 1,332 行。** レビュー後 3,350 行まで減らしたが再び増えている。保存・強検証・削除の状態（`_currentPlan` / `_exportRun` / `_strongVerification`）が VM 直下に 1 組しか無く、保存中は別の録画を開けない（`OpenAsync` が拒否）。 | 新機能は担当クラスへ（M3）。保存キュー化の前に `ExportCoordinator` を切り出す（M5）。 |
| A3 | 中 | **本番 VM に偽の receipt 生成が残っている。** `MainViewModel.BuildReceipts` が `"FAKEVOL"` / `"FAKEFILE"` / `'c'×64` の receipt を作って `ISourceRemovalService` に渡す。Desktop では `VerifiedSourceRemovalService` が無視して読み直し、内側の `SourceRemovalService` も実体照合で落とすので現状は安全。ただし安全性がホスト側の配線に依存している。 | **M0 で対応済み**: `RemoveSourceAsync` から receipts 引数を外し、実体照合の実装（`SourceRemovalService`）はインターフェースを実装しない形にした。`BuildReceipts` は Fake 側へ移した。 |
| A4 | 中 | **音声解析が 1 トラック・ピークのみ。** `FfmpegWaveformService` は `-map` 指定なしで 8 kHz モノラルのピークだけを返す。OBS でゲーム音とマイクを別トラックにしている録画では片方しか見ない。学習の特徴量としては不足。 | 音声特徴抽出を新設（M1）。波形表示は既存のまま。 |
| A5 | 中 | **設定保存だけ原子的でない。** `AppSettingsStore.SaveAsync` は `File.WriteAllText` → `File.Move(overwrite)` で、例外を全部握り潰す。他の保存は `AtomicJsonFile`。自動化レベルなどを設定に持たせると重要度が上がる。 | `AtomicJsonFile` に統一し、失敗をログへ（M0）。 |
| A6 | 中 | **自動保存が UI スレッドで同期ディスク flush。** `SessionStore.SaveAsync` は同期の `SaveNow`（`Flush(flushToDisk: true)`＋置換 retry の `Thread.Sleep`）を呼んで `Task.CompletedTask` を返す。`EditingSessionCoordinator.SaveAsync` は UI スレッドから呼ぶため、編集のたびに UI スレッドがディスク待ちになる。 | 終了時の `FlushNow` 以外は `Task.Run` へ（M0）。学習記録の書き込みは最初から UI スレッド外。 |
| A7 | 中 | **リポジトリが OneDrive 同期フォルダー内。** `.dotnet`（781 MB）、`out`（1.1 GB、154 MB の MP4 が 2 本）、`bin/obj`（約 960 MB）が同期対象になる。ビルド中のファイルロック・置換失敗・同期負荷の原因になりうる。 | リポジトリを OneDrive 外（例 `C:\dev\ClipTrim`）へ移すことを推奨（ユーザー作業。§10）。 |
| A8 | 低 | **実素材テストは環境変数が無いと「成功」として早期 return。** `CLIPTRIM_MEDIA_TESTS=1` が無い実行では、検証していないのに成功数に入る。CI も無い。 | 新規テストは Skip を明示する形に。既存分は余力があれば移行。 |
| A9 | 低 | **文書のずれ。** ui-spec §2「初版はネイティブのタイトルバーを使う」⇔ 実装は自前キャプション。implementation-notes §10-5「帯の実画像は未実装」⇔ 実装済み。ui-spec のタイムライン高さ 172 ⇔ XAML は 144。 | UI を変える M3 で ui-spec を v3 に更新。 |
| A10 | 低 | 既知の残件（improvements §8.5 / §9.2 の #15〜21）は今回の機能に影響しない。 | 対応不要。 |

---

## 3. アーキテクチャ

```text
ClipTrim.Core/Learning/        純ロジック（IO なし・依存なし）
  SegmentGrid.cs               安全境界 → セグメント列
  BaseSignals.cs               録画 1 本分の基礎信号（保存形式と 1:1）
  FeatureBuilder.cs            基礎信号 → 学習用特徴ベクトル（FeatureSetVersion 管理）
  Models/PositionPrior.cs      層 A
  Models/LogisticModel.cs      層 B-1
  Models/BoostedTrees.cs       層 B-2
  RangeDecoder.cs              セグメント確率 → 範囲（Viterbi＋後処理）
  Evaluation.cs                録画単位 CV・指標
  AutomationPolicy.cs          レベルの昇格・降格
  Trainer.cs                   学習一式（決定的。乱数は固定 seed）
ClipTrim.Core/Abstractions/LearningAbstractions.cs   インターフェースと DTO
ClipTrim.Media/Analysis/
  FfmpegAudioFeatureExtractor.cs   ffmpeg で PCM 化 → C# でフレーム特徴
  ThumbnailDescriptorExtractor.cs  既存サムネイル（BGRA）→ 16×9 グレー記述子
  BaseSignalExtractor.cs           索引＋音声＋サムネイルをまとめる
ClipTrim.Storage/Learning/
  LearningPaths（ClipTrimPaths に LearningDirectory を追加）
  LearningExampleStore.cs / FeatureStore.cs / ModelStore.cs   すべて AtomicJsonFile 経由
ClipTrim.Desktop/Services/
  LearningExportService.cs     IExportService のデコレーター。保存成功時に記録する
  ClipSuggestionService.cs     IClipSuggestionService の実装（抽出 → 推論 → 復号）
ClipTrim.WinUI/ViewModels/Suggestions/
  SuggestionCoordinator.cs     提案の取得・世代管理・採用/却下
  ReviewCoordinator.cs         プレビュー再生の完了検知と承認
  DiscardReviewCoordinator.cs  捨てる部分の確認
ClipTrim.WinUI/Services/Fake*.cs   UiHarness 用の Fake を追加
ClipTrim.Cli                   `cliptrim learn status|import|eval|suggest`
```

配線は `AppHost.CreateView` に集約する。`UiServices` には **任意（null 可）** のメンバーとして足す（null なら機能ごと無効。既存の `ThumbnailBatch` / `Settings` と同じ流儀）。

```csharp
// ClipTrim.Core/Abstractions/LearningAbstractions.cs（案）
public enum AutomationLevel { Collecting = 0, Suggest = 1, Draft = 2, Queue = 3 }

public sealed record SuggestedRange(
    Guid SuggestionId, long StartPts, long EndPts,   // 必ず安全境界上
    double Confidence, IReadOnlyList<string> Reasons);

public sealed record SuggestionSet(
    SourceIdentity Source, string ModelId, AutomationLevel Level,
    IReadOnlyList<SuggestedRange> Ranges,
    IReadOnlyList<float> SegmentScores,              // セグメントごとの残す確率
    DateTimeOffset CreatedAt);

public interface IClipSuggestionService
{
    /// 索引完成後に呼ぶ。学習不足・失敗時は null（例外を外へ出さない）。
    Task<SuggestionSet?> SuggestAsync(string path, PacketIndex index, CancellationToken ct = default);
}

public interface ILearningRecorder
{
    /// 保存が全成功したときに呼ぶ。提案との差分もここで計算して残す。
    Task RecordCommitAsync(ExportPlan plan, ExportRunResult run, CancellationToken ct = default);
    /// 元動画の削除直前に呼ぶ。特徴量の書き込み完了を最大 10 秒待つ（超えたら記録を features-missing にして続行）。
    Task EnsureFeaturesPersistedAsync(SourceIdentity source, CancellationToken ct = default);
}

public interface ILearningStatusProvider
{
    LearningStatus Current { get; }
    event EventHandler<LearningStatus>? Changed;
    Task ForgetAllAsync(CancellationToken ct = default);
    Task RollbackModelAsync(CancellationToken ct = default);
}
```

**記録のフック位置**: `AppHost` の `LoggingExportService(FfmpegExportService…)` をさらに `LearningExportService` で包み、`run.AllSucceeded` のときだけ `RecordCommitAsync` を呼ぶ。
`ExportPlan.Source.Sha256`（保存前に確定済み）をキーにできるので、VM を触らずに正解ラベルが取れる。
`EnsureFeaturesPersistedAsync` は `VerifiedSourceRemovalService` の先頭で呼ぶ（I5 に従い、失敗しても削除は止めない）。

---

## 4. データ収集（M1）

### 4.1 保存場所

```text
%LOCALAPPDATA%\ClipTrim\learning\
  examples\{sourceSha256}.json          1 録画 1 ファイル（ラベル・提案との差分）
  features\{sourceSha256}.json + .f32   基礎信号（メタ JSON＋float32 リトルエンディアンの生配列）
  pending\{volumeSerial}-{fileId}.*     開いた直後の仮置き（SHA 確定前）。保存成功時に features へ移す
  models\model-{yyyyMMddHHmmss}.json    学習済みモデル（係数・木・標準化・復号パラメーター・評価値）
  models\active.json                    現在使うモデルの ID と自動化レベル
```

- 同時起動に備え、共有の索引ファイルは作らない（一覧はディレクトリ列挙）。`active.json` は原子置換。
- 64bit 整数は既存規約どおり JSON 文字列。各ファイルに `schemaVersion`。読めないファイルは消さずに 1 件だけ無視（`SessionStore.TryReadState` と同じ方針）。
- 容量の目安は 1 録画 0.3 MB 前後。上限は提案 500 件（古い順に間引き）。

### 4.2 基礎信号（`FeatureSchemaVersion = 1`）

**元動画は削除されるので、後から特徴を作り直せるように「加工前に近い信号」を残す。** 窓平均などの派生は保存せず学習時に計算する。

| 系列 | 単位 | 内容 | 取得元 |
| --- | --- | --- | --- |
| 境界 | 録画 | 安全境界 PTS 列、映像終端 PTS、time_base、総時間 | `PacketIndex` |
| 映像パケット統計 | セグメント | 合計バイト、キーフレームのバイト、最大フレームバイト、フレーム数、秒数 | `PacketIndex.Video`（追加コスト 0） |
| 音声パケット統計 | セグメント×トラック | 合計バイト | `PacketIndex.AudioTracks` |
| 音声フレーム特徴 | 50 ms×トラック（最大 4） | RMS(dB)、ピーク、ゼロ交差率、対数帯域エネルギー 6 本、スペクトルフラックス | 新設 `FfmpegAudioFeatureExtractor` |
| 画像記述子 | 安全境界 | 16×9 グレー（144 バイト）＋平均 RGB | 既存 `IThumbnailBatchService` の結果を縮小 |
| メタ | 録画 | ファイル名、フォルダー、解像度、fps、音声トラック数 | `ProbeResult` |

音声抽出の指定: トラックごとに `-map 0:a:{n} -ac 1 -ar 16000 -f s16le -`（引数は `ArgumentList`、優先度は `BelowNormal`、既存 `ProcessRunner` を使う）。
窓 1024・ホップ 800 サンプル、ハン窓、FFT は自前の radix-2。帯域の区切りは 150 / 400 / 1000 / 2500 / 6000 Hz。
音声なしの録画は全ゼロ＋`hasAudio=false`。

画像記述子は帯サムネイルと同じ要求幅を使ってディスクキャッシュを共有する（`ThumbnailCoordinator` の帯の幅定数を確認して合わせる）。
境界が 600 個を超える長尺は等間隔に間引く（コストが境界数に比例するため）。音声と映像統計が先に揃えば提案を出し、画像記述子は後から足す。

### 4.3 学習例（`examples/*.json`）

```json
{
  "schemaVersion": 1,
  "source": { "sha256": "…", "size": "2378388311", "fileName": "Replay 2026-11-07 15-13-25.mp4", "directory": "D:\\obs" },
  "profileKey": "D:\\obs|Replay *",
  "featureSchemaVersion": 1,
  "keptRanges": [ { "startPts": "144000", "endPts": "320000" } ],
  "commits": [
    {
      "planId": "…", "committedAt": "2026-11-12T12:00:00+09:00",
      "suggestion": {
        "modelId": "model-20261112115000", "level": "Suggest",
        "ranges": [ { "suggestionId": "…", "startPts": "128000", "endPts": "320000", "confidence": 0.81 } ]
      },
      "outcomes": [
        { "suggestionId": "…", "result": "edited", "startShiftSegments": 1, "endShiftSegments": 0 }
      ],
      "manualAdded": 0
    }
  ],
  "excludedFromTraining": false
}
```

- `keptRanges` は、その元動画で **保存に成功した範囲の和集合**（後から別のクリップを追加保存した場合に足す。重なりは結合）。
- `outcomes.result` は `accepted`（無修正）/ `edited` / `rejected` / なし。提案と最終範囲の IoU ≥ 0.5 で対応付けて自動計算する。評価ボタンなどの UI は作らない。
- クリップを 1 件も保存しなかった録画は学習例にしない（「全部捨てる」が正解だったのか、後回しなのか区別できないため。§10-5）。

### 4.4 既存データの取り込み（任意・1 回）

`cliptrim learn import`: `sessions/*.json` の範囲のうち、`receipts/*.json` に同じ `RangeId` の検証済み記録があり、元動画がまだ存在するものだけを学習例にする（特徴量は元動画から抽出）。
元動画を消した過去分は復元できない（A1）。

---

## 5. 学習と推論（M2）

### 5.1 特徴量（`FeatureSetVersion = 1`、セグメント 1 行）

- **位置**: 先頭からの秒、末尾までの秒、それぞれの対数、相対位置（0〜1）、録画の総時間。
- **映像**: ビットレート（バイト/秒）、キーフレーム比、最大フレーム比。
- **音声**（トラックごと）: セグメント内の RMS 平均・最大、ピーク、フラックス最大（立ち上がりの鋭さ）、帯域比、無音率。
- **画像**: 前の境界との記述子差分（場面変化）、平均輝度、彩度。
- **文脈**: 上の各信号について、窓 [−10,−5] / [−5,0] / [0,+5] / [+5,+10] 秒の平均と最大、および前後差。「盛り上がりの数秒前から残す」癖はこの未来側の窓で学習される。
- **録画内正規化**: 信号系は録画ごとの中央値と MAD による頑健 z 値、および録画内順位（0〜1）に変換する。録画間の音量差・画質設定差を吸収するため必須。

**使ってはいけない特徴**: 再生位置、希望位置（`Requested*`）、セッションの拡大率など、推論時に存在しないもの。漏洩になる。

### 5.2 層 A: 位置の癖（3 本目から有効）

過去クリップの「末尾から開始までの秒」「末尾から終了までの秒」「長さ」「1 録画あたりの本数」の分布を持つ。
セグメント i の事前確率 = 「末尾からの秒が同じ帯（2 秒刻み、平滑化あり）に入るセグメントが過去に残された割合」。先頭基準も同様に作り、検証成績の良い方を使う。
ユーザーに説明できる形（例:「いつもの位置: 終わりの 35 秒前 〜 5 秒前」）で `Reasons` に入れる。

### 5.3 層 B: 教師ありモデル

- **B-1 ロジスティック回帰**（L2、IRLS または L-BFGS、決定的）。入力は 5.1 の特徴＋層 A の対数オッズ。8 本以上で学習。
- **B-2 勾配ブースティング木**（深さ 3、最大 200 本、学習率 0.05、ヒストグラム分割、早期打ち切り）。20 本以上で学習し、CV 成績が B-1 を上回るときだけ採用。
- 重み: 録画 1 本の合計重み = 1（長い録画が支配しないように）× 新しさの重み（半減期の提案値: 30 本）× クラス重み（残す側を多数派と釣り合わせる）。
- 確率の較正: CV の out-of-fold 予測で Platt スケーリング。
- 外部ライブラリー（ML.NET、ONNX Runtime）は使わない。`ISegmentScorer` で抽象化し、差し替え可能にしておく。導入するなら .NET 10・自己完結 publish での動作と配布サイズを確認してから。

### 5.4 復号（確率列 → 範囲）

1. 2 状態（捨てる/残す）の Viterbi。コスト = −log 尤度 ＋ 切り替え罰則 λ_on / λ_off。「残すべきものを捨てる」側のコストに係数 w_keep（提案値 2.0）を掛け、**取りこぼしより取り過ぎに倒す**。
2. 後処理: 最短長未満（過去クリップ長の 5 パーセンタイル、下限 1 セグメント）を捨てる。隙間が最小隙間以下なら結合。本数は過去最大 +1 まで。
3. 信頼度 = 範囲内の平均確率 ×（両端の確率の落差）。
4. λ・w_keep・しきい値は CV 上でクリップ単位 F2（再現率重視）が最大になる値を格子探索で選び、モデルと一緒に保存。
5. 出力は必ず安全境界上。`CutPlanner` を通して既存の吸着規則と一致させる。

境界の誤差中央値が 1 セグメントを超える場合に限り、開始/終了の境界専用モデル（境界前後の差分特徴）を追加する（M6）。

### 5.5 学習の実行

- 契機: 保存成功の記録後、低優先度のバックグラウンドで全データから再学習（増分学習はしない。データが小さく、決定的で検証しやすい）。
- **採用判定（チャンピオン/チャレンジャー）**: 新モデルの CV「クリップ再現率」が現行モデルを同じ分割で 0.02 以上下回ったら不採用。それ以外は採用。直近 5 モデルを保持し、手動で戻せる。
- 乱数は固定 seed。同じデータなら同じモデルになることをテストで固定する。

### 5.6 評価と「学習できた」の判定

**分割は必ず録画単位**（leave-one-recording-out。同一 SHA の重複は同じ側）。セグメント単位で混ぜると成績が実力より高く出る。

| 指標 | 定義 |
| --- | --- |
| クリップ再現率 | 正解クリップのうち、IoU ≥ 0.5 の提案があった割合。**最重要**（見逃し＝場面を失う危険） |
| クリップ適合率 | 提案のうち、IoU ≥ 0.5 の正解があった割合 |
| 秒の被覆率 | 正解の秒数のうち提案に含まれた割合 |
| 境界誤差 | 対応したクリップの開始・終了のずれ（セグメント数）の中央値 |
| 無修正率 | 提案がそのまま最終結果になった録画の割合（実運用の `outcomes` から。直近 10 本） |

比較対象として「層 A のみ」「前回と同じ末尾オフセットを複写」の 2 つの素朴な基準を必ず同時に計算し、B がこれを上回らない限り B を使わない。

### 5.7 自動化レベル（しきい値は提案値・設定で変更可）

| レベル | 条件（すべて満たす） | 動作 |
| --- | --- | --- |
| 0 収集中 | 学習例 < 5 | 記録のみ。提案は出さない |
| 1 提案 | 例 ≥ 5、CV クリップ再現率 ≥ 0.60 | タイムラインに提案を表示。採用は 1 件ずつ |
| 2 下書き | 例 ≥ 15、再現率 ≥ 0.85、境界誤差中央値 ≤ 1、直近 10 本の却下率 ≤ 0.2 | 開いた時点で提案を未確認クリップとして配置し、確認モードを開始 |
| 3 連続確認 | 例 ≥ 30、直近 10 本の無修正率 ≥ 0.6、直近 10 本の手動追加（見逃し）≤ 1 件 | フォルダー内の未処理録画の提案を先回り計算し、確認 → 保存 → 次へ、を連続で進める |

- **降格**: 直近 10 本の実績が条件を割ったら自動で 1 段下げ、通知帯に理由を 1 行出す（好みの変化・別ゲームへの対処）。
- どのレベルでも I2・I3・I4 は同じ。レベル 3 でも保存と削除は録画ごとに人が押す。
- ユーザーは上限レベルを設定で固定できる（「提案まで」など）。

### 5.8 プロファイル

録画の種類（ゲーム）で切り方が違う可能性があるため、学習例に `profileKey`（既定: フォルダー＋ファイル名の接頭辞パターン）を持たせる。
初版はプロファイルごとに別モデル。例が 5 未満のプロファイルは全体モデルで代用。UI での手動分割・統合は M6。

---

## 6. 安全設計（プレビュー確認の強制）

ユーザーの懸念は「自動化でクリップが消える」こと。危険は 2 種類あり、別々のゲートで防ぐ。

| 危険 | 例 | 防ぐ仕組み |
| --- | --- | --- |
| 提案クリップの切り口が悪い | 見せ場の途中で終わる | §6.2 クリップのプレビュー確認（保存前） |
| 残すべき場面が提案から漏れる | 2 つ目の見せ場を見逃す | §6.4 捨てる部分の確認（元動画の削除前） |

### 6.1 データモデルの変更（Core）

`CutRange` に init プロパティを追加する（位置引数は増やさない。既存の呼び出し・テストはそのまま通る）。

```csharp
public enum ClipOrigin { Manual = 0, Suggested = 1 }
public enum ReviewState { NotRequired = 0, Pending = 1, Approved = 2 }

// CutRange に追加
public ClipOrigin Origin { get; init; } = ClipOrigin.Manual;
public Guid? SuggestionId { get; init; }
public ReviewState Review { get; init; } = ReviewState.NotRequired;
```

- `ClipRangeSnapshot` に同名の任意項目（null 可の文字列）を足す。無い旧ファイルは Manual / NotRequired として読む。`SchemaVersion` は 1 のまま。
- `ClipListEditor`: `AddSuggestedClip(start, end, suggestionId)`（Origin=Suggested, Review=Pending）と `SetReview(id, state)` を追加。
  `SetStartPts` / `SetEndPts` / `MoveStartBoundary` / `MoveEndBoundary` / `SetClipPosition` / `Split` は、Origin=Suggested のクリップを **Pending に戻す**。Undo/Redo は record ごと戻るので追加実装不要。
- `ExportableClipSelector.BlockingIssues`: Pending のクリップに `EditNotificationCode.SuggestionNotReviewed`（新設）を返す。
  これで `MainViewModel.StartExportAsync` の既存分岐（`_blockingExportIssues.Count > 0` で保存しない）と `ExportPlanBuilder` の両方で止まる（I2）。
- `UiRules.ExportDisabledReason`: 「提案クリップ N 件が未確認です（N キーで確認）」。

### 6.2 クリップのプレビュー確認（`ReviewCoordinator`）

- 承認できる条件: そのクリップの **現在の (StartPts, EndPts) に対するプレビュー再生が最後まで流れたこと**。
  タイマーではなく `IPlaybackController.PositionChanged` で「先頭区間の終わり」と「クリップ終端の直前」への到達を検知する。途中でシーク・停止したら未完了。
- プレビューの内容（既定案。§10-1）: 長さ 20 秒以下は全編を等速、それより長いクリップは「先頭 3 秒 → 中間を 4 倍速 → 末尾 3 秒」。既存の `PlayBoundaryCheckAsync`（先頭 2 秒＋末尾 2 秒）を拡張して作る。**（2026-12-03 改訂: Rust 版では全編を等速で流す。早送りはしない。ui-spec v4 §3.3 を正とする）**
- 完了前は「承認」ボタンとキーを無効にし、理由を出す（「最後まで再生すると承認できます」）。
- 承認で `Review=Approved`。境界を動かしたら Pending に戻り、再プレビューが必要。
- 却下はクリップ削除（既存の Delete）。提案由来なら学習記録に `rejected` が残る。

### 6.3 提案の位置づけ

- レベル 1: 提案は `ClipSet` の外（`SuggestionCoordinator` が保持）。「採用」で `AddSuggestedClip` → Pending。
- レベル 2・3: 開いた時点で全提案を `AddSuggestedClip` する（＝未確認クリップとして見える）。保存は全件 Approved になるまで不可。
- セッション復元で既にクリップがある録画には自動配置しない（提案の表示だけ）。

### 6.4 捨てる部分の確認（`DiscardReviewCoordinator`、削除確認パネル内）

既存の削除確認（ui-spec §7「選んでいない場面は失われます」）を、文言だけでなく中身を見せる形にする。**提案由来かどうかに関係なく常に適用**する（手動でも同じ危険があり、コストが小さい）。

1. **見逃し候補**: 保存範囲の外で、スコアが高い順に最大 5 区間（提案値: 確率 ≥ 0.2 の連続区間）。各候補にサムネイル・時刻・「再生」（元動画のその位置を再生）・「残さない」。モデルが無い時期は音量上位の区間で代用。
2. **一覧**: 捨てる区間のサムネイルを時刻順に並べた帯（既存のサムネイルキャッシュを利用）。クリックでその位置へシーク。
3. 「元動画を完全削除」は、見逃し候補のすべてに「再生」か「残さない」を押した後にだけ有効（候補 0 件なら一覧の表示だけで有効）。`CanConfirmDelete` の条件に `discardReviewDone` を足す。
4. 候補を再生して「やはり残す」場合は「編集に戻る」。追加保存すれば `keptRanges` に足され、モデルには見逃しとして学習される。

### 6.5 そのほかの歯止め

- 提案の計算中・失敗時は何も配置しない（空の提案を「場面なし」と誤解させない。「提案なし」と「計算できなかった」を表示で区別）。
- 元動画が録画中（`IsWriting`）のファイルは先回り解析の対象外。
- 学習データの全消去、モデルを 1 つ戻す、この録画を学習から除外、を学習パネルに置く。

---

## 7. UI / UX の変更

デザイン規則（README「見た目」、`docs/unslop-audit.md`）は維持する: 4px グリッド、アクセント色は 3 か所のみ、色だけに頼らない、動画を覆うモーダルを使わない。
**提案の表現に新しいアクセント色を足さない。** 破線の輪郭・斜線の面・「提案」ラベルで区別する。

### 7.1 タイムライン

- **スコア帯**（高さ 8 DIP、サムネイル帯とクリップレーンの間）: セグメントごとの残す確率を濃淡で表示。提案の根拠と見逃しかけた場所が見える。
- **提案バー**: クリップレーンに重ねる（保存される範囲を 1 つのレーンで読めるように）。未採用=破線の輪郭のみ、未確認=斜線＋「提案 ?」、確認済み=通常のクリップ表示＋小さな「提案」印。
- 実装は `TimelineSnapshot` → `TimelineScene.Build` に要素種別を足し、`MainView.xaml.cs` の `CreateSceneElement` / `ApplySceneItem` で描く。差分更新（`TimelineScene.Compare`）を壊さない。

### 7.2 右パネル

- クリップカード（`ClipCard`）に状態バッジ「提案・未確認」「提案・確認済み」。
- **確認モード**: 「提案 2 / 3 を確認中」、プレビューの進み具合、［承認］［もう一度再生］［却下］、境界の ◀▶（既存）。全件終わると保存ボタンへフォーカスを移す。
- 削除確認に §6.4 を追加。

### 7.3 学習の状態（ヘッダーのチップ → 右パネルのページ）

- チップ例: 「学習 12 本・提案」「学習 3/5 本・収集中」。
- ページ: 現在のレベルと次のレベルまでの条件、直近 10 本の実績を平易な文で（「そのまま使えた 6 本／境界のずれ 中央値 1 つ／見逃し 1 場面」）、上限レベルの選択、モデルを戻す、学習データを消去、この録画を除外。
- 設定ウィザードや初回ダイアログは出さない。収集は既定でオン、提案の表示はレベル 1 到達時に通知帯で 1 回だけ案内する。

### 7.4 キーボード（追加は 2 つだけ）

| キー | 操作 |
| --- | --- |
| N | 次の未確認クリップを対象にしてプレビュー再生を始める（提案が未採用なら採用してから） |
| A | 対象の提案クリップを承認（プレビュー完了後のみ有効） |

却下は既存の Delete。`UiCommand` / `ShortcutTable` / `HelpShortcuts` と UiHarness の `TestShortcuts` / `TestHelpShortcuts`（キー表の網羅を検査している）を同時に更新する。

### 7.5 録画キュー（M5・大規模変更）

現在は「◀ 前の録画 / 次の録画 ▶」だけで、フォルダー内の進み具合が見えない。連続処理のために左側へ折り畳み可能な一覧（幅 240 DIP、1120 DIP 未満では非表示）を足す。

- 各行: ファイル名、長さ、状態（未処理 / 提案 n 件 / 確認中 / 保存済み / 削除済み）。
- レベル 3 では未処理の録画の索引・特徴・提案を低優先度で先回り計算する（同時 1 本、編集中の操作を優先）。
- **バックグラウンド保存**: 承認 → 保存を押したら次の録画へ移れるようにする。前提として VM 直下の保存・強検証・削除状態を「録画ごとのジョブ」に切り出す（`ExportCoordinator`）。現在の `OpenAsync` の「保存中は開けない」制限をここで外す。保存は従来どおり直列。

### 7.6 学習と無関係に効く改善（優先度順）

1. **「末尾から N 秒を残す」ワンアクション**: リプレイバッファー録画の典型操作。学習前でも使え、層 A の初期値にもなる。
2. **J / K / L と速度の切り替えキー**: 探す時間が作業の大半。現在速度は選択ボックスのみ。
3. 波形の複数トラック表示（A4 と同時に）。
4. 保存後に強検証の完了を待たず次の録画へ進んだ場合の、削除待ち一覧（キューの「保存済み・削除待ち」）。

---

## 8. テスト計画

| 対象 | 内容 |
| --- | --- |
| Core 単体 | 特徴量の形と録画内正規化、FFT の既知信号、ロジスティック回帰が線形分離データで収束、木が XOR 型を学習、Viterbi の最短長・結合・本数上限、評価指標の手計算一致、学習の決定性（同じ入力 → 同じモデル JSON） |
| 合成データ | 生成器を tests に置く: 「音の急増＋ビットレート上昇」を埋め、その 8 秒前〜4 秒後（安全境界に吸着）を正解にした録画 30 本 → CV クリップ再現率 ≥ 0.9、レベル 2 に昇格 |
| 陰性対照 | 正解をランダムに振った 30 本 → レベル 1 に昇格しない（漏洩と過学習の検出） |
| 漏洩 | 同一 SHA を学習側と評価側に分けない。禁止特徴が入力に無いこと |
| Core 安全 | Pending が 1 件でもあれば `BlockingIssues` が非空、`ExportPlanBuilder` に渡らない。境界変更で Pending に戻る。Undo で状態が戻る |
| Storage | 学習例・特徴・モデルの往復、破損ファイルの無視、同時書き込み、旧セッション JSON（Origin なし）の読み込み |
| Media | 音声抽出: 無音・正弦波・複数トラック・音声なし（実素材は `CLIPTRIM_MEDIA_TESTS=1`、未設定は Skip を明示） |
| UiHarness | 提案の表示/採用/却下、プレビュー未完了で承認不可、シークで未完了に戻る、全承認で保存可、捨てる部分の確認が済むまで削除不可、提案サービス null・例外でも編集と保存ができる（I5）、録画切替で古い提案を破棄（世代番号） |
| CLI | `cliptrim learn eval` が基準 2 種と各モデルの指標を表で出す。`cliptrim learn suggest <動画>` が範囲を JSON で出す |
| 実測 | `tools\measure.ps1` に「開く → 提案表示」の時間を追加。目標の提案値: 179 秒の録画で 3 秒以内、編集操作を止めない |

---

## 9. マイルストーン

| # | 内容 | 完了条件 |
| --- | --- | --- |
| M0 準備 | A3（偽 receipt の除去）、A5（設定の原子化）、A6（自動保存を UI スレッド外へ）。`ClipTrimPaths.LearningDirectory`。`CutRange` / `ClipRangeSnapshot` の項目追加と Core の保存ゲート | **完了（2026-11-12）**。既存テスト全成功。新規: 保存ゲートと旧セッション互換。実測は implementation-notes §0j |
| M1 収集 | 基礎信号の抽出、学習例・特徴の保存、`LearningExportService`、削除前の `EnsureFeaturesPersistedAsync`、`cliptrim learn status / import` | 実素材で保存 → `examples` と `features` ができる。UI の変化は無し（先に出荷してデータを貯め始める） |
| M2 学習 | 特徴量、層 A・B、復号、評価、採用判定、レベル判定、`cliptrim learn eval / suggest` | 合成データと陰性対照のテスト成功。CLI で指標が出る |
| M3 提案と確認 | `SuggestionCoordinator`、`ReviewCoordinator`、タイムライン表示、確認モード、N / A キー、捨てる部分の確認、ui-spec v3 | UiHarness の安全系テスト成功。実アプリで 提案 → プレビュー → 承認 → 保存 → 捨てる部分の確認 → 削除 が通る |
| M4 継続学習 | 保存後の自動再学習、モデルの世代管理と巻き戻し、昇格・降格、学習パネル | 連続 20 本の模擬運用で昇格・降格が期待どおり。学習失敗時も保存できる |
| M5 キュー | 録画キュー、先回り計算、`ExportCoordinator` 切り出しとバックグラウンド保存 | 保存中に次の録画を編集できる。保存は直列のまま。既存の削除ゲート試験が全成功 |
| M6 任意 | 境界専用モデル、プロファイル UI、埋め込み特徴（層 C） | M2 の評価で必要と出た場合のみ |

M1 は UI に影響せず危険も無いので最優先で入れる。**学習データは後から取り戻せない**（元動画が消えるため）。

---

## 10. ユーザー確認が必要な判断（既定案つき）

| # | 判断 | 既定案 | 代案 |
| --- | --- | --- | --- |
| 1 | プレビュー確認の深さ | 全編等速（2026-12-03 に採用。それまでは「20 秒以下は全編、長いものは先頭 3 秒＋中間 4 倍速＋末尾 3 秒」） | 先頭・末尾 2 秒のみ（速いが中間を見ない） |
| 2 | 自動化の上限 | レベル 3 まで自動昇格 | 「提案まで」に固定 |
| 3 | 元動画の保留 | なし（現行どおり確認後に完全削除） | 同じドライブの保留フォルダーへ移して N 日後に削除。容量がすぐ空かない代わりに取り返しが利く |
| 4 | プロファイル分け | フォルダー＋ファイル名パターンで自動 | 全録画で 1 モデル |
| 5 | クリップ 0 件で閉じた録画 | 学習に使わない | 「残す場面なし」ボタンを足して明示されたものだけ負例にする |
| 6 | リポジトリの場所（A7） | OneDrive の外へ移す | 現状維持 |

---

## 11. リスクと対策

| リスク | 対策 |
| --- | --- |
| 少数データでの過学習 | 低容量モデル、録画単位 CV、素朴な基準との比較、陰性対照テスト |
| 好みやゲームの変化 | 新しさの重み、直近 10 本での降格、プロファイル分離 |
| 見逃しによる場面の消失 | 復号を取り過ぎ側に倒す、捨てる部分の確認、削除は常に手動 |
| 提案に慣れて確認が形だけになる | プレビュー完了まで承認不可、見逃し候補は 1 件ずつ操作が必要 |
| 解析が編集を遅くする | 低優先度プロセス、世代番号でキャンセル、画像記述子は後回し・長尺は間引き |
| 学習データの破損 | 1 録画 1 ファイル、原子置換、読めないものは 1 件だけ無視、モデルの巻き戻し |
| VM のさらなる肥大 | 担当クラスへの切り出しを必須にし、M5 で保存系を分離 |

---

## 12. 触る主なファイル（早見表）

| 目的 | ファイル / シンボル |
| --- | --- |
| クリップの項目追加 | `src/ClipTrim.Core/Editing/CutRange.cs`、`ClipRangeSnapshot.cs`、`ClipListEditor.cs` |
| 保存ゲート | `src/ClipTrim.Core/Planning/ExportableClipSelector.cs`、`src/ClipTrim.WinUI/Rules/UiRules.cs` |
| 安全境界・パケット | `src/ClipTrim.Core/PacketIndex.cs`、`Packets.cs`、`Planning/SafeBoundarySet.cs`、`Planning/CutPlanner.cs` |
| 音声・サムネイル | `src/ClipTrim.Media/Imaging/FfmpegWaveformService.cs`（参考実装）、`FfmpegThumbnailService.cs`、`Internal/ProcessRunner.cs` |
| 保存領域 | `src/ClipTrim.Storage/ClipTrimPaths.cs`、`AtomicJsonFile.cs`、`AppSettingsStore.cs`、`SessionStore.cs` |
| 配線 | `src/ClipTrim.Desktop/Hosting/AppHost.cs`、`Services/LoggingExportService.cs`、`Services/VerifiedSourceRemovalService.cs` |
| UI サービス | `src/ClipTrim.WinUI/Services/UiServices.cs`、`Fake*.cs` |
| VM | `src/ClipTrim.WinUI/ViewModels/MainViewModel.cs`（`BuildIndexAsync` 完了後に提案を要求、`StartExportAsync`、`ConfirmDeleteAsync`。M0 で `BuildReceipts` は削除し、`PendingReviewCount` を足した） |
| タイムライン | `src/ClipTrim.WinUI/Timeline/TimelineModel.cs`、`TimelineScene.cs`、`Views/MainView.xaml(.cs)` |
| キー | `src/ClipTrim.WinUI/Input/UiCommand.cs`、`ShortcutTable.cs`、`ViewModels/HelpShortcuts.cs` |
| ヘッドレス検証 | `src/ClipTrim.WinUI/UiHarness/Program.cs`、`src/ClipTrim.Cli/CliCommands.cs` |
