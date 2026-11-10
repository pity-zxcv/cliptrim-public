using System.ComponentModel;
using System.Runtime.CompilerServices;
using ClipTrim.WinUI.Hosting;

namespace ClipTrim.WinUI.ViewModels;

/// <summary>
/// WinUI に依存しない変更通知の基底。ViewModel はこの層だけで完結させる（ヘッドレス検証できるようにする）。
/// </summary>
public abstract class ObservableObject : INotifyPropertyChanged
{
    public event PropertyChangedEventHandler? PropertyChanged;

    /// <summary>
    /// 通知を UI スレッドへ配送する手段。null なら呼び出しスレッドで通知する。
    /// XAML のバインディング購読者は UI スレッド所属なので、別スレッドから PropertyChanged を
    /// 発火すると RPC_E_WRONG_THREAD でプロセスごと落ちる。最後の砦としてここで移送する。
    /// </summary>
    protected virtual IUiDispatcher? NotificationDispatcher => null;

    protected bool SetProperty<T>(ref T field, T value, [CallerMemberName] string? propertyName = null)
    {
        if (EqualityComparer<T>.Default.Equals(field, value)) return false;
        field = value;
        OnPropertyChanged(propertyName);
        return true;
    }

    protected void OnPropertyChanged([CallerMemberName] string? propertyName = null)
    {
        var dispatcher = NotificationDispatcher;
        if (dispatcher is not null && !dispatcher.IsOnUiThread)
        {
            // 呼び出しスレッドで直接 Invoke しない（UI スレッドへ移してから通知する）。
            dispatcher.Post(() => Raise(propertyName));
            return;
        }
        Raise(propertyName);
    }

    /// <summary>複数のプロパティをまとめて更新する。</summary>
    protected void OnPropertiesChanged(params string[] propertyNames)
    {
        foreach (var name in propertyNames) OnPropertyChanged(name);
    }

    private void Raise(string? propertyName) =>
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(propertyName));
}
