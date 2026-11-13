using System.Text.Json;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Learning;

namespace ClipTrim.Storage;

/// <summary>
/// 端末内の小さな設定（%LOCALAPPDATA%\ClipTrim\settings.json）。
/// 保存先のように「次回も同じ場所を使いたい」値だけを持つ。失敗しても例外にしない。
/// </summary>
/// <remarks>
/// <para>
/// 保存は <see cref="AtomicJsonFile"/>（一時ファイル → flush → 置換）で行う。以前は
/// <c>File.WriteAllText</c> と <c>File.Move(overwrite: true)</c> を直に使っていたため、
/// 書き込み途中で落ちると settings.json が途中までの JSON になっていた。自動化レベルなど、
/// 失うと学習の前提が変わる値をここへ載せる予定なので、他の保存経路と同じ原子性に揃える
/// （docs/auto-cut-learning-plan.md §2 A5）。
/// </para>
/// <para>
/// 失敗は例外にせず <see cref="Log"/> へ流す。既定の保存先に戻るだけで、アプリの動作は続く。
/// </para>
/// </remarks>
public sealed class AppSettingsStore : IAppSettingsStore, IAutomationLevelStore
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        WriteIndented = true,
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
    };

    private readonly object _gate = new();
    private readonly ClipTrimPaths _paths;
    private AppSettingsFile _file;

    public AppSettingsStore(ClipTrimPaths? paths = null)
    {
        _paths = paths ?? ClipTrimPaths.Default;
        _file = Load(_paths);
    }

    /// <summary>
    /// 保存の失敗を伝える先（ホストがログへ差し込む）。null のときは何もしない。
    /// Storage はログの実装を持たないので、呼び出し側から受け取る。
    /// </summary>
    public Action<string>? Log { get; set; }

    public string? LastOutputDirectory
    {
        get
        {
            lock (_gate) return string.IsNullOrWhiteSpace(_file.LastOutputDirectory) ? null : _file.LastOutputDirectory;
        }
    }

    public void SetLastOutputDirectory(string? directory)
    {
        lock (_gate) _file = _file with { LastOutputDirectory = string.IsNullOrWhiteSpace(directory) ? null : directory };
    }

    /// <summary>「末尾から N 秒を残す」の N（秒）。未設定・範囲外は 30。</summary>
    public int KeepLastSeconds
    {
        get
        {
            lock (_gate) return _file.KeepLastSeconds is >= 1 and <= 3600 ? _file.KeepLastSeconds.Value : 30;
        }
    }

    public void SetKeepLastSeconds(int seconds)
    {
        lock (_gate) _file = _file with { KeepLastSeconds = Math.Clamp(seconds, 1, 3600) };
    }

    /// <summary>レベル 1（提案）到達の案内を出し終えたか。未設定は false。</summary>
    public bool LevelOneNoticeShown
    {
        get
        {
            lock (_gate) return _file.LevelOneNoticeShown ?? false;
        }
    }

    public void SetLevelOneNoticeShown(bool shown)
    {
        lock (_gate) _file = _file with { LevelOneNoticeShown = shown };
    }

    /// <summary>
    /// 自動化レベルの上限（「提案まで」などに固定する。docs/auto-cut-learning-plan.md §5.7）。
    /// 既定は <see cref="AutomationLevel.Queue"/>（連続確認まで自動で上げる）。
    /// </summary>
    /// <remarks>
    /// 壊れた値（範囲外の数値）が書かれていた場合は既定へ戻す。設定が原因で
    /// 「提案も出ない」状態に固まるのを避けるため。
    /// </remarks>
    public AutomationLevel AutomationLevelCap
    {
        get
        {
            lock (_gate) return NormalizeCap(_file.AutomationLevelCap);
        }
    }

    /// <summary><see cref="IAutomationLevelStore.Cap"/> と同じ値。</summary>
    public AutomationLevel Cap => AutomationLevelCap;

    public void SetAutomationLevelCap(AutomationLevel cap) => SetCap(cap);

    /// <inheritdoc />
    public void SetCap(AutomationLevel cap)
    {
        lock (_gate) _file = _file with { AutomationLevelCap = (int)NormalizeCap((int)cap) };
    }

    /// <summary>
    /// 自動化レベルのしきい値の設定（null なら計画書 §5.7 の表の既定値）。
    /// 1 つだけ変えたい場合も、変えたい項目だけ立てて他は既定を使う。
    /// </summary>
    public AutomationThresholds AutomationThresholds
    {
        get
        {
            lock (_gate) return _file.AutomationThresholds?.ToThresholds() ?? AutomationThresholds.Default;
        }
    }

    /// <summary><see cref="IAutomationLevelStore.Thresholds"/> と同じ値。</summary>
    public AutomationThresholds Thresholds => AutomationThresholds;

    /// <summary>しきい値を設定する。null で既定に戻す。</summary>
    public void SetAutomationThresholds(AutomationThresholds? thresholds) => SetThresholds(thresholds);

    /// <inheritdoc />
    public void SetThresholds(AutomationThresholds? thresholds)
    {
        AutomationThresholdsFile? file = thresholds is null ? null : AutomationThresholdsFile.From(thresholds);
        lock (_gate) _file = _file with { AutomationThresholds = file };
    }

    private static AutomationLevel NormalizeCap(int? value) => value switch
    {
        >= (int)AutomationLevel.Collecting and <= (int)AutomationLevel.Queue => (AutomationLevel)value.Value,
        _ => AutomationLevel.Queue,
    };

    public Task SaveAsync(CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        AppSettingsFile snapshot;
        lock (_gate) snapshot = _file;
        try
        {
            // 100ms 程度しか待たない atomic 置換は、UI スレッドで待っても編集を止めない。
            // 既存の settings.json と同じ表記（インデント・非 ASCII そのまま）を保つ。
            AtomicJsonFile.Write(SettingsPath(_paths), snapshot with { SchemaVersion = 1 }, JsonOptions);
        }
        catch (Exception exception)
        {
            // 設定が書けなくてもアプリの動作は続ける（次回は既定の保存先に戻る）。
            // 原因だけは残す。握り潰すと「保存先が覚えられない」報告の切り分けができない。
            Log?.Invoke($"settings: 保存できませんでした ({Path.GetFileName(SettingsPath(_paths))}): {exception.GetType().Name}: {exception.Message}");
        }

        return Task.CompletedTask;
    }

    private static string SettingsPath(ClipTrimPaths paths) => Path.Combine(paths.BaseDirectory, "settings.json");

    private static AppSettingsFile Load(ClipTrimPaths paths)
    {
        try
        {
            var path = SettingsPath(paths);
            if (!File.Exists(path)) return new AppSettingsFile();
            var json = File.ReadAllText(path);
            return JsonSerializer.Deserialize<AppSettingsFile>(json, JsonOptions) ?? new AppSettingsFile();
        }
        catch (Exception)
        {
            // 壊れた設定は既定値で開き直す（設定は再設定できるので、消さずに上書きで回復させる）。
            return new AppSettingsFile();
        }
    }

    private sealed record AppSettingsFile
    {
        public int SchemaVersion { get; init; } = 1;

        public string? LastOutputDirectory { get; init; }

        /// <summary>「末尾から N 秒を残す」の N。null は既定（30）。</summary>
        public int? KeepLastSeconds { get; init; }

        /// <summary>レベル 1 到達の案内を出し終えたか。null は未表示。</summary>
        public bool? LevelOneNoticeShown { get; init; }

        /// <summary>自動化レベルの上限（0 収集中 〜 3 連続確認）。null は既定（3）。</summary>
        public int? AutomationLevelCap { get; init; }

        /// <summary>しきい値の設定。null は計画書 §5.7 の表の既定値。</summary>
        public AutomationThresholdsFile? AutomationThresholds { get; init; }
    }

    /// <summary>
    /// しきい値の保存形式。未設定の項目は null（既定値を使う）。
    /// 位置引数レコードの <see cref="AutomationThresholds"/> をそのまま JSON にすると、
    /// 変えていない項目まで既定値で上書きされてしまうため、nullable の DTO を挟む。
    /// </summary>
    private sealed record AutomationThresholdsFile
    {
        public int? SuggestExamples { get; init; }

        public double? SuggestRecall { get; init; }

        public int? DraftExamples { get; init; }

        public double? DraftRecall { get; init; }

        public double? DraftMaximumBoundaryError { get; init; }

        public double? DraftMaximumRejectionRate { get; init; }

        public int? QueueExamples { get; init; }

        public double? QueueMinimumUnchangedRate { get; init; }

        public int? QueueMaximumManualAdded { get; init; }

        public static AutomationThresholdsFile From(AutomationThresholds thresholds) => new()
        {
            SuggestExamples = thresholds.SuggestExamples,
            SuggestRecall = thresholds.SuggestRecall,
            DraftExamples = thresholds.DraftExamples,
            DraftRecall = thresholds.DraftRecall,
            DraftMaximumBoundaryError = thresholds.DraftMaximumBoundaryError,
            DraftMaximumRejectionRate = thresholds.DraftMaximumRejectionRate,
            QueueExamples = thresholds.QueueExamples,
            QueueMinimumUnchangedRate = thresholds.QueueMinimumUnchangedRate,
            QueueMaximumManualAdded = thresholds.QueueMaximumManualAdded,
        };

        /// <summary>未設定の項目を既定値で埋めてしきい値にする。</summary>
        public AutomationThresholds ToThresholds()
        {
            var defaults = AutomationThresholds.Default;
            return new AutomationThresholds(
                SuggestExamples ?? defaults.SuggestExamples,
                SuggestRecall ?? defaults.SuggestRecall,
                DraftExamples ?? defaults.DraftExamples,
                DraftRecall ?? defaults.DraftRecall,
                DraftMaximumBoundaryError ?? defaults.DraftMaximumBoundaryError,
                DraftMaximumRejectionRate ?? defaults.DraftMaximumRejectionRate,
                QueueExamples ?? defaults.QueueExamples,
                QueueMinimumUnchangedRate ?? defaults.QueueMinimumUnchangedRate,
                QueueMaximumManualAdded ?? defaults.QueueMaximumManualAdded);
        }
    }
}
