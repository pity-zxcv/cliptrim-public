using ClipTrim.WinUI.Hosting;
using Microsoft.UI.Dispatching;

namespace ClipTrim.Desktop.Services;

/// <summary>UI スレッドへの配送。Desktop では DispatcherQueue を使う。</summary>
internal sealed class DispatcherQueueUiDispatcher : IUiDispatcher
{
    private readonly DispatcherQueue _queue;

    public DispatcherQueueUiDispatcher(DispatcherQueue queue)
    {
        _queue = queue ?? throw new ArgumentNullException(nameof(queue));
    }

    public void Post(Action action)
    {
        ArgumentNullException.ThrowIfNull(action);
        if (_queue.HasThreadAccess)
        {
            action();
            return;
        }

        if (!_queue.TryEnqueue(() => action()))
        {
            Interop.Log.Write("DispatcherQueue.TryEnqueue failed");
        }
    }

    public bool IsOnUiThread => _queue.HasThreadAccess;
}
