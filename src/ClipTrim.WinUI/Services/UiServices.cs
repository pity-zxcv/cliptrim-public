using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Planning;
using ClipTrim.WinUI.Editing;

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
    /// 範囲編集セッションの生成方法。既定は UI 側の UiEditSession。
    /// Core の ClipListEditor が使える場合は <see cref="CoreEditSession"/> に差し替える。
    /// </summary>
    public Func<PacketIndex, CutPlanner, ClipSet?, IEditSession> EditSessionFactory { get; init; } =
        static (index, planner, initial) => new UiEditSession(index, planner, initial);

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