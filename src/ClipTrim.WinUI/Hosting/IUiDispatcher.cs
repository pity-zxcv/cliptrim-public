namespace ClipTrim.WinUI.Hosting;

/// <summary>
/// UI スレッドへの配送。ViewModel は WinUI の型に依存しないため、この抽象越しに画面を更新する。
/// </summary>
public interface IUiDispatcher
{
    /// <summary>UI スレッドへ処理を積む。呼び出し元のスレッドは問わない。</summary>
    void Post(Action action);

    /// <summary>現在のスレッドが UI スレッドなら true。</summary>
    bool IsOnUiThread { get; }
}

/// <summary>同期的に実行する既定実装。ヘッドレス検証と単体試験で使う。</summary>
public sealed class ImmediateUiDispatcher : IUiDispatcher
{
    public void Post(Action action)
    {
        ArgumentNullException.ThrowIfNull(action);
        action();
    }

    public bool IsOnUiThread => true;
}
