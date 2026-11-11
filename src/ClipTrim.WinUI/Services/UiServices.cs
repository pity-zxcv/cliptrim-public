using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Planning;
using ClipTrim.WinUI.Editing;
using ClipTrim.WinUI.Hosting;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// UI が必要とするサービス一式。Desktop ホスト（本番実装）と、
/// 単体で画面を動かす Fake（<see cref="CreateFake"/>）を同じ形で差し替えられるようにする。
/// </summary>
public sealed record UiServices(
    IMediaProbe Probe,
    IPacketIndexer Indexer,
    IPlaybackController Playback,
    IThumbnailService Thumbnails,
    IWaveformService Waveform,
    IRecordingFolderService Recordings,
    IExportService Export,
    IStorageService Storage,
    ISessionStore Session,
    ISourceDeletionService SourceDeletion,
    ISourceRemovalService SourceRemoval,
    IFileDialogService Dialogs,
    IUiDispatcher Dispatcher,
    TimeProvider Time)
{
    /// <summary>
    /// 範囲編集セッションの生成方法。既定は Core の ClipListEditor への委譲（<see cref="CoreEditSession"/>）。
    /// 単体試験で別実装へ差し替えられるようにしている。
    /// </summary>
    public Func<PacketIndex, CutPlanner, ClipSet?, IEditSession> EditSessionFactory { get; init; } =
        static (index, planner, initial) => new CoreEditSession(index, planner, initial);

    /// <summary>
    /// 保存結果の「再生」で開く出力ファイルが存在するかの判定（ui-spec §5・§9）。
    /// ヘッドレス検証では Fake の出力パスを実在扱いに差し替える。
    /// </summary>
    public Func<string, bool> OutputFileExists { get; init; } = static path => File.Exists(path);

    /// <summary>
    /// まとめて生成するサムネイル（任意）。実装がある環境では、タイムラインの先回り取得を
    /// 1 回のバッチへまとめる。null のときは従来どおり 1 枚ずつ取得する。
    /// </summary>
    public IThumbnailBatchService? ThumbnailBatch { get; init; }

    /// <summary>
    /// 端末内の小さな設定（任意）。最後に選んだ保存先の記憶に使う。
    /// null のときは保存先を記憶せず、元動画のフォルダーClips を毎回使う。
    /// </summary>
    public IAppSettingsStore? Settings { get; init; }

    /// <summary>OS のシェル操作（任意）。null のときは「フォルダーを開く」を無効にする。</summary>
    public IShellService? Shell { get; init; }

    /// <summary>
    /// 再生側の最後の失敗理由（任意）。IPC の再接続上限に達したときなどに、
    /// 「なぜ止まったか」を通知帯の詳細として出す。null なら定型文だけを出す。
    /// </summary>
    public Func<string?>? PlaybackFailureMessage { get; init; }

    public IEditSession CreateEditSession(PacketIndex index, CutPlanner planner, ClipSet? initial) =>
        EditSessionFactory(index, planner, initial);

    /// <summary>Fake 一式。実ファイルを読まずに画面と操作を検証できる。</summary>
    public static UiServices CreateFake() => new(
        new FakeMediaProbe(),
        new FakePacketIndexer(),
        new FakePlaybackController(),
        new FakeThumbnailService(),
        new FakeWaveformService(),
        new FakeRecordingFolderService(),
        new FakeExportService(),
        new FakeStorageService(),
        new FakeSessionStore(),
        new FakeSourceDeletionService(),
        new FakeSourceRemovalService(),
        new FakeFileDialogService(),
        new ImmediateUiDispatcher(),
        TimeProvider.System);
}