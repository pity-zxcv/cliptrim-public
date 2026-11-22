using System.Text;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Learning;
using ClipTrim.Core.Time;
using ClipTrim.Media.Export;
using ClipTrim.Storage;
using ClipTrim.Storage.Learning;
using Xunit;

namespace ClipTrim.Storage.Tests;

/// <summary>
/// 書き込み途中の障害（容量不足・切断）と再起動後の回復（docs/implementation-notes §0s）。
/// </summary>
/// <remarks>
/// 容量不足は <see cref="AtomicJsonFile"/> の差し込み口で擬似的に起こし、
/// 切断は「出力先を途中で消す・ファイルにする」相当で再現する。実素材は使わない。
/// 不変条件: 失敗した保存は成功扱いにしない・部分ファイルを残さない・元データを壊さない。
/// </remarks>
public sealed class FailureRecoveryTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;

    public FailureRecoveryTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "ClipTrim.FailureTests", Guid.NewGuid().ToString("N"));
        _paths = new ClipTrimPaths(Path.Combine(_root, "appdata"));
        _paths.EnsureDirectories();
    }

    public void Dispose()
    {
        AtomicJsonFile.TempFileStreamFactory = null;
        try
        {
            if (Directory.Exists(_root)) Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }

    // ---------- 容量不足（書き込み途中の失敗） ----------

    /// <summary>N バイト書いた後・または Flush で容量不足を起こすラッパー（ERROR_DISK_FULL = 0x70）。</summary>
    private sealed class DiskFullStream : Stream
    {
        private readonly Stream _inner;
        private readonly bool _failOnFlush;
        private long _remaining;

        public DiskFullStream(Stream inner, long allowance, bool failOnFlush)
        {
            _inner = inner;
            _remaining = allowance;
            _failOnFlush = failOnFlush;
        }

        private static IOException DiskFull() => new("ディスクの空き容量が不足しています") { HResult = unchecked((int)0x80070070) };

        public override void Write(byte[] buffer, int offset, int count)
        {
            var writable = (int)Math.Min(count, Math.Max(0, _remaining));
            if (writable > 0)
            {
                _inner.Write(buffer, offset, writable);
                _remaining -= writable;
            }

            if (_remaining <= 0) throw DiskFull();
        }

        public override void Flush()
        {
            if (_failOnFlush) throw DiskFull();
            _inner.Flush();
        }

        public override bool CanRead => false;
        public override bool CanSeek => false;
        public override bool CanWrite => true;
        public override long Length => throw new NotSupportedException();
        public override long Position
        {
            get => throw new NotSupportedException();
            set => throw new NotSupportedException();
        }

        public override int Read(byte[] buffer, int offset, int count) => throw new NotSupportedException();
        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();
        public override void SetLength(long value) => throw new NotSupportedException();

        protected override void Dispose(bool disposing)
        {
            if (disposing) _inner.Dispose();
            base.Dispose(disposing);
        }
    }

    /// <summary>注入をこの試験のルート配下だけに限定する（並行する別試験の書き込みは実ファイルシステムのまま）。</summary>
    private void InjectDiskFull(long allowance, bool failOnFlush)
    {
        var root = _root;
        AtomicJsonFile.TempFileStreamFactory = tempPath =>
        {
            var baseStream = new FileStream(tempPath, FileMode.CreateNew, FileAccess.Write, FileShare.None);
            if (!tempPath.StartsWith(root, StringComparison.OrdinalIgnoreCase))
            {
                return baseStream;
            }

            return new DiskFullStream(baseStream, allowance, failOnFlush);
        };
    }

    private static int TempFileCount(string directory) =>
        Directory.Exists(directory) ? Directory.GetFiles(directory, "*.tmp-*").Length : 0;

    [Fact]
    public void 書き込み途中の容量不足では既存ファイルを壊さず一時ファイルも残さない()
    {
        var path = Path.Combine(_paths.SessionsDirectory, "state.json");
        AtomicJsonFile.Write(path, new Dictionary<string, int> { ["count"] = 1 });

        InjectDiskFull(allowance: 4, failOnFlush: false);
        Assert.Throws<IOException>(() => AtomicJsonFile.Write(path, new Dictionary<string, int> { ["count"] = 999999 }));

        // 既存の内容はそのまま（半分だけ書き換わった状態にしない）。
        var value = AtomicJsonFile.Read<Dictionary<string, int>>(path);
        Assert.Equal(1, value!["count"]);
        Assert.Equal(0, TempFileCount(_paths.SessionsDirectory));
    }

    [Fact]
    public void フラッシュ時の容量不足でも既存ファイルを壊さない()
    {
        var path = Path.Combine(_paths.SessionsDirectory, "state.json");
        AtomicJsonFile.Write(path, new Dictionary<string, int> { ["count"] = 1 });

        InjectDiskFull(allowance: long.MaxValue, failOnFlush: true);
        Assert.Throws<IOException>(() => AtomicJsonFile.Write(path, new Dictionary<string, int> { ["count"] = 2 }));

        var value = AtomicJsonFile.Read<Dictionary<string, int>>(path);
        Assert.Equal(1, value!["count"]);
        Assert.Equal(0, TempFileCount(_paths.SessionsDirectory));
    }

    [Fact]
    public void 容量不足で新規ファイルは作らない()
    {
        var path = Path.Combine(_paths.SessionsDirectory, "new.json");
        InjectDiskFull(allowance: 0, failOnFlush: false);

        Assert.Throws<IOException>(() => AtomicJsonFile.Write(path, new { a = 1 }));
        Assert.False(File.Exists(path));
        Assert.Equal(0, TempFileCount(_paths.SessionsDirectory));
    }

    [Fact]
    public async Task セッション保存の容量不足は失敗として返り次回は保存できる()
    {
        var store = new SessionStore(_paths);
        var sourcePath = Path.Combine(_root, "src.mp4");
        var state = CreateSessionState(sourcePath);

        InjectDiskFull(allowance: 8, failOnFlush: false);
        await Assert.ThrowsAsync<IOException>(() => store.SaveAsync(state));
        Assert.Null(await store.TryLoadAsync(sourcePath));
        Assert.Equal(0, TempFileCount(_paths.SessionsDirectory));

        // 復帰後（注入解除）の保存は普通に動く。
        AtomicJsonFile.TempFileStreamFactory = null;
        await store.SaveAsync(state);
        var loaded = await store.TryLoadAsync(sourcePath);
        Assert.Equal(state.PlayheadPts, loaded!.PlayheadPts);
    }

    [Fact]
    public async Task レシート保存の容量不足は失敗として返り既存の記録を壊さない()
    {
        var store = new OutputReceiptStore(_paths);
        var receipt = CreateReceipt();
        await store.SaveAsync(receipt);

        InjectDiskFull(allowance: 4, failOnFlush: false);
        await Assert.ThrowsAsync<IOException>(() =>
            store.SaveAsync(receipt with { EditRevision = 2 }));

        var loaded = await store.TryLoadAsync(receipt.PlanId, receipt.RangeId);
        Assert.Equal(1, loaded!.EditRevision);
        Assert.Equal(0, TempFileCount(_paths.ReceiptsDirectory));
    }

    [Fact]
    public void 学習例保存の容量不足は既存の学習例を壊さない()
    {
        var store = new LearningExampleStore(_paths);
        var sha = new string('a', 64);
        store.Save(CreateExample(sha, ranges: new[] { new LearningRange(0, 100) }));

        InjectDiskFull(allowance: 4, failOnFlush: false);
        Assert.Throws<IOException>(() =>
            store.Save(CreateExample(sha, ranges: new[] { new LearningRange(0, 200) })));

        var loaded = store.TryLoad(sha);
        Assert.Equal(100, loaded!.KeptRanges[0].EndPts);
        Assert.Equal(0, TempFileCount(_paths.ExamplesDirectory));
    }

    [Fact]
    public void 特徴量本体の容量不足は学習例が完成した状態を作らない()
    {
        var store = new FeatureStore(_paths);
        var sha = new string('b', 64);

        // .f32 の書き出し途中で止まる。
        InjectDiskFull(allowance: 8, failOnFlush: false);
        Assert.Throws<IOException>(() => store.Save(sha, CreateSignals()));

        // メタも本体も「無い」として扱える半端な状態にしない。
        Assert.False(store.Exists(sha));
        Assert.Null(store.TryLoad(sha));
        Assert.Equal(0, TempFileCount(_paths.FeaturesDirectory));
    }

    [Fact]
    public async Task partial作成の容量不足はジャーナルも残骸も残さない()
    {
        var journal = new ExportJournal(_paths);
        var factory = new ExportTransactionFactory(journal);
        var output = Path.Combine(_root, "out");
        Directory.CreateDirectory(output);

        InjectDiskFull(allowance: long.MaxValue, failOnFlush: true);
        await Assert.ThrowsAsync<IOException>(() =>
            factory.BeginAsync(output, "plan-1", Guid.NewGuid(), "clip.mp4"));

        Assert.Empty(journal.Load());
        Assert.Empty(Directory.GetFiles(output));
    }

    // ---------- 強制終了の残骸と再起動後の回復 ----------

    [Fact]
    public async Task 置換前に落ちた一時ファイルは読み込みを妨げず次の保存も動く()
    {
        // 一時ファイル作成〜置換の間にプロセスが落ちた状態（古い本体 + 孤立 .tmp-*）を再現する。
        var sessionPath = Path.Combine(_paths.SessionsDirectory, "deadbeef.json");
        AtomicJsonFile.Write(sessionPath, new Dictionary<string, int> { ["count"] = 1 });
        File.WriteAllText(sessionPath + ".tmp-orphaned", "{ \"count\": 999", Encoding.UTF8);

        var store = new SessionStore(_paths);
        await store.SaveAsync(CreateSessionState(Path.Combine(_root, "src.mp4")));

        // 残りの保存処理は残骸に引きずられず、置換前の古い本体はそのまま読める。
        var recent = await store.LoadRecentAsync(10);
        Assert.Single(recent);
        var dict = AtomicJsonFile.Read<Dictionary<string, int>>(sessionPath);
        Assert.Equal(1, dict!["count"]);
    }

    [Fact]
    public async Task 各領域の一時ファイル残骸は一覧に出ない()
    {
        var store = new SessionStore(_paths);
        var sourcePath = Path.Combine(_root, "src.mp4");
        await store.SaveAsync(CreateSessionState(sourcePath));

        // 原子的書き込みの残骸（一時ファイルは *.tmp-* で *.json にマッチしない）。
        File.WriteAllText(Path.Combine(_paths.SessionsDirectory, "x.json.tmp-aaa"), "{", Encoding.UTF8);
        File.WriteAllText(Path.Combine(_paths.ReceiptsDirectory, "x.json.tmp-bbb"), "{", Encoding.UTF8);
        File.WriteAllText(Path.Combine(_paths.ExamplesDirectory, "x.json.tmp-ccc"), "{", Encoding.UTF8);

        var recent = await store.LoadRecentAsync(10);
        Assert.Single(recent);
        var receipts = await new OutputReceiptStore(_paths).LoadAllAsync();
        Assert.Empty(receipts);
        var examples = new LearningExampleStore(_paths).LoadAll();
        Assert.Empty(examples);
    }

    [Fact]
    public async Task 破損したレシートは無いものとして扱う()
    {
        var store = new OutputReceiptStore(_paths);
        var receipt = CreateReceipt();
        await store.SaveAsync(receipt);

        var path = Directory.GetFiles(_paths.ReceiptsDirectory, "*.json").Single();
        File.WriteAllText(path, "{ broken", Encoding.UTF8);

        // 例外ではなく null。削除判定側は「記録不足」で拒否する（fail-closed）。ファイルは消さない。
        Assert.Null(await store.TryLoadAsync(receipt.PlanId, receipt.RangeId));
        Assert.Empty(await store.LoadAllAsync());
        Assert.True(File.Exists(path));
    }

    [Fact]
    public void 破損した除外設定は空として扱い次の書き込みで復旧する()
    {
        var store = new LearningExampleStore(_paths);
        File.WriteAllText(Path.Combine(_paths.LearningDirectory, "exclusions.json"), "{ corrupt", Encoding.UTF8);

        Assert.False(store.IsSourceExcluded("key-1"));
        store.SetSourceExcluded("key-1", true);
        Assert.True(store.IsSourceExcluded("key-1"));
    }

    [Fact]
    public async Task 切断で消えたセッション領域は次の保存で作り直される()
    {
        var store = new SessionStore(_paths);
        var sourcePath = Path.Combine(_root, "src.mp4");
        await store.SaveAsync(CreateSessionState(sourcePath));

        // ドライブ喪失相当: 領域ごと消える。
        Directory.Delete(_paths.SessionsDirectory, recursive: true);
        Assert.Null(await store.TryLoadAsync(sourcePath));
        Assert.Empty(await store.LoadRecentAsync(10));

        await store.SaveAsync(CreateSessionState(sourcePath, playhead: 1234));
        var loaded = await store.TryLoadAsync(sourcePath);
        Assert.Equal(1234, loaded!.PlayheadPts);
    }

    [Fact]
    public void 学習領域が消えても一覧は空を返し次の保存で作り直される()
    {
        var store = new LearningExampleStore(_paths);
        var sha = new string('a', 64);
        store.Save(CreateExample(sha));
        Directory.Delete(_paths.ExamplesDirectory, recursive: true);

        Assert.Empty(store.LoadAll());
        Assert.Null(store.TryLoad(sha));

        store.Save(CreateExample(sha));
        Assert.NotNull(store.TryLoad(sha));
    }

    [Fact]
    public async Task 出力先がファイルになっていると保存開始は失敗し残骸を残さない()
    {
        var journal = new ExportJournal(_paths);
        var factory = new ExportTransactionFactory(journal);
        var outputBlocked = Path.Combine(_root, "blocked-out");
        File.WriteAllText(outputBlocked, "not a directory", Encoding.UTF8);

        await Assert.ThrowsAsync<IOException>(() =>
            factory.BeginAsync(outputBlocked, "plan-1", Guid.NewGuid(), "clip.mp4"));
        Assert.Empty(journal.Load());
    }

    [Fact]
    public async Task 保存途中で書き込み先が消えてもcommitは失敗し中止で後始末できる()
    {
        var journal = new ExportJournal(_paths);
        var factory = new ExportTransactionFactory(journal);
        var output = Path.Combine(_root, "out");
        var transaction = await factory.BeginAsync(output, "plan-1", Guid.NewGuid(), "clip.mp4");
        await File.WriteAllBytesAsync(transaction.PartialPath, new byte[] { 1, 2, 3, 4 });

        // 切断相当: commit 前に書いていた partial ごと消える（リースは残るので出力先自体は消せない）。
        File.Delete(transaction.PartialPath);

        await Assert.ThrowsAsync<IOException>(() => transaction.CommitAsync());
        await transaction.AbortAsync();
        Assert.Empty(journal.Load());
        Assert.Empty(Directory.GetFiles(output, "*.mp4"));
    }

    // ---------- MAX_PATH 超えの日本語パス ----------

    /// <summary>全角・空白・絵文字を含む 260 文字超のディレクトリを作る。</summary>
    private string CreateDeepDirectory()
    {
        var directory = Path.Combine(_root, "深いフォルダー");
        var builder = new StringBuilder(directory);
        var segments = new List<string>();
        var index = 0;
        while (builder.Length < 300)
        {
            var segment = (index % 3) switch
            {
                0 => $"フォルダー０１ 空白 🎬{index}",
                1 => $"長い名前の録画置き場{index}",
                _ => $"全角１２３ 半角abc{index}",
            };
            segments.Add(segment);
            builder.Append(Path.DirectorySeparatorChar).Append(segment);
            index++;
        }

        var deep = Path.Combine(new[] { directory }.Concat(segments).ToArray());
        Directory.CreateDirectory(deep);
        Assert.True(deep.Length > 260, $"深いパスが作れていない: {deep.Length}");
        return deep;
    }

    [Fact]
    public void 長い日本語パスでも原子的な保存と読み込みができる()
    {
        var deep = CreateDeepDirectory();
        var path = Path.Combine(deep, "保存データ 🎞️.json");

        AtomicJsonFile.Write(path, new Dictionary<string, string> { ["名前"] = "値" });
        var loaded = AtomicJsonFile.Read<Dictionary<string, string>>(path);
        Assert.Equal("値", loaded!["名前"]);
        Assert.Equal(0, TempFileCount(deep));
    }

    [Fact]
    public async Task 長い日本語パスの領域でもセッションとレシートが往復する()
    {
        var deep = CreateDeepDirectory();
        var paths = new ClipTrimPaths(Path.Combine(deep, "アプリのデータ 🎬"));
        paths.EnsureDirectories();

        var sessions = new SessionStore(paths);
        var sourcePath = Path.Combine(deep, "録画 ２０２６年１１月 🎬.mp4");
        await sessions.SaveAsync(CreateSessionState(sourcePath, playhead: 777));
        var session = await sessions.TryLoadAsync(sourcePath);
        Assert.Equal(777, session!.PlayheadPts);

        var receipts = new OutputReceiptStore(paths);
        var receipt = CreateReceipt(outputPath: Path.Combine(deep, "録画 ２０２６年１１月 🎬_clip01.mp4"));
        await receipts.SaveAsync(receipt);
        var loadedReceipt = await receipts.TryLoadAsync(receipt.PlanId, receipt.RangeId);
        Assert.Equal(receipt.OutputPath, loadedReceipt!.OutputPath);
    }

    [Fact]
    public void 長い日本語パスの領域でも学習データが往復する()
    {
        var deep = CreateDeepDirectory();
        var paths = new ClipTrimPaths(Path.Combine(deep, "学習データ 📼"));
        paths.EnsureDirectories();

        var sha = new string('c', 64);
        var examples = new LearningExampleStore(paths);
        examples.Save(CreateExample(sha));
        Assert.NotNull(examples.TryLoad(sha));
        Assert.Single(examples.LoadAll());

        examples.SetSourceExcluded("key-深い", true);
        Assert.True(examples.IsSourceExcluded("key-深い"));

        var features = new FeatureStore(paths);
        features.Save(sha, CreateSignals());
        Assert.True(features.Exists(sha));
        Assert.NotNull(features.TryLoad(sha));
    }

    [Fact]
    public async Task 長い日本語パスの出力先でもpartialから正式名へ保存できる()
    {
        var deep = CreateDeepDirectory();
        var journal = new ExportJournal(_paths);
        var factory = new ExportTransactionFactory(journal);
        var desired = "録画 🎬_clip01.mp4";

        var transaction = await factory.BeginAsync(deep, "plan-長い", Guid.NewGuid(), desired);
        await File.WriteAllBytesAsync(transaction.PartialPath, new byte[] { 1, 2, 3, 4 });
        var committed = await transaction.CommitAsync();

        Assert.Equal(desired, committed.FileName);
        Assert.True(File.Exists(committed.Path));
        Assert.True(committed.Path.Length > 260, $"commit 先が MAX_PATH 超えであること: {committed.Path.Length}");
        Assert.False(File.Exists(transaction.PartialPath));
        Assert.Empty(journal.Load());
    }

    // ---------- 共通の小物 ----------

    private static EditingSessionState CreateSessionState(string sourcePath, long playhead = 100) =>
        new(
            sourcePath,
            new SourceIdentity(sourcePath, "V1", "F1", 1000, DateTimeOffset.UtcNow, DateTimeOffset.UtcNow, "abc"),
            new List<ClipRangeSnapshot>
            {
                new(Guid.NewGuid().ToString("D"), "名前", "100", "200", "0", "128"),
            },
            null,
            playhead,
            1.0,
            DateTimeOffset.UtcNow);

    private static LearningExample CreateExample(string sha, LearningRange[]? ranges = null) =>
        new(
            SourceSha256: sha,
            FileName: "Replay.mp4",
            Directory: @"D:\obs",
            ProfileKey: @"D:\obs|Replay *",
            FeatureSchemaVersion: BaseSignals.FeatureSchemaVersion,
            KeptRanges: ranges ?? new[] { new LearningRange(144_000, 320_000) },
            Commits: Array.Empty<LearningCommit>(),
            ExcludedFromTraining: false,
            FirstRecordedAt: new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)),
            UpdatedAt: new DateTimeOffset(2026, 11, 12, 12, 0, 0, TimeSpan.FromHours(9)));

    private static BaseSignals CreateSignals()
    {
        var grid = new SegmentGrid(new long[] { 16_000 }, 0, 32_000);
        var video = new BaseSignalVideo(
            2,
            new long[] { 1000, 1001 },
            new long[] { 0, 100 },
            new int[] { 500, 501 },
            new int[] { 250, 250 });
        var audio = new List<BaseSignalAudio>
        {
            new(
                2,
                new long[] { 400, 401 },
                new long[] { 0, 768, 1536, 2304, 3072, 3840, 4608, 5376 },
                768,
                new float[] { -30f, -29f, -28f, -27f, -26f, -25f, -24f, -23f },
                new float[] { 0f, 0.1f, 0.2f, 0.3f, 0.4f, 0.5f, 0.6f, 0.7f },
                new float[] { 0.05f, 0.05f, 0.05f, 0.05f, 0.05f, 0.05f, 0.05f, 0.05f },
                new float[8 * BaseSignalAudio.BandCount],
                new float[] { 0f, 0.01f, 0.02f, 0.03f, 0.04f, 0.05f, 0.06f, 0.07f }),
        };
        var header = new BaseSignalHeader(1, 15_360, 32_000, "Replay.mp4", @"D:\obs", 2560, 1440, 240, 1,
            new DateTimeOffset(2026, 11, 7, 15, 15, 43, TimeSpan.FromHours(9)));
        return new BaseSignals(grid, header, video, audio);
    }

    private static OutputReceipt CreateReceipt(string? outputPath = null) =>
        new(
            Guid.NewGuid(),
            outputPath ?? Path.Combine(Path.GetTempPath(), "clip.mp4"),
            "V1",
            "F1",
            new string('a', 64),
            128,
            "plan-1",
            1,
            DateTimeOffset.UtcNow,
            VerificationLevel.Standard,
            true,
            "src");
}
