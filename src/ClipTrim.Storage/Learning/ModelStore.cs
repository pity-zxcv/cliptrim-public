using System.Globalization;
using System.Text.Json;
using System.Text.Json.Serialization;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;

namespace ClipTrim.Storage.Learning;

/// <summary>
/// 学習済みモデルの保存（<c>learning/models/</c>）と世代管理
/// （docs/auto-cut-learning-plan.md §5.5・§5.7）。
/// </summary>
/// <remarks>
/// <para>
/// 1 モデル 1 ファイル（<c>{modelId}.json</c>）＋ 世代の鎖（<c>generations.json</c>）。
/// モデルは <see cref="LearningExample"/> と同じく 1 録画 1 ファイルの流儀で、
/// 共有の索引ファイルは作らない。
/// </para>
/// <para>
/// 学習は <b>全データで毎回やり直す</b>ので、世代数は「採用モデルの履歴」そのもの。
/// 巻き戻し（<c>RollbackModelAsync</c>）は鎖を 1 つ戻すだけで、モデルを作り直さない。
/// </para>
/// <para>
/// 読めないモデルは消さずに「無いもの」として扱う（I5: 学習は fail-open）。
/// モデルが無ければ提案は出さない（収集のみ）。
/// </para>
/// </remarks>
public sealed class ModelStore
{
    /// <summary>世代の鎖のファイル名。</summary>
    public const string GenerationsFileName = "generations.json";

    private const int CurrentSchemaVersion = 1;

    private readonly ClipTrimPaths _paths;
    private readonly object _gate = new();

    public ModelStore(ClipTrimPaths? paths = null)
    {
        _paths = paths ?? ClipTrimPaths.Default;
        Directory.CreateDirectory(_paths.ModelsDirectory);
    }

    public ClipTrimPaths Paths => _paths;

    private string GenerationsPath => Path.Combine(_paths.ModelsDirectory, GenerationsFileName);

    /// <summary>モデル ID からファイルパスを引く（ID はファイル名に使うので検証する）。</summary>
    public string? GetPath(string modelId) =>
        IsSafeModelId(modelId) ? Path.Combine(_paths.ModelsDirectory, modelId + ".json") : null;

    /// <summary>
    /// モデル ID として使える文字列か（英数字とハイフンのみ。パストラバーサルを防ぐ）。
    /// </summary>
    public static bool IsSafeModelId(string? modelId) =>
        !string.IsNullOrWhiteSpace(modelId)
        && modelId.Length <= 128
        && modelId.All(character => char.IsLetterOrDigit(character) || character is '-' or '_');

    /// <summary>モデルを保存する（同じ ID なら置き換える）。</summary>
    public void Save(TrainedModel model)
    {
        ArgumentNullException.ThrowIfNull(model);
        var path = GetPath(model.ModelId)
            ?? throw new ArgumentException("モデル ID が保存に使えません", nameof(model));

        lock (_gate)
        {
            AtomicJsonFile.Write(path, ModelFile.From(model), ModelJsonOptions);
        }
    }

    /// <summary>モデルを読む。無い・壊れている・版が合わないときは null（例外にしない）。</summary>
    public TrainedModel? TryLoad(string modelId)
    {
        var path = GetPath(modelId);
        if (path is null || !File.Exists(path)) return null;

        lock (_gate)
        {
            try
            {
                // 書き込みと同じ設定で読む（設定を片方だけ変えると自分のモデルが読めなくなる）。
                var file = AtomicJsonFile.Read<ModelFile>(path, ModelJsonOptions);
                return file?.ToModel();
            }
            catch (Exception exception) when (exception is IOException or JsonException or UnauthorizedAccessException or FormatException or ArgumentException or NotSupportedException)
            {
                return null;
            }
        }
    }

    /// <summary>
    /// モデルを採用して世代の鎖へ積む。同じ ID が既にあれば末尾へ移すだけ（重複を作らない）。
    /// </summary>
    public void AppendGeneration(string modelId)
    {
        if (!IsSafeModelId(modelId)) throw new ArgumentException("モデル ID が不正です", nameof(modelId));

        lock (_gate)
        {
            var generations = ReadGenerations();
            generations.RemoveAll(id => string.Equals(id, modelId, StringComparison.Ordinal));
            generations.Add(modelId);
            WriteGenerations(generations);
        }
    }

    /// <summary>
    /// 1 つ前のモデルへ戻す。現在のモデルを鎖から外し、直前を返す。
    /// 戻せるものが無ければ false（呼び出し側は現状維持）。
    /// </summary>
    public bool TryRollback(out string? modelId)
    {
        modelId = null;
        lock (_gate)
        {
            var generations = ReadGenerations();
            if (generations.Count < 2) return false;

            // 末尾（現在）を外し、新しい末尾を返す。モデルファイルは消さない（再採用できる）。
            generations.RemoveAt(generations.Count - 1);
            WriteGenerations(generations);
            modelId = generations[^1];
            return true;
        }
    }

    /// <summary>採用モデルの ID（鎖の末尾）。無ければ null。</summary>
    public string? CurrentModelId()
    {
        lock (_gate)
        {
            var generations = ReadGenerations();
            return generations.Count == 0 ? null : generations[^1];
        }
    }

    /// <summary>採用モデルの履歴（古い順）。壊れた行は読み飛ばす。</summary>
    public IReadOnlyList<string> Generations()
    {
        lock (_gate) return ReadGenerations();
    }

    /// <summary>保持する世代数（古いモデルファイルごと消す）。既定は 10。</summary>
    public void Prune(int keep = 10)
    {
        if (keep < 1) keep = 1;
        lock (_gate)
        {
            var generations = ReadGenerations();
            if (generations.Count <= keep) return;

            // 古い順に、採用履歴から外れたモデルファイルを消す。
            var removed = generations.GetRange(0, generations.Count - keep);
            generations.RemoveRange(0, generations.Count - keep);
            WriteGenerations(generations);

            foreach (var modelId in removed)
            {
                var path = GetPath(modelId);
                if (path is null) continue;
                try
                {
                    if (File.Exists(path)) File.Delete(path);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                    // 消せなくても次回の整理に任せる。
                }
            }
        }
    }

    /// <summary>モデルと鎖をすべて消す（学習パネルの「学習データを消去」）。</summary>
    public void ForgetAll()
    {
        lock (_gate)
        {
            foreach (var path in Directory.EnumerateFiles(_paths.ModelsDirectory, "*.json"))
            {
                try
                {
                    File.Delete(path);
                }
                catch (Exception exception) when (exception is IOException or UnauthorizedAccessException)
                {
                }
            }
        }
    }

    private List<string> ReadGenerations()
    {
        var result = new List<string>();
        if (!File.Exists(GenerationsPath)) return result;

        try
        {
            var file = AtomicJsonFile.Read<GenerationsFile>(GenerationsPath, ModelJsonOptions);
            if (file?.ModelIds is null) return result;

            foreach (var id in file.ModelIds)
            {
                if (IsSafeModelId(id) && !result.Contains(id)) result.Add(id);
            }
        }
        catch (Exception exception) when (exception is IOException or JsonException or UnauthorizedAccessException or FormatException or NotSupportedException)
        {
            // 壊れた鎖は空として扱う（学習は fail-open。次回の学習で作り直せる）。
        }

        return result;
    }

    private void WriteGenerations(IReadOnlyList<string> generations)
    {
        AtomicJsonFile.Write(GenerationsPath, new GenerationsFile(generations.ToList()), ModelJsonOptions);
    }

    private static readonly JsonSerializerOptions ModelJsonOptions = new()
    {
        WriteIndented = true,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
        Converters = { new JsonStringEnumConverter() },
    };

    /// <summary>
    /// 保存形式。読み書きの 1 か所に集約する（64bit 整数と大きな配列は文字列）。
    /// </summary>
    /// <remarks>
    /// <b>設定可能なプロパティを持つクラス</b>にする。位置引数レコード＋別コンストラクターにすると、
    /// <see cref="JsonSerializer"/> がどちらのコンストラクターを使うか決められず、自分の書いた JSON が
    /// 読めなくなる（実際にそれで学習モデルが 1 つも読めず、提案が常に「モデルなし」になっていた）。
    /// </remarks>
    private sealed class ModelFile
    {
        public int SchemaVersion { get; set; }
        public string ModelId { get; set; } = string.Empty;
        public string CreatedAt { get; set; } = string.Empty;
        public string Kind { get; set; } = string.Empty;
        public int FeatureSchemaVersion { get; set; }
        public int ColumnCount { get; set; }
        public string Anchor { get; set; } = string.Empty;
        public int ExampleCount { get; set; }
        public List<string> SourceSha256 { get; set; } = new();
        public List<string> Mean { get; set; } = new();
        public List<string> Scale { get; set; } = new();
        public List<string> Weights { get; set; } = new();
        public string InitialLogit { get; set; } = "0";
        public string LearningRate { get; set; } = "0";
        public List<TreeSplit> Nodes { get; set; } = new();
        public List<int> TreeRoots { get; set; } = new();
        public List<string> TreeWeights { get; set; } = new();
        public DecoderParameters? Decoder { get; set; }
        public MetricsFile? Metrics { get; set; }
        public MetricsFile? BaselineMetrics { get; set; }
        public List<string> Reasons { get; set; } = new();

        public static ModelFile From(TrainedModel model) => new()
        {
            SchemaVersion = TrainedModel.SchemaVersion,
            ModelId = model.ModelId,
            CreatedAt = model.CreatedAt.ToString("O", CultureInfo.InvariantCulture),
            Kind = model.Kind.ToString(),
            FeatureSchemaVersion = model.FeatureSchemaVersion,
            ColumnCount = model.ColumnCount,
            Anchor = model.Anchor.ToString(),
            ExampleCount = model.ExampleCount,
            SourceSha256 = model.SourceSha256.ToList(),
            Mean = model.Mean.Select(value => value.ToString("R", CultureInfo.InvariantCulture)).ToList(),
            Scale = model.Scale.Select(value => value.ToString("R", CultureInfo.InvariantCulture)).ToList(),
            Weights = model.Weights.Select(value => value.ToString("R", CultureInfo.InvariantCulture)).ToList(),
            InitialLogit = model.InitialLogit.ToString("R", CultureInfo.InvariantCulture),
            LearningRate = model.LearningRate.ToString("R", CultureInfo.InvariantCulture),
            Nodes = model.Nodes.ToList(),
            TreeRoots = model.TreeRoots.ToList(),
            TreeWeights = model.TreeWeights.Select(value => value.ToString("R", CultureInfo.InvariantCulture)).ToList(),
            Decoder = model.Decoder,
            Metrics = MetricsFile.From(model.Metrics),
            BaselineMetrics = MetricsFile.From(model.BaselineMetrics),
            Reasons = model.Reasons.ToList(),
        };

        public TrainedModel? ToModel()
        {
            if (SchemaVersion != TrainedModel.SchemaVersion) return null;
            if (!Enum.TryParse<TrainedModelKind>(Kind, ignoreCase: true, out var kind)) return null;
            if (!Enum.TryParse<PositionAnchor>(Anchor, ignoreCase: true, out var anchor)) return null;

            return new TrainedModel
            {
                ModelId = ModelId,
                CreatedAt = DateTimeOffset.TryParse(CreatedAt, CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind, out var createdAt)
                    ? createdAt
                    : default,
                Kind = kind,
                FeatureSchemaVersion = FeatureSchemaVersion,
                ColumnCount = ColumnCount,
                Anchor = anchor,
                ExampleCount = ExampleCount,
                SourceSha256 = SourceSha256 ?? new List<string>(),
                Mean = ParseDoubles(Mean),
                Scale = ParseDoubles(Scale),
                Weights = ParseDoubles(Weights),
                InitialLogit = ParseDouble(InitialLogit),
                LearningRate = ParseDouble(LearningRate),
                Nodes = Nodes ?? new List<TreeSplit>(),
                TreeRoots = TreeRoots ?? new List<int>(),
                TreeWeights = ParseDoubles(TreeWeights),
                Decoder = Decoder ?? DecoderParameters.Default,
                Metrics = Metrics?.ToMetrics() ?? EvaluationMetrics.Empty,
                BaselineMetrics = BaselineMetrics?.ToMetrics() ?? EvaluationMetrics.Empty,
                Reasons = Reasons ?? new List<string>(),
            };
        }

        private static IReadOnlyList<double> ParseDoubles(List<string>? values) =>
            values is null
                ? Array.Empty<double>()
                : values.Select(ParseDouble).ToList();

        private static double ParseDouble(string? value) =>
            double.TryParse(value, NumberStyles.Float, CultureInfo.InvariantCulture, out var parsed) ? parsed : 0;
    }

    /// <summary>
    /// 評価指標の保存形式。<see cref="EvaluationMetrics"/> は位置引数レコードなので、
    /// 既定のシリアライズではオブジェクトにならない。設定可能なプロパティの DTO で保存する。
    /// </summary>
    private sealed class MetricsFile
    {
        public double ClipRecall { get; set; }
        public double ClipPrecision { get; set; }
        public double SecondCoverage { get; set; }
        public double BoundaryErrorMedianSegments { get; set; }
        public double UnchangedRate { get; set; }
        public int RecordingCount { get; set; }
        public int TruePositive { get; set; }
        public int FalseNegative { get; set; }
        public int FalsePositive { get; set; }
        public double F2 { get; set; }

        public static MetricsFile From(EvaluationMetrics metrics) => new()
        {
            ClipRecall = metrics.ClipRecall,
            ClipPrecision = metrics.ClipPrecision,
            SecondCoverage = metrics.SecondCoverage,
            BoundaryErrorMedianSegments = metrics.BoundaryErrorMedianSegments,
            UnchangedRate = metrics.UnchangedRate,
            RecordingCount = metrics.RecordingCount,
            TruePositive = metrics.TruePositive,
            FalseNegative = metrics.FalseNegative,
            FalsePositive = metrics.FalsePositive,
            F2 = metrics.F2,
        };

        public EvaluationMetrics ToMetrics() =>
            new(
                ClipRecall,
                ClipPrecision,
                SecondCoverage,
                BoundaryErrorMedianSegments,
                UnchangedRate,
                RecordingCount,
                TruePositive,
                FalseNegative,
                FalsePositive,
                F2);
    }

    private sealed record GenerationsFile(List<string> ModelIds);
}
