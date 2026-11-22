using System.Diagnostics;
using System.Globalization;
using System.Text;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.Desktop.Services;
using ClipTrim.Media.Export;
using ClipTrim.Media.Probe;
using ClipTrim.Media.Tools;
using ClipTrim.Media.Win32;
using ClipTrim.Storage;
using Xunit;

namespace ClipTrim.IntegrationTests;

/// <summary>
/// 保存経路の障害回復（docs/implementation-notes §0s）。
/// </summary>
/// <remarks>
/// 容量不足・切断・強制終了を、保存トランザクションの差し込み口
/// （<see cref="IExportTransactionFactory"/>）と実ファイル操作で擬似的に起こす。
/// 素材は合成の一時コピーのみ。実素材は変更・削除しない。
/// 不変条件: 失敗した保存は成功扱いにしない・部分ファイルを残さない・元動画を壊さない。
/// </remarks>
public sealed class ExportFailureRecoveryTests
{
    // ---------- 容量不足・出力先の喪失 ----------

    /// <summary>保存開始時点で出力先が使えない（切断相当）場合は io-error で、出力もジャーナルも残さない。</summary>
    [Fact]
    public async Task Save_BlockedOutputDirectory_ReturnsIoErrorWithoutOutput()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await BuildPlanAsync(locator, workspace);

        // ドライブ喪失相当: 出力先の位置が「ファイル」になっていて作れない。
        var blocked = Path.Combine(workspace.Root, "blocked-out");
        File.WriteAllText(blocked, "not a directory", Encoding.UTF8);
        plan = plan with { OutputDirectory = blocked };

        var journal = new ExportJournal(workspace.Paths);
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new ExportTransactionFactory(journal),
            new OutputReceiptStore(workspace.Paths));
        var run = await exporter.RunAsync(plan);

        Assert.False(run.AllSucceeded);
        Assert.All(run.Clips, clip => Assert.Equal(ExportErrorCodes.IoError, clip.ErrorCode));
        Assert.Empty(journal.Load());
        Assert.True(File.Exists(plan.Source.CanonicalPath), "元動画が消えています");
    }

    /// <summary>書き込みの開始（partial 作成）で容量不足が起きた場合は io-error で、残骸を残さない。</summary>
    [Fact]
    public async Task Save_DiskFullAtBegin_ReturnsIoErrorWithoutOutput()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await BuildPlanAsync(locator, workspace);

        var journal = new ExportJournal(workspace.Paths);
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new FailingBeginFactory(
                new IOException("ディスクの空き容量が不足しています") { HResult = unchecked((int)0x80070070) }),
            new OutputReceiptStore(workspace.Paths));
        var run = await exporter.RunAsync(plan);

        Assert.False(run.AllSucceeded);
        Assert.All(run.Clips, clip => Assert.Equal(ExportErrorCodes.IoError, clip.ErrorCode));
        Assert.Empty(Directory.GetFiles(plan.OutputDirectory, "*.mp4"));
        Assert.Empty(Directory.GetFiles(plan.OutputDirectory, "*.cliptrim-partial*"));
        Assert.Empty(journal.Load());
        Assert.Empty(await new OutputReceiptStore(workspace.Paths).LoadAllAsync());
        Assert.True(File.Exists(plan.Source.CanonicalPath), "元動画が消えています");
    }

    /// <summary>
    /// 正式名への置き換え（rename）で容量不足・切断が起きた場合は io-error で、
    /// partial・成功扱いの出力・receipt を残さない。
    /// </summary>
    [Fact]
    public async Task Save_DiskFullAtCommit_ReturnsIoErrorAndCleansPartial()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await BuildPlanAsync(locator, workspace);

        var journal = new ExportJournal(workspace.Paths);
        var abortCount = 0;
        var persistCount = 0;
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new FailingCommitFactory(
                new ExportTransactionFactory(journal),
                new IOException("ディスクの空き容量が不足しています") { HResult = unchecked((int)0x80070070) },
                onAbort: () => abortCount++,
                onPersist: () => persistCount++),
            new OutputReceiptStore(workspace.Paths));
        var run = await exporter.RunAsync(plan);

        Assert.False(run.AllSucceeded);
        Assert.All(run.Clips, clip => Assert.Equal(ExportErrorCodes.IoError, clip.ErrorCode));
        Assert.Equal(plan.Clips.Count, abortCount);
        Assert.Equal(0, persistCount);
        Assert.Empty(Directory.GetFiles(plan.OutputDirectory, "*.mp4"));
        Assert.Empty(Directory.GetFiles(plan.OutputDirectory, "*.cliptrim-partial*"));
        Assert.Empty(journal.Load());
        Assert.Empty(await new OutputReceiptStore(workspace.Paths).LoadAllAsync());
        Assert.True(File.Exists(plan.Source.CanonicalPath), "元動画が消えています");
    }

    /// <summary>
    /// receipt 書き込みと rename の間で落ちた相当（receipt だけが残る）でも、
    /// その receipt は Standard のままなので元動画の削除は拒否される。
    /// </summary>
    [Fact]
    public async Task Save_FailureAfterReceiptWrite_KeepsSourceUndeletable()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await BuildPlanAsync(locator, workspace);
        var receipts = new OutputReceiptStore(workspace.Paths);

        var journal = new ExportJournal(workspace.Paths);
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new FailingCommitFactory(
                new ExportTransactionFactory(journal),
                new IOException("ドライブとの接続が失われました"),
                persistBeforeFailure: true),
            receipts);
        var run = await exporter.RunAsync(plan);

        Assert.False(run.AllSucceeded);
        Assert.All(run.Clips, clip => Assert.Equal(ExportErrorCodes.IoError, clip.ErrorCode));

        // receipt は残る（「出力があるのに記録が無い」より先に記録する順序のため）。
        var stored = await receipts.LoadAllAsync();
        Assert.Equal(plan.Clips.Count, stored.Count);
        Assert.All(stored, receipt => Assert.Equal(VerificationLevel.Standard, receipt.VerifiedLevel));

        // 失敗した保存なので出力は無い。receipt だけ残っていても削除は拒否される（fail-closed）。
        Assert.Empty(Directory.GetFiles(plan.OutputDirectory, "*.mp4"));
        var removal = new VerifiedSourceRemovalService(new SourceRemovalService(workspace.Paths), receipts);
        var result = await removal.RemoveSourceAsync(plan, run);
        Assert.False(result.Removed);
        Assert.True(File.Exists(plan.Source.CanonicalPath), "元動画が消えています");
    }

    /// <summary>
    /// 保存途中で書き込み先が掴まれて読み書きできなくなった（切断相当）場合、
    /// 失敗として返り成功扱いの出力を残さない。
    /// </summary>
    [Fact]
    public async Task Save_WriteTargetBecomesUnreadable_FailsWithoutCommittedOutput()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await BuildPlanAsync(locator, workspace);

        FileStream? holder = null;
        try
        {
            var journal = new ExportJournal(workspace.Paths);
            var exporter = new FfmpegExportService(
                locator,
                new OutputVerifier(locator),
                new FailingCommitFactory(
                    new ExportTransactionFactory(journal),
                    new IOException("never reached"),
                    afterBegin: transaction =>
                    {
                        // 切断相当: partial を排他で掴み、ffmpeg が書き込めない状態にする。
                        holder = new FileStream(transaction.PartialPath, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
                    }),
                new OutputReceiptStore(workspace.Paths));
            var run = await exporter.RunAsync(plan);

            Assert.False(run.AllSucceeded);
            Assert.All(run.Clips, clip => Assert.False(clip.Succeeded));
            Assert.DoesNotContain(Directory.GetFiles(plan.OutputDirectory, "*.mp4"), name => !name.Contains("cliptrim-partial"));
            Assert.True(File.Exists(plan.Source.CanonicalPath), "元動画が消えています");
        }
        finally
        {
            holder?.Dispose();
        }
    }

    /// <summary>入力ファイルが保存の直前に消えた（切断相当）場合は source-changed で全クリップ失敗する。</summary>
    [Fact]
    public async Task Save_SourceDisappearsBeforeWrite_FailsAllClips()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await BuildPlanAsync(locator, workspace);

        File.Delete(plan.Source.CanonicalPath);

        var journal = new ExportJournal(workspace.Paths);
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new ExportTransactionFactory(journal),
            new OutputReceiptStore(workspace.Paths));
        var run = await exporter.RunAsync(plan);

        Assert.False(run.AllSucceeded);
        Assert.All(run.Clips, clip => Assert.Equal(ExportErrorCodes.SourceChanged, clip.ErrorCode));
        Assert.Empty(Directory.GetFiles(plan.OutputDirectory, "*.mp4"));
        Assert.Empty(Directory.GetFiles(plan.OutputDirectory, "*.cliptrim-partial*"));
        Assert.Empty(journal.Load());
    }

    /// <summary>入力が別ファイルに置き換わった（切断後の再接続で実体が変わった相当）場合は source-changed。</summary>
    [Fact]
    public async Task Save_SourceReplacedBeforeWrite_FailsAllClips()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await BuildPlanAsync(locator, workspace);

        var sourcePath = plan.Source.CanonicalPath;
        File.Delete(sourcePath);
        File.WriteAllText(sourcePath, "別のファイルに置き換わった", Encoding.UTF8);

        var journal = new ExportJournal(workspace.Paths);
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new ExportTransactionFactory(journal),
            new OutputReceiptStore(workspace.Paths));
        var run = await exporter.RunAsync(plan);

        Assert.False(run.AllSucceeded);
        Assert.All(run.Clips, clip => Assert.Equal(ExportErrorCodes.SourceChanged, clip.ErrorCode));
        Assert.Empty(Directory.GetFiles(plan.OutputDirectory, "*.mp4"));
    }

    // ---------- 強制終了の残骸と再起動後の回復 ----------

    /// <summary>
    /// プロセスが落ちて partial とジャーナルだけが残った（強制終了相当）あと、
    /// 同じ範囲の次の保存は残骸を掃除して普通に成功する。
    /// </summary>
    [Fact]
    public async Task Save_AfterCrashWithPartialAndJournal_RecoversAndSucceeds()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await BuildPlanAsync(locator, workspace);
        var clip = plan.Clips.Single();

        // 強制終了相当: ジャーナルに記録され、partial が残り、リースは無い（プロセスがいない）。
        var journal = new ExportJournal(workspace.Paths);
        Directory.CreateDirectory(plan.OutputDirectory);
        var partialPath = Path.Combine(
            plan.OutputDirectory,
            "." + Path.GetFileNameWithoutExtension(clip.OutputFileName)
            + "." + clip.RangeId.ToString("N") + "." + Guid.NewGuid().ToString("N")
            + ".cliptrim-partial.mp4");
        await File.WriteAllBytesAsync(partialPath, new byte[] { 1, 2, 3 });
        var identity = Win32FileIdentityReader.Read(partialPath);
        journal.Add(new ExportJournalEntry(
            plan.PlanId,
            clip.RangeId.ToString("D"),
            Path.GetFullPath(plan.OutputDirectory),
            partialPath,
            clip.OutputFileName,
            identity.VolumeSerial,
            identity.FileId,
            identity.Size,
            DateTimeOffset.UtcNow.ToString("O", CultureInfo.InvariantCulture)));

        // 残骸の検出（起動時の確認経路）。
        var residuals = journal.FindResidual(plan.OutputDirectory);
        Assert.Single(residuals);

        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new ExportTransactionFactory(journal),
            new OutputReceiptStore(workspace.Paths));
        var run = await exporter.RunAsync(plan);

        Assert.True(run.AllSucceeded, FailureText(run));
        Assert.True(File.Exists(run.Clips.Single().OutputPath));
        Assert.Empty(Directory.GetFiles(plan.OutputDirectory, "*.cliptrim-partial*"));
        Assert.Empty(journal.Load());
        Assert.True(File.Exists(plan.Source.CanonicalPath), "元動画が消えています");
    }

    /// <summary>receipt が残るだけのクラッシュ状態（記録→置換の間に停止）からも、削除判定は拒否側に倒れる。</summary>
    [Fact]
    public async Task CrashBetweenReceiptAndRename_RemovalStaysRefused()
    {
        using var workspace = new TestWorkspace();
        var plan = CreateSyntheticPlan(workspace, "crash");
        var receipts = new OutputReceiptStore(workspace.Paths);
        var clip = plan.Clips.Single();

        // receipt だけが残った状態（正式名への置換は行われていない = 出力は存在しない）。
        await receipts.SaveAsync(new OutputReceipt(
            clip.RangeId,
            clip.OutputFileName,
            "volume",
            "file",
            new string('b', 64),
            32,
            plan.PlanId,
            plan.EditRevision,
            DateTimeOffset.UtcNow,
            VerificationLevel.Standard,
            true,
            plan.Source.Sha256));

        var run = Result(plan);
        var removal = new VerifiedSourceRemovalService(new SourceRemovalService(workspace.Paths), receipts);
        var result = await removal.RemoveSourceAsync(plan, run);

        Assert.False(result.Removed);
        Assert.True(File.Exists(plan.Source.CanonicalPath), "元動画が消えています");
    }

    // ---------- 長い日本語パスの保存・検証 ----------

    /// <summary>全角・空白・絵文字を含む 260 文字超のパスで、計画→保存→検証→receipt が通る。</summary>
    [Fact]
    public async Task Save_LongJapanesePath_ExportsVerifiesAndRecordsReceipt()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var fixture = await Fixtures.GetAsync(FixtureKind.WithAudio);

        var deep = CreateDeepDirectory(workspace.Root);
        var sourcePath = Path.Combine(deep, "録画 ２０２６年１１月 🎬.mp4");
        File.Copy(fixture, sourcePath);
        var outputDirectory = Path.Combine(deep, "出力先 clips 🎞️");
        Assert.True(Path.Combine(outputDirectory, "x").Length > 260, $"出力先が MAX_PATH 超えでない: {outputDirectory.Length}");

        var plan = await PlanHelper.BuildAsync(locator, sourcePath, outputDirectory, (1.0m, 4.0m));
        var receipts = new OutputReceiptStore(workspace.Paths);
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new ExportTransactionFactory(new ExportJournal(workspace.Paths)),
            receipts);
        var run = await exporter.RunAsync(plan);

        var clip = run.Clips.Single();
        Assert.True(
            run.AllSucceeded,
            clip.Verification is null
                ? FailureText(run)
                : string.Join(" / ", clip.Verification.Checks.Where(check => !check.Passed).Select(check => check.Code + "=" + check.Detail)));
        Assert.True(clip.Verification is { Passed: true });
        Assert.True(File.Exists(clip.OutputPath));
        Assert.True(clip.OutputPath.Length > 260, $"出力が MAX_PATH 超えでない: {clip.OutputPath.Length}");

        var receipt = await receipts.TryLoadAsync(plan.PlanId, clip.RangeId);
        Assert.NotNull(receipt);
        Assert.Equal(clip.OutputPath, receipt!.OutputPath);
        Assert.Empty(Directory.GetFiles(outputDirectory, "*.cliptrim-partial*"));
        Assert.True(File.Exists(sourcePath), "元動画が消えています");
    }

    // ---------- 削除の安全ゲート（合成コピーのみ） ----------

    /// <summary>強検証が実際に失敗した（出力改変）あとは、receipt が Standard のままなので削除を拒否する。</summary>
    [Fact]
    public async Task Removal_AfterFailedStrongVerification_IsRefused()
    {
        using var workspace = new TestWorkspace();
        var locator = MediaToolLocator.CreateDefault();
        var plan = await BuildPlanAsync(locator, workspace);
        var receipts = new OutputReceiptStore(workspace.Paths);
        var run = await ExportAsync(locator, workspace, plan, receipts);
        Assert.True(run.AllSucceeded, FailureText(run));
        var clip = run.Clips.Single();

        // 出力を 1 バイト改変してから強検証 → 不合格のまま。
        using (var stream = new FileStream(clip.OutputPath, FileMode.Open, FileAccess.ReadWrite, FileShare.None))
        {
            stream.Position = stream.Length / 2;
            var value = stream.ReadByte();
            stream.Position--;
            stream.WriteByte((byte)((value + 1) % 256));
        }

        var strong = new StrongVerificationService(new OutputVerifier(locator));
        await strong.StartStrongVerificationAsync(run, plan);
        var state = await WaitForStrongAsync(strong);
        Assert.False(state.Ready, "改変済みの出力なのに強検証が合格しています");

        // receipt は Standard のまま（Strong に更新されない）。
        var receipt = await receipts.TryLoadAsync(plan.PlanId, clip.RangeId);
        Assert.Equal(VerificationLevel.Standard, receipt!.VerifiedLevel);

        var removal = new VerifiedSourceRemovalService(new SourceRemovalService(workspace.Paths), receipts);
        var result = await removal.RemoveSourceAsync(plan, run);
        Assert.False(result.Removed);
        Assert.True(File.Exists(plan.Source.CanonicalPath), "元動画が消えています");
    }

    /// <summary>検証のあとで元動画が別実体に置き換わった（同名・同サイズ）なら削除しない。</summary>
    [Fact]
    public async Task Removal_WhenSourceReplacedWithDifferentFile_Refuses()
    {
        using var workspace = new TestWorkspace();
        var plan = CreateSyntheticPlan(workspace, "replaced");
        var store = new OutputReceiptStore(workspace.Paths);
        var clip = plan.Clips.Single();
        await store.SaveWithSourceAsync(StrongReceipt(plan, clip), plan.Source.CanonicalPath);

        // 検証後に同じパス・同じ内容へ別ファイルを置き換える（FileId が変わる）。
        File.Delete(plan.Source.CanonicalPath);
        await File.WriteAllBytesAsync(plan.Source.CanonicalPath, Enumerable.Repeat((byte)0x1, (int)plan.Source.Size).ToArray());
        var replaced = Win32FileIdentityReader.Read(plan.Source.CanonicalPath);
        Assert.NotEqual(plan.Source.FileId, replaced.FileId);

        var removal = new VerifiedSourceRemovalService(new SourceRemovalService(workspace.Paths), store);
        var result = await removal.RemoveSourceAsync(plan, Result(plan));

        Assert.False(result.Removed);
        Assert.Equal("source-changed", result.ErrorCode);
        Assert.True(File.Exists(plan.Source.CanonicalPath), "元動画が消えています");
    }

    /// <summary>元動画自体が消えているなら「削除できた」扱いにしない（source-missing）。</summary>
    [Fact]
    public async Task Removal_WhenSourceMissing_RefusesWithoutMarkingSuccess()
    {
        using var workspace = new TestWorkspace();
        var plan = CreateSyntheticPlan(workspace, "gone");
        var store = new OutputReceiptStore(workspace.Paths);
        var clip = plan.Clips.Single();
        await store.SaveWithSourceAsync(StrongReceipt(plan, clip), plan.Source.CanonicalPath);

        File.Delete(plan.Source.CanonicalPath);

        var removal = new VerifiedSourceRemovalService(new SourceRemovalService(workspace.Paths), store);
        var result = await removal.RemoveSourceAsync(plan, Result(plan));

        Assert.False(result.Removed);
        Assert.Equal("source-missing", result.ErrorCode);
    }

    // ---------- 差し込み口 ----------

    /// <summary>BeginAsync が失敗するファクトリ（出力先の喪失・容量不足相当）。</summary>
    private sealed class FailingBeginFactory : IExportTransactionFactory
    {
        private readonly Exception _error;

        public FailingBeginFactory(Exception error) => _error = error;

        public Task<IExportTransaction> BeginAsync(
            string outputDirectory, string planId, Guid rangeId, string desiredFileName,
            CancellationToken cancellationToken = default) =>
            Task.FromException<IExportTransaction>(_error);
    }

    /// <summary>CommitAsync が失敗するトランザクションを返すファクトリ（rename 中の容量不足・切断相当）。</summary>
    private sealed class FailingCommitFactory : IExportTransactionFactory
    {
        private readonly IExportTransactionFactory _inner;
        private readonly Exception _error;
        private readonly Action<IExportTransaction>? _afterBegin;
        private readonly Action? _onAbort;
        private readonly bool _persistBeforeFailure;
        private readonly Action? _onPersist;

        public FailingCommitFactory(
            IExportTransactionFactory inner,
            Exception error,
            Action<IExportTransaction>? afterBegin = null,
            Action? onAbort = null,
            bool persistBeforeFailure = false,
            Action? onPersist = null)
        {
            _inner = inner;
            _error = error;
            _afterBegin = afterBegin;
            _onAbort = onAbort;
            _persistBeforeFailure = persistBeforeFailure;
            _onPersist = onPersist;
        }

        public async Task<IExportTransaction> BeginAsync(
            string outputDirectory, string planId, Guid rangeId, string desiredFileName,
            CancellationToken cancellationToken = default)
        {
            var transaction = await _inner.BeginAsync(outputDirectory, planId, rangeId, desiredFileName, cancellationToken);
            _afterBegin?.Invoke(transaction);
            return new Transaction(transaction, this);
        }

        private sealed class Transaction : IExportTransaction
        {
            private readonly IExportTransaction _inner;
            private readonly FailingCommitFactory _parent;

            public Transaction(IExportTransaction inner, FailingCommitFactory parent)
            {
                _inner = inner;
                _parent = parent;
            }

            public string PartialPath => _inner.PartialPath;
            public string DesiredFileName => _inner.DesiredFileName;

            public Task<CommittedOutput> CommitAsync(CancellationToken cancellationToken = default) =>
                CommitAsync(null, cancellationToken);

            public async Task<CommittedOutput> CommitAsync(
                Func<CommittedOutput, CancellationToken, Task>? persistRecord,
                CancellationToken cancellationToken = default)
            {
                if (_parent._persistBeforeFailure && persistRecord is not null)
                {
                    _parent._onPersist?.Invoke();
                    await persistRecord(new CommittedOutput(
                        Path.Combine(Path.GetDirectoryName(PartialPath)!, DesiredFileName),
                        DesiredFileName,
                        Win32FileIdentityReader.Read(PartialPath)), cancellationToken);
                }

                throw _parent._error;
            }

            public async Task AbortAsync(CancellationToken cancellationToken = default)
            {
                _parent._onAbort?.Invoke();
                await _inner.AbortAsync(cancellationToken);
            }

            public async ValueTask DisposeAsync() => await _inner.DisposeAsync();
        }
    }

    // ---------- 共通の小物 ----------

    private static string CreateDeepDirectory(string root)
    {
        var directory = Path.Combine(root, "深いフォルダー");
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

    /// <summary>合成素材のコピーを元動画として、保存計画を作る（強検証・receipt 連携のある形）。</summary>
    private static async Task<ExportPlan> BuildPlanAsync(MediaToolLocator locator, TestWorkspace workspace)
    {
        var fixture = await Fixtures.GetAsync(FixtureKind.WithAudio);
        var sourceDirectory = Path.Combine(workspace.Root, "source");
        Directory.CreateDirectory(sourceDirectory);
        var sourcePath = Path.Combine(sourceDirectory, "source_copy.mp4");
        File.Copy(fixture, sourcePath, overwrite: true);

        var plan = await PlanHelper.BuildAsync(locator, sourcePath, workspace.OutputDirectory, (1.0m, 4.0m));
        var identity = Win32FileIdentityReader.Read(sourcePath);
        return plan with
        {
            Source = plan.Source with
            {
                VolumeSerial = identity.VolumeSerial,
                FileId = identity.FileId,
                Size = identity.Size,
                Sha256 = FileFingerprint.ComputeSha256(sourcePath),
            },
        };
    }

    /// <summary>ffprobe なしで作れる計画（削除ゲートの手前までの試験用）。元動画・出力は実ファイルを作る。</summary>
    private static ExportPlan CreateSyntheticPlan(TestWorkspace workspace, string id)
    {
        var outputDirectory = workspace.OutputDirectory;
        Directory.CreateDirectory(outputDirectory);
        var outputPath = Path.Combine(outputDirectory, id + "_clip01.mp4");
        File.WriteAllBytes(outputPath, Enumerable.Repeat((byte)0x2, 32).ToArray());

        var sourcePath = Path.Combine(workspace.Root, id + "_source.mp4");
        File.WriteAllBytes(sourcePath, Enumerable.Repeat((byte)0x1, 64).ToArray());
        var identity = Win32FileIdentityReader.Read(sourcePath);
        var source = new SourceIdentity(
            sourcePath,
            identity.VolumeSerial,
            identity.FileId,
            identity.Size,
            DateTimeOffset.UtcNow,
            DateTimeOffset.UtcNow,
            FileFingerprint.ComputeSha256(sourcePath));
        var clip = new ExportClip(
            Guid.NewGuid(),
            outputPath,
            "clip01",
            1,
            0,
            1,
            1,
            new VideoSelection(0, 0, 1, 0, 1),
            Array.Empty<AudioTrackSelection>(),
            2,
            2);
        return new ExportPlan(id, source, 1, 1, new TimeBase(1, 240), outputDirectory, new[] { clip }, DateTimeOffset.UtcNow);
    }

    private static OutputReceipt StrongReceipt(ExportPlan plan, ExportClip clip)
    {
        var identity = Win32FileIdentityReader.Read(clip.OutputFileName);
        return new OutputReceipt(
            clip.RangeId,
            clip.OutputFileName,
            identity.VolumeSerial,
            identity.FileId,
            FileFingerprint.ComputeSha256(clip.OutputFileName),
            identity.Size,
            plan.PlanId,
            plan.EditRevision,
            DateTimeOffset.UtcNow,
            VerificationLevel.Strong,
            true,
            plan.Source.Sha256);
    }

    private static ExportRunResult Result(ExportPlan plan) =>
        new(
            plan.PlanId,
            plan.Clips
                .Select(clip => new ExportClipResult(
                    clip.RangeId,
                    clip.OutputFileName,
                    true,
                    2,
                    new VerificationReport(DateTimeOffset.UtcNow, VerificationLevel.Strong, true, Array.Empty<VerificationCheck>(), "test", "1"),
                    null,
                    null))
                .ToList(),
            false,
            DateTimeOffset.UtcNow);

    private static async Task<ExportRunResult> ExportAsync(
        MediaToolLocator locator,
        TestWorkspace workspace,
        ExportPlan plan,
        OutputReceiptStore receipts)
    {
        var exporter = new FfmpegExportService(
            locator,
            new OutputVerifier(locator),
            new ExportTransactionFactory(new ExportJournal(workspace.Paths)),
            receipts);
        return await exporter.RunAsync(plan, progress: null, CancellationToken.None);
    }

    private static async Task<StrongVerificationState> WaitForStrongAsync(StrongVerificationService service)
    {
        var timeout = Stopwatch.StartNew();
        while (service.CurrentState.Running && timeout.Elapsed < TimeSpan.FromMinutes(5))
        {
            await Task.Delay(100);
        }

        return service.CurrentState;
    }

    private static string FailureText(ExportRunResult run) =>
        string.Join(" / ", run.Clips.Select(clip => $"{clip.ErrorCode}:{clip.ErrorMessage}"));
}
