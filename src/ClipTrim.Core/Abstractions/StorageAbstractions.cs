namespace ClipTrim.Core.Abstractions;

public enum ExportStage
{
    Preparing = 0,
    Writing = 1,
    Verifying = 2,
    Committing = 3,
    Completed = 4,
    Failed = 5,
    Cancelled = 6,
}

public sealed record ExportClipProgress(int Ordinal, int Total, ExportStage Stage, string OutputFileName, double? Fraction = null);

public sealed record ExportProgress(ExportStage Stage, ExportClipProgress? Clip, string? Message)
{
    public static ExportProgress Preparing(string? message = null) => new(ExportStage.Preparing, null, message);
}

public sealed record ExportClipResult(
    Guid RangeId,
    string OutputPath,
    bool Succeeded,
    long Size,
    VerificationReport? Verification,
    string? ErrorCode,
    string? ErrorMessage)
{
    /// <summary>
    /// 音声の直前 access unit（AAC priming）を物理保存できたか。
    /// "used"（保持した）/ "fallback-single-input"（保持できないため単一入力へ戻した）/ "not-requested"（要求なし）。
    /// 保存経路の選択は検証で裏付けられるが、記録として残す（technical-spec §7-2）。
    /// </summary>
    public string? AudioPrimingMode { get; init; }

    /// <summary>
    /// 実際に保存・標準検証したクリップ定義。音声primingのフォールバック時だけ元計画と異なる。
    /// 強検証はこの定義を使う。
    /// </summary>
    public ExportClip? EffectiveClip { get; init; }
}

public sealed record ExportRunResult(
    string PlanId,
    IReadOnlyList<ExportClipResult> Clips,
    bool Cancelled,
    DateTimeOffset CompletedAt)
{
    public IReadOnlyList<ExportClipResult> Succeeded => Clips.Where(c => c.Succeeded).ToList();

    public IReadOnlyList<ExportClipResult> Failed => Clips.Where(c => !c.Succeeded).ToList();

    public bool AllSucceeded => Clips.Count > 0 && Clips.All(c => c.Succeeded);
}

/// <summary>保存。範囲・revision・出力先を固定した計画を受け取り、1クリップずつ直列に処理する（technical-spec §8）。</summary>
public interface IExportService
{
    Task<ExportRunResult> RunAsync(ExportPlan plan, IProgress<ExportProgress>? progress = null, CancellationToken cancellationToken = default);
}

public sealed record StorageStatus(string Directory, long FreeBytes, long RequiredBytes, bool CanWrite, string? Problem)
{
    public bool HasEnoughSpace => FreeBytes >= RequiredBytes;

    public bool IsUsable => CanWrite && HasEnoughSpace;
}

/// <summary>保存先・空き容量・一時ファイルの管理。</summary>
public interface IStorageService
{
    Task<StorageStatus> InspectAsync(string outputDirectory, long requiredBytes, CancellationToken cancellationToken = default);

    Task EnsureDirectoryAsync(string outputDirectory, CancellationToken cancellationToken = default);

    string GetDefaultOutputDirectory(string sourcePath);

    /// <summary>起動時に前回の未完成出力を案内するための走査（technical-spec §8）。</summary>
    Task<IReadOnlyList<string>> FindResidualPartialFilesAsync(string outputDirectory, CancellationToken cancellationToken = default);
}

/// <summary>編集状態の自動保存・復元（ui-spec §11）。</summary>
public interface ISessionStore
{
    Task SaveAsync(EditingSessionState state, CancellationToken cancellationToken = default);

    /// <summary>
    /// 同期保存。終了時の最終 flush 用（自動保存のデバウンスが終わる前に状態を確実に残す）。
    /// </summary>
    void SaveNow(EditingSessionState state);

    Task<EditingSessionState?> TryLoadAsync(string sourcePath, CancellationToken cancellationToken = default);

    Task<IReadOnlyList<EditingSessionState>> LoadRecentAsync(int max, CancellationToken cancellationToken = default);

    Task ForgetAsync(string sourcePath, CancellationToken cancellationToken = default);
}

public sealed record EditingSessionState(
    string SourcePath,
    SourceIdentity Source,
    IReadOnlyList<Editing.ClipRangeSnapshot> Clips,
    Guid? TargetClipId,
    long PlayheadPts,
    double Zoom,
    DateTimeOffset SavedAt,
    int SchemaVersion = 1);

/// <summary>保存成功後の強検証と、元動画の削除可否の管理（technical-spec §9、ui-spec §7）。</summary>
public interface ISourceDeletionService
{
    /// <summary>
    /// 保存済み出力に対する強検証を低優先度で開始する。
    /// 通知には保存計画IDと検証実行IDを付ける。実行IDを省略した場合は新規発行する。
    /// </summary>
    Task<StrongVerificationState> StartStrongVerificationAsync(ExportRunResult result, ExportPlan plan, CancellationToken cancellationToken = default, Guid? verificationRunId = null);

    StrongVerificationState CurrentState { get; }

    event EventHandler<StrongVerificationState>? StateChanged;
}

public sealed record StrongVerificationState(bool Running, bool Ready, double? Fraction, string? Message, IReadOnlyList<ExportClipResult>? VerifiedClips = null)
{
    /// <summary>この通知を生成した保存計画。別の計画の結果には適用しない。</summary>
    public string? PlanId { get; init; }

    /// <summary>同じ計画の再実行も区別する強検証の実行ID。</summary>
    public Guid VerificationRunId { get; init; }
}

/// <summary>最後の確認操作のあとで、対象と出力の同一性を再確認してから元動画を削除する。</summary>
public interface ISourceRemovalService
{
    /// <summary>
    /// 元動画を削除する。receipt は保存領域から自分で読み直す。
    /// <para>
    /// UI が組み立てた receipt は受け取らない（technical-spec §9、learning-plan §2 A3）。
    /// 引数で receipt を受け取ると、呼び出し側が偽の receipt を渡すだけで検証を素通りできる形になるため、
    /// 「receipt の正本は保存領域（OutputReceiptStore）」を型で表す。検証は弱めない（不変条件 I4）。
    /// </para>
    /// </summary>
    Task<SourceRemovalResult> RemoveSourceAsync(ExportPlan plan, ExportRunResult result, CancellationToken cancellationToken = default);
}

public sealed record SourceRemovalResult(bool Removed, long FreedBytes, string? ErrorCode, string? ErrorMessage);
