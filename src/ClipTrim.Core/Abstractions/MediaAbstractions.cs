using ClipTrim.Core.Time;

namespace ClipTrim.Core.Abstractions;

/// <summary>ffprobe による基本解析結果。索引作りより先に UI へ出せる情報だけを持つ。</summary>
public sealed record ProbeResult(
    string Path,
    SourceIdentity Identity,
    IReadOnlyList<StreamDescriptor> Streams,
    TimeBase MovieTimeBase,
    EligibilityResult Eligibility,
    string ToolName,
    string ToolVersion)
{
    public StreamDescriptor? Video => Streams.FirstOrDefault(s => s.IsVideo);

    public IReadOnlyList<StreamDescriptor> AudioStreams => Streams.Where(s => s.IsAudio).ToList();
}

public sealed record IndexProgress(int PacketsRead, long BytesRead, long TotalBytes)
{
    public double Fraction => TotalBytes <= 0 ? 0 : Math.Clamp((double)BytesRead / TotalBytes, 0, 1);
}

/// <summary>解析（ffprobe JSON）。</summary>
public interface IMediaProbe
{
    Task<ProbeResult> ProbeAsync(string path, CancellationToken cancellationToken = default);
}

/// <summary>パケット索引の構築。全体を文字列としてメモリーへ保持しない（technical-spec §5）。</summary>
public interface IPacketIndexer
{
    Task<PacketIndex> BuildAsync(string path, IProgress<IndexProgress>? progress = null, CancellationToken cancellationToken = default);
}

public enum PlaybackState
{
    Idle,
    Loading,
    Paused,
    Playing,
    Failed,
    Disposed,
}

public sealed record PlaybackPosition(long VideoPts, TimeBase VideoTimeBase, double MediaSeconds, bool IsPlaying)
{
    public double VideoSeconds => VideoTimeBase.ToSeconds(VideoPts);
}

/// <summary>
/// 再生の正本はアプリ側。mpv の OSD・標準キーバインドは使わない（technical-spec §2）。
/// 実装は別プロセス mpv の JSON IPC。
/// </summary>
public interface IPlaybackController : IAsyncDisposable
{
    PlaybackState State { get; }

    event EventHandler<PlaybackPosition>? PositionChanged;

    event EventHandler<PlaybackState>? StateChanged;

    Task LoadAsync(string path, long startPts, bool paused, CancellationToken cancellationToken = default);

    Task PlayAsync(CancellationToken cancellationToken = default);

    Task PauseAsync(CancellationToken cancellationToken = default);

    Task TogglePauseAsync(CancellationToken cancellationToken = default);

    /// <summary>正確なシーク。世代番号で古い応答を破棄する（technical-spec §2）。</summary>
    Task SeekAsync(long videoPts, CancellationToken cancellationToken = default);

    Task StepFramesAsync(int frames, CancellationToken cancellationToken = default);

    Task SetSpeedAsync(double speed, CancellationToken cancellationToken = default);

    /// <summary>クリップ範囲のループ。inclusive start / exclusive end。</summary>
    Task SetLoopAsync(bool enabled, long inPts, long outPtsExclusive, CancellationToken cancellationToken = default);

    Task SetAudioTrackAsync(int? audioStreamIndex, CancellationToken cancellationToken = default);

    Task<int> GetVideoWidthAsync(CancellationToken cancellationToken = default);

    Task<int> GetVideoHeightAsync(CancellationToken cancellationToken = default);

    /// <summary>実際に使われているデコード方式（hwdec-current など）。GPU 選択の検証に使う。</summary>
    Task<PlaybackDiagnostics> GetDiagnosticsAsync(CancellationToken cancellationToken = default);
}

public sealed record PlaybackDiagnostics(string? HwdecCurrent, string? GpuContext, string? VideoOutput, string? AudioDevice, string? MpvVersion)
{
    public bool UsesHardwareDecode => !string.IsNullOrEmpty(HwdecCurrent) && !string.Equals(HwdecCurrent, "no", StringComparison.OrdinalIgnoreCase);
}

public sealed record ThumbnailRequest(string Path, long VideoPts, TimeBase VideoTimeBase, int MaxWidth);

public sealed record ThumbnailResult(byte[] BgraPixels, int Width, int Height)
{
    public static readonly ThumbnailResult Empty = new(Array.Empty<byte>(), 0, 0);

    public bool IsEmpty => Width <= 0 || Height <= 0;
}

/// <summary>サムネイル生成。再生用 mpv のシークで代用しない（technical-spec §3）。</summary>
public interface IThumbnailService
{
    Task<ThumbnailResult> GetAsync(ThumbnailRequest request, CancellationToken cancellationToken = default);
}

public sealed record WaveformData(float[] Peaks, int BucketCount);

/// <summary>音声波形。低優先度で生成する。</summary>
public interface IWaveformService
{
    Task<WaveformData?> GetAsync(string path, int buckets, CancellationToken cancellationToken = default);
}

/// <summary>同フォルダーの前後録画（ui-spec §3）。</summary>
public sealed record RecordingListItem(string Path, string FileName, long Size, DateTimeOffset LastWriteTime, bool IsWriting);

public interface IRecordingFolderService
{
    Task<IReadOnlyList<RecordingListItem>> ListAsync(string currentPath, CancellationToken cancellationToken = default);
}
