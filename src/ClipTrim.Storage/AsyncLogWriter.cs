using System.Threading.Channels;

namespace ClipTrim.Storage;

/// <summary>
/// <see cref="RotatingLogWriter"/> をバックグラウンド 1 本のワーカーで直列実行する非同期ログ
/// （docs/improvements.md §9.2 #21）。
/// </summary>
/// <remarks>
/// <para>
/// 1 行ごとの open/close は数 ms かかることがあり、UI スレッドから直接呼ぶと描画を止める。
/// ここでは呼び出し側を有界チャネルへの積み込みだけに留め、実際の書き込みはワーカーが行う。
/// </para>
/// <para>
/// チャネルがいっぱいのときは <b>最も古い行から落とす</b>（<see cref="BoundedChannelFullMode.DropOldest"/>）。
/// 呼び出し側はどんな負荷でもブロックしない。ログは fail-open の付属物なので、
/// 落としてもアプリの動作には影響しない。
/// </para>
/// <para>
/// 行の時刻は <see cref="Write"/> を呼んだ瞬間のものを保持する。キューで遅れても
/// 「いつ起きたか」がずれない。書き込み順は積んだ順のまま（ワーカーは 1 本だけ）。
/// </para>
/// </remarks>
public sealed class AsyncLogWriter : IDisposable
{
    /// <summary>未書き出し行の既定の保持数。これを超えると古い行から落とす。</summary>
    public const int DefaultCapacity = 2048;

    /// <summary>Dispose で残りの書き出しを待つ上限。</summary>
    private static readonly TimeSpan DisposeWait = TimeSpan.FromSeconds(2);

    private sealed record Item(DateTime Timestamp, string? Message, TaskCompletionSource<bool>? Completion = null);

    private readonly RotatingLogWriter _inner;
    private readonly Channel<Item> _channel;
    private readonly Task _worker;
    private long _completedWrites;
    private volatile bool _disposed;

    /// <param name="inner">実際に書き込むローテーションライター。破棄はこちらが引き受ける。</param>
    /// <param name="capacity">未書き出し行の保持数。</param>
    public AsyncLogWriter(RotatingLogWriter inner, int capacity = DefaultCapacity)
    {
        _inner = inner ?? throw new ArgumentNullException(nameof(inner));
        if (capacity < 1) throw new ArgumentOutOfRangeException(nameof(capacity), capacity, "capacity は 1 以上が必要です");

        _channel = Channel.CreateBounded<Item>(new BoundedChannelOptions(capacity)
        {
            FullMode = BoundedChannelFullMode.DropOldest,
            SingleReader = true,
            SingleWriter = false,
        });
        _worker = Task.Run(RunAsync);
    }

    /// <summary>現在書き込んでいるログファイルのフルパス。</summary>
    public string CurrentFilePath => _inner.CurrentFilePath;

    /// <summary>直近の書き込み失敗の説明（成功していれば null）。</summary>
    public string? LastError => _inner.LastError;

    /// <summary>ワーカーが流し切った行数（観測用）。</summary>
    public long WrittenCount => Interlocked.Read(ref _completedWrites);

    /// <summary>まだ書き出されていない行数（観測用）。</summary>
    public int PendingCount => _channel.Reader.Count;

    /// <summary>
    /// ログ 1 行をキューへ積む。実際のファイル書き込みはバックグラウンドで行う。
    /// キューがいっぱいなら最も古い行を落とす。例外は投げない。
    /// </summary>
    public void Write(string message)
    {
        if (message is null || _disposed) return;
        // TryWrite は満杯でも最古の行を落として必ず入る（完了後だけ false）。
        _channel.Writer.TryWrite(new Item(DateTime.Now, message));
    }

    /// <summary>
    /// キューに残っている行をすべて書き出すまで待つ（終了時・例外時用）。
    /// タイムアウト内に流し切れたら true。呼び出しても例外は投げない。
    /// </summary>
    public bool Flush(TimeSpan timeout)
    {
        try
        {
            if (_disposed)
            {
                // これ以上積めないので、残りを流すワーカーの終了を待つだけ。
                return _worker.Wait(timeout);
            }

            // フラッシュ印を末尾へ積み、ワーカーがそこまで処理した時点で完了になる。
            // 先行する行はワーカーが直列に書くので、この印の完了 = それまでの行の書き出し完了。
            var completion = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
            if (!_channel.Writer.TryWrite(new Item(default, null, completion)))
            {
                return _worker.Wait(timeout);
            }

            return completion.Task.Wait(timeout);
        }
        catch (Exception)
        {
            return false;
        }
    }

    /// <summary>合計が上限を超えている分を古い退避から削除する（内側のライターへそのまま）。</summary>
    public int EnsureWithinLimits() => _inner.EnsureWithinLimits();

    /// <summary>このライターが管理するファイルの合計サイズ。</summary>
    public long GetTotalBytes() => _inner.GetTotalBytes();

    /// <summary>logs 配下の管理対象ファイル一覧。</summary>
    public IReadOnlyList<LogFileInfo> GetLogFiles() => _inner.GetLogFiles();

    /// <summary>
    /// 書き込み受付を止め、残りを流し切ってから内側のライターを破棄する。
    /// 残りが <see cref="DisposeWait"/> を超えても待ち続けない（内側のライターは
    /// 破棄済みでも例外を外へ出さない作りなので、走り残りがあっても安全）。
    /// </summary>
    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;

        try
        {
            _channel.Writer.Complete();
        }
        catch (Exception)
        {
            // 完了済みなど。残りはワーカーが流す。
        }

        try
        {
            _worker.Wait(DisposeWait);
        }
        catch (Exception)
        {
            // ワーカーの失敗は外へ出さない（ログは fail-open）。
        }

        _inner.Dispose();
    }

    private async Task RunAsync()
    {
        try
        {
            await foreach (var item in _channel.Reader.ReadAllAsync().ConfigureAwait(false))
            {
                try
                {
                    if (item.Message is not null)
                    {
                        _inner.Write(item.Message, item.Timestamp);
                        Interlocked.Increment(ref _completedWrites);
                    }
                }
                catch (Exception)
                {
                    // 1 行の失敗でワーカーを止めない（ログの失敗はアプリを止めない）。
                }
                finally
                {
                    item.Completion?.TrySetResult(true);
                }
            }
        }
        catch (Exception)
        {
            // チャネル側の失敗も外へ出さない。以後の Write は完了済みとして黙って捨てる。
        }
    }
}
