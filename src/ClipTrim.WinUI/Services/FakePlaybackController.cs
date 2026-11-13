using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// mpv の JSON IPC を模した Fake 再生。実装が入るまで UI の再生・シーク・コマ送りを検証する。
/// 位置通知は専用タイマーで行い、UI 側は IUiDispatcher 経由で受け取る。
/// </summary>
public sealed class FakePlaybackController : IPlaybackController, IPlaybackTimeBaseConfigurator, IPlaybackRecovery
{
    private TimeBase _videoTimeBase = FakeMediaProbe.SampleVideoTimeBase;
    private long _frameTicks = 64;

    private readonly object _gate = new();
    private readonly Timer _timer;
    private long _pts;
    private DateTime _lastTickUtc;
    private double _speed = 1.0;
    private bool _loop;
    private long _loopInPts;
    private long _loopOutPts = long.MaxValue;
    private PlaybackState _state = PlaybackState.Idle;
    private bool _disposed;

    public FakePlaybackController()
    {
        _timer = new Timer(OnTimer, null, 33, 33);
    }

    public PlaybackState State
    {
        get { lock (_gate) return _state; }
    }

    /// <summary>位置を自動で進めるか。性能測定では止めて、通知の発生回数を自分で決める。</summary>
    public bool AutoAdvance { get; set; } = true;

    /// <summary>LoadAsync にかける時間。mpv の起動＋loadfile＋最初のフレーム表示（実測約 400ms）を模す。</summary>
    public TimeSpan LoadDelay { get; set; } = TimeSpan.Zero;

    /// <summary>true なら LoadAsync が失敗する（GPU 再生失敗の導線を確認するため）。</summary>
    public bool FailOnLoad { get; set; }

    /// <summary>LoadAsync を呼ばれた回数。</summary>
    public int LoadCount { get; private set; }

    /// <summary>RestartAsync / RestartWithoutHardwareDecodeAsync の呼び出し回数。</summary>
    public int RestartCount { get; private set; }

    public int CpuRestartCount { get; private set; }

    /// <summary>現在ハードウェアデコードを使っているか（GetDiagnosticsAsync の hwdec-current 相当）。</summary>
    public bool HardwareDecode { get; private set; } = true;

    /// <summary>false にすると CPU への切り替えに失敗する実装を模す。</summary>
    public bool CpuFallbackSupported { get; set; } = true;

    /// <summary>再生側の最後の失敗理由（MpvPlaybackController.LastFailureMessage 相当）。</summary>
    public string? LastFailureMessage { get; set; }

    /// <summary>最後に読み込んだパス。</summary>
    public string? Path { get; private set; }

    /// <summary>最後に読み込んだ開始 PTS。</summary>
    public long LastLoadStartPts { get; private set; }

    /// <summary>このインスタンスに読み込まれたパスの一覧（出力ファイルを開いたことの確認に使う）。</summary>
    public List<string> LoadedPaths { get; } = new();

    public long VideoEndPts { get; set; } = FakePacketIndexer.VideoFrameCount * 64;

    public long CurrentPts
    {
        get { lock (_gate) return _pts; }
    }

    public event EventHandler<PlaybackPosition>? PositionChanged;

    public event EventHandler<PlaybackState>? StateChanged;

    public async Task LoadAsync(string path, long startPts, bool paused, CancellationToken cancellationToken = default)
    {
        if (LoadDelay > TimeSpan.Zero) await Task.Delay(LoadDelay, cancellationToken).ConfigureAwait(false);
        if (FailOnLoad) throw new InvalidOperationException("mpv を起動できませんでした（Fake）");

        lock (_gate)
        {
            Path = path;
            LoadedPaths.Add(path);
            LastLoadStartPts = startPts;
            LoadCount++;
            _pts = Math.Clamp(startPts, 0, VideoEndPts);
            _lastTickUtc = DateTime.UtcNow;
            _state = paused ? PlaybackState.Paused : PlaybackState.Playing;
        }
        RaisePosition();
        RaiseState();
    }

    /// <summary>索引から渡される映像の time_base とフレーム間隔（IPlaybackTimeBaseConfigurator）。</summary>
    public void Configure(TimeBase videoTimeBase, long frameDurationTicks = 0)
    {
        lock (_gate)
        {
            _videoTimeBase = videoTimeBase;
            if (frameDurationTicks > 0) _frameTicks = frameDurationTicks;
        }
    }

    public Task PlayAsync(CancellationToken cancellationToken = default)
    {
        lock (_gate)
        {
            if (_state == PlaybackState.Loading || _state == PlaybackState.Failed || _state == PlaybackState.Disposed) return Task.CompletedTask;
            _lastTickUtc = DateTime.UtcNow;
            _state = PlaybackState.Playing;
        }
        RaiseState();
        return Task.CompletedTask;
    }

    public Task PauseAsync(CancellationToken cancellationToken = default)
    {
        lock (_gate)
        {
            if (_state == PlaybackState.Playing) _state = PlaybackState.Paused;
        }
        RaiseState();
        return Task.CompletedTask;
    }

    public Task TogglePauseAsync(CancellationToken cancellationToken = default) =>
        State == PlaybackState.Playing ? PauseAsync(cancellationToken) : PlayAsync(cancellationToken);

    public Task SeekAsync(long videoPts, CancellationToken cancellationToken = default)
    {
        lock (_gate)
        {
            _pts = Math.Clamp(videoPts, 0, VideoEndPts);
            _lastTickUtc = DateTime.UtcNow;
            if (_state is PlaybackState.Idle or PlaybackState.Loading) _state = PlaybackState.Paused;
        }
        RaisePosition();
        return Task.CompletedTask;
    }

    public Task StepFramesAsync(int frames, CancellationToken cancellationToken = default)
    {
        lock (_gate)
        {
            _pts = Math.Clamp(_pts + (frames * _frameTicks), 0, VideoEndPts);
            _lastTickUtc = DateTime.UtcNow;
            _state = PlaybackState.Paused;
        }
        RaisePosition();
        RaiseState();
        return Task.CompletedTask;
    }

    /// <summary>最後に設定された再生速度（シャトル操作の検証に使う）。</summary>
    public double Speed
    {
        get { lock (_gate) return _speed; }
    }

    public Task SetSpeedAsync(double speed, CancellationToken cancellationToken = default)
    {
        lock (_gate) _speed = Math.Clamp(speed, 0.25, 8.0);
        return Task.CompletedTask;
    }

    public Task SetLoopAsync(bool enabled, long inPts, long outPtsExclusive, CancellationToken cancellationToken = default)
    {
        lock (_gate)
        {
            _loop = enabled;
            _loopInPts = Math.Max(0, inPts);
            _loopOutPts = Math.Max(_loopInPts + _frameTicks, outPtsExclusive);
        }
        return Task.CompletedTask;
    }

    public Task SetAudioTrackAsync(int? audioStreamIndex, CancellationToken cancellationToken = default) => Task.CompletedTask;

    public Task<int> GetVideoWidthAsync(CancellationToken cancellationToken = default) => Task.FromResult(2560);

    public Task<int> GetVideoHeightAsync(CancellationToken cancellationToken = default) => Task.FromResult(1440);

    public Task<PlaybackDiagnostics> GetDiagnosticsAsync(CancellationToken cancellationToken = default) =>
        Task.FromResult(new PlaybackDiagnostics(
            HardwareDecode ? "d3d11va" : "no",
            "d3d11",
            "gpu",
            "wasapi",
            "mpv 0.42.0"));

    // ---- IPlaybackRecovery（任意契約） ----

    public Task RestartAsync(CancellationToken cancellationToken = default)
    {
        RestartCount++;
        return RestartCoreAsync(cancellationToken);
    }

    public async Task<bool> RestartWithoutHardwareDecodeAsync(CancellationToken cancellationToken = default)
    {
        RestartCount++;
        if (!CpuFallbackSupported) return false;
        CpuRestartCount++;
        HardwareDecode = false;
        await RestartCoreAsync(cancellationToken).ConfigureAwait(false);
        return true;
    }

    private async Task RestartCoreAsync(CancellationToken cancellationToken)
    {
        var path = Path ?? FakeMediaProbe.SamplePath;
        long startPts;
        bool paused;
        lock (_gate)
        {
            startPts = _pts;
            paused = _state != PlaybackState.Playing;
            _state = PlaybackState.Idle;
        }
        await LoadAsync(path, startPts, paused, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>位置通知だけを発行する（性能測定で 240fps の通知を再現する）。</summary>
    public void PublishPosition(long videoPts, bool isPlaying)
    {
        lock (_gate)
        {
            _pts = Math.Clamp(videoPts, 0, VideoEndPts);
        }
        PositionChanged?.Invoke(this, new PlaybackPosition(_pts, _videoTimeBase, _videoTimeBase.ToSeconds(_pts), isPlaying));
    }

    /// <summary>状態だけを発行する（失敗状態の導線を確認する）。</summary>
    public void PublishState(PlaybackState state)
    {
        lock (_gate) _state = state;
        StateChanged?.Invoke(this, state);
    }

    public ValueTask DisposeAsync()
    {
        lock (_gate)
        {
            if (_disposed) return ValueTask.CompletedTask;
            _disposed = true;
            _state = PlaybackState.Disposed;
        }
        _timer.Dispose();
        return ValueTask.CompletedTask;
    }

    private void OnTimer(object? state)
    {
        lock (_gate)
        {
            if (_disposed || _state != PlaybackState.Playing) return;
            if (!AutoAdvance) return;
            var now = DateTime.UtcNow;
            var elapsed = (now - _lastTickUtc).TotalSeconds;
            _lastTickUtc = now;
            var ticks = elapsed * _speed * _videoTimeBase.Denominator / _videoTimeBase.Numerator;
            if (ticks <= 0) return;
            _pts += (long)ticks;

            if (_loop && _pts >= _loopOutPts)
            {
                _pts = _loopInPts;
            }
            else if (_pts >= VideoEndPts)
            {
                _pts = VideoEndPts;
                _state = PlaybackState.Paused;
                RaiseStateLocked();
            }
        }
        RaisePosition();
    }

    private void RaiseStateLocked() => _pendingState = true;

    private bool _pendingState;

    private void RaiseState()
    {
        _pendingState = false;
        StateChanged?.Invoke(this, State);
    }

    private void RaisePosition()
    {
        long pts;
        PlaybackState state;
        lock (_gate)
        {
            pts = _pts;
            state = _state;
        }
        PositionChanged?.Invoke(this, new PlaybackPosition(pts, _videoTimeBase, _videoTimeBase.ToSeconds(pts), state == PlaybackState.Playing));
        if (_pendingState) RaiseState();
    }
}
