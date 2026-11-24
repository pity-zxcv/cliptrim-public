// C# ClipTrim.Storage 側でファイルを書く/読む突き合わせハーネス。
// crates/cliptrim-storage/tests/csharp_compat.rs から呼ばれる。
// write <dir>: 固定 fixture を全ストアへ書き出す。read <dir>: 読み戻して OK/FAIL を印字、FAIL 数を終了コードにする。
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Learning.Models;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;

internal static class Program
{
    private const string Sha = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
    private const string SourcePath = @"D:\録画\Replay 2026-11-07.mp4";
    private const string ModelId = "model-20261107120000";
    private const string ExclusionKey = @"D:\録画\old.mp4|123456|2026-01-01T00:00:00";
    private static readonly Guid RangeId = Guid.Parse("12345678-90ab-cdef-1234-567890abcdef");

    private static DateTimeOffset Dto(string text) => DateTimeOffset.Parse(text);

    private static int Main(string[] args)
    {
        if (args.Length != 2 || (args[0] != "write" && args[0] != "read"))
        {
            Console.Error.WriteLine("usage: storage-roundtrip write|read <data-dir>");
            return 2;
        }
        return args[0] == "write" ? WriteAll(args[1]) : ReadAll(args[1]);
    }

    private static int WriteAll(string dir)
    {
        var paths = new ClipTrimPaths(dir);
        paths.EnsureDirectories();

        var settings = new AppSettingsStore(paths);
        settings.SetLastOutputDirectory(@"D:\出力 先 🎬");
        settings.SetKeepLastSeconds(90);
        settings.SetLevelOneNoticeShown(true);
        settings.SaveAsync().GetAwaiter().GetResult();

        var identity = new SourceIdentity(
            SourcePath, "VOL1234", "FILE0001", 4096,
            Dto("2026-11-07T15:00:00+09:00"), Dto("2026-11-07T15:01:00+09:00"), "");
        var clip = new ClipRangeSnapshot(
            "abcdef01-2345-6789-abcd-ef0123456789", "クリップ名", "0", "128", "0", "128");
        var state = new EditingSessionState(
            SourcePath, identity, new[] { clip },
            Guid.Parse("00000000-0000-0000-0000-000000000001"), 1234567890123L, 2.5,
            Dto("2026-11-07T15:15:43+09:00"), 1);
        new SessionStore(paths).SaveNow(state);

        var receipt = new OutputReceipt(
            RangeId, @"D:\出力\Replay_clip01.mp4", "VOL5678", "FILE0002",
            new string('f', 64), 153920473L, "plan-roundtrip", 7,
            Dto("2026-11-07T15:20:00+09:00"), VerificationLevel.Strong, true,
            new string('e', 64));
        new OutputReceiptStore(paths).SaveAsync(receipt).GetAwaiter().GetResult();

        var example = new LearningExample(
            Sha, "Replay 2026-11-07.mp4", @"D:\録画", "profile-x", BaseSignals.FeatureSchemaVersion,
            new[] { new LearningRange(144000, 320000) }, Array.Empty<LearningCommit>(), false,
            Dto("2026-11-07T16:00:00+09:00"), Dto("2026-11-07T16:05:00+09:00"));
        var examples = new LearningExampleStore(paths);
        examples.Save(example);
        examples.SetSourceExcluded(ExclusionKey, true);

        var grid = new SegmentGrid(new long[] { 15360 }, 0, 30720);
        var header = new BaseSignalHeader(
            1, 15360, 30720, "Replay 2026-11-07.mp4", @"D:\録画",
            1920, 1080, 30, 1, Dto("2026-11-07T15:30:00+09:00"));
        var video = new BaseSignalVideo(
            2, new long[] { 1000, 2000 }, new long[] { 100, 200 }, new[] { 50, 60 }, new[] { 60, 60 });
        var audio = new BaseSignalAudio(
            2, new long[] { 500, 600 }, new long[] { 0, 768 }, 768,
            new float[] { -20f, -18f }, new float[] { 0.5f, 0.6f }, new float[] { 0.1f, 0.2f },
            new float[] { -30, -25, -20, -15, -10, -5, -31, -26, -21, -16, -11, -6 },
            new float[] { 0.01f, 0.02f });
        new FeatureStore(paths).Save(Sha, new BaseSignals(grid, header, video, new[] { audio }));

        var metrics = new EvaluationMetrics(0.9, 0.8, 0.85, 0.0, 0.95, 10, 9, 1, 2, 0.88);
        var model = new TrainedModel
        {
            ModelId = ModelId,
            CreatedAt = Dto("2026-11-07T12:00:00+09:00"),
            Kind = TrainedModelKind.PositionPrior,
            FeatureSchemaVersion = BaseSignals.FeatureSchemaVersion,
            ColumnCount = 99,
            Anchor = PositionAnchor.FromEnd,
            ExampleCount = 2,
            SourceSha256 = new[] { Sha },
            Mean = Enumerable.Repeat(0.0, 99).ToArray(),
            Scale = Enumerable.Repeat(1.0, 99).ToArray(),
            Weights = Array.Empty<double>(),
            Decoder = new DecoderParameters(2.0, 1.0, 2.0, 0.5, 1.5, 3, 0.7),
            Metrics = metrics,
            BaselineMetrics = metrics,
            Reasons = new[] { "いつもの位置: 末尾" },
        };
        var models = new ModelStore(paths);
        models.Save(model);
        models.AppendGeneration(ModelId);

        var journal = new ExportJournal(paths);
        journal.Add(new ExportJournalEntry(
            "plan-roundtrip", RangeId.ToString("D"), @"D:\出力",
            @"D:\出力\Replay_clip01.cliptrim-partial-deadbeef.mp4", "Replay_clip01.mp4",
            "VOL5678", "FILE0003", 512, "2026-11-07T15:25:00.0000000+09:00"));

        Console.WriteLine($"WROTE {dir}");
        return 0;
    }

    private static int ReadAll(string dir)
    {
        var paths = new ClipTrimPaths(dir);
        var fail = 0;
        void Check(string name, bool ok)
        {
            if (ok) Console.WriteLine($"OK {name}");
            else { Console.WriteLine($"FAIL {name}"); fail++; }
        }

        var settings = new AppSettingsStore(paths);
        Check("settings.directory", settings.LastOutputDirectory == @"D:\出力 先 🎬");
        Check("settings.keeplast", settings.KeepLastSeconds == 90);
        Check("settings.notice", settings.LevelOneNoticeShown);

        var sessions = new SessionStore(paths);
        var state = sessions.TryLoadAsync(SourcePath).GetAwaiter().GetResult();
        Check("session.loaded", state is not null);
        if (state is not null)
        {
            Check("session.playhead", state.PlayheadPts == 1234567890123L);
            Check("session.zoom", Math.Abs(state.Zoom - 2.5) < 1e-9);
            Check("session.clip.name", state.Clips[0].Name == "クリップ名");
            Check("session.clip.end", state.Clips[0].EndPts == "128");
            Check("session.source.vol", state.Source.VolumeSerial == "VOL1234");
        }

        var receipts = new OutputReceiptStore(paths);
        var receipt = receipts.TryLoadAsync("plan-roundtrip", RangeId).GetAwaiter().GetResult();
        Check("receipt.loaded", receipt is not null);
        if (receipt is not null)
        {
            Check("receipt.size", receipt.Size == 153920473L);
            Check("receipt.level", receipt.VerifiedLevel == VerificationLevel.Strong);
            Check("receipt.revision", receipt.EditRevision == 7);
        }

        var examples = new LearningExampleStore(paths);
        var example = examples.TryLoad(Sha);
        Check("example.loaded", example is not null);
        if (example is not null)
        {
            Check("example.range", example.KeptRanges[0].EndPts == 320000);
            Check("example.profile", example.ProfileKey == "profile-x");
        }
        Check("exclusion", examples.IsSourceExcluded(ExclusionKey));

        var features = new FeatureStore(paths);
        var signals = features.TryLoad(Sha);
        Check("features.loaded", signals is not null);
        if (signals is not null)
        {
            Check("features.segments", signals.SegmentCount == 2);
            Check("features.audio", signals.Audio.Count == 1);
            Check("features.width", signals.Header.Width == 1920);
        }

        var models = new ModelStore(paths);
        var model = models.TryLoad(ModelId);
        Check("model.loaded", model is not null);
        if (model is not null)
        {
            Check("model.kind", model.Kind == TrainedModelKind.PositionPrior);
            Check("model.columns", model.ColumnCount == 99);
        }
        Check("model.generation", models.CurrentModelId() == ModelId);

        var journal = new ExportJournal(paths);
        var entries = journal.Load();
        Check("journal.count", entries.Count == 1);
        if (entries.Count >= 1)
        {
            Check("journal.partial", entries[0].PartialPath == @"D:\出力\Replay_clip01.cliptrim-partial-deadbeef.mp4");
            Check("journal.desired", entries[0].DesiredFileName == "Replay_clip01.mp4");
        }

        return fail;
    }
}
