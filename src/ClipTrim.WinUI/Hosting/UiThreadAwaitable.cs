using System.Runtime.CompilerServices;

namespace ClipTrim.WinUI.Hosting;

/// <summary>
/// await の継続そのものを UI スレッドへ配送する。TaskCompletionSource を UI から完了させても、
/// 呼び出し側の ConfigureAwait(false) により継続がスレッドプールへ移る問題を避ける。
/// </summary>
public readonly struct UiThreadAwaitable
{
    private readonly IUiDispatcher _dispatcher;

    public UiThreadAwaitable(IUiDispatcher dispatcher) =>
        _dispatcher = dispatcher ?? throw new ArgumentNullException(nameof(dispatcher));

    public UiThreadAwaiter GetAwaiter() => new(_dispatcher);

    /// <summary>呼び出し側の既存表記との互換用。UI へ移す動作は変えない。</summary>
    public UiThreadAwaitable ConfigureAwait(bool continueOnCapturedContext) => this;
}

public readonly struct UiThreadAwaiter : ICriticalNotifyCompletion
{
    private readonly IUiDispatcher _dispatcher;

    internal UiThreadAwaiter(IUiDispatcher dispatcher) => _dispatcher = dispatcher;

    public bool IsCompleted => _dispatcher.IsOnUiThread;

    public void GetResult()
    {
    }

    public void OnCompleted(Action continuation) => Schedule(continuation);

    public void UnsafeOnCompleted(Action continuation) => Schedule(continuation);

    private void Schedule(Action continuation)
    {
        ArgumentNullException.ThrowIfNull(continuation);
        if (_dispatcher.IsOnUiThread) continuation();
        else _dispatcher.Post(continuation);
    }
}
