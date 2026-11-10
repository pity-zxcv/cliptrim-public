using ClipTrim.Media.Win32;

namespace ClipTrim.Storage;

/// <summary>元動画の読み取り保持に失敗した理由。</summary>
public enum SourceLeaseFailure
{
    /// <summary>取得できた。</summary>
    None = 0,

    /// <summary>パスが空・不正。</summary>
    PathInvalid = 1,

    /// <summary>ファイルが無い。</summary>
    NotFound = 2,

    /// <summary>他プロセスが書き込み・削除で開いている（録画中など）。</summary>
    InUse = 3,

    /// <summary>読み取り権限が無い。</summary>
    AccessDenied = 4,

    /// <summary>このプロセスで既に同じファイルを保持している。</summary>
    AlreadyHeld = 5,

    /// <summary>その他の I/O エラー。</summary>
    Unknown = 6,
}

/// <summary>読み取り保持の取得結果。<see cref="Lease"/> が null のときは <see cref="Message"/> に日本語の理由が入る。</summary>
public sealed record SourceLeaseResult(SourceFileLease? Lease, SourceLeaseFailure Failure, string? Message)
{
    public bool Succeeded => Lease is not null;

    internal static SourceLeaseResult Success(SourceFileLease lease) => new(lease, SourceLeaseFailure.None, null);

    internal static SourceLeaseResult Fail(SourceLeaseFailure failure, string message) => new(null, failure, message);
}

/// <summary>
/// 編集中の元動画を共有読み取りで保持し、他プロセスからの書き込み・削除を防ぐ（technical-spec §9
/// 「通常編集中は source の read handle を共有 Read で保持し、他プロセスの write/delete を防ぐ方針」）。
/// <para>
/// 開くときのアクセス権は読み取りだけで、共有は <see cref="FileShare.Read"/>。つまり
/// 他のプロセスは読み取りだけ許され、書き込み・削除・切り詰めは共有違反で失敗する。
/// 自分のアプリの読み取り（probe・索引・保存・検証・指紋計算）は、いずれも読み取りアクセスと
/// 広い共有指定で開いているため、この保持中でもそのまま動く（試験で確認している）。
/// </para>
/// <para>
/// OBS の録画中ファイルを掴まないという既存方針と両立させるため、取得するのは「利用者が開いて
/// 解析・索引まで終わり、書き込み中でないと確認できた後」に限る。取得は録画中には共有違反で
/// 失敗し、その場合は理由として「書き込み中のため開けません」を返す（例外は投げない）。
/// </para>
/// <para>
/// ファイルを切り替えるとき・保存して削除するとき・アプリを終了するときは必ず <see cref="Dispose"/>
/// （または <see cref="SourceFileLeaseManager.Release"/>）で閉じる。同じパスを二重に保持すると
/// 解除の順序を誤りやすいため、このプロセス内では 1 パスにつき 1 保持に制限している。
/// </para>
/// </summary>
public sealed class SourceFileLease : IDisposable
{
    private static readonly object RegistryGate = new();
    private static readonly Dictionary<string, SourceFileLease> HeldByPath = new(StringComparer.OrdinalIgnoreCase);

    private readonly FileStream? _stream;
    private int _disposed;

    private SourceFileLease(string path, FileStream stream, Win32FileIdentity? identity)
    {
        Path = path;
        _stream = stream;
        Identity = identity;
    }

    /// <summary>保持しているファイルのフルパス。</summary>
    public string Path { get; }

    /// <summary>取得時点のファイル実体（失敗して取れない場合は null）。</summary>
    public Win32FileIdentity? Identity { get; }

    /// <summary>保持中か（<see cref="Dispose"/> 後は false）。</summary>
    public bool IsHeld => Volatile.Read(ref _disposed) == 0 && _stream is not null;

    /// <summary>
    /// 元動画を共有読み取りで保持する。二重取得はせず、失敗理由を戻り値で返す。
    /// </summary>
    public static SourceLeaseResult TryAcquire(string path)
    {
        if (string.IsNullOrWhiteSpace(path))
        {
            return SourceLeaseResult.Fail(SourceLeaseFailure.PathInvalid, "元動画のパスが空です");
        }

        string fullPath;
        try
        {
            fullPath = System.IO.Path.GetFullPath(path);
        }
        catch (Exception exception) when (exception is ArgumentException or NotSupportedException or PathTooLongException)
        {
            return SourceLeaseResult.Fail(SourceLeaseFailure.PathInvalid, "元動画のパスが不正です: " + path);
        }

        lock (RegistryGate)
        {
            if (HeldByPath.ContainsKey(fullPath))
            {
                return SourceLeaseResult.Fail(SourceLeaseFailure.AlreadyHeld, "この元動画は既に読み取り保持しています: " + fullPath);
            }
        }

        FileStream stream;
        try
        {
            stream = new FileStream(fullPath, new FileStreamOptions
            {
                Mode = FileMode.Open,
                Access = FileAccess.Read,
                Share = FileShare.Read,
                BufferSize = 1,
                Options = FileOptions.None,
            });
        }
        catch (Exception exception) when (exception is FileNotFoundException or DirectoryNotFoundException)
        {
            return SourceLeaseResult.Fail(SourceLeaseFailure.NotFound, "元動画が見つかりません: " + fullPath);
        }
        catch (UnauthorizedAccessException exception)
        {
            return SourceLeaseResult.Fail(
                SourceLeaseFailure.AccessDenied,
                "元動画を読み取る権限がありません: " + fullPath + "（" + exception.Message + "）");
        }
        catch (IOException exception)
        {
            if (IsSharingViolation(exception))
            {
                return SourceLeaseResult.Fail(
                    SourceLeaseFailure.InUse,
                    "他のアプリが書き込み中のため開けません（録画中の可能性があります）。録画の終了を待ってから開いてください: " + fullPath);
            }

            return SourceLeaseResult.Fail(
                SourceLeaseFailure.Unknown,
                "元動画を開けません: " + fullPath + "（" + exception.Message + "）");
        }

        Win32FileIdentity? identity = null;
        try
        {
            identity = Win32FileIdentityReader.TryRead(fullPath);
        }
        catch (Exception)
        {
            // 実体情報が取れなくても保持そのものは有効。
        }

        var lease = new SourceFileLease(fullPath, stream, identity);
        lock (RegistryGate)
        {
            HeldByPath[fullPath] = lease;
        }

        return SourceLeaseResult.Success(lease);
    }

    /// <summary>このプロセスが保持しているか。</summary>
    public static bool IsHeldByThisProcess(string path)
    {
        if (string.IsNullOrWhiteSpace(path)) return false;
        try
        {
            var fullPath = System.IO.Path.GetFullPath(path);
            lock (RegistryGate)
            {
                return HeldByPath.ContainsKey(fullPath);
            }
        }
        catch (Exception exception) when (exception is ArgumentException or NotSupportedException or PathTooLongException)
        {
            return false;
        }
    }

    /// <summary>保持を解除する。解除しないと他のアプリも削除できないため、切り替え時は必ず呼ぶ。</summary>
    public void Dispose()
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0) return;
        lock (RegistryGate)
        {
            if (HeldByPath.TryGetValue(Path, out var current) && ReferenceEquals(current, this))
            {
                HeldByPath.Remove(Path);
            }
        }

        _stream?.Dispose();
    }

    private static bool IsSharingViolation(IOException exception)
    {
        // ERROR_SHARING_VIOLATION (32) / ERROR_LOCK_VIOLATION (33)
        var code = exception.HResult & 0xFFFF;
        return code == 32 || code == 33;
    }
}

/// <summary>
/// 編集中の元動画 1 本の読み取り保持を管理する。ファイルの切り替えでは必ず前の保持を閉じてから
/// 次の保持を取る（二重保持を残さない）。削除の直前に <see cref="Release"/> を呼ぶ。
/// </summary>
public sealed class SourceFileLeaseManager : IDisposable
{
    private readonly object _sync = new();
    private SourceFileLease? _current;

    /// <summary>現在保持しているファイルのパス（保持していないときは null）。</summary>
    public string? CurrentPath
    {
        get
        {
            lock (_sync)
            {
                return _current?.Path;
            }
        }
    }

    /// <summary>保持中か。</summary>
    public bool IsHeld
    {
        get
        {
            lock (_sync)
            {
                return _current is { IsHeld: true };
            }
        }
    }

    /// <summary>
    /// 指定の元動画を保持する。別のファイルを保持している場合は先に閉じる。
    /// 取得に失敗した場合も前の保持は閉じた状態になる（古い保持を残さない）。
    /// </summary>
    public SourceLeaseResult Acquire(string path)
    {
        lock (_sync)
        {
            _current?.Dispose();
            _current = null;

            var result = SourceFileLease.TryAcquire(path);
            _current = result.Lease;
            return result;
        }
    }

    /// <summary>保持を解除する。保持していなくても成功する。</summary>
    public void Release()
    {
        lock (_sync)
        {
            _current?.Dispose();
            _current = null;
        }
    }

    public void Dispose() => Release();
}
