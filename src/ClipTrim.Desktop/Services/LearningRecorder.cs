using System.Collections.Concurrent;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Learning;
using ClipTrim.Media.Analysis;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;

namespace ClipTrim.Desktop.Services;

/// <summary>
/// 保存結果を学習記録として残す（<see cref="ILearningRecorder"/> の実装。
/// docs/auto-cut-learning-plan.md §3・§4.3）。
/// </summary>
/// <remarks>
/// <para>
/// <b>学習の失敗で保存を止めない</b>（不変条件 I5）。<see cref="RecordCommitAsync"/> は例外を投げず、
/// 失敗はログへ流すだけにする。呼び出し側（<see cref="LearningExportService"/>）は保存の戻り値をそのまま返す。
/// </para>
/// <para>
/// 保存に成功した <see cref="ExportPlan"/> の <c>VideoInPts / VideoOutPtsExclusive</c> が
/// そのまま誤差ゼロの正解ラベルになる（計画書 §1）。ラベル付けの作業は要らない。
/// </para>
/// <para>
/// 特徴量の抽出は ffmpeg の起動を伴うのでバックグラウンドで行い、<b>ラベル（学習例）は先に書く</b>。
/// 元動画は後から削除されるので、抽出手順を待たせてラベルまで失うことを避ける。
/// </para>
/// <para>
/// 学習データは <see cref="ClipTrimPaths.LearningDirectory"/> の下だけに書く（不変条件 I7）。
/// <c>cache/</c> には一切書かない。
/// </para>
/// </remarks>
public sealed class LearningRecorder : ILearningRecorder
{
    /// <summary>削除前の待ち時間の上限（計画書 §3・§4.2 の「最大 10 秒」）。</summary>
    public static readonly TimeSpan FeaturePersistTimeout = TimeSpan.FromSeconds(10);

    private readonly ClipTrimPaths _paths;
    private readonly LearningExampleStore _examples;
    private readonly FeatureStore _features;
    /// <summary>基礎信号の抽出（提案サービスと共有。開いた直後のウォームアップ結果をここで再利用する）。</summary>
    private readonly LearningSignalCache _signalCache;

    /// <summary>索引の作り方。null なら特徴量の抽出をしない（ラベルの記録だけ行う）。</summary>
    private readonly Func<string, CancellationToken, Task<PacketIndex?>>? _indexFactory;

    /// <summary>録画の SHA-256 → 走っている抽出処理。削除前の待ち合わせに使う。</summary>
    private readonly ConcurrentDictionary<string, Task> _pending = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>
    /// 録画の実体キー（パス・サイズ・更新時刻）→ 直近に画面へ出した提案一式（提案との差分の計算に使う）。
    /// 提案の時点では SHA-256 が未確定のことがあるため、SHA-256 は鍵に使わない
    /// （<see cref="LearningSignalCache.KeyOf"/> と同じ基準）。
    /// </summary>
    private readonly ConcurrentDictionary<string, SuggestionSet> _suggestions = new(StringComparer.Ordinal);

    /// <param name="paths">保存領域。</param>
    /// <param name="signals">基礎信号の抽出。null なら既定。</param>
    /// <param name="indexFactory">索引の作り方（保存済みのディスクキャッシュを使う実装を渡す）。</param>
    /// <param name="signalCache">
    /// 基礎信号の抽出キャッシュ。提案サービスと同じものを渡すと、開いた直後に始めた抽出を保存時に再利用する
    /// （二重抽出の防止）。指定時は <paramref name="signals"/> は使わない。
    /// </param>
    public LearningRecorder(
        ClipTrimPaths paths,
        BaseSignalExtractor? signals = null,
        Func<string, CancellationToken, Task<PacketIndex?>>? indexFactory = null,
        LearningSignalCache? signalCache = null)
    {
        _paths = paths ?? throw new ArgumentNullException(nameof(paths));
        _examples = new LearningExampleStore(_paths);
        _features = new FeatureStore(_paths);
        _signalCache = signalCache ?? new LearningSignalCache(signals ?? new BaseSignalExtractor());
        _indexFactory = indexFactory;
    }

    /// <summary>ログの出力先（失敗の理由を残す）。null なら何もしない。</summary>
    public Action<string>? Log { get; init; }

    /// <summary>
    /// 学習例が増えたので再学習してほしい、という通知（計画書 §5.5）。
    /// 保存のスレッドで学習を走らせないため、購読側（<see cref="LearningTrainer"/>）が
    /// バックグラウンドで処理する。購読者がいなければ何もしない（学習は fail-open）。
    /// </summary>
    public event EventHandler? RetrainRequested;

    public LearningExampleStore Examples => _examples;

    public FeatureStore Features => _features;

    /// <summary>
    /// 画面へ出した提案一式を控える（提案との差分を保存時に計算するため）。
    /// 提案が無い（学習不足・失敗）ときは null を渡すと、次の保存は「提案なし」として記録される。
    /// </summary>
    public void NoteSuggestion(SourceIdentity source, SuggestionSet? suggestion)
    {
        if (source is null) return;
        var key = LearningSignalCache.KeyOf(source);
        if (suggestion is null)
        {
            _suggestions.TryRemove(key, out _);
            return;
        }

        _suggestions[key] = suggestion;
    }

    /// <summary>この録画の提案を控えているか（テスト・診断用）。</summary>
    public bool HasPendingSuggestion(SourceIdentity source) =>
        source is not null && _suggestions.ContainsKey(LearningSignalCache.KeyOf(source));

    /// <summary>
    /// この録画を学習の記録対象から外す・戻す（ui-spec の学習除外ボタン）。
    /// 実体キーで learning/exclusions.json へ残し、<see cref="RecordCommitAsync"/> がそれを見て記録を止める。
    /// 既存の学習例があれば対象フラグも合わせる（学習パネルの「学習から除外/戻す」と同じ扱い）。
    /// 失敗しても編集・保存を止めない（I5）。
    /// </summary>
    public void SetTrainingExcluded(SourceIdentity source, bool excluded)
    {
        if (source is null) return;
        try
        {
            _examples.SetSourceExcluded(LearningSignalCache.KeyOf(source), excluded);
            if (LearningExampleStore.IsUsableKey(source.Sha256))
            {
                _examples.Update(source.Sha256, current =>
                    current is null || current.ExcludedFromTraining == excluded
                        ? current
                        : current with { ExcludedFromTraining = excluded });
            }
            Write($"learning: 記録対象{(excluded ? "外" : "内")}: {source.CanonicalPath}");
        }
        catch (Exception exception)
        {
            WriteException("set training excluded failed", exception);
        }
    }

    /// <summary>この録画が学習の記録対象外か。</summary>
    public bool IsTrainingExcluded(SourceIdentity source)
    {
        if (source is null) return false;
        try
        {
            return _examples.IsSourceExcluded(LearningSignalCache.KeyOf(source));
        }
        catch (Exception)
        {
            // 読めなくても「対象内」に倒す（除外の失敗で編集を止めない。I5）。
            return false;
        }
    }

    /// <summary>
    /// 保存が全成功したときに呼ぶ。保存範囲を学習例へ足し、提案との差分を残す。
    /// 失敗しても例外を投げない（I5）。
    /// </summary>
    public async Task RecordCommitAsync(ExportPlan plan, ExportRunResult run, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(plan);
        ArgumentNullException.ThrowIfNull(run);

        if (!run.AllSucceeded)
        {
            // 1 件でも失敗したら「保存できた範囲」を確定できない。学習例にしない（計画書 §4.3）。
            return;
        }

        if (!LearningExampleStore.IsUsableKey(plan.Source.Sha256))
        {
            Write("record commit: 元動画の SHA-256 が未確定のため学習例を作りません");
            return;
        }

        if (IsTrainingExcluded(plan.Source))
        {
            Write("record commit: 学習の記録対象外のため学習例を作りません");
            return;
        }

        try
        {
            cancellationToken.ThrowIfCancellationRequested();
            var ranges = KeptRangesOf(plan);
            if (ranges.Count == 0) return;

            _suggestions.TryRemove(LearningSignalCache.KeyOf(plan.Source), out var suggestion);
            var commit = BuildCommit(plan, ranges, suggestion);
            RecordExample(plan, ranges, commit);
            Write($"record commit: plan={plan.PlanId} ranges={ranges.Count} suggestion={suggestion is not null}");

            // 特徴量と端点ずれの埋め直しはバックグラウンドで作る（保存の戻りを待たせない）。
            _ = ScheduleFeatureExtraction(plan.Source);

            // 学習の再実行もバックグラウンド（計画書 §5.5）。保存のたびに全データで
            // やり直すので、増分学習はしない。学習の失敗で保存は止めない（I5）。
            RetrainRequested?.Invoke(this, EventArgs.Empty);
        }
        catch (OperationCanceledException)
        {
            // 終了要求。記録は次回に回す（保存は既に成功している）。
        }
        catch (Exception exception)
        {
            WriteException("record commit failed", exception);
        }

        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>
    /// 元動画の削除直前に呼ぶ。特徴量の書き込み完了を最大 10 秒待ち、
    /// 間に合わなければ特徴なしのまま削除を続けさせる（I5: 学習は fail-open）。
    /// </summary>
    public async Task EnsureFeaturesPersistedAsync(SourceIdentity source, CancellationToken cancellationToken = default)
    {
        if (source is null || !LearningExampleStore.IsUsableKey(source.Sha256)) return;
        // 記録対象外の録画には特徴を残す必要がない（削除の前に待たせない）。
        if (IsTrainingExcluded(source)) return;

        if (!_pending.TryGetValue(source.Sha256, out var pending))
        {
            // まだ抽出を始めていない（保存前の削除など）。この場で 1 回だけ作る。
            pending = ScheduleFeatureExtraction(source);
            if (pending is null) return;
        }

        try
        {
            using var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
            timeout.CancelAfter(FeaturePersistTimeout);
            await pending.WaitAsync(timeout.Token).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested)
        {
            // 10 秒で終わらなかった。学習例は残っているので、特徴なしとして削除を続ける。
            Write($"features missing (timeout {FeaturePersistTimeout.TotalSeconds:0}s): {source.Sha256[..16]}…");
        }
        catch (Exception exception)
        {
            WriteException("features persist failed", exception);
        }
    }

    /// <summary>待っている抽出処理を取り消さずに待つ（テスト・診断用）。</summary>
    public Task? GetPendingFeatureTask(string sourceSha256) =>
        _pending.TryGetValue(sourceSha256, out var task) ? task : null;

    /// <summary>その録画の学習例が学習に使える状態か。</summary>
    public bool IsTrainable(string sourceSha256)
    {
        var example = _examples.TryLoad(sourceSha256);
        return example is not null && example.IsTrainable && _features.Exists(sourceSha256);
    }

    // ---- 内部 ----

    private static IReadOnlyList<LearningRange> KeptRangesOf(ExportPlan plan)
    {
        var ranges = new List<LearningRange>(plan.Clips.Count);
        foreach (var clip in plan.Clips)
        {
            if (clip.VideoOutPtsExclusive <= clip.VideoInPts) continue;
            ranges.Add(new LearningRange(clip.VideoInPts, clip.VideoOutPtsExclusive));
        }

        return ranges;
    }

    /// <summary>提案と最終範囲を IoU ≥ 0.5 で対応付ける（計画書 §4.3）。</summary>
    private static LearningCommit BuildCommit(
        ExportPlan plan,
        IReadOnlyList<LearningRange> ranges,
        SuggestionSet? suggestion)
    {
        var outcomes = new List<LearningOutcome>();
        var matched = new bool[ranges.Count];
        if (suggestion is not null)
        {
            foreach (var proposed in suggestion.Ranges)
            {
                var target = new LearningRange(proposed.StartPts, proposed.EndPts);
                var best = -1;
                var bestIou = 0.0;
                for (var i = 0; i < ranges.Count; i++)
                {
                    if (matched[i]) continue;
                    var iou = LearningRange.IoU(target, ranges[i]);
                    if (iou > bestIou)
                    {
                        bestIou = iou;
                        best = i;
                    }
                }

                if (best < 0 || bestIou < LearningCommit.MatchIoU)
                {
                    outcomes.Add(new LearningOutcome(proposed.SuggestionId, LearningOutcomeResult.Rejected, 0, 0));
                    continue;
                }

                matched[best] = true;
                var exact = ranges[best].StartPts == target.StartPts && ranges[best].EndPts == target.EndPts;
                outcomes.Add(new LearningOutcome(
                    proposed.SuggestionId,
                    exact ? LearningOutcomeResult.Accepted : LearningOutcomeResult.Edited,
                    0,
                    0));
            }
        }

        var manualAdded = matched.Count(value => !value);
        return new LearningCommit(
            plan.PlanId,
            DateTimeOffset.UtcNow,
            suggestion is null
                ? null
                : new LearningSuggestion(
                    suggestion.ModelId,
                    suggestion.Level.ToString(),
                    suggestion.Ranges.Select(range => new LearningRange(range.StartPts, range.EndPts)).ToList()),
            outcomes,
            manualAdded);
    }

    private void RecordExample(ExportPlan plan, IReadOnlyList<LearningRange> ranges, LearningCommit commit)
    {
        var source = plan.Source;
        var now = DateTimeOffset.UtcNow;
        _examples.Update(
            source.Sha256,
            current =>
            {
                if (current is null)
                {
                    return new LearningExample(
                        source.Sha256,
                        Path.GetFileName(source.CanonicalPath),
                        Path.GetDirectoryName(source.CanonicalPath) ?? string.Empty,
                        LearningProfile.CreateKey(Path.GetDirectoryName(source.CanonicalPath), Path.GetFileName(source.CanonicalPath)),
                        BaseSignals.FeatureSchemaVersion,
                        ranges,
                        new[] { commit },
                        ExcludedFromTraining: false,
                        now,
                        now);
                }

                var merged = current.KeptRanges;
                foreach (var range in ranges) merged = LearningExample.Merge(merged, range);
                var commits = current.Commits.ToList();
                commits.Add(commit);
                return current with
                {
                    KeptRanges = merged,
                    Commits = commits,
                    UpdatedAt = now,
                };
            });
    }

    /// <summary>
    /// バックグラウンドで基礎信号を作って features へ書き、端点ずれを全コミットへ埋め直す。
    /// 同じ録画で二重に走らせない。特徴が既にあれば読み直してずれの埋め直しだけを行う
    /// （2 回目以降の保存にもずれを記録する）。
    /// </summary>
    private Task? ScheduleFeatureExtraction(SourceIdentity source)
    {
        // 索引・ウォームアップ・保存済みの特徴のどれも無いなら何もできない。
        if (_indexFactory is null
            && _signalCache.TryGet(source) is null
            && !_features.Exists(source.Sha256)) return null;

        return _pending.GetOrAdd(source.Sha256, key => Task.Run(async () =>
        {
            try
            {
                // 保存済みの特徴があれば抽出をやり直さない（元動画が消えていてもずれを埋め直せる）。
                BaseSignals? signals = _features.TryLoad(source.Sha256);

                // 開いた直後に始めた抽出があれば、それを待って使う（音声の再デコードをしない）。
                if (signals is null && _signalCache.TryGet(source) is { } warmed)
                {
                    try
                    {
                        signals = await warmed.ConfigureAwait(false);
                    }
                    catch (Exception exception)
                    {
                        WriteException("warm-up の結果を使えないため抽出し直します", exception);
                    }
                }

                if (signals is null)
                {
                    var index = _indexFactory is null
                        ? null
                        : await _indexFactory(source.CanonicalPath, CancellationToken.None).ConfigureAwait(false);
                    if (index is null)
                    {
                        Write("features: 索引を作れなかったため抽出しません: " + Path.GetFileName(source.CanonicalPath));
                        return;
                    }

                    signals = await _signalCache.GetOrStart(index).ConfigureAwait(false);
                }

                if (!_features.Exists(source.Sha256))
                {
                    _features.Save(source.Sha256, signals);
                    Write($"features saved: {source.Sha256[..16]}… segments={signals.SegmentCount} audio={signals.Audio.Count} bytes={_features.GetTotalBytes()}");
                }

                // ずれ（セグメント数）はグリッドが分かった時点で、まだずれを持たない全コミットへ
                // 埋め直す。最初の保存だけでなく 2 回目以降の保存にも効く。
                RefineOutcomeShifts(source.Sha256, signals.Grid);
            }
            catch (Exception exception)
            {
                WriteException("feature extraction failed", exception);
            }
            finally
            {
                _pending.TryRemove(key, out _);
            }
        }, CancellationToken.None));
    }

    /// <summary>
    /// セグメント境界が分かったので、記録済みの保存のずれ（セグメント数）を埋め直す。
    /// 保存時点では境界集合が無いことがあるため、後から追記する（ラベルは既に残っている）。
    /// </summary>
    private void RefineOutcomeShifts(string sourceSha256, SegmentGrid grid)
    {
        try
        {
            _examples.Update(
                sourceSha256,
                current =>
                {
                    if (current is null || current.Commits.Count == 0) return current;

                    var commits = new List<LearningCommit>(current.Commits.Count);
                    foreach (var commit in current.Commits)
                    {
                        if (commit.Suggestion is null || commit.Outcomes.Count == 0)
                        {
                            commits.Add(commit);
                            continue;
                        }

                        // 保存された範囲（keptRanges）のうち、提案に対応したものの端点のずれを数える。
                        // Suggestion.Ranges と Outcomes は BuildCommit で同じ順に並ぶので、
                        // 各 outcome には「自分の提案 range」を使う（以前は常に先頭の提案を見ていた）。
                        var outcomes = new List<LearningOutcome>(commit.Outcomes.Count);
                        for (var i = 0; i < commit.Outcomes.Count; i++)
                        {
                            var outcome = commit.Outcomes[i];
                            if (outcome.Result == LearningOutcomeResult.Rejected
                                || i >= commit.Suggestion.Ranges.Count)
                            {
                                outcomes.Add(outcome);
                                continue;
                            }

                            var proposedRange = commit.Suggestion.Ranges[i];
                            var proposedStart = grid.PointIndex(proposedRange.StartPts);
                            var proposedEnd = grid.PointIndex(proposedRange.EndPts);
                            if (proposedStart < 0 || proposedEnd < 0)
                            {
                                outcomes.Add(outcome);
                                continue;
                            }

                            var proposed = (Range: proposedRange, Start: proposedStart, End: proposedEnd);

                            var finalRange = current.KeptRanges
                                .Select(range => (Range: range, IoU: LearningRange.IoU(range, proposed.Range)))
                                .Where(entry => entry.IoU >= LearningCommit.MatchIoU)
                                .OrderByDescending(entry => entry.IoU)
                                .Select(entry => entry.Range)
                                .FirstOrDefault();
                            if (finalRange is null)
                            {
                                outcomes.Add(outcome);
                                continue;
                            }

                            var finalStart = grid.PointIndex(finalRange.StartPts);
                            var finalEnd = grid.PointIndex(finalRange.EndPts);
                            outcomes.Add(outcome with
                            {
                                StartShiftSegments = finalStart >= 0 ? finalStart - proposed.Start : 0,
                                EndShiftSegments = finalEnd >= 0 ? finalEnd - proposed.End : 0,
                            });
                        }

                        commits.Add(commit with { Outcomes = outcomes });
                    }

                    return current with { Commits = commits };
                });
        }
        catch (Exception exception)
        {
            WriteException("refine outcome shifts failed", exception);
        }
    }

    /// <summary>
    /// ログを 1 行出す。ログの失敗で記録・保存を止めない（<b>学習は fail-open</b>。不変条件 I5）。
    /// </summary>
    private void Write(string message)
    {
        try
        {
            Log?.Invoke("learning: " + message);
        }
        catch (Exception)
        {
            // 記録できなかっただけ。保存の結果には影響させない。
        }
    }

    private void WriteException(string message, Exception exception)
    {
        try
        {
            Log?.Invoke($"learning: {message}: {exception.GetType().Name}: {exception.Message}");
        }
        catch (Exception)
        {
            // 記録できなかっただけ（この経路は保存の成功後に呼ばれる）。
        }
    }
}
