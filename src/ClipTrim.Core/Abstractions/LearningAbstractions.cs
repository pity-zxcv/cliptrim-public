using ClipTrim.Core.Editing;
using ClipTrim.Core.Planning;

namespace ClipTrim.Core.Abstractions;

/// <summary>
/// 自動化レベル（docs/auto-cut-learning-plan.md §5.7）。学習例の件数と評価成績で昇降格する。
/// どのレベルでも保存の開始と元動画の削除は人の明示操作（不変条件 I3）。
/// </summary>
public enum AutomationLevel
{
    /// <summary>0 収集中。記録のみで提案は出さない。</summary>
    Collecting = 0,

    /// <summary>1 提案。タイムラインに提案を表示し、採用は1件ずつ。</summary>
    Suggest = 1,

    /// <summary>2 下書き。開いた時点で提案を未確認クリップとして配置し、確認モードを開始する。</summary>
    Draft = 2,

    /// <summary>3 連続確認。未処理の録画の提案を先回り計算し、確認 → 保存 → 次へを連続で進める。</summary>
    Queue = 3,
}

/// <summary>
/// 提案された1つの範囲。端点は必ず安全境界の上にある（docs/auto-cut-learning-plan.md §5.4）。
/// </summary>
/// <param name="SuggestionId">提案ID。<see cref="CutRange.SuggestionId"/> と保存記録の対応付けに使う。</param>
/// <param name="StartPts">開始 PTS（映像 time_base）。</param>
/// <param name="EndPts">終了 PTS（映像 time_base、排他）。</param>
/// <param name="Confidence">信頼度（範囲内の平均確率と両端の落差から求める）。</param>
/// <param name="Reasons">提案の理由（「いつもの位置: 終わりの 35 秒前 〜 5 秒前」など、人に説明できる文）。</param>
public sealed record SuggestedRange(
    Guid SuggestionId,
    long StartPts,
    long EndPts,
    double Confidence,
    IReadOnlyList<string> Reasons);

/// <summary>録画1本分の提案一式（docs/auto-cut-learning-plan.md §3）。</summary>
/// <param name="Source">対象の元動画。</param>
/// <param name="ModelId">提案を作ったモデルのID。モデル無し（層Aのみ）なら空文字。</param>
/// <param name="Level">提案を出したときの自動化レベル。</param>
/// <param name="Ranges">提案する保存範囲。</param>
/// <param name="SegmentScores">安全境界間セグメントごとの「残す」確率（スコア帯の表示と学習記録に使う）。</param>
/// <param name="CreatedAt">提案の作成時刻。世代管理に使う。</param>
public sealed record SuggestionSet(
    SourceIdentity Source,
    string ModelId,
    AutomationLevel Level,
    IReadOnlyList<SuggestedRange> Ranges,
    IReadOnlyList<float> SegmentScores,
    DateTimeOffset CreatedAt);

/// <summary>
/// 提案の取得（docs/auto-cut-learning-plan.md §3・§5.4）。索引の完成後に呼ぶ。
/// </summary>
/// <remarks>
/// 学習不足・失敗・タイムアウトでは例外を外へ出さず null を返す（不変条件 I5: 学習は fail-open）。
/// 「提案なし」と「計算できなかった」は呼び出し側が区別して表示する（§6.5）。
/// </remarks>
public interface IClipSuggestionService
{
    Task<SuggestionSet?> SuggestAsync(string path, PacketIndex index, CancellationToken cancellationToken = default);
}

/// <summary>
/// 提案サービスの任意の能力: 録画を開いた直後に、基礎信号の抽出を先回りで始める（ウォームアップ）。
/// </summary>
/// <remarks>
/// 収集中（モデルが無い最初の数本）は提案を求めないが、保存・削除に備えて抽出だけは済ませておきたい。
/// 呼び出し側は <c>service is ILearningWarmUp</c> で確認して呼ぶ（実装が無ければ何もしない）。
/// 実装は待たずにすぐ戻り、失敗しても例外を出さない（不変条件 I5）。
/// </remarks>
public interface ILearningWarmUp
{
    /// <summary>索引の完成した録画の基礎信号を、バックグラウンドで 1 回だけ抽出し始める。</summary>
    void WarmUp(PacketIndex index);
}

/// <summary>
/// 保存結果と保存前の提案を学習記録として残す（docs/auto-cut-learning-plan.md §3・§4.3）。
/// </summary>
public interface ILearningRecorder
{
    /// <summary>
    /// 画面へ出した提案一式を控える（保存時に提案との差分を計算するため）。
    /// 提案が無い・取り下げたときは null を渡す。録画の識別は SHA-256 ではなく
    /// ファイルの実体（パス・サイズ・更新時刻）で行う — 提案の時点では SHA-256 が未確定のことがある。
    /// </summary>
    void NoteSuggestion(SourceIdentity source, SuggestionSet? suggestion);

    /// <summary>
    /// この録画を学習の記録対象から外す・戻す。対象外の間は保存しても学習例にしない
    /// （無関係な編集が学習に混ざるのを防ぐ）。録画の実体（パス・サイズ・更新時刻）で記憶し、
    /// 再起動しても残る。既存の学習例があれば対象フラグ（<c>ExcludedFromTraining</c>）も合わせる。
    /// </summary>
    void SetTrainingExcluded(SourceIdentity source, bool excluded);

    /// <summary>この録画が学習の記録対象外か。</summary>
    bool IsTrainingExcluded(SourceIdentity source);

    /// <summary>
    /// 保存が全成功したときに呼ぶ。提案との差分（採用・修正・却下）もここで計算して残す。
    /// 失敗しても保存は止めない（I5）。<see cref="SetTrainingExcluded"/> で対象外の録画は記録しない。
    /// </summary>
    Task RecordCommitAsync(ExportPlan plan, ExportRunResult run, CancellationToken cancellationToken = default);

    /// <summary>
    /// 元動画の削除直前に呼ぶ。特徴量の書き込み完了を最大10秒待ち、超えたら記録を features-missing にして続行する。
    /// 元動画を消すと特徴を作り直せないため、削除より先に確定させる（§4.2）。
    /// </summary>
    Task EnsureFeaturesPersistedAsync(SourceIdentity source, CancellationToken cancellationToken = default);
}

/// <summary>
/// 学習の現在の状態（ヘッダーのチップと学習パネルの表示に使う。docs/auto-cut-learning-plan.md §7.3）。
/// </summary>
/// <param name="Level">現在の自動化レベル。</param>
/// <param name="ExampleCount">学習例（録画）の数。</param>
/// <param name="RequiredExampleCount">次のレベルに必要な学習例の数。</param>
/// <param name="ModelId">現在使っているモデルのID。無ければ null。</param>
/// <param name="LastEvaluatedAt">最後に評価した時刻。無ければ null。</param>
/// <param name="Summary">人に読ませる1行の要約（「学習 12 本・提案」など）。</param>
public sealed record LearningStatus(
    AutomationLevel Level,
    int ExampleCount,
    int RequiredExampleCount,
    string? ModelId,
    DateTimeOffset? LastEvaluatedAt,
    string Summary);

/// <summary>
/// 学習の状態提供・全消去・モデルの巻き戻し（docs/auto-cut-learning-plan.md §3・§6.5・§7.3）。
/// </summary>
/// <remarks>
/// 学習データとモデルは端末内のみ（不変条件 I6）。全消去は学習専用の <c>learning/</c> だけを対象にし、
/// 編集状態や保存結果の記録には触らない（不変条件 I7）。
/// </remarks>
public interface ILearningStatusProvider
{
    LearningStatus Current { get; }

    event EventHandler<LearningStatus>? Changed;

    /// <summary>学習データとモデルをすべて消す（明示操作。UI の学習パネルから呼ぶ）。</summary>
    Task ForgetAllAsync(CancellationToken cancellationToken = default);

    /// <summary>直前のモデルへ戻す（採用判定で負けたチャレンジャーではなく、1つ前の現行モデル）。</summary>
    Task RollbackModelAsync(CancellationToken cancellationToken = default);
}
