namespace ClipTrim.WinUI.Notifications;

/// <summary>
/// 通知の種類（ui-spec §9）。出し場所と消え方が種類で決まる。
/// </summary>
public enum NotificationKind
{
    None = 0,

    /// <summary>操作の結果。4秒、または次の操作で消える。</summary>
    Result = 1,

    /// <summary>継続する問題。解消するまで残す。</summary>
    Problem = 2,
}

/// <summary>通知帯に出す1行。</summary>
public sealed record UiNotification(NotificationKind Kind, string Text, string? Detail = null)
{
    public static readonly UiNotification None = new(NotificationKind.None, string.Empty);
}

/// <summary>通知帯の状態。操作結果の自動消去を時刻で管理する（テスト可能）。</summary>
public sealed class NotificationState
{
    /// <summary>操作結果を残す時間（ui-spec §9）。</summary>
    public static readonly TimeSpan ResultLifetime = TimeSpan.FromSeconds(4);

    public UiNotification Current { get; private set; } = UiNotification.None;

    /// <summary>この時刻を過ぎたら操作結果を消す。null は消さない。</summary>
    public DateTimeOffset? ExpiresAt { get; private set; }

    public event EventHandler? Changed;

    public bool HasContent => Current.Kind != NotificationKind.None;

    public void SetResult(string text, string? detail = null, DateTimeOffset? now = null)
    {
        Current = new UiNotification(NotificationKind.Result, text, detail);
        ExpiresAt = (now ?? DateTimeOffset.UtcNow) + ResultLifetime;
        Changed?.Invoke(this, EventArgs.Empty);
    }

    public void SetProblem(string text, string? detail = null)
    {
        Current = new UiNotification(NotificationKind.Problem, text, detail);
        ExpiresAt = null;
        Changed?.Invoke(this, EventArgs.Empty);
    }

    public void Clear(string? problemCode = null)
    {
        if (Current.Kind == NotificationKind.None) return;
        Current = UiNotification.None;
        ExpiresAt = null;
        Changed?.Invoke(this, EventArgs.Empty);
    }

    /// <summary>期限切れの操作結果を消す。UI のタイマーから呼ぶ。</summary>
    public void Tick(DateTimeOffset now)
    {
        if (ExpiresAt is { } expires && now >= expires)
        {
            Current = UiNotification.None;
            ExpiresAt = null;
            Changed?.Invoke(this, EventArgs.Empty);
        }
    }
}
