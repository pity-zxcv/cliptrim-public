using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Time;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// mpv の JSON IPC を模した Fake 再生。実装が入るまで UI の再生・シーク・コマ送りを検証する。
/// 位置通知は専用タイマーで行い、UI 側は IUiDispatcher 経由で受け取る。
/// </summary>
public sealed class FakePlaybackController : IPlaybackController, IPlaybackTimeBaseConfigurator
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

    public long VideoEndPts { get; set; } = FakePacketIndexer.VideoFrameCount * 64;

    public event EventHandler<PlaybackPosition>? PositionChanged;

    public event EventHandler<PlaybackState>? StateChanged;

    public Task LoadAsync(string path, long startPts, bool paused, CancellationToken cancellationToken = default)
    {
        lock (_gate)
        {
            Path = path;
            _pts = Math.Clamp(startPts, 0, VideoEndPts);
            _lastTickUtc = DateTime.UtcNow;
            _state = paused ? PlaybackState.Paused : PlaybackState.Playing;
        }
        RaisePosition();
        RaiseState();
        return Task.CompletedTask;
    }

    public string? Path { get; private set; }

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

    public Task SetSpeedAsync(double speed, CancellationToken cancellationToken = default)
    {
        lock (_gate) _speed = Math.Clamp(speed, 0.25, 4.0);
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
        Task.FromResult(new PlaybackDiagnostics("d3d11va", "d3d11", "gpu", "wasapi", "mpv 0.42.0"));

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