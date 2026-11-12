using ClipTrim.Core;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 保存が全成功したときだけ学習記録を残すデコレーター（docs/auto-cut-learning-plan.md §3）。
/// </summary>
/// <remarks>
/// <para>
/// <b>保存の成否・戻り値・例外の意味を変えない</b>（不変条件 I5）。内側の結果はそのまま返し、
/// 学習の失敗はログへ流すだけで握り潰さない（保存は既に成功している）。
/// </para>
/// <para>
/// 記録するかどうかの判断は <see cref="ExportRunResult.AllSucceeded"/> だけ。1 件でも失敗した
/// 保存は「残すと決めた範囲」が確定していないため、正解ラベルにしない（計画書 §4.3）。
/// </para>
/// <para>
/// 保存の成否を判定する唯一の経路を変えないよう、このクラスは保存計画を組み立てない・変更もしない。
/// </para>
/// </remarks>
public sealed class LearningExportService : IExportService
{
    private readonly IExportService _inner;
    private readonly ILearningRecorder? _recorder;

    /// <param name="inner">実際の保存（検証まで含む既存の経路）。</param>
    /// <param name="recorder">学習記録。null なら記録しない（機能ごと無効）。</param>
    public LearningExportService(IExportService inner, ILearningRecorder? recorder)
    {
        _inner = inner ?? throw new ArgumentNullException(nameof(inner));
        _recorder = recorder;
    }

    /// <summary>失敗の理由を残す先。null なら何もしない。</summary>
    public Action<string>? Log { get; init; }

    public async Task<ExportRunResult> RunAsync(ExportPlan plan, IProgress<ExportProgress>? progress = null, CancellationToken cancellationToken = default)
    {
        // 内側の例外・戻り値は一切加工しない（保存経路の意味を変えない）。
        var result = await _inner.RunAsync(plan, progress, cancellationToken).ConfigureAwait(false);

        if (_recorder is null || !result.AllSucceeded) return result;

        try
        {
            // 保存は既に成功している。ここで学習の失敗によって結果を変えてはいけない（I5）。
            await _recorder.RecordCommitAsync(plan, result, CancellationToken.None).ConfigureAwait(false);
        }
        catch (Exception exception)
        {
            // 実装側も投げない約束だが、デコレーターの境界でもう一度守る。
            Log?.Invoke($"learning: record commit threw: {exception.GetType().Name}: {exception.Message}");
        }

        return result;
    }
}
