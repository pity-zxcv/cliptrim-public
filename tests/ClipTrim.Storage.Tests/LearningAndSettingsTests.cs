using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Learning;
using ClipTrim.Storage;
using Xunit;

namespace ClipTrim.Storage.Tests;

/// <summary>
/// 保存領域の構成（docs/auto-cut-learning-plan.md §4.1・I7）。
/// 学習データは cache/ の外にあり、容量上限の整理で消えないことを固定する。
/// </summary>
public sealed class ClipTrimPathsTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;

    public ClipTrimPathsTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "cliptrim-paths-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(_root);
        _paths = new ClipTrimPaths(Path.Combine(_root, "appdata"));
    }

    public void Dispose()
    {
        try
        {
            Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }

    [Fact]
    public void LearningDirectory_IsUnderBaseDirectoryAndOutsideCache()
    {
        Assert.Equal(Path.Combine(_paths.BaseDirectory, "learning"), _paths.LearningDirectory);
        Assert.Equal(_paths.BaseDirectory, Path.GetDirectoryName(_paths.LearningDirectory));

        // I7: 学習データは cache/ に置かない（CacheManager が容量上限で古いものから消すため）。
        Assert.NotEqual(_paths.CacheDirectory, _paths.LearningDirectory);
        Assert.False(IsUnder(_paths.CacheDirectory, _paths.LearningDirectory), "learning が cache の下にあります");
        Assert.False(IsUnder(_paths.LearningDirectory, _paths.CacheDirectory), "cache が learning の下にあります");
    }

    [Fact]
    public void LearningSubDirectories_MatchThePlannedLayout()
    {
        // 計画書 §4.1 の 4 つ。M1 以降はこのプロパティをそのまま使う。
        Assert.Equal(Path.Combine(_paths.LearningDirectory, "examples"), _paths.ExamplesDirectory);
        Assert.Equal(Path.Combine(_paths.LearningDirectory, "features"), _paths.FeaturesDirectory);
        Assert.Equal(Path.Combine(_paths.LearningDirectory, "pending"), _paths.PendingDirectory);
        Assert.Equal(Path.Combine(_paths.LearningDirectory, "models"), _paths.ModelsDirectory);

        foreach (var directory in new[]
                 {
                     _paths.ExamplesDirectory, _paths.FeaturesDirectory,
                     _paths.PendingDirectory, _paths.ModelsDirectory,
                 })
        {
            Assert.Equal(_paths.LearningDirectory, Path.GetDirectoryName(directory));
            Assert.False(IsUnder(_paths.CacheDirectory, directory), "学習データの置き場所が cache の下にあります: " + directory);
        }
    }

    [Fact]
    public void EnsureDirectories_CreatesLearningTree()
    {
        _paths.EnsureDirectories();

        Assert.True(Directory.Exists(_paths.LearningDirectory));
        Assert.True(Directory.Exists(_paths.ExamplesDirectory));
        Assert.True(Directory.Exists(_paths.FeaturesDirectory));
        Assert.True(Directory.Exists(_paths.PendingDirectory));
        Assert.True(Directory.Exists(_paths.ModelsDirectory));

        // 従来のディレクトリも同じ呼び出しで作られる（挙動を変えない）。
        Assert.True(Directory.Exists(_paths.SessionsDirectory));
        Assert.True(Directory.Exists(_paths.ReceiptsDirectory));
        Assert.True(Directory.Exists(_paths.CacheDirectory));
        Assert.True(Directory.Exists(_paths.PartialsDirectory));
    }

    [Fact]
    public void EnsureDirectories_IsIdempotent()
    {
        _paths.EnsureDirectories();
        File.WriteAllText(Path.Combine(_paths.ExamplesDirectory, "keep.json"), "{}");

        _paths.EnsureDirectories();

        Assert.True(File.Exists(Path.Combine(_paths.ExamplesDirectory, "keep.json")), "既存の学習データを消さない");
    }

    [Fact]
    public void BaseDirectoryConstructorArgument_IsHonored()
    {
        var custom = new ClipTrimPaths(Path.Combine(_root, "custom-root"));
        Assert.Equal(Path.GetFullPath(Path.Combine(_root, "custom-root")), custom.BaseDirectory);
        Assert.Equal(Path.Combine(custom.BaseDirectory, "learning"), custom.LearningDirectory);
    }

    [Fact]
    public async Task CacheManager_NeverDeletesLearningDirectory()
    {
        // I7 の根拠。キャッシュ上限を極端に小さくして整理を走らせても、
        // learning/ 配下は CacheManager の列挙対象にならない（消えない）。
        _paths.EnsureDirectories();
        var cache = new CacheManager(_paths, limitBytes: 1000);

        var examplePath = Path.Combine(_paths.ExamplesDirectory, "example.json");
        var modelPath = Path.Combine(_paths.ModelsDirectory, "active.json");
        await File.WriteAllTextAsync(examplePath, new string('e', 400));
        await File.WriteAllTextAsync(modelPath, new string('m', 400));
        // 学習データが「古い」状態でも消えないことを見る。
        File.SetLastWriteTimeUtc(examplePath, DateTime.UtcNow.AddDays(-30));
        File.SetLastWriteTimeUtc(modelPath, DateTime.UtcNow.AddDays(-30));

        for (var index = 0; index < 5; index++)
        {
            Assert.True(await cache.TryPutAsync("index", "f" + index.ToString(System.Globalization.CultureInfo.InvariantCulture) + ".bin", new byte[400]));
        }

        await cache.EnforceLimitAsync();
        Assert.True(File.Exists(examplePath), "キャッシュ整理で学習例が消えました");
        Assert.True(File.Exists(modelPath), "キャッシュ整理でモデルが消えました");
        Assert.True(cache.GetTotalBytes() <= 1000, "キャッシュの上限は従来どおり守る");
    }

    [Fact]
    public async Task CacheManagerClear_RemovesOnlyCache()
    {
        _paths.EnsureDirectories();
        var cache = new CacheManager(_paths);
        Assert.True(await cache.TryPutAsync("index", "a.bin", new byte[10]));

        var examplePath = Path.Combine(_paths.ExamplesDirectory, "example.json");
        await File.WriteAllTextAsync(examplePath, "{}");

        var removed = await cache.ClearAsync();

        Assert.True(removed >= 1);
        Assert.Empty(Directory.GetFiles(_paths.CacheDirectory, "*", SearchOption.AllDirectories));
        Assert.True(File.Exists(examplePath), "キャッシュ全消しでも学習データは残す");
    }

    private static bool IsUnder(string ancestor, string path)
    {
        var root = Path.TrimEndingDirectorySeparator(Path.GetFullPath(ancestor)) + Path.DirectorySeparatorChar;
        return Path.GetFullPath(path).StartsWith(root, StringComparison.OrdinalIgnoreCase);
    }
}

/// <summary>
/// 設定の原子保存（docs/auto-cut-learning-plan.md §2 A5）。
/// 途中まで書けた settings.json を残さないことと、失敗をログへ流すことを固定する。
/// </summary>
public sealed class AppSettingsStoreTests : IDisposable
{
    private readonly string _root;
    private readonly TempDirectory _temp;

    public AppSettingsStoreTests()
    {
        _temp = new TempDirectory("cliptrim-settings-");
        _root = _temp.Root;
    }

    public void Dispose() => _temp.Dispose();

    private ClipTrimPaths CreatePaths(string name)
    {
        var paths = new ClipTrimPaths(Path.Combine(_root, name, "appdata"));
        paths.EnsureDirectories();
        return paths;
    }

    private static string SettingsPath(ClipTrimPaths paths) => Path.Combine(paths.BaseDirectory, "settings.json");

    [Fact]
    public async Task SaveThenLoad_RoundTripsThroughANewInstance()
    {
        var paths = CreatePaths("roundtrip");
        var first = new AppSettingsStore(paths);
        first.SetLastOutputDirectory(Path.Combine(_root, "出力 先"));
        await first.SaveAsync();

        var second = new AppSettingsStore(paths);
        Assert.Equal(Path.Combine(_root, "出力 先"), second.LastOutputDirectory);
    }

    [Fact]
    public async Task KeepLastSecondsAndNotice_DefaultWhenMissing_AndRoundTrip()
    {
        // 古い settings.json（新しいキーが無い）は既定で読める。
        var paths = CreatePaths("keeplast");
        await File.WriteAllTextAsync(SettingsPath(paths), "{ \"SchemaVersion\": 1, \"LastOutputDirectory\": \"D:\\\\out\" }");
        var old = new AppSettingsStore(paths);
        Assert.Equal(30, old.KeepLastSeconds);
        Assert.False(old.LevelOneNoticeShown);
        Assert.Equal("D:\\out", old.LastOutputDirectory);

        old.SetKeepLastSeconds(90);
        old.SetLevelOneNoticeShown(true);
        await old.SaveAsync();
        var reloaded = new AppSettingsStore(paths);
        Assert.Equal(90, reloaded.KeepLastSeconds);
        Assert.True(reloaded.LevelOneNoticeShown);
        Assert.Equal("D:\\out", reloaded.LastOutputDirectory);

        // 範囲外は丸める（壊れた値で固まらない）。
        reloaded.SetKeepLastSeconds(-5);
        Assert.Equal(1, reloaded.KeepLastSeconds);
        await File.WriteAllTextAsync(SettingsPath(paths), "{ \"KeepLastSeconds\": 999999 }");
        Assert.Equal(30, new AppSettingsStore(paths).KeepLastSeconds);
    }

    [Fact]
    public async Task Save_KeepsSchemaVersionAndJsonShape()
    {
        var paths = CreatePaths("shape");
        var store = new AppSettingsStore(paths);
        store.SetLastOutputDirectory(Path.Combine(_root, "out"));
        await store.SaveAsync();

        var json = await File.ReadAllTextAsync(SettingsPath(paths));
        Assert.Contains("\"SchemaVersion\": 1", json, StringComparison.Ordinal);
        Assert.Contains("\"LastOutputDirectory\"", json, StringComparison.Ordinal);
        // 非 ASCII をそのまま書く従来の表記（UnsafeRelaxedJsonEscaping）を保つ。
        var japanese = new AppSettingsStore(paths);
        japanese.SetLastOutputDirectory(Path.Combine(_root, "日本語のフォルダー"));
        await japanese.SaveAsync();
        Assert.Contains("日本語のフォルダー", await File.ReadAllTextAsync(SettingsPath(paths)), StringComparison.Ordinal);
    }

    [Fact]
    public async Task Save_LeavesNoTempFiles()
    {
        var paths = CreatePaths("notemp");
        var store = new AppSettingsStore(paths);
        store.SetLastOutputDirectory(Path.Combine(_root, "out"));

        await store.SaveAsync();
        await store.SaveAsync();

        var files = Directory.GetFiles(paths.BaseDirectory).Select(Path.GetFileName).OrderBy(name => name, StringComparer.Ordinal).ToList();
        Assert.Equal(new[] { "settings.json" }, files);
        Assert.Empty(Directory.GetFiles(paths.BaseDirectory, "*.tmp-*"));
    }

    [Fact]
    public async Task Save_ReplacesExistingFileWithoutCorruption()
    {
        var paths = CreatePaths("replace");
        var store = new AppSettingsStore(paths);
        store.SetLastOutputDirectory(Path.Combine(_root, "first"));
        await store.SaveAsync();
        store.SetLastOutputDirectory(Path.Combine(_root, "second"));
        await store.SaveAsync();

        Assert.Equal(Path.Combine(_root, "second"), new AppSettingsStore(paths).LastOutputDirectory);
    }

    [Theory]
    [InlineData("{")]
    [InlineData("not json at all")]
    [InlineData("null")]
    [InlineData("{\"SchemaVersion\":1,\"LastOutputDirectory\":12345}")]
    public void Load_CorruptOrUnexpectedJson_FallsBackToDefaults(string json)
    {
        var paths = CreatePaths("corrupt-" + Guid.NewGuid().ToString("N"));
        File.WriteAllText(SettingsPath(paths), json);

        var store = new AppSettingsStore(paths);

        Assert.Null(store.LastOutputDirectory);
    }

    [Fact]
    public void Load_MissingFile_UsesDefaults()
    {
        var paths = CreatePaths("missing");
        var store = new AppSettingsStore(paths);
        Assert.Null(store.LastOutputDirectory);
    }

    [Fact]
    public void SetLastOutputDirectory_TreatsBlankAsUnset()
    {
        var paths = CreatePaths("blank");
        var store = new AppSettingsStore(paths);

        store.SetLastOutputDirectory("   ");
        Assert.Null(store.LastOutputDirectory);

        store.SetLastOutputDirectory(Path.Combine(_root, "out"));
        Assert.Equal(Path.Combine(_root, "out"), store.LastOutputDirectory);

        store.SetLastOutputDirectory(null);
        Assert.Null(store.LastOutputDirectory);
    }

    [Fact]
    public async Task Save_WhenWriteFails_CallsLogAndDoesNotThrow()
    {
        // 保存領域のルートをファイルで塞ぎ、ディレクトリを作れない状態にする。
        var blockedRoot = Path.Combine(_root, "blocked");
        File.WriteAllText(blockedRoot, "not a directory");
        var paths = new ClipTrimPaths(blockedRoot);

        var messages = new List<string>();
        var store = new AppSettingsStore(paths) { Log = messages.Add };
        store.SetLastOutputDirectory(Path.Combine(_root, "out"));

        await store.SaveAsync();

        Assert.Single(messages);
        Assert.Contains("settings", messages[0], StringComparison.Ordinal);
        // 設定はメモリ上では変わり、保存先の決定は続けられる。
        Assert.Equal(Path.Combine(_root, "out"), store.LastOutputDirectory);
    }

    [Fact]
    public async Task Save_WhenLogIsNotWired_StillDoesNotThrow()
    {
        var blockedRoot = Path.Combine(_root, "blocked-null");
        File.WriteAllText(blockedRoot, "not a directory");
        var store = new AppSettingsStore(new ClipTrimPaths(blockedRoot));
        store.SetLastOutputDirectory(Path.Combine(_root, "out"));

        await store.SaveAsync();

        Assert.Null(store.Log);
    }

    [Fact]
    public async Task CorruptFile_IsReplacedByNextSuccessfulSave()
    {
        var paths = CreatePaths("recover");
        File.WriteAllText(SettingsPath(paths), "{ broken");
        var store = new AppSettingsStore(paths);
        Assert.Null(store.LastOutputDirectory);

        store.SetLastOutputDirectory(Path.Combine(_root, "recovered"));
        await store.SaveAsync();

        Assert.Equal(Path.Combine(_root, "recovered"), new AppSettingsStore(paths).LastOutputDirectory);
    }
}

/// <summary>
/// 自動保存を UI スレッド外で行う（docs/auto-cut-learning-plan.md §2 A6）。
/// 保存内容は同期保存（SaveNow）と同一で、呼び出しを待たずにディスクへ書くことを固定する。
/// </summary>
public sealed class SessionStoreBackgroundSaveTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;
    private readonly SessionStore _store;

    public SessionStoreBackgroundSaveTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "cliptrim-bgsave-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(_root);
        _paths = new ClipTrimPaths(Path.Combine(_root, "appdata"));
        _paths.EnsureDirectories();
        _store = new SessionStore(_paths);
    }

    public void Dispose()
    {
        try
        {
            Directory.Delete(_root, recursive: true);
        }
        catch (IOException)
        {
        }
        catch (UnauthorizedAccessException)
        {
        }
    }

    private EditingSessionState CreateState(string sourcePath, long playhead, DateTimeOffset savedAt) => new(
        sourcePath,
        new SourceIdentity(sourcePath, "V1", "F1", 1000, DateTimeOffset.UtcNow, DateTimeOffset.UtcNow, "abc"),
        new List<ClipRangeSnapshot>
        {
            new(Guid.NewGuid().ToString("D"), "名前", "100", "200", "0", "128"),
        },
        null,
        playhead,
        2.5,
        savedAt);

    private string SessionFile() => Assert.Single(Directory.GetFiles(_paths.SessionsDirectory, "*.json"));

    [Fact]
    public async Task SaveAsync_WritesTheSameContentAsSaveNow()
    {
        var sourcePath = Path.Combine(_root, "録画 2026-11-07.mp4");
        var state = CreateState(sourcePath, 1234567890123L, DateTimeOffset.Now);

        await _store.SaveAsync(state);
        var asyncJson = await File.ReadAllTextAsync(SessionFile());

        _store.SaveNow(state);
        var syncJson = await File.ReadAllTextAsync(SessionFile());

        Assert.Equal(syncJson, asyncJson);
    }

    [Fact]
    public async Task SaveAsync_IsReadableImmediatelyAfterItCompletes()
    {
        var sourcePath = Path.Combine(_root, "immediate.mp4");
        await _store.SaveAsync(CreateState(sourcePath, 42, DateTimeOffset.Now));

        var loaded = await _store.TryLoadAsync(sourcePath);

        Assert.NotNull(loaded);
        Assert.Equal(42L, loaded!.PlayheadPts);
    }

    [Fact]
    public async Task SaveAsync_DoesNotWriteOnTheCallingThread()
    {
        // A6: 書き込み（flush ＋ 置換 retry の待ち）を呼び出しスレッドで行うと、UI スレッドから
        // 呼ぶ EditingSessionCoordinator.SaveAsync が編集のたびに止まる。ここでは保存先の実体を
        // 排他で開いて置換を失敗させ、その I/O が「呼び出しの外」で起きることを見る。
        // 呼び出しスレッドで書く実装なら、例外が SaveAsync から同期的に飛ぶ（Task が返らない）。
        var sourcePath = Path.Combine(_root, "offthread.mp4");
        await _store.SaveAsync(CreateState(sourcePath, 1, DateTimeOffset.Now));
        var destination = SessionFile();

        Task? saveTask;
        using (new FileStream(destination, FileMode.Open, FileAccess.Read, FileShare.None))
        {
            try
            {
                saveTask = _store.SaveAsync(CreateState(sourcePath, 2, DateTimeOffset.Now));
            }
            catch (IOException)
            {
                Assert.Fail("SaveAsync が書き込みを呼び出しスレッドで行っています（A6 の退行）");
                return;
            }

            await Assert.ThrowsAnyAsync<IOException>(() => saveTask);
        }

        // 失敗しても次の保存は通り、最後の状態が残る。
        await _store.SaveAsync(CreateState(sourcePath, 3, DateTimeOffset.Now));
        Assert.Equal(3L, (await _store.TryLoadAsync(sourcePath))!.PlayheadPts);
    }
    [Fact]
    public async Task SaveAsync_WhenCanceledBeforeStart_WritesNothing()
    {
        var sourcePath = Path.Combine(_root, "canceled.mp4");
        using var cts = new CancellationTokenSource();
        cts.Cancel();

        await Assert.ThrowsAnyAsync<OperationCanceledException>(
            () => _store.SaveAsync(CreateState(sourcePath, 1, DateTimeOffset.Now), cts.Token));

        Assert.Empty(Directory.GetFiles(_paths.SessionsDirectory, "*.json"));
        Assert.Null(await _store.TryLoadAsync(sourcePath));
    }

    [Fact]
    public async Task SaveAsync_SerializedWrites_ReadBackTheLastState()
    {
        // 保存は呼び出し順に直列化する。並行に書くと「古い状態が新しい状態を上書きする」
        // 順序逆転が起こりうる（デバウンス保存と切替時 flush が重なる場合）。
        var sourcePath = Path.Combine(_root, "serial.mp4");
        var tasks = new List<Task>();
        for (var index = 0; index < 8; index++)
        {
            tasks.Add(_store.SaveAsync(CreateState(sourcePath, index, DateTimeOffset.Now)));
        }

        await Task.WhenAll(tasks);

        var loaded = await _store.TryLoadAsync(sourcePath);
        Assert.NotNull(loaded);
        Assert.Equal(7L, loaded!.PlayheadPts);
        Assert.Empty(Directory.GetFiles(_paths.SessionsDirectory, "*.tmp-*"));
    }

    [Fact]
    public async Task SaveAsync_AfterSeveralSequentialSaves_KeepsTheLastValue()
    {
        var sourcePath = Path.Combine(_root, "sequential.mp4");
        for (var index = 0; index < 5; index++)
        {
            await _store.SaveAsync(CreateState(sourcePath, index, DateTimeOffset.Now));
        }

        var loaded = await _store.TryLoadAsync(sourcePath);
        Assert.Equal(4L, loaded!.PlayheadPts);
    }

    [Fact]
    public async Task SaveAsync_DoesNotLeakTempFilesUnderConcurrency()
    {
        var tasks = Enumerable.Range(0, 6)
            .Select(index => _store.SaveAsync(CreateState(Path.Combine(_root, "c" + index.ToString(System.Globalization.CultureInfo.InvariantCulture) + ".mp4"), index, DateTimeOffset.Now)))
            .ToArray();

        await Task.WhenAll(tasks);

        Assert.Equal(6, Directory.GetFiles(_paths.SessionsDirectory, "*.json").Length);
        Assert.Empty(Directory.GetFiles(_paths.SessionsDirectory, "*.tmp-*"));
    }

    [Fact]
    public async Task SaveNow_StillWorksSynchronouslyForShutdown()
    {
        // 終了時の最終 flush は同期のまま（A6 の対象外）。
        var sourcePath = Path.Combine(_root, "shutdown.mp4");
        _store.SaveNow(CreateState(sourcePath, 99, DateTimeOffset.Now));

        Assert.True(File.Exists(SessionFile()));
        Assert.Equal(99L, (await _store.TryLoadAsync(sourcePath))!.PlayheadPts);
    }

    [Fact]
    public async Task SaveNow_WaitsForPendingBackgroundSaveSoShutdownWins()
    {
        // 終了時の同期保存が、まだ走っている自動保存より後に書かれることを固定する。
        // 待たないと、遅れて終わった自動保存が終了直前の状態を古い内容で上書きする。
        var sourcePath = Path.Combine(_root, "shutdown-race.mp4");
        var pending = _store.SaveAsync(CreateState(sourcePath, 1, DateTimeOffset.Now));

        _store.SaveNow(CreateState(sourcePath, 999, DateTimeOffset.Now));
        await pending;

        Assert.Equal(999L, (await _store.TryLoadAsync(sourcePath))!.PlayheadPts);
    }

    [Fact]
    public async Task SaveAsync_RejectsNullState()
    {
        await Assert.ThrowsAsync<ArgumentNullException>(() => _store.SaveAsync(null!));
    }
}
/// <summary>
/// 設定に入れた自動化レベルの上限と、しきい値の設定（docs/auto-cut-learning-plan.md §5.7・§7.3）。
/// </summary>
/// <remarks>
/// 新しいキーを足しても、既存の <c>settings.json</c>（<c>SchemaVersion</c> 1・保存先だけ）は
/// そのまま読めることを固定する。ここで壊すと、利用者の保存先設定が消える。
/// </remarks>
public sealed class AppSettingsAutomationTests : IDisposable
{
    private readonly string _root;
    private readonly ClipTrimPaths _paths;

    public AppSettingsAutomationTests()
    {
        _root = Path.Combine(Path.GetTempPath(), "cliptrim-settings-automation-" + Guid.NewGuid().ToString("N"));
        _paths = new ClipTrimPaths(Path.Combine(_root, "appdata"));
        _paths.EnsureDirectories();
    }

    public void Dispose()
    {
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

    private static string SettingsPath(ClipTrimPaths paths) => Path.Combine(paths.BaseDirectory, "settings.json");

    [Fact]
    public async Task Cap_DefaultsToQueueAndRoundTrips()
    {
        var store = new AppSettingsStore(_paths);
        Assert.Equal(AutomationLevel.Queue, store.AutomationLevelCap);

        store.SetAutomationLevelCap(AutomationLevel.Suggest);
        await store.SaveAsync();

        var reloaded = new AppSettingsStore(_paths);
        Assert.Equal(AutomationLevel.Suggest, reloaded.AutomationLevelCap);
    }

    [Fact]
    public async Task Thresholds_DefaultWhenUnsetAndRoundTripWhenSet()
    {
        var store = new AppSettingsStore(_paths);
        Assert.Equal(AutomationThresholds.Default, store.AutomationThresholds);

        var changed = AutomationThresholds.Default with { DraftRecall = 0.75, SuggestExamples = 8 };
        store.SetAutomationThresholds(changed);
        await store.SaveAsync();

        var reloaded = new AppSettingsStore(_paths);
        Assert.Equal(changed, reloaded.AutomationThresholds);
    }

    [Fact]
    public async Task Thresholds_NullRestoresDefaults()
    {
        var store = new AppSettingsStore(_paths);
        store.SetAutomationThresholds(AutomationThresholds.Default with { DraftRecall = 0.75 });
        await store.SaveAsync();

        store.SetAutomationThresholds(null);
        await store.SaveAsync();

        Assert.Equal(AutomationThresholds.Default, new AppSettingsStore(_paths).AutomationThresholds);
    }

    [Fact]
    public async Task OldSettingsFile_WithoutNewKeys_LoadsDefaults()
    {
        // M0 までに書かれた設定（保存先だけ）。新しいキーが無いだけで壊れてはいない。
        await File.WriteAllTextAsync(
            SettingsPath(_paths),
            "{\n  \"SchemaVersion\": 1,\n  \"LastOutputDirectory\": \"D:\\\\out\"\n}");

        var store = new AppSettingsStore(_paths);

        Assert.Equal(@"D:\out", store.LastOutputDirectory);
        Assert.Equal(AutomationLevel.Queue, store.AutomationLevelCap);
        Assert.Equal(AutomationThresholds.Default, store.AutomationThresholds);
    }

    [Fact]
    public async Task NewKeys_DoNotChangeSchemaVersionOrExistingKeys()
    {
        var store = new AppSettingsStore(_paths);
        store.SetLastOutputDirectory(Path.Combine(_root, "出力 先"));
        store.SetAutomationLevelCap(AutomationLevel.Draft);
        store.SetAutomationThresholds(AutomationThresholds.Default with { QueueExamples = 40 });
        await store.SaveAsync();

        var json = await File.ReadAllTextAsync(SettingsPath(_paths));

        Assert.Contains("\"SchemaVersion\": 1", json, StringComparison.Ordinal);
        Assert.Contains("\"LastOutputDirectory\"", json, StringComparison.Ordinal);
        Assert.Contains("\"AutomationLevelCap\"", json, StringComparison.Ordinal);
        Assert.Contains("\"AutomationThresholds\"", json, StringComparison.Ordinal);
        Assert.Contains("出力 先", json, StringComparison.Ordinal);
        // 設定ファイルは 1 つだけ（一時ファイルを残さない）。
        Assert.Equal(new[] { "settings.json" }, Directory.GetFiles(_paths.BaseDirectory).Select(Path.GetFileName));
    }

[Fact]
    public async Task Store_AsAutomationLevelStore_RoundTripsCapAndThresholds()
    {
        IAutomationLevelStore store = new AppSettingsStore(_paths);
        Assert.Equal(AutomationLevel.Queue, store.Cap);
        Assert.Equal(AutomationThresholds.Default, store.Thresholds);

        store.SetCap(AutomationLevel.Draft);
        store.SetThresholds(AutomationThresholds.Default with { QueueExamples = 40 });
        await store.SaveAsync();

        var reloaded = new AppSettingsStore(_paths);
        Assert.Equal(AutomationLevel.Draft, reloaded.Cap);
        Assert.Equal(40, reloaded.Thresholds.QueueExamples);
        // 変えていない項目は既定のまま。
        Assert.Equal(AutomationThresholds.Default.SuggestExamples, reloaded.Thresholds.SuggestExamples);
    }

    [Fact]
    public async Task Store_SetThresholdsNull_RestoresDefaults()
    {
        IAutomationLevelStore store = new AppSettingsStore(_paths);
        store.SetThresholds(AutomationThresholds.Default with { SuggestRecall = 0.9 });
        await store.SaveAsync();

        store.SetThresholds(null);
        await store.SaveAsync();

        Assert.Equal(AutomationThresholds.Default, new AppSettingsStore(_paths).Thresholds);
    }

    [Theory]
    [InlineData("{\"SchemaVersion\":1,\"AutomationLevelCap\":99}")]
    [InlineData("{\"SchemaVersion\":1,\"AutomationLevelCap\":-1}")]
    [InlineData("{\"SchemaVersion\":1,\"AutomationLevelCap\":\"abc\"}")]
    [InlineData("{\"SchemaVersion\":1,\"AutomationLevelCap\":null}")]
    public async Task Cap_OutOfRangeValue_FallsBackToDefault(string json)
    {
        await File.WriteAllTextAsync(SettingsPath(_paths), json);

        var store = new AppSettingsStore(_paths);

        Assert.Equal(AutomationLevel.Queue, store.AutomationLevelCap);
    }
}
