using System.Globalization;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using ClipTrim.Core.Learning;

namespace ClipTrim.Storage.Learning;

/// <summary>
/// 学習例（<c>learning/examples/{sourceSha256}.json</c>）の保存と読み込み
/// （docs/auto-cut-learning-plan.md §4.1・§4.3）。
/// </summary>
/// <remarks>
/// <para>
/// 1 録画 1 ファイル。共有の索引ファイルは作らない（同時起動に耐えるため。一覧はディレクトリ列挙）。
/// 更新は <see cref="AtomicJsonFile"/> 経由の原子置換。64bit 整数は JSON 文字列で保存する（technical-spec §4）。
/// </para>
/// <para>
/// 読めないファイルは消さずに「無いもの」として扱う（<c>SessionStore.TryReadState</c> と同じ方針）。
/// 1 件の破損で学習全体を止めない（I5: 学習は fail-open）。
/// </para>
/// </remarks>
public sealed class LearningExampleStore
{
    private const int CurrentSchemaVersion = LearningExample.SchemaVersion;

    private readonly ClipTrimPaths _paths;
    private readonly object _gate = new();

    public LearningExampleStore(ClipTrimPaths? paths = null)
    {
        _paths = paths ?? ClipTrimPaths.Default;
        Directory.CreateDirectory(_paths.ExamplesDirectory);
    }

    public ClipTrimPaths Paths => _paths;

    /// <summary>学習例のファイルパス。SHA が空（未確定）のときは null。</summary>
    public string? GetPath(string sourceSha256)
    {
        if (!IsUsableKey(sourceSha256)) return null;
        return Path.Combine(_paths.ExamplesDirectory, sourceSha256.ToLowerInvariant() + ".json");
    }

    public LearningExample? TryLoad(string sourceSha256)
    {
        var path = GetPath(sourceSha256);
        if (path is null || !File.Exists(path)) return null;
        lock (_gate)
        {
            return TryReadExample(path);
        }
    }

    /// <summary>すべての学習例。読めないファイルは飛ばす（削除はしない）。</summary>
    public IReadOnlyList<LearningExample> LoadAll()
    {
        var examples = new List<LearningExample>();
        if (!Directory.Exists(_paths.ExamplesDirectory)) return examples;
        lock (_gate)
        {
            foreach (var path in Directory.EnumerateFiles(_paths.ExamplesDirectory, "*.json"))
            {
                var example = TryReadExample(path);
                if (example is not null) examples.Add(example);
            }
        }

        return examples;
    }

    /// <summary>学習例を書く。保存の失敗は呼び出し側へ返す（保存自体は止めない。I5）。</summary>
    public void Save(LearningExample example)
    {
        ArgumentNullException.ThrowIfNull(example);
        var path = GetPath(example.SourceSha256)
            ?? throw new ArgumentException("学習例の SHA-256 が空です", nameof(example));
        lock (_gate)
        {
            AtomicJsonFile.Write(path, ToFile(example));
        }
    }

    /// <summary>
    /// 既存の学習例を読み、更新関数を当てて書き戻す。更新関数が null を返したときは何も書かない。
    /// 読みと書きを同じロックで行い、後から保存した別クリップの記録を失わない。
    /// </summary>
    public LearningExample? Update(string sourceSha256, Func<LearningExample?, LearningExample?> update)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(sourceSha256);
        ArgumentNullException.ThrowIfNull(update);

        var path = GetPath(sourceSha256)
            ?? throw new ArgumentException("学習例の SHA-256 が空です", nameof(sourceSha256));
        lock (_gate)
        {
            var current = File.Exists(path) ? TryReadExample(path) : null;
            var next = update(current);
            if (next is null) return current;

            AtomicJsonFile.Write(path, ToFile(next));
            return next;
        }
    }

    /// <summary>
    /// 学習例をすべて消す（学習パネルの「学習データを消去」）。
    /// この録画の編集状態や保存結果には触らない（I7: 学習専用ディレクトリだけを対象にする）。
    /// 記録対象外の指定も学習データなのでいっしょに消す。
    /// </summary>
    public void ForgetAll()
    {
        lock (_gate)
        {
            if (Directory.Exists(_paths.ExamplesDirectory))
            {
                foreach (var path in Directory.EnumerateFiles(_paths.ExamplesDirectory, "*.json"))
                {
                    try
                    {
                        File.Delete(path);
                    }
                    catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                    {
                        // 消せなくても致命ではない（次回の全消去に回る）。
                    }
                }
            }
            SaveExclusions(new HashSet<string>(StringComparer.OrdinalIgnoreCase));
        }
    }

    /// <summary>
    /// 学習の記録対象外にした録画（<c>learning/exclusions.json</c>）。
    /// キーは録画の実体キー（パス・サイズ・更新時刻。SHA-256 は保存時点で未確定のことがあるため使わない）。
    /// 対象外の間は <c>LearningRecorder.RecordCommitAsync</c> が学習例を作らない。
    /// </summary>
    /// <param name="sourceKey"><c>LearningSignalCache.KeyOf</c> と同じ基準のキー。</param>
    public bool IsSourceExcluded(string sourceKey)
    {
        if (string.IsNullOrEmpty(sourceKey)) return false;
        lock (_gate)
        {
            return LoadExclusions().Contains(sourceKey);
        }
    }

    /// <summary>録画の記録対象外フラグを立てる・戻す（無ければ何もしない）。</summary>
    public void SetSourceExcluded(string sourceKey, bool excluded)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(sourceKey);
        lock (_gate)
        {
            var set = LoadExclusions();
            if (excluded ? set.Add(sourceKey) : set.Remove(sourceKey))
            {
                SaveExclusions(set);
            }
        }
    }

    private string ExclusionsPath => Path.Combine(_paths.LearningDirectory, "exclusions.json");

    private HashSet<string> LoadExclusions()
    {
        var set = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        if (!File.Exists(ExclusionsPath)) return set;
        try
        {
            var file = AtomicJsonFile.Read<ExclusionsFile>(ExclusionsPath);
            foreach (var key in file?.Sources ?? new List<string>())
            {
                if (!string.IsNullOrWhiteSpace(key)) set.Add(key);
            }
        }
        catch (Exception exception) when (exception is IOException or JsonException or UnauthorizedAccessException or FormatException)
        {
            // 読めなくても空として扱う（1 ファイルの破損で除外の記憶を失わないよう次回書き込みで作り直す）。
        }
        return set;
    }

    private void SaveExclusions(HashSet<string> set)
    {
        Directory.CreateDirectory(_paths.LearningDirectory);
        AtomicJsonFile.Write(ExclusionsPath, new ExclusionsFile(1, set.OrderBy(key => key, StringComparer.OrdinalIgnoreCase).ToList()));
    }

    /// <summary>exclusions.json の保存形式。</summary>
    private sealed record ExclusionsFile(int SchemaVersion, List<string>? Sources);

    /// <summary>学習例を消す（学習パネルの「この録画を学習から除外」で使う）。無ければ何もしない。</summary>
    public bool Delete(string sourceSha256)
    {
        var path = GetPath(sourceSha256);
        if (path is null || !File.Exists(path)) return false;
        lock (_gate)
        {
            try
            {
                File.Delete(path);
                return true;
            }
            catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
            {
                return false;
            }
        }
    }

    private static LearningExample? TryReadExample(string path)
    {
        try
        {
            var file = AtomicJsonFile.Read<LearningExampleFile>(path);
            return file is null ? null : ToExample(file);
        }
        catch (Exception exception) when (exception is IOException or JsonException or UnauthorizedAccessException or FormatException)
        {
            // ファイルは残し、学習への採用だけを見送る（破損した 1 件で全体を止めない）。
            return null;
        }
    }

    /// <summary>保存形式。64bit 整数は文字列。読めない値は既定へ倒す（例外にしない）。</summary>
    private static LearningExampleFile ToFile(LearningExample example) => new(
        CurrentSchemaVersion,
        new SourceFile(example.SourceSha256, example.FileName, example.Directory, 0),
        example.ProfileKey,
        example.FeatureSchemaVersion,
        example.KeptRanges.Select(range => new RangeFile(
            range.StartPts.ToString(CultureInfo.InvariantCulture),
            range.EndPts.ToString(CultureInfo.InvariantCulture))).ToList(),
        example.Commits.Select(commit => new CommitFile(
            commit.PlanId,
            commit.CommittedAt.ToString("O", CultureInfo.InvariantCulture),
            commit.Suggestion is null
                ? null
                : new SuggestionFile(
                    commit.Suggestion.ModelId,
                    commit.Suggestion.Level,
                    commit.Suggestion.Ranges.Select(range => new RangeFile(
                        range.StartPts.ToString(CultureInfo.InvariantCulture),
                        range.EndPts.ToString(CultureInfo.InvariantCulture))).ToList()),
            commit.Outcomes.Select(outcome => new OutcomeFile(
                outcome.SuggestionId.ToString("D"),
                outcome.Result.ToString(),
                outcome.StartShiftSegments,
                outcome.EndShiftSegments)).ToList(),
            commit.ManualAdded)).ToList(),
        example.ExcludedFromTraining,
        example.FirstRecordedAt.ToString("O", CultureInfo.InvariantCulture),
        example.UpdatedAt.ToString("O", CultureInfo.InvariantCulture));

    private static LearningExample? ToExample(LearningExampleFile file)
    {
        if (file.SchemaVersion != CurrentSchemaVersion) return null;
        if (file.Source is null || !IsUsableKey(file.Source.Sha256)) return null;

        var kept = new List<LearningRange>();
        foreach (var range in file.KeptRanges ?? new List<RangeFile>())
        {
            if (range is null) continue;
            var start = ParseLong(range.StartPts);
            var end = ParseLong(range.EndPts);
            if (end > start) kept.Add(new LearningRange(start, end));
        }

        var commits = new List<LearningCommit>();
        foreach (var commit in file.Commits ?? new List<CommitFile>())
        {
            if (commit is null) continue;
            var outcomes = new List<LearningOutcome>();
            foreach (var outcome in commit.Outcomes ?? new List<OutcomeFile>())
            {
                if (outcome is null) continue;
                if (!Guid.TryParse(outcome.SuggestionId, out var suggestionId)) continue;
                outcomes.Add(new LearningOutcome(
                    suggestionId,
                    ParseOutcomeResult(outcome.Result),
                    outcome.StartShiftSegments,
                    outcome.EndShiftSegments));
            }

            LearningSuggestion? suggestion = null;
            if (commit.Suggestion is { } suggestionFile)
            {
                var ranges = new List<LearningRange>();
                foreach (var range in suggestionFile.Ranges ?? new List<RangeFile>())
                {
                    if (range is null) continue;
                    var start = ParseLong(range.StartPts);
                    var end = ParseLong(range.EndPts);
                    if (end > start) ranges.Add(new LearningRange(start, end));
                }

                suggestion = new LearningSuggestion(suggestionFile.ModelId ?? string.Empty, suggestionFile.Level ?? string.Empty, ranges);
            }

            commits.Add(new LearningCommit(
                commit.PlanId ?? string.Empty,
                ParseTimestamp(commit.CommittedAt) ?? DateTimeOffset.MinValue,
                suggestion,
                outcomes,
                commit.ManualAdded));
        }

        return new LearningExample(
            file.Source.Sha256!,
            file.Source.FileName ?? string.Empty,
            file.Source.Directory ?? string.Empty,
            file.ProfileKey ?? string.Empty,
            file.FeatureSchemaVersion,
            kept,
            commits,
            file.ExcludedFromTraining,
            ParseTimestamp(file.FirstRecordedAt) ?? DateTimeOffset.MinValue,
            ParseTimestamp(file.UpdatedAt) ?? DateTimeOffset.MinValue);
    }

    private static LearningOutcomeResult ParseOutcomeResult(string? text) =>
        Enum.TryParse<LearningOutcomeResult>(text, ignoreCase: true, out var result) ? result : LearningOutcomeResult.Accepted;

    /// <summary>学習例のキーとして使える SHA-256（16 進 64 文字）。空・短すぎるものは使わない。</summary>
    public static bool IsUsableKey(string? sha256) =>
        !string.IsNullOrWhiteSpace(sha256) && sha256.Length == 64 && sha256.All(Uri.IsHexDigit);

    private static long ParseLong(string? text) =>
        long.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out var value) ? value : 0;

    private static DateTimeOffset? ParseTimestamp(string? text) =>
        DateTimeOffset.TryParse(text, CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind, out var value) ? value : null;

    private sealed record SourceFile(string Sha256, string FileName, string Directory, long Size);

    private sealed record RangeFile(string StartPts, string EndPts);

    private sealed record SuggestionFile(string? ModelId, string? Level, List<RangeFile>? Ranges);

    private sealed record OutcomeFile(string SuggestionId, string? Result, int StartShiftSegments, int EndShiftSegments);

    private sealed record CommitFile(string? PlanId, string? CommittedAt, SuggestionFile? Suggestion, List<OutcomeFile>? Outcomes, int ManualAdded);

    /// <summary>examples/*.json の保存形式（計画書 §4.3 の形）。</summary>
    private sealed record LearningExampleFile(
        int SchemaVersion,
        SourceFile? Source,
        string? ProfileKey,
        int FeatureSchemaVersion,
        List<RangeFile>? KeptRanges,
        List<CommitFile>? Commits,
        bool ExcludedFromTraining,
        string? FirstRecordedAt,
        string? UpdatedAt);
}

/// <summary>プロファイル（録画の種類）の判定。既定は「フォルダー＋ファイル名の接頭辞」（計画書 §5.8）。</summary>
public static class LearningProfile
{
    /// <summary>
    /// 録画のフォルダーとファイル名の接頭辞からプロファイルキーを作る。
    /// OBS の既定名 "Replay 2026-11-07 15-13-25" は "Replay *" にまとまる。
    /// </summary>
    public static string CreateKey(string? directory, string? fileName)
    {
        var folder = NormalizeDirectory(directory);
        var prefix = NormalizePrefix(fileName);
        if (folder.Length == 0 && prefix.Length == 0) return string.Empty;
        return folder + "|" + prefix;
    }

    private static string NormalizeDirectory(string? directory)
    {
        if (string.IsNullOrWhiteSpace(directory)) return string.Empty;
        try
        {
            return Path.TrimEndingDirectorySeparator(Path.GetFullPath(directory));
        }
        catch (Exception exception) when (exception is ArgumentException or NotSupportedException or PathTooLongException)
        {
            return directory!.Trim();
        }
    }

    /// <summary>日付・時刻・連番にあたる部分を落として接頭辞にする。</summary>
    private static string NormalizePrefix(string? fileName)
    {
        if (string.IsNullOrWhiteSpace(fileName)) return string.Empty;
        var name = Path.GetFileNameWithoutExtension(fileName.Trim());
        var builder = new StringBuilder(name.Length);
        var index = 0;
        while (index < name.Length)
        {
            if (!char.IsDigit(name[index]))
            {
                builder.Append(name[index]);
                index++;
                continue;
            }

            // 連続する数字（日付・時刻・連番）は 1 つの "*" にまとめる。
            while (index < name.Length && char.IsDigit(name[index])) index++;
            builder.Append('*');
        }

        var prefix = builder.ToString().Trim();
        return prefix.Length == 0 ? string.Empty : prefix;
    }
}
