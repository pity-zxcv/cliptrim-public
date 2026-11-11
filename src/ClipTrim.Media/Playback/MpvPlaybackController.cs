using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;
using ClipTrim.Media.Internal;
using ClipTrim.Media.Tools;

namespace ClipTrim.Media.Playback;

/// <summary>
/// 別プロセス mpv を JSON IPC で操作する <see cref="IPlaybackController"/> の実装
/// （technical-spec §2、design §6）。
/// <para>
/// アプリ側が操作の正本であり、mpv の OSD・標準キーバインド・端末入力は無効にする。
/// すべての要求は非同期で行い、UI スレッドで応答を待たない。要求の応答期限は既定 2 秒で、
/// 期限を超えた要求は <see cref="MediaToolException"/> として失敗させる（hang を検出できる）。
/// </para>
/// <para>
/// スレッド: <see cref="PositionChanged"/> と <see cref="StateChanged"/> は IPC の読み取りスレッドから
/// 発火する。UI の購読側は必ずディスパッチャーへ切り替えること。
/// </para>
/// </summary>
public sealed class MpvPlaybackController : IPlaybackController, IVideoHostAttacher, IPlaybackTimeBaseConfigurator, IPlaybackRecovery
{
    /// <summary>CPU デコードへ切り替えるときの --hwdec の値。</summary>
    private const string CpuHwdecMode = "no";
    private const int ObserveTimePosition = 1;
    private const int ObservePause = 2;
    private const int ObserveEofReached = 3;

    /// <summary>フレーム間隔が分からないときの seek 許容差。</summary>
    private const double DefaultSeekToleranceSeconds = 0.02;

    private const int ToolOutputTailCharacters = 8000;

    /// <summary>コマ送りの反映を待つ上限。</summary>
    private static readonly TimeSpan StepFrameTimeout = TimeSpan.FromMilliseconds(700);

    private static readonly TimeSpan StepFramePollInterval = TimeSpan.FromMilliseconds(10);

    /// <summary>シークが目標位置へ反映されるのを待つ上限。</summary>
    private static readonly TimeSpan SeekVerifyTimeout = TimeSpan.FromMilliseconds(1000);

    private static readonly TimeSpan SeekVerifyPollInterval = TimeSpan.FromMilliseconds(5);

    /// <summary>自動再接続を試す間隔の下限。この期間に 1 回だけ試す（再起動ループの防止）。</summary>
    private static readonly TimeSpan AutoReconnectCooldown = TimeSpan.FromSeconds(10);

    /// <summary>連続して自動再接続を試す上限。超えたら諦めて Failed を通知する。</summary>
    private const int MaximumConsecutiveAutoReconnects = 2;

    private readonly MpvLaunchOptions _options;

    /// <summary>実際の起動引数の元。<see cref="RestartWithoutHardwareDecodeAsync"/> で差し替える。</summary>
    private MpvLaunchOptions _launchOptions;

    private readonly MediaToolLocator _locator;
    private readonly object _sync = new();
    private readonly List<char> _toolOutputTail = new();

    private TimeBase _videoTimeBase;
    private Process? _process;
    private MpvIpcClient? _client;
    private PlaybackState _state = PlaybackState.Idle;
    private IntPtr _videoHostHandle;
    private int _disposed;
    private volatile bool _paused = true;
    private volatile bool _eofReached;
    private double? _pendingSeekTarget;
    private long _seekGeneration;
    private double _lastMediaSeconds;
    private string? _lastFailureMessage;
    private LoadRequest? _lastLoadRequest;
    private TaskCompletionSource<bool>? _fileLoadedCompletion;
    private string? _pipePath;
    private bool _shuttingDown;

    /// <summary>
    /// 自動再接続を直列化する。複数の呼び出しが同時に壊れた接続を見ても作り直しは 1 回にする。
    /// 待機ハンドルを作らない SemaphoreSlim なので明示的な破棄は不要。破棄すると
    /// 終了処理中の呼び出しに ObjectDisposedException を投げるため、あえて破棄しない。
    /// </summary>
    private readonly SemaphoreSlim _reconnectGate = new(1, 1);

    private DateTime _lastAutoReconnectAt = DateTime.MinValue;
    private int _consecutiveAutoReconnects;
    private int _autoReconnectCount;
    private int _lastRecoveryKind;
    private volatile bool _recovering;

    public MpvPlaybackController(MpvLaunchOptions? options = null, TimeBase? videoTimeBase = null, MediaToolLocator? locator = null)
    {
        _options = options ?? new MpvLaunchOptions();
        _launchOptions = _options;
        _videoHostHandle = _options.VideoWindowHandle;
        _videoTimeBase = videoTimeBase ?? TimeBase.Seconds;
        _locator = locator ?? MediaToolLocator.CreateDefault();
    }

    public PlaybackState State => _state;

    /// <summary>
    /// 映像 PTS の time_base。Desktop は <c>ProbeResult</c> の映像ストリームの time_base
    /// （本素材では 1/15360）を <see cref="Configure"/> で設定してから使う。
    /// 未設定のままだと PTS を秒として扱う。
    /// </summary>
    public TimeBase VideoTimeBase
    {
        get => _videoTimeBase;
        set => _videoTimeBase = value;
    }

    /// <summary>
    /// 映像の1フレーム分の tick。0 以外にすると、観測した秒から求めた PTS を
    /// この間隔の格子へ丸める。索引のフレーム PTS と表示を一致させたいときに使う。
    /// </summary>
    public long FrameDurationTicks { get; set; }

    public IntPtr VideoHostHandle => _videoHostHandle;

    /// <summary>起動した mpv のプロセス ID。未起動なら null。</summary>
    public int? ProcessId => _process is { HasExited: false } process ? process.Id : null;

    /// <summary>この起動専用の IPC パイプのパス。</summary>
    public string? PipePath => _pipePath;

    /// <summary>直近の失敗理由（日本語）。State が Failed のときの説明に使う。</summary>
    public string? LastFailureMessage => _lastFailureMessage;

    /// <summary>IPC の自動再接続を実行した回数（診断・試験用）。</summary>
    internal int AutoReconnectCount => Volatile.Read(ref _autoReconnectCount);

    /// <summary>
    /// 直近の自動復旧の種類（診断・試験用）。軽量復旧は IPC クライアントだけを作り直し、
    /// 重量復旧は mpv プロセスごと作り直す。
    /// </summary>
    internal PlaybackRecoveryKind LastRecoveryKind => (PlaybackRecoveryKind)Volatile.Read(ref _lastRecoveryKind);

    /// <summary>
    /// 接続が壊れた状態を試験から再現する。実際に行うのは現在の IPC 接続に「使用不可」の印を付けるだけで、
    /// 以降の IPC 操作が自動復旧の経路に入る。mpv の --input-ipc-server は同時に 1 クライアントしか
    /// 受け付けないため、プロセスを壊さずに接続だけを壊す手段がほかに無い。
    /// </summary>
    internal bool SimulateConnectionBroken(string reason)
    {
        var client = _client;
        if (client is null) return false;
        client.MarkBroken(reason);
        return true;
    }

    /// <summary>
    /// 自動復旧（軽量復旧・プロセス再起動）を有効にするか。既定は有効。
    /// 偽にすると、接続が壊れたときの例外をそのまま呼び出し側へ返す。
    /// 「書き込みが詰まった段階を、復旧に隠されずに観測する」ための試験・診断用の切り替え。
    /// </summary>
    internal bool AutoRecoveryEnabled { get; set; } = true;

    /// <summary>mpv の標準出力・標準エラーの末尾（起動失敗の原因調査用、最大 8000 文字）。</summary>
    public string ToolOutputTail
    {
        get
        {
            lock (_sync) return new string(_toolOutputTail.ToArray());
        }
    }

    public event EventHandler<PlaybackPosition>? PositionChanged;

    public event EventHandler<PlaybackState>? StateChanged;

    /// <summary>
    /// probe と索引の結果から、PTS の time_base とフレーム間隔を設定する
    /// （<see cref="IPlaybackTimeBaseConfigurator"/>）。索引完成後に Desktop が呼ぶ。
    /// </summary>
    public void Configure(TimeBase videoTimeBase, long frameDurationTicks = 0)
    {
        _videoTimeBase = videoTimeBase;
        FrameDurationTicks = frameDurationTicks;
    }

    public void AttachVideoHost(IntPtr videoHostHandle)
    {
        ThrowIfDisposed();
        _videoHostHandle = videoHostHandle;
        // 起動済みの場合は --wid を変えられないため、次の RestartAsync で反映する。
    }

    public async Task LoadAsync(string path, long startPts, bool paused, CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        if (string.IsNullOrWhiteSpace(path)) throw new ArgumentException("パスが空です", nameof(path));
        var fullPath = Path.GetFullPath(path);
        if (!File.Exists(fullPath)) throw new MediaInputException($"ファイルが見つかりません: {fullPath}");

        _lastLoadRequest = new LoadRequest(fullPath, startPts, paused);
        _eofReached = false;
        SetState(PlaybackState.Loading);

        var loaded = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        lock (_sync) _fileLoadedCompletion = loaded;

        try
        {
            await EnsureStartedAsync(cancellationToken).ConfigureAwait(false);
        }
        catch (Exception ex)
        {
            Fail("mpv を起動できませんでした。" + ex.Message, ex);
            throw;
        }

        try
        {
            await _client!.SendCommandAsync(new object?[] { "loadfile", fullPath, "replace" }, cancellationToken).ConfigureAwait(false);
            await loaded.Task.WaitAsync(_options.StartupTimeout, cancellationToken).ConfigureAwait(false);
        }
        catch (MpvCommandException ex)
        {
            Fail("mpv がファイルを受け付けませんでした: " + ex.Error, ex);
            throw new MediaToolException($"mpv がファイルを読み込めませんでした: {fullPath}", ex);
        }
        catch (TimeoutException ex)
        {
            Fail("mpv がファイルの読み込みを完了しませんでした。", ex);
            throw new MediaToolException(
                $"mpv が {_options.StartupTimeout.TotalSeconds:0.#} 秒以内に '{fullPath}' を読み込めませんでした。",
                ex);
        }

        await SetPauseAsync(paused, cancellationToken).ConfigureAwait(false);
        if (startPts != 0)
        {
            await SeekAsync(startPts, cancellationToken).ConfigureAwait(false);
        }
        else if (await TryGetDoubleAsync("time-pos", cancellationToken).ConfigureAwait(false) is { } position)
        {
            EmitPosition(position, !_paused);
        }

        SetState(paused ? PlaybackState.Paused : PlaybackState.Playing);
    }

    public async Task PlayAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();
        await SetPauseAsync(false, cancellationToken).ConfigureAwait(false);
        SetState(PlaybackState.Playing);
    }

    public async Task PauseAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();
        await SetPauseAsync(true, cancellationToken).ConfigureAwait(false);
        SetState(PlaybackState.Paused);
    }

    public async Task TogglePauseAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();
        var current = await TryGetPropertyAsync("pause", cancellationToken).ConfigureAwait(false);
        var isPaused = ReadBoolean(current) ?? current is null;
        await SetPauseAsync(!isPaused, cancellationToken).ConfigureAwait(false);
        SetState(isPaused ? PlaybackState.Playing : PlaybackState.Paused);
    }

    /// <summary>
    /// 映像 PTS（<see cref="VideoTimeBase"/> の tick）へ正確に移動する。
    /// 内部で秒へ換算し、mpv の <c>absolute+exact</c> シークを使う。世代番号が古い応答は捨てる。
    /// </summary>
    public async Task SeekAsync(long videoPts, CancellationToken cancellationToken = default)
    {
        EnsureReady();
        var seconds = _videoTimeBase.ToSeconds(videoPts);

        long generation;
        lock (_sync)
        {
            generation = ++_seekGeneration;
            _pendingSeekTarget = seconds;
        }

        try
        {
            await SendCommandWithRecoveryAsync(new object?[] { "seek", seconds, "absolute+exact" }, tolerateCommandError: false, cancellationToken).ConfigureAwait(false);
        }
        catch
        {
            lock (_sync)
            {
                if (_seekGeneration == generation) _pendingSeekTarget = null;
            }

            throw;
        }

        // 最後の要求を正確に適用する: mpv の seek は要求を積むだけで、反映は再生ループ側で進む。
        // time-pos が目標へ届くまで待ち、届いた位置だけを通知する（古い位置で表示を巻き戻さない）。
        var actual = await WaitForSeekPositionAsync(seconds, cancellationToken).ConfigureAwait(false);
        var isLatest = false;
        lock (_sync)
        {
            if (_seekGeneration == generation)
            {
                _pendingSeekTarget = null;
                if (actual is not null) _lastMediaSeconds = actual.Value;
                isLatest = true;
            }
        }

        if (isLatest && actual is not null)
        {
            EmitPosition(actual.Value, !_paused);
        }
    }

    /// <summary>
    /// フレーム単位のコマ送り。正で前進、負で後退。先に一時停止する。
    /// <para>
    /// 1 フレームのときは mpv の frame-step / frame-back-step を使い、time-pos が期待どおり動いたかを
    /// 必ず確認する。実測では <c>--vo=null</c> のヘッドレス構成で frame-back-step が成功応答を返しながら
    /// 位置を動かさなかった（前進は動く）。この場合は等価な「1 フレーム前への絶対シーク」へ切り替える。
    /// 2 フレーム以上は、そのほうが速く正確なので最初から絶対シークで移動する。
    /// </para>
    /// <para>
    /// 移動先は「現在のフレーム PTS + frames × フレーム間隔」をフレーム格子へ丸めた値。索引の
    /// <see cref="PacketIndex.NominalFrameDuration"/> と同じ格子なので、表示 PTS が索引のパケットと一致する。
    /// フレーム間隔が一定でない素材は <see cref="ClipTrim.Media.Probe.EligibilityValidator.ValidateIndex"/> が
    /// Blocking にするため、ここでは一定である前提を使う。
    /// </para>
    /// </summary>
    public async Task StepFramesAsync(int frames, CancellationToken cancellationToken = default)
    {
        EnsureReady();
        if (frames == 0) return;

        await SetPauseAsync(true, cancellationToken).ConfigureAwait(false);
        SetState(PlaybackState.Paused);

        var frameSeconds = await TryGetFrameDurationSecondsAsync(cancellationToken).ConfigureAwait(false);
        double? before = null;
        if (frames is 1 or -1 && frameSeconds is > 0)
        {
            before = await TryGetDoubleAsync("time-pos", cancellationToken).ConfigureAwait(false);
            var command = frames > 0 ? "frame-step" : "frame-back-step";
            await SendCommandWithRecoveryAsync(new object?[] { command }, tolerateCommandError: false, cancellationToken).ConfigureAwait(false);

            var after = await WaitForTimePositionChangeAsync(before, cancellationToken).ConfigureAwait(false);
            var expectedShift = frameSeconds.Value * frames;
            if (before is not null && after is not null
                && Math.Abs(after.Value - before.Value - expectedShift) <= frameSeconds.Value * 0.5)
            {
                EmitPosition(after.Value, false);
                return;
            }
        }

        await StepByExactSeekAsync(frames, frameSeconds, before, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>1 フレームの秒数。FrameDurationTicks が未設定なら mpv の container-fps から求める。</summary>
    private async Task<double?> TryGetFrameDurationSecondsAsync(CancellationToken cancellationToken)
    {
        if (FrameDurationTicks > 0)
        {
            var ticksPerSecond = (double)_videoTimeBase.Denominator / _videoTimeBase.Numerator;
            return FrameDurationTicks / ticksPerSecond;
        }

        var fps = await TryGetDoubleAsync("container-fps", cancellationToken).ConfigureAwait(false)
            ?? await TryGetDoubleAsync("estimated-vf-fps", cancellationToken).ConfigureAwait(false);
        return fps is > 0 ? 1.0 / fps.Value : null;
    }

    private async Task<double?> WaitForTimePositionChangeAsync(double? before, CancellationToken cancellationToken)
    {
        var deadline = DateTime.UtcNow + StepFrameTimeout;
        while (true)
        {
            var current = await TryGetDoubleAsync("time-pos", cancellationToken).ConfigureAwait(false);
            if (current is not null && (before is null || Math.Abs(current.Value - before.Value) > 1e-6)) return current;
            if (DateTime.UtcNow >= deadline) return current;
            await Task.Delay(StepFramePollInterval, cancellationToken).ConfigureAwait(false);
        }
    }

    private async Task StepByExactSeekAsync(int frames, double? frameSeconds, double? operationStartSeconds, CancellationToken cancellationToken)
    {
        var frameDuration = frameSeconds ?? (FrameDurationTicks > 0 ? 0 : 1.0 / 60.0);
        var frameTicks = FrameDurationTicks > 0
            ? FrameDurationTicks
            : Math.Max(1, _videoTimeBase.FromSeconds(frameDuration));

        var currentSeconds = operationStartSeconds
            ?? await TryGetDoubleAsync("time-pos", cancellationToken).ConfigureAwait(false)
            ?? _lastMediaSeconds;
        var currentPts = _videoTimeBase.FromSeconds(currentSeconds);
        var alignedPts = (long)Math.Round((double)currentPts / frameTicks, MidpointRounding.AwayFromZero) * frameTicks;
        var targetPts = alignedPts + (frames * frameTicks);
        if (targetPts < 0) targetPts = 0;

        await SeekAsync(targetPts, cancellationToken).ConfigureAwait(false);
    }

    public async Task SetSpeedAsync(double speed, CancellationToken cancellationToken = default)
    {
        EnsureReady();
        if (speed <= 0 || double.IsNaN(speed) || double.IsInfinity(speed))
        {
            throw new ArgumentOutOfRangeException(nameof(speed), speed, "再生速度は正の有限値で指定してください");
        }

        await SetPropertyAsync("speed", speed.ToString("0.########", CultureInfo.InvariantCulture), cancellationToken).ConfigureAwait(false);
    }

    /// <summary>
    /// クリップ範囲のループ。mpv の ab-loop-a / ab-loop-b は A 地点で再生を始め、B 地点に達したら A へ戻る
    /// ため、[inPts, outPtsExclusive) の意味になる。範囲は <see cref="VideoTimeBase"/> の tick で受け取る。
    /// </summary>
    public async Task SetLoopAsync(bool enabled, long inPts, long outPtsExclusive, CancellationToken cancellationToken = default)
    {
        EnsureReady();
        if (!enabled)
        {
            await SetPropertyAsync("ab-loop-a", "no", cancellationToken).ConfigureAwait(false);
            await SetPropertyAsync("ab-loop-b", "no", cancellationToken).ConfigureAwait(false);
            return;
        }

        if (outPtsExclusive <= inPts)
        {
            throw new ArgumentOutOfRangeException(nameof(outPtsExclusive), "ループ終了は開始より後である必要があります");
        }

        var startSeconds = _videoTimeBase.ToSeconds(inPts);
        var endSeconds = _videoTimeBase.ToSeconds(outPtsExclusive);
        await SetPropertyAsync("ab-loop-a", FormatSeconds(startSeconds), cancellationToken).ConfigureAwait(false);
        await SetPropertyAsync("ab-loop-b", FormatSeconds(endSeconds), cancellationToken).ConfigureAwait(false);
    }

    /// <summary>
    /// 試聴する音声トラックを切り替える。引数は ffprobe のストリーム番号だが、mpv の track id とは
    /// 別物なので track-list の ff-index で対応付ける。null で既定（auto）、見つからなければ no。
    /// </summary>
    public async Task SetAudioTrackAsync(int? audioStreamIndex, CancellationToken cancellationToken = default)
    {
        EnsureReady();
        if (audioStreamIndex is null)
        {
            await SetPropertyAsync("aid", "auto", cancellationToken).ConfigureAwait(false);
            return;
        }

        var trackList = await TryGetPropertyAsync("track-list", cancellationToken).ConfigureAwait(false);
        foreach (var track in EnumerateArrayElements(trackList))
        {
            if (!track.TryGetProperty("type", out var typeElement) || typeElement.ValueKind != JsonValueKind.String) continue;
            if (!string.Equals(typeElement.GetString(), "audio", StringComparison.OrdinalIgnoreCase)) continue;
            if (!track.TryGetProperty("ff-index", out var ffIndexElement)) continue;
            if (!ffIndexElement.TryGetInt32(out var ffIndex) || ffIndex != audioStreamIndex.Value) continue;
            if (!track.TryGetProperty("id", out var idElement) || !idElement.TryGetInt32(out var trackId)) continue;
            await SetPropertyAsync("aid", trackId.ToString(CultureInfo.InvariantCulture), cancellationToken).ConfigureAwait(false);
            return;
        }

        await SetPropertyAsync("aid", "no", cancellationToken).ConfigureAwait(false);
    }

    /// <summary>JSON の生テキスト（配列）から要素を取り出す。文档は呼び出し側で破棄する。</summary>
    private static IEnumerable<JsonElement> EnumerateArrayElements(string? rawJson)
    {
        if (string.IsNullOrWhiteSpace(rawJson)) return Array.Empty<JsonElement>();
        try
        {
            using var document = JsonDocument.Parse(rawJson);
            if (document.RootElement.ValueKind != JsonValueKind.Array) return Array.Empty<JsonElement>();
            return document.RootElement.EnumerateArray().Select(element => element.Clone()).ToList();
        }
        catch (JsonException)
        {
            return Array.Empty<JsonElement>();
        }
    }

    public async Task<int> GetVideoWidthAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();
        return await TryGetIntAsync("width", cancellationToken).ConfigureAwait(false) ?? 0;
    }

    public async Task<int> GetVideoHeightAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();
        return await TryGetIntAsync("height", cancellationToken).ConfigureAwait(false) ?? 0;
    }

    public async Task<PlaybackDiagnostics> GetDiagnosticsAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();
        var hwdec = await TryGetStringAsync("hwdec-current", cancellationToken).ConfigureAwait(false);
        var gpuContext = await TryGetStringAsync("current-gpu-context", cancellationToken).ConfigureAwait(false)
            ?? await TryGetStringAsync("gpu-context", cancellationToken).ConfigureAwait(false);
        var videoOutput = await TryGetStringAsync("current-vo", cancellationToken).ConfigureAwait(false);
        var audioDevice = await TryGetStringAsync("audio-device", cancellationToken).ConfigureAwait(false);
        var version = await TryGetStringAsync("mpv-version", cancellationToken).ConfigureAwait(false);
        return new PlaybackDiagnostics(hwdec, gpuContext, videoOutput, audioDevice, version);
    }

    /// <summary>現在の再生位置（秒）。シーク直後の実位置確認や表示に使う。</summary>
    public async Task<double?> GetTimePositionSecondsAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();
        return await TryGetDoubleAsync("time-pos", cancellationToken).ConfigureAwait(false);
    }

    /// <summary>現在の再生速度。</summary>
    public async Task<double?> GetSpeedAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();
        return await TryGetDoubleAsync("speed", cancellationToken).ConfigureAwait(false);
    }

    /// <summary>一時停止中かどうか。</summary>
    public async Task<bool?> GetPausedAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();
        var value = await TryGetPropertyAsync("pause", cancellationToken).ConfigureAwait(false);
        return ReadBoolean(value);
    }

    /// <summary>
    /// 現在の音声トラック指定（aid）。"no" または mpv の track id の文字列で返る。
    /// <para>
    /// 音声トラックが無効（aid=no）のとき、mpv は get_property aid に "property unavailable" を返す。
    /// これは aid が no であることと同義なので "no" に読み替える。
    /// </para>
    /// </summary>
    public async Task<string?> GetAidAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();

        // aid は「トラック指定」であり型が一定しない（"no" / "auto" / track id / null）。
        // get_property_string で文字列へ正規化して受け取る。
        try
        {
            var text = await SendCommandWithRecoveryAsync(new object?[] { "get_property_string", "aid" }, tolerateCommandError: false, cancellationToken).ConfigureAwait(false);
            return ReadString(text) ?? "no";
        }
        catch (MpvCommandException ex) when (ex.Error.Contains("unavailable", StringComparison.OrdinalIgnoreCase))
        {
            // 音声トラックが無効なときは property unavailable が返る。aid=no と同義。
            return "no";
        }
    }

    /// <summary>A-B ループの A / B 地点（秒）。未設定なら null。</summary>
    public async Task<(double? Start, double? End)> GetLoopPointsAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();
        var start = await TryGetDoubleAsync("ab-loop-a", cancellationToken).ConfigureAwait(false);
        var end = await TryGetDoubleAsync("ab-loop-b", cancellationToken).ConfigureAwait(false);
        return (start, end);
    }

    /// <summary>
    /// mpv の track-list をそのまま返す（JSON の生テキスト）。音声トラックの対応付け（ff-index と mpv の track id）を
    /// 確認するための診断用。
    /// </summary>
    public async Task<string?> GetTrackListAsync(CancellationToken cancellationToken = default)
    {
        EnsureReady();
        return await TryGetPropertyAsync("track-list", cancellationToken).ConfigureAwait(false);
    }

    /// <summary>生の IPC コマンドを送る（診断・検証用）。正式な操作は各メソッドを使うこと。</summary>
    public async Task RawCommandAsync(IReadOnlyList<object?> arguments, CancellationToken cancellationToken = default)
    {
        EnsureReady();
        await SendCommandWithRecoveryAsync(arguments, tolerateCommandError: false, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>IPC が応答するか。hang の検出に使う。</summary>
    public async Task<bool> IsResponsiveAsync(TimeSpan timeout, CancellationToken cancellationToken = default)
    {
        if (_client is null) return false;
        using var timeoutSource = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        timeoutSource.CancelAfter(timeout);
        try
        {
            await _client.SendCommandAsync(new object?[] { "get_property", "time-pos" }, timeoutSource.Token).ConfigureAwait(false);
            return true;
        }
        catch (OperationCanceledException)
        {
            return false;
        }
        catch (MpvCommandException)
        {
            // プロパティが一時的に取れないだけならプロセスは生きている。
            return true;
        }
        catch (MediaToolException)
        {
            return false;
        }
    }

    /// <summary>起動引数の元。CPU デコードへ切り替えた後は <c>HwdecMode</c> が "no" になる。</summary>
    public MpvLaunchOptions LaunchOptions => _launchOptions;

    /// <summary>現在ハードウェアデコードを使う設定か。</summary>
    public bool UsesHardwareDecode => !string.Equals(_launchOptions.HwdecMode, CpuHwdecMode, StringComparison.OrdinalIgnoreCase);

    /// <summary>
    /// mpv の異常終了・hang から復旧する（<see cref="IPlaybackRecovery.RestartAsync"/>）。自分が起動した
    /// プロセスだけを終了して起動し直し、直前の読み込み位置へ戻す
    /// （design §8「mpv の起動失敗・crash・hang から編集状態を失わず復旧」）。
    /// </summary>
    public async Task RestartAsync(CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        LoadRequest? request;
        double resumeSeconds;
        lock (_sync)
        {
            request = _lastLoadRequest;
            resumeSeconds = _lastMediaSeconds;
        }

        await ShutdownProcessAsync(cancellationToken).ConfigureAwait(false);
        _lastFailureMessage = null;
        SetState(PlaybackState.Idle);

        if (request is null) return;

        await LoadAsync(request.Path, request.StartPts, paused: true, cancellationToken).ConfigureAwait(false);
        if (resumeSeconds > 0)
        {
            await SeekAsync(_videoTimeBase.FromSeconds(resumeSeconds), cancellationToken).ConfigureAwait(false);
        }
    }

    /// <summary>
    /// ハードウェアデコードを使わずに起動し直す（ui-spec §9「GPU再生に失敗 → CPUで再生」）。
    /// <para>
    /// 起動オプションの <c>HwdecMode</c> だけを "no" に差し替えて <see cref="RestartAsync"/> と同じ手順で
    /// 再起動する。ウィンドウへの描画経路は変わらない。切り替え後は <see cref="LaunchOptions"/> が
    /// CPU 設定を返し、以降の再起動もその設定を引き継ぐ。
    /// </para>
    /// <para>既に CPU 設定のときは切り替えるものが無いので false。再起動そのものが失敗した場合は
    /// 設定を元へ戻して例外を伝える（呼び出し側は GPU 失敗の案内を出せる）。</para>
    /// </summary>
    public async Task<bool> RestartWithoutHardwareDecodeAsync(CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        if (string.Equals(_launchOptions.HwdecMode, CpuHwdecMode, StringComparison.OrdinalIgnoreCase)) return false;

        var previous = _launchOptions;
        _launchOptions = previous with { HwdecMode = CpuHwdecMode };
        try
        {
            // 復旧処理そのものはハードウェア設定時の RestartAsync と同じ経路を使う
            // （別 PID で起動し直し、直前のファイルと位置へ戻す）。
            await RestartAsync(cancellationToken).ConfigureAwait(false);
            return true;
        }
        catch
        {
            _launchOptions = previous;
            throw;
        }
    }

    public async ValueTask DisposeAsync()
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0) return;
        _shuttingDown = true;
        SetState(PlaybackState.Disposed);
        await ShutdownProcessAsync(CancellationToken.None).ConfigureAwait(false);
    }

    private async Task EnsureStartedAsync(CancellationToken cancellationToken)
    {
        if (_client is not null && !_client.IsBroken && _process is { HasExited: false } && !_shuttingDown) return;

        await ShutdownProcessAsync(CancellationToken.None).ConfigureAwait(false);
        _shuttingDown = false;

        var executablePath = await ResolveExecutableAsync(cancellationToken).ConfigureAwait(false);
        var pipeName = string.Create(CultureInfo.InvariantCulture, $"cliptrim-{Environment.ProcessId}-{Guid.NewGuid():N}");
        var pipePath = @"\\.\pipe\" + pipeName;
        var arguments = MpvLaunchOptions.BuildArguments(_launchOptions, pipePath, _videoHostHandle);

        lock (_sync)
        {
            _toolOutputTail.Clear();
        }

        var startInfo = ProcessRunner.CreateStartInfo(executablePath, arguments);
        Process process;
        try
        {
            process = ProcessRunner.StartProcess(startInfo);
        }
        catch (MediaToolException ex)
        {
            throw new MediaToolException("mpv を起動できませんでした。" + ex.Message, ex);
        }

        _process = process;
        _pipePath = pipePath;
        _ = CaptureToolOutputAsync(process);

        try
        {
            _client = await MpvIpcClient.ConnectAsync(pipePath, _options.StartupTimeout, _options.RequestTimeout, cancellationToken).ConfigureAwait(false);
        }
        catch (Exception)
        {
            ProcessRunner.Kill(process);
            throw;
        }

        _client.EventReceived += OnMpvEvent;
        _client.Closed += OnMpvClosed;

        try
        {
            await RegisterObserversAsync(_client, cancellationToken).ConfigureAwait(false);
        }
        catch (MediaToolException ex)
        {
            Fail("mpv の IPC を初期化できませんでした。", ex);
            throw;
        }
    }

    /// <summary>
    /// time-pos / pause / eof-reached の監視を登録する。接続を作り直したときは必ず呼び直す
    /// （observe_property は接続ごとの登録であり、新しい接続では無効になる）。
    /// </summary>
    private static async Task RegisterObserversAsync(MpvIpcClient client, CancellationToken cancellationToken)
    {
        await client.SendCommandAsync(new object?[] { "observe_property", ObserveTimePosition, "time-pos" }, cancellationToken).ConfigureAwait(false);
        await client.SendCommandAsync(new object?[] { "observe_property", ObservePause, "pause" }, cancellationToken).ConfigureAwait(false);
        await client.SendCommandAsync(new object?[] { "observe_property", ObserveEofReached, "eof-reached" }, cancellationToken).ConfigureAwait(false);
    }

    private async Task<string> ResolveExecutableAsync(CancellationToken cancellationToken)
    {
        if (!string.IsNullOrWhiteSpace(_options.ExecutablePath))
        {
            if (!File.Exists(_options.ExecutablePath)) throw new MediaToolException($"mpv が見つかりません: {_options.ExecutablePath}");
            return _options.ExecutablePath;
        }

        var path = _locator.FindExecutable(MediaToolKind.Mpv);
        if (path is not null) return path;

        // 見つからない場合だけ、詳細な日本語メッセージ付きの例外を作る。
        var tool = await _locator.ResolveAsync(MediaToolKind.Mpv, cancellationToken).ConfigureAwait(false);
        return tool.ExecutablePath;
    }

    private void OnMpvEvent(MpvEvent mpvEvent)
    {
        switch (mpvEvent.Name)
        {
            case "file-loaded":
                lock (_sync) _fileLoadedCompletion?.TrySetResult(true);
                break;

            case "end-file":
                HandleEndFile(mpvEvent.Data);
                break;

            case "property-change":
                HandlePropertyChange(mpvEvent);
                break;

            case "shutdown":
                if (!_shuttingDown) Fail("mpv が終了しました。", null);
                break;
        }
    }

    private void HandleEndFile(JsonElement? data)
    {
        var reason = data is { ValueKind: JsonValueKind.Object } payload
            && payload.TryGetProperty("reason", out var reasonElement)
            && reasonElement.ValueKind == JsonValueKind.String
            ? reasonElement.GetString()
            : null;

        if (string.Equals(reason, "error", StringComparison.OrdinalIgnoreCase))
        {
            string? detail = null;
            if (data is { } value && value.TryGetProperty("file_error", out var errorElement) && errorElement.ValueKind == JsonValueKind.String)
            {
                detail = errorElement.GetString();
            }

            var exception = detail is null ? null : new MediaToolException(detail);
            Fail("mpv がファイルを再生できませんでした。" + (detail ?? string.Empty), exception);
            lock (_sync) _fileLoadedCompletion?.TrySetException(new MediaToolException("mpv がファイルを読み込めませんでした。"));
            return;
        }

        if (string.Equals(reason, "eof", StringComparison.OrdinalIgnoreCase))
        {
            _eofReached = true;
            if (_state is PlaybackState.Playing or PlaybackState.Paused) SetState(PlaybackState.Paused);
        }
    }

    private void HandlePropertyChange(MpvEvent mpvEvent)
    {
        switch (mpvEvent.ObserveId)
        {
            case ObserveTimePosition:
                if (mpvEvent.Data is { ValueKind: JsonValueKind.Number } timeValue && timeValue.TryGetDouble(out var seconds))
                {
                    HandleObservedTimePosition(seconds);
                }

                break;

            case ObservePause:
                if (mpvEvent.Data is { ValueKind: JsonValueKind.True } or { ValueKind: JsonValueKind.False })
                {
                    _paused = mpvEvent.Data.Value.ValueKind == JsonValueKind.True;
                    if (_state is PlaybackState.Playing or PlaybackState.Paused)
                    {
                        SetState(_paused ? PlaybackState.Paused : PlaybackState.Playing);
                    }
                }

                break;

            case ObserveEofReached:
                _eofReached = mpvEvent.Data is { ValueKind: JsonValueKind.True };
                if (_eofReached && _state == PlaybackState.Playing) SetState(PlaybackState.Paused);
                break;
        }
    }

    private async Task<double?> WaitForSeekPositionAsync(double targetSeconds, CancellationToken cancellationToken)
    {
        var deadline = DateTime.UtcNow + SeekVerifyTimeout;
        double? last = null;
        while (true)
        {
            last = await TryGetDoubleAsync("time-pos", cancellationToken).ConfigureAwait(false);
            if (last is not null && Math.Abs(last.Value - targetSeconds) <= GetSeekToleranceSeconds()) return last;
            if (DateTime.UtcNow >= deadline) return last;
            await Task.Delay(SeekVerifyPollInterval, cancellationToken).ConfigureAwait(false);
        }
    }

    private void HandleObservedTimePosition(double seconds)
    {
        double? pending;
        lock (_sync) pending = _pendingSeekTarget;
        if (pending is not null)
        {
            // シーク中に届いた、シーク前の位置を表す値は捨てる（古い応答で表示を巻き戻さない）。
            if (Math.Abs(seconds - pending.Value) > GetSeekToleranceSeconds()) return;
            lock (_sync)
            {
                if (_pendingSeekTarget == pending) _pendingSeekTarget = null;
            }
        }

        EmitPosition(seconds, !_paused);
    }

    private double GetSeekToleranceSeconds()
    {
        if (FrameDurationTicks <= 0) return DefaultSeekToleranceSeconds;
        var frameSeconds = _videoTimeBase.ToSeconds(FrameDurationTicks);
        return frameSeconds > 0 ? Math.Min(DefaultSeekToleranceSeconds, frameSeconds * 0.5) : DefaultSeekToleranceSeconds;
    }

    private void OnMpvClosed(Exception? failure)
    {
        if (_shuttingDown || Volatile.Read(ref _disposed) != 0) return;

        // ここで State を Failed にしない。接続が切れただけなら、次の IPC 操作で
        // 自動再接続して元のコマンドを 1 回だけ再試行する（design §8 の「mpv の crash から
        // 編集状態を失わず復旧」）。自動再接続にも失敗したときだけ Fail で通知する。
        // 理由はクライアント側が BrokenReason として保持している。
        lock (_sync)
        {
            // 途中だったシークの目標は破棄する（新しい接続では位置から取り直す）。
            _pendingSeekTarget = null;
        }
    }

    private void EmitPosition(double seconds, bool isPlaying)
    {
        _lastMediaSeconds = seconds;
        var pts = _videoTimeBase.FromSeconds(seconds);
        var frameDuration = FrameDurationTicks;
        if (frameDuration > 1)
        {
            var frame = (long)Math.Round((double)pts / frameDuration, MidpointRounding.AwayFromZero);
            pts = frame * frameDuration;
        }

        try
        {
            PositionChanged?.Invoke(this, new PlaybackPosition(pts, _videoTimeBase, seconds, isPlaying));
        }
        catch (Exception)
        {
            // 購読側の例外で読み取りループを壊さない。
        }
    }

    private void SetState(PlaybackState state, string? failureMessage = null)
    {
        if (_state == state && failureMessage is null) return;
        _state = state;
        if (failureMessage is not null)
        {
            _lastFailureMessage = failureMessage;
            lock (_sync) _fileLoadedCompletion?.TrySetException(new MediaToolException(failureMessage));
        }

        try
        {
            StateChanged?.Invoke(this, state);
        }
        catch (Exception)
        {
            // 購読側の例外を無視する。
        }
    }

    private void Fail(string message, Exception? exception)
    {
        _lastFailureMessage = message;
        SetState(PlaybackState.Failed, message);
        if (exception is not null)
        {
            lock (_sync) _fileLoadedCompletion?.TrySetException(exception);
        }
    }

    private async Task SetPauseAsync(bool paused, CancellationToken cancellationToken)
    {
        _paused = paused;
        await SetPropertyAsync("pause", paused ? "yes" : "no", cancellationToken).ConfigureAwait(false);
    }

    /// <summary>
    /// プロパティを文字列で設定する。
    /// <para>
    /// mpv 0.42.0 の IPC は <c>set &lt;name&gt; &lt;value&gt;</c> の value を文字列として解釈する。
    /// JSON の数値（speed 2 など）や真偽値（pause true）を渡すと "invalid parameter" を返すことを実測で確認したため、
    /// 値は必ず不変カルチャーの文字列にして渡す。シークの位置引数のように mpv が数値を受ける API はそのまま数値で渡している。
    /// </para>
    /// </summary>
    private async Task SetPropertyAsync(string name, string value, CancellationToken cancellationToken)
    {
        await SendCommandWithRecoveryAsync(new object?[] { "set", name, value }, tolerateCommandError: false, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>
    /// IPC 経由の操作を送る。接続が使用不可になっていたら作り直して 1 回だけ再試行する。
    /// <para>
    /// 対象は利用者の操作（再生・シーク・コマ送り・速度・ループ・音声トラック・プロパティ取得）全般。
    /// 接続の作り直しは <see cref="RestartAsync"/>（別 PID で起動し、ファイルと位置を復帰）を使う。
    /// 再試行しても失敗した場合、または短期間に繰り返し切断された場合は、従来どおり
    /// <see cref="PlaybackState.Failed"/> と <see cref="LastFailureMessage"/> で通知する。
    /// </para>
    /// <para>
    /// 応答待ちの期限切れでは再接続しない（<see cref="MpvIpcClient.IsBroken"/> が偽のため）。
    /// mpv が重い処理中で一時的に応答が遅れただけの可能性があり、作り直すと再生状態を無駄に失う。
    /// </para>
    /// </summary>
    private async Task<string?> SendCommandWithRecoveryAsync(IReadOnlyList<object?> arguments, bool tolerateCommandError, CancellationToken cancellationToken)
    {
        var client = _client;
        if (client is null)
        {
            if (tolerateCommandError) return null;
            throw new MediaToolException("mpv が起動していません。先に LoadAsync を呼んでください。");
        }

        for (var attempt = 0; ; attempt++)
        {
            try
            {
                var result = await client.SendCommandAsync(arguments, cancellationToken).ConfigureAwait(false);
                if (attempt > 0) Volatile.Write(ref _consecutiveAutoReconnects, 0);
                return result;
            }
            catch (MpvCommandException)
            {
                if (tolerateCommandError) return null;
                throw;
            }
            catch (MediaToolException) when (client.IsBroken && attempt == 0 && !_recovering && AutoRecoveryEnabled)
            {
                var reason = client.BrokenReason ?? "接続が切断されました";
                if (!await TryAutoReconnectAsync(client, reason, cancellationToken).ConfigureAwait(false))
                {
                    // 失敗してよい要求（プロパティ取得など）は、従来どおり null を返して呼び出し元を止めない。
                    if (tolerateCommandError) return null;
                    throw;
                }

                var recovered = _client;
                if (recovered is null)
                {
                    if (tolerateCommandError) return null;
                    throw;
                }

                client = recovered;
                continue;
            }
            catch (MediaToolException)
            {
                // 再接続を試みない（応答待ちの期限切れ・再試行後・自動再接続中）場合。
                // 失敗してよい要求では null を返し、それ以外はそのまま伝える。
                if (tolerateCommandError) return null;
                throw;
            }
        }
    }

    /// <summary>
    /// 壊れた接続を作り直す。同時に呼ばれても再起動は 1 回にし、他の呼び出しは
    /// 新しい接続で再試行する。短期間の繰り返し切断では再起動を控え、Fail で通知する。
    /// </summary>
    private async Task<bool> TryAutoReconnectAsync(MpvIpcClient failedClient, string reason, CancellationToken cancellationToken)
    {
        await _reconnectGate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            // 別の呼び出しが先に作り直した場合は、その接続で再試行すればよい。
            if (!ReferenceEquals(_client, failedClient))
            {
                Volatile.Write(ref _consecutiveAutoReconnects, 0);
                return true;
            }

            if (Volatile.Read(ref _consecutiveAutoReconnects) >= MaximumConsecutiveAutoReconnects)
            {
                Fail($"mpv の IPC が繰り返し切断されました（{reason}）。自動再接続を中止しました。", null);
                return false;
            }

            var now = DateTime.UtcNow;
            if (_lastAutoReconnectAt != DateTime.MinValue && now - _lastAutoReconnectAt < AutoReconnectCooldown)
            {
                Fail(
                    $"mpv の IPC が短時間に繰り返し切断されました（{reason}）。自動再接続を控えました。"
                    + "再試行するか、CPU で再生をやり直してください。",
                    null);
                return false;
            }

            _lastAutoReconnectAt = now;
            Interlocked.Increment(ref _consecutiveAutoReconnects);
            Interlocked.Increment(ref _autoReconnectCount);

            _recovering = true;
            try
            {
                // 1) 軽量復旧: mpv プロセスはそのままで、IPC クライアントだけを作り直す。
                //    成功すれば再生位置も読み込み状態も失わない（数ミリ秒で戻る）。
                if (await TryReconnectClientAsync(reason, cancellationToken).ConfigureAwait(false))
                {
                    Volatile.Write(ref _lastRecoveryKind, (int)PlaybackRecoveryKind.ClientReconnect);
                    return true;
                }

                // 2) 重量復旧: プロセスを作り直し、直前のファイルと位置へ復帰する。
                await RestartAsync(cancellationToken).ConfigureAwait(false);
                Volatile.Write(ref _lastRecoveryKind, (int)PlaybackRecoveryKind.ProcessRestart);
                return true;
            }
            catch (Exception ex)
            {
                Fail($"mpv の IPC が切断されたため再接続しましたが失敗しました（{reason}）。", ex);
                return false;
            }
            finally
            {
                _recovering = false;
            }
        }
        finally
        {
            _reconnectGate.Release();
        }
    }

    /// <summary>軽量復旧で接続を試みる上限。動いている mpv なら数ミリ秒で繋がる。</summary>
    private static readonly TimeSpan ClientReconnectTimeout = TimeSpan.FromMilliseconds(400);

    /// <summary>
    /// 軽量復旧。mpv プロセスはそのままに、壊れた IPC クライアントを破棄して同じパイプへ接続し直す。
    /// <para>
    /// mpv の --input-ipc-server は、クライアントが切断したあとに別のクライアントの接続を受け付ける（実測）。
    /// そのため再生位置と読み込み状態を保ったまま復旧できる。接続し直したら observe_property を登録し直し、
    /// pause と time-pos を読み直して状態を同期する（シークはしない）。
    /// </para>
    /// <para>mpv のプロセスが終わっている場合や、新しい接続が張れない場合は false を返す。</para>
    /// </summary>
    private async Task<bool> TryReconnectClientAsync(string reason, CancellationToken cancellationToken)
    {
        var previous = _client;
        var pipePath = _pipePath;
        if (previous is null || string.IsNullOrEmpty(pipePath)) return false;

        // プロセスが終わっていれば軽量復旧は無意味。すぐ重量復旧へ回す。
        if (_process is null || _process.HasExited) return false;

        previous.EventReceived -= OnMpvEvent;
        previous.Closed -= OnMpvClosed;
        _client = null;

        // 途中だったシークの目標は破棄する（積んだ要求は新しい接続へ引き継げない）。
        lock (_sync) _pendingSeekTarget = null;

        try
        {
            // mpv は同時に 1 クライアントしか扱わないため、先に古いパイプを閉じる。
            await previous.DisposeAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // 壊れた接続の破棄は失敗してよい。
        }

        MpvIpcClient? reconnect = null;
        try
        {
            reconnect = await MpvIpcClient
                .ReconnectAsync(pipePath, ClientReconnectTimeout, _options.RequestTimeout, cancellationToken)
                .ConfigureAwait(false);

            reconnect.EventReceived += OnMpvEvent;
            reconnect.Closed += OnMpvClosed;
            _client = reconnect;

            await RegisterObserversAsync(reconnect, cancellationToken).ConfigureAwait(false);
            await ResyncStateAfterReconnectAsync(cancellationToken).ConfigureAwait(false);
            return true;
        }
        catch (Exception)
        {
            if (reconnect is not null)
            {
                reconnect.EventReceived -= OnMpvEvent;
                reconnect.Closed -= OnMpvClosed;
                try
                {
                    await reconnect.DisposeAsync().ConfigureAwait(false);
                }
                catch (Exception)
                {
                    // 破棄の失敗は無視する。
                }
            }

            if (ReferenceEquals(_client, reconnect)) _client = null;
            return false;
        }
    }

    /// <summary>
    /// 接続を作り直したあと、mpv 側の状態を読み直してアプリ側と合わせる。
    /// 位置は動かさない（シークしない）ので、編集中の再生位置はそのまま残る。
    /// </summary>
    private async Task ResyncStateAfterReconnectAsync(CancellationToken cancellationToken)
    {
        if (ReadBoolean(await TryGetPropertyAsync("pause", cancellationToken).ConfigureAwait(false)) is { } isPaused)
        {
            _paused = isPaused;
            if (_state is PlaybackState.Playing or PlaybackState.Paused)
            {
                SetState(isPaused ? PlaybackState.Paused : PlaybackState.Playing);
            }
        }

        if (await TryGetDoubleAsync("time-pos", cancellationToken).ConfigureAwait(false) is { } seconds)
        {
            EmitPosition(seconds, !_paused);
        }
    }

    private static string FormatSeconds(double seconds) => seconds.ToString("0.######", CultureInfo.InvariantCulture);

    private async Task<string?> TryGetPropertyAsync(string name, CancellationToken cancellationToken)
    {
        // 存在しないプロパティの取得は失敗してよい。接続が壊れていれば作り直して 1 回だけ再試行する。
        return await SendCommandWithRecoveryAsync(new object?[] { "get_property", name }, tolerateCommandError: true, cancellationToken).ConfigureAwait(false);
    }

    private async Task<double?> TryGetDoubleAsync(string name, CancellationToken cancellationToken)
    {
        var value = await TryGetPropertyAsync(name, cancellationToken).ConfigureAwait(false);
        return ReadDouble(value);
    }

    private async Task<int?> TryGetIntAsync(string name, CancellationToken cancellationToken)
    {
        var value = await TryGetPropertyAsync(name, cancellationToken).ConfigureAwait(false);
        return ReadInt(value);
    }

    private async Task<string?> TryGetStringAsync(string name, CancellationToken cancellationToken)
    {
        var value = await TryGetPropertyAsync(name, cancellationToken).ConfigureAwait(false);
        return ReadString(value);
    }

    /// <summary>JSON の生テキストから真偽を読む。</summary>
    private static bool? ReadBoolean(string? rawJson)
    {
        if (string.IsNullOrWhiteSpace(rawJson)) return null;
        return bool.TryParse(rawJson, out var value) ? value : null;
    }

    /// <summary>JSON の生テキストから数値を読む。</summary>
    private static double? ReadDouble(string? rawJson)
    {
        if (string.IsNullOrWhiteSpace(rawJson)) return null;
        return double.TryParse(rawJson, NumberStyles.Float, CultureInfo.InvariantCulture, out var value) ? value : null;
    }

    /// <summary>JSON の生テキストから整数を読む。</summary>
    private static int? ReadInt(string? rawJson)
    {
        if (string.IsNullOrWhiteSpace(rawJson)) return null;
        return int.TryParse(rawJson, NumberStyles.Integer, CultureInfo.InvariantCulture, out var value) ? value : null;
    }

    /// <summary>JSON の生テキストから文字列を読む（文字列なら内容、数字ならその文字）。</summary>
    private static string? ReadString(string? rawJson)
    {
        if (string.IsNullOrWhiteSpace(rawJson)) return null;
        try
        {
            return JsonSerializer.Deserialize<string>(rawJson);
        }
        catch (JsonException)
        {
            // 数値ならそのままの文字を返す（track id など）。
            return rawJson.StartsWith('"') ? null : rawJson;
        }
    }

    private async Task ShutdownProcessAsync(CancellationToken cancellationToken)
    {
        var client = _client;
        var process = _process;
        _client = null;
        _process = null;
        _pipePath = null;

        // 接続が既に壊れている場合、quit は届かないので正常終了を待つ意味がない。待ち時間を復旧に回す。
        var connectionBroken = client is null || client.IsBroken;

        if (client is not null)
        {
            client.EventReceived -= OnMpvEvent;
            client.Closed -= OnMpvClosed;
            try
            {
                using var quitSource = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
                quitSource.CancelAfter(_options.ShutdownTimeout);
                await client.SendCommandAsync(new object?[] { "quit" }, quitSource.Token).ConfigureAwait(false);
            }
            catch (Exception)
            {
                // quit が送れない場合は Kill へ進む。
            }
        }

        if (process is not null)
        {
            if (connectionBroken) ProcessRunner.Kill(process);

            try
            {
                using var exitSource = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
                exitSource.CancelAfter(_options.ShutdownTimeout);
                await process.WaitForExitAsync(exitSource.Token).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                // 期限内に終了しない場合は強制終了する（孤児を残さない）。
                ProcessRunner.Kill(process);
                try
                {
                    await process.WaitForExitAsync(CancellationToken.None).ConfigureAwait(false);
                }
                catch (Exception)
                {
                    // 以降は破棄だけ行う。
                }
            }
            catch (InvalidOperationException)
            {
            }

            process.Dispose();
        }

        if (client is not null)
        {
            await client.DisposeAsync().ConfigureAwait(false);
        }
    }

    private async Task CaptureToolOutputAsync(Process process)
    {
        var stdout = ReadTailAsync(process.StandardOutput);
        var stderr = ReadTailAsync(process.StandardError);
        await Task.WhenAll(stdout, stderr).ConfigureAwait(false);

        async Task ReadTailAsync(StreamReader reader)
        {
            try
            {
                while (true)
                {
                    var line = await reader.ReadLineAsync().ConfigureAwait(false);
                    if (line is null) break;
                    lock (_sync)
                    {
                        foreach (var character in line)
                        {
                            _toolOutputTail.Add(character);
                        }

                        _toolOutputTail.Add('\n');
                        var excess = _toolOutputTail.Count - ToolOutputTailCharacters;
                        if (excess > 0) _toolOutputTail.RemoveRange(0, excess);
                    }
                }
            }
            catch (Exception)
            {
                // 出力の取りこぼしは致命的ではない。
            }
        }
    }

    private void EnsureReady()
    {
        ThrowIfDisposed();
        if (_client is null) throw new MediaToolException("mpv が起動していません。先に LoadAsync を呼んでください。");
        if (_state is PlaybackState.Failed or PlaybackState.Disposed)
        {
            throw new MediaToolException("mpv が動作していません。" + (_lastFailureMessage ?? "RestartAsync で復旧できます。"));
        }
    }

    private void ThrowIfDisposed()
    {
        ObjectDisposedException.ThrowIf(Volatile.Read(ref _disposed) != 0, this);
    }

    private sealed record LoadRequest(string Path, long StartPts, bool Paused);
}

/// <summary>IPC の切断から自動復旧した方法。</summary>
internal enum PlaybackRecoveryKind
{
    /// <summary>まだ自動復旧していない。</summary>
    None = 0,

    /// <summary>mpv プロセスはそのままで、IPC クライアントだけを作り直した（軽量復旧）。</summary>
    ClientReconnect = 1,

    /// <summary>mpv プロセスごと作り直した（重量復旧）。</summary>
    ProcessRestart = 2,
}
