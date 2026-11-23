using ClipTrim.WinUI.Formatting;
using ClipTrim.WinUI.Hosting;

namespace ClipTrim.WinUI.Notifications;

/// <summary>
/// 通知帯と、起動時の未完成出力の案内をまとめた担当（ui-spec §9・technical-spec §8）。
/// MainViewModel から切り出した責務: 通知の状態（<see cref="NotificationState"/>）、操作結果の
/// 4 秒自動消去タイマー、UI スレッド以外からの問題通知の配送、未完成出力の案内と整理。
/// </summary>
/// <remarks>
/// <para>
/// 画面側は <see cref="Changed"/> で表示を更新し、<see cref="Ticked"/> で経過表示など別の定期処理を
/// 行う。タイマーはスレッドプール上で発火するため、中身は必ず UI スレッドへ移送してから触る
/// （移送しないと XAML のバインディングが RPC_E_WRONG_THREAD で落ちる）。
/// </para>
/// <para>
/// 未完成出力のファイルは勝手に消さない。整理は利用者の操作で <see cref="ResidualCleanupHandler"/>
/// を呼ぶときだけ行う（不変条件 I1）。
/// </para>
/// </remarks>
public sealed class NotificationCoordinator : IDisposable
{
    /// <summary>通知帯のティック間隔（操作結果の自動消去と、経過表示の更新に使う）。</summary>
    private static readonly TimeSpan TickInterval = TimeSpan.FromMilliseconds(250);

    private readonly IUiDispatcher _ui;
    private readonly TimeProvider _time;
    private readonly NotificationState _state = new();
    private readonly ITimer? _timer;

    private IReadOnlyList<string> _residualOutputs = Array.Empty<string>();
    private long _residualBytes;
    private bool _disposed;

    public NotificationCoordinator(IUiDispatcher ui, TimeProvider time)
    {
        _ui = ui ?? throw new ArgumentNullException(nameof(ui));
        _time = time ?? throw new ArgumentNullException(nameof(time));
        _state.Changed += (_, _) => Changed?.Invoke(this, EventArgs.Empty);
        _timer = _time.CreateTimer(_ => _ui.Post(Tick), null, TickInterval, TickInterval);
    }

    /// <summary>通知の内容が変わった（UI スレッド）。</summary>
    public event EventHandler? Changed;

    /// <summary>未完成出力の案内が変わった（UI スレッド）。</summary>
    public event EventHandler? ResidualsChanged;

    /// <summary>タイマーの各ティック（UI スレッド）。保存中の経過表示など、別の定期処理に使う。</summary>
    public event EventHandler? Ticked;

    /// <summary>いまの通知（無ければ <see cref="UiNotification.None"/>）。</summary>
    public UiNotification Current => _state.Current;

    /// <summary>通知帯に出しているものがあるか。</summary>
    public bool HasContent => _state.HasContent;

    /// <summary>操作の結果を出す（4 秒、または次の操作で消える）。</summary>
    public void SetResult(string text, string? detail = null) => _state.SetResult(text, detail);

    /// <summary>継続する問題を出す（解消するまで残す）。</summary>
    public void SetProblem(string title, string? detail = null) => _state.SetProblem(title, detail);

    /// <summary>通知を消す（問題が解消したとき）。</summary>
    public void Clear() => _state.Clear();

    /// <summary>
    /// ホスト側で起きた問題を通知帯へ出す（<see cref="ClipTrim.Core.Abstractions.IExternalNoticeSink"/> の本体）。
    /// 元動画を読み取り専用で保持できなかったときなどに呼ばれる。UI スレッド以外から呼ばれても安全に配送する。
    /// </summary>
    public void ShowExternalProblem(string title, string detail)
    {
        if (string.IsNullOrWhiteSpace(title)) return;
        void Apply()
        {
            if (_disposed) return;
            _state.SetProblem(title, detail);
        }

        if (_ui.IsOnUiThread) Apply();
        else _ui.Post(Apply);
    }

    // ---- 起動時の未完成出力の案内（technical-spec §8・design §7） ----

    /// <summary>
    /// 保存領域に残っている未完成出力の案内。ファイルは勝手に消さず、利用者の操作のときだけ
    /// <see cref="ResidualCleanupHandler"/> を呼ぶ。
    /// </summary>
    public void SetResidualOutputs(IReadOnlyList<string> paths, long totalBytes)
    {
        _residualOutputs = paths ?? Array.Empty<string>();
        _residualBytes = totalBytes;
        ResidualsChanged?.Invoke(this, EventArgs.Empty);
    }

    /// <summary>未完成出力の案内を出すか。</summary>
    public bool ResidualNoticeVisible => _residualOutputs.Count > 0;

    /// <summary>未完成出力の案内文。</summary>
    public string ResidualNoticeText => _residualOutputs.Count == 0
        ? string.Empty
        : "前回の保存が完了していない出力が " + _residualOutputs.Count + " 件あります（合計 " + UiText.Bytes(_residualBytes) + "）";

    /// <summary>整理ボタンの文言。</summary>
    public string ResidualCleanupButtonText => "整理する";

    /// <summary>
    /// 未完成出力の整理。Desktop が StartupMaintenance.CleanupResidualsAsync を差し込む。
    /// 未設定なら整理しない（画面から勝手にファイルを消さない）。
    /// </summary>
    public Func<IReadOnlyList<string>, CancellationToken, Task<bool>>? ResidualCleanupHandler { get; set; }

    /// <summary>利用者の操作で未完成出力を整理する。成功したら案内を消す。</summary>
    public async Task<bool> CleanupResidualsAsync(CancellationToken cancellationToken = default)
    {
        if (_residualOutputs.Count == 0) return false;
        if (ResidualCleanupHandler is not { } handler)
        {
            _state.SetProblem("未完成の出力を整理できません", "この画面では整理する機能が接続されていません");
            return false;
        }

        var targets = _residualOutputs;
        try
        {
            var removed = await handler(targets, cancellationToken).ConfigureAwait(false);
            await new UiThreadAwaitable(_ui).ConfigureAwait(false);
            if (!removed)
            {
                _state.SetProblem("未完成の出力を整理できませんでした", "ファイルが使用中か、内容が変わった可能性があります");
                return false;
            }

            SetResidualOutputs(Array.Empty<string>(), 0);
            _state.SetResult("未完成の出力を整理しました");
            return true;
        }
        catch (Exception ex)
        {
            await new UiThreadAwaitable(_ui).ConfigureAwait(false);
            _state.SetProblem("未完成の出力を整理できませんでした", ex.Message);
            return false;
        }
    }

    /// <summary>操作結果の期限切れ処理。タイマーからは必ず UI スレッド経由で呼ばれる。</summary>
    private void Tick()
    {
        if (_disposed) return;
        if (!_ui.IsOnUiThread)
        {
            _ui.Post(Tick);
            return;
        }

        _state.Tick(_time.GetUtcNow());
        Ticked?.Invoke(this, EventArgs.Empty);
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        _timer?.Dispose();
    }
}
