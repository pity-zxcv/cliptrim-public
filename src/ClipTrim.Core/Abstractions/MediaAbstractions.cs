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

/// <summary>索引そのものと、索引から判明した保存可否。</summary>
public sealed record PacketIndexBuildOutcome(PacketIndex Index, EligibilityResult Eligibility);

/// <summary>索引側のBlocking判定まで返せる索引器。UIは保存可否をこの結果で決める。</summary>
public interface IValidatedPacketIndexer
{
    Task<PacketIndexBuildOutcome> BuildValidatedAsync(
        string path,
        IProgress<IndexProgress>? progress = null,
        CancellationToken cancellationToken = default);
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

/// <summary>
/// ホストが XAML のプレビュー placeholder の位置に映像 HWND を置くための契約。
/// 座標は XAML Island のクライアント座標（物理ピクセル）。technical-spec §2。
/// </summary>
public interface IPreviewSurfaceHost
{
    void SetPreviewRect(int x, int y, int width, int height);

    void SetPreviewVisible(bool visible);
}

/// <summary>
/// 映像領域（mpv の HWND）上で発生した入力のうち、UI 側へ返す必要があるもの。
/// Host がフォーカスを XAML へ戻したうえで呼ぶ。
/// </summary>
public interface IPreviewInputTarget
{
    void NotifyPreviewPointerPressed();

    void NotifyPreviewPointerWheel(int delta, bool control);
}

/// <summary>
/// OS のファイル/フォルダー選択。動画 HWND を隠す必要があるのはこの操作だけ（ui-spec §0）。
/// 実装はホスト側（Desktop）が持ち、選択中は再生を一時停止して映像 HWND を隠す。
/// </summary>
public interface IFileDialogService
{
    Task<string?> PickVideoAsync(CancellationToken cancellationToken = default);

    Task<string?> PickOutputFolderAsync(string? initialDirectory, CancellationToken cancellationToken = default);
}

/// <summary>
/// 端末内に保存する小さな設定。ネットワークへは送らない（ui-spec §3）。
/// </summary>
public interface IAppSettingsStore
{
    /// <summary>最後に選んだ保存先。未設定なら null。</summary>
    string? LastOutputDirectory { get; }

    void SetLastOutputDirectory(string? directory);

    /// <summary>
    /// 「末尾から N 秒を残す」の N（秒）。未設定なら 30。
    /// 後から足した設定なので、実装しない環境でも動くよう既定の実装を持たせている。
    /// </summary>
    int KeepLastSeconds => 30;

    void SetKeepLastSeconds(int seconds)
    {
    }

    /// <summary>学習が「提案」（レベル 1）に初めて届いたことを案内済みか（案内は 1 回だけ）。</summary>
    bool LevelOneNoticeShown => false;

    void SetLevelOneNoticeShown(bool shown)
    {
    }

    /// <summary>変更を永続化する。失敗しても例外にしない（次回起動時の既定に戻るだけ）。</summary>
    Task SaveAsync(CancellationToken cancellationToken = default);
}

/// <summary>OS のシェル操作（フォルダーを開く等）。</summary>
public interface IShellService
{
    /// <summary>エクスプローラーでフォルダー（またはファイルの場所）を開く。</summary>
    void OpenInExplorer(string path);
}

/// <summary>
/// UI ルートがホストに対して満たす契約。Desktop ホストはこの型で画面を操作する。
/// </summary>
public interface IAppShellView : IPreviewInputTarget
{
    /// <summary>映像 HWND を置く先を渡す。Loaded 前に呼ばれる。</summary>
    void AttachPreviewSurface(IPreviewSurfaceHost host);

    /// <summary>自前キャプション（最小化・最大化・閉じる・ドラッグ）の操作先を渡す。Loaded 前に呼ばれる。</summary>
    void AttachWindowChrome(IWindowChromeHost host);

    /// <summary>アプリ全体のキー入力を受け取る状態かどうか（OS ダイアログからの復帰時などに参照）。</summary>
    bool WantsKeyboardFocus { get; }
}

/// <summary>
/// 再生側へ映像の time_base とフレーム間隔を渡す。索引ができた後に呼ぶ。
/// mpv は秒でしか位置を返さないため、映像 PTS と画面表示を一致させるのに必要（technical-spec §2）。
/// </summary>
public interface IPlaybackTimeBaseConfigurator
{
    void Configure(TimeBase videoTimeBase, long frameDurationTicks = 0);
}

/// <summary>
/// 再生プロセスの復旧（technical-spec §2 / design §8「mpv の起動失敗・crash・hang から編集状態を失わず復旧」）。
/// <see cref="IPlaybackController"/> の必須契約ではない任意の拡張。
/// 実装していない場合は、呼び出し側は再読み込み（LoadAsync）へ退避する。
/// </summary>
public interface IPlaybackRecovery
{
    /// <summary>直前に読み込んだファイルと再生位置を保ったまま、再生プロセスを起動し直す。</summary>
    Task RestartAsync(CancellationToken cancellationToken = default);

    /// <summary>
    /// ハードウェアデコードを使わずに起動し直す（ui-spec §9「GPU再生に失敗 → CPUで再生」）。
    /// 切り替えられない実装は false を返す。
    /// </summary>
    Task<bool> RestartWithoutHardwareDecodeAsync(CancellationToken cancellationToken = default);
}

/// <summary>
/// ホスト（Desktop）から UI へ問題を通知するための口。UI スレッド以外から呼ばれても安全に実装する。
/// 例: 元動画を読み取り専用で保持できなかった（録画中）、保存先の空き不足の検出など。
/// </summary>
public interface IExternalNoticeSink
{
    void ShowProblem(string title, string detail);
}

/// <summary>まとめて生成したサムネイル 1 件の結果。</summary>
public sealed record ThumbnailBatchItem(
    ThumbnailRequest Request,
    ThumbnailResult Result,
    long ActualVideoPts,
    bool FromCache,
    TimeSpan Elapsed);

public sealed record ThumbnailBatchProgress(int Completed, int Total);

/// <summary>
/// 複数のサムネイルをまとめて生成する（タイムライン・ホバーの先回り取得用）。
/// 1 枚ずつ ffmpeg を起動すると固定費が積み上がるため、安全境界のフレームを 1 回の起動でまとめて取り出す。
/// 要求 PTS と実際に復号したフレームの PTS が異なる場合は <see cref="ThumbnailBatchItem.ActualVideoPts"/> に実値を返す。
/// </summary>
public interface IThumbnailBatchService
{
    Task<IReadOnlyList<ThumbnailBatchItem>> BatchAsync(
        IReadOnlyList<ThumbnailRequest> requests,
        IProgress<ThumbnailBatchProgress>? progress = null,
        CancellationToken cancellationToken = default);
}

/// <summary>ウィンドウのキャプション操作の状態。</summary>
public sealed record WindowChromeState(bool IsMaximized);

/// <summary>
/// ネイティブのタイトルバーを持たないウィンドウの操作（ドラッグ移動・最小化・最大化・閉じる）。
/// UI は自前のキャプション（ヘッダ）からこの契約を呼ぶ。ウィンドウのリサイズ枠はプラットフォームが持つ。
/// </summary>
public interface IWindowChromeHost
{
    bool IsMaximized { get; }

    /// <summary>ヘッダのドラッグ開始。システムの移動ループに入るので、スナップも有効になる。</summary>
    void BeginDragMove();

    void Minimize();

    void ToggleMaximize();

    void Close();

    event EventHandler<WindowChromeState>? StateChanged;
}
