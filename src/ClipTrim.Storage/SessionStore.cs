using System.Globalization;
using System.Security.Cryptography;
using System.Text;
using ClipTrim.Core;
using ClipTrim.Core.Abstractions;
using ClipTrim.Core.Editing;
using ClipTrim.Core.Time;

namespace ClipTrim.Storage;

/// <summary>
/// 編集状態の自動保存・復元（<see cref="ISessionStore"/> の実装、ui-spec §11）。
/// 一時 JSON → flush → 置換で更新し、64bit 整数は文字列として保存する（technical-spec §4/§10）。
/// </summary>
public sealed class SessionStore : ISessionStore
{
    private const int CurrentSchemaVersion = 1;

    /// <summary>
    /// 終了時の同期保存が、残っている自動保存の完了を待つ上限。
    /// 通常のセッション 1 件は数ミリ秒で書けるので、これを超えるのは異常時だけ。
    /// </summary>
    private static readonly TimeSpan SaveNowDrainTimeout = TimeSpan.FromSeconds(5);

    private readonly ClipTrimPaths _paths;

    /// <summary>自動保存の書き込み順を保つための直列化。</summary>
    private readonly object _saveGate = new();

    /// <summary>
    /// 直前に積んだ書き込み。失敗しても次の保存が走るよう、例外は捨てたものを保持する。
    /// </summary>
    private Task _saveChain = Task.CompletedTask;

    public SessionStore(ClipTrimPaths? paths = null)
    {
        _paths = paths ?? ClipTrimPaths.Default;
        Directory.CreateDirectory(_paths.SessionsDirectory);
    }

    public ClipTrimPaths Paths => _paths;

    /// <summary>
    /// 自動保存。ディスクへの書き込み（flush と置換の retry）はスレッドプールで行う。
    /// </summary>
    /// <remarks>
    /// <para>
    /// 以前はここで同期の <see cref="SaveNow"/> を呼んでいたため、UI スレッドから呼ぶ
    /// <c>EditingSessionCoordinator.SaveAsync</c> が編集のたびに
    /// <c>Flush(flushToDisk: true)</c> と置換 retry の待ち時間を UI スレッドで払っていた
    /// （docs/auto-cut-learning-plan.md §2 A6）。保存の実体（<see cref="AtomicJsonFile"/> 経由・
    /// DTO・スキーマ）は変えないので、書かれる内容は <see cref="SaveNow"/> と同一。
    /// </para>
    /// <para>
    /// 呼び出し順に 1 本の鎖へつないで書く。並行に走らせると「古い状態が新しい状態を上書きする」
    /// 順序逆転が起こりうる（デバウンス保存と切替時の flush が重なる場合）。
    /// 鎖は失敗しても切らさない（1 回の失敗で以降の保存を止めない）。待つのは書き込みだけで、
    /// 呼び出し元のスレッドは待たない（戻り値の Task は呼び出し側が任意に await する）。
    /// </para>
    /// </remarks>
    public Task SaveAsync(EditingSessionState state, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(state);
        cancellationToken.ThrowIfCancellationRequested();
        // 状態は呼び出し時に確定させる（呼び出し側が後から編集を続けても、保存内容がぶれない）。
        var path = GetPath(state.Source.CanonicalPath);
        var record = ToRecord(state);

        lock (_saveGate)
        {
            var previous = _saveChain;
            var current = previous.ContinueWith(
                _ => WriteCore(path, record, cancellationToken),
                CancellationToken.None,
                TaskContinuationOptions.DenyChildAttach,
                TaskScheduler.Default);

            // 次回はこの保存を待つ。失敗は次回へ持ち越さない（呼び出し側が await しない場合に
            // 未処理例外を残さないため、鎖の側では例外を握る）。
            _saveChain = current.ContinueWith(
                static task => _ = task.Exception,
                CancellationToken.None,
                TaskContinuationOptions.DenyChildAttach | TaskContinuationOptions.ExecuteSynchronously,
                TaskScheduler.Default);
            return current;
        }
    }

    /// <summary>書き込み本体。鎖の上（スレッドプール）でだけ呼ぶ。</summary>
    private static void WriteCore(string path, SessionFile record, CancellationToken cancellationToken)
    {
        cancellationToken.ThrowIfCancellationRequested();
        AtomicJsonFile.Write(path, record);
    }

    /// <summary>
    /// 同期保存。終了時の最終 flush 用。自動保存のデバウンスで取りこぼした最後の編集を残す（ui-spec §11）。
    /// </summary>
    /// <remarks>
    /// 自動保存（<see cref="SaveAsync"/>）の書き込みが残っている場合は、先にその完了を待つ。
    /// 待たずに書くと、遅れて終わった自動保存が「終了時の最後の状態」を古い内容で上書きしうる。
    /// 終了経路なのでここで待つのは妥当。待ちは上限つきで、超えたら書いて先へ進む
    /// （終了が固まらないことを優先する）。
    /// </remarks>
    public void SaveNow(EditingSessionState state)
    {
        ArgumentNullException.ThrowIfNull(state);

        Task pending;
        lock (_saveGate) pending = _saveChain;
        if (!pending.Wait(SaveNowDrainTimeout))
        {
            // 残っている書き込みは中断できない。書いてから終わる（最終状態が残ることを優先）。
        }

        AtomicJsonFile.Write(GetPath(state.Source.CanonicalPath), ToRecord(state));
    }

    private static SessionFile ToRecord(EditingSessionState state) =>
        new(
            CurrentSchemaVersion,
            new SessionSourceFile(
                state.Source.CanonicalPath,
                state.Source.VolumeSerial,
                state.Source.FileId,
                state.Source.Size.ToString(CultureInfo.InvariantCulture),
                state.Source.LastWriteTime.ToString("O", CultureInfo.InvariantCulture),
                state.Source.CapturedAt.ToString("O", CultureInfo.InvariantCulture),
                state.Source.Sha256),
            state.Clips.ToList(),
            state.TargetClipId?.ToString("D"),
            state.PlayheadPts.ToString(CultureInfo.InvariantCulture),
            state.Zoom,
            state.SavedAt.ToString("O", CultureInfo.InvariantCulture));

    public Task<EditingSessionState?> TryLoadAsync(string sourcePath, CancellationToken cancellationToken = default)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(sourcePath);
        cancellationToken.ThrowIfCancellationRequested();
        return Task.FromResult(TryReadState(GetPath(sourcePath)));
    }

    public Task<IReadOnlyList<EditingSessionState>> LoadRecentAsync(int max, CancellationToken cancellationToken = default)
    {
        if (max <= 0) return Task.FromResult<IReadOnlyList<EditingSessionState>>(Array.Empty<EditingSessionState>());
        var states = new List<EditingSessionState>();
        if (!Directory.Exists(_paths.SessionsDirectory)) return Task.FromResult<IReadOnlyList<EditingSessionState>>(states);
        foreach (var path in Directory.EnumerateFiles(_paths.SessionsDirectory, "*.json"))
        {
            cancellationToken.ThrowIfCancellationRequested();
            if (TryReadState(path) is { } state) states.Add(state);
        }

        return Task.FromResult<IReadOnlyList<EditingSessionState>>(states.OrderByDescending(state => state.SavedAt).Take(max).ToList());
    }

    public Task ForgetAsync(string sourcePath, CancellationToken cancellationToken = default)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(sourcePath);
        cancellationToken.ThrowIfCancellationRequested();
        var path = GetPath(sourcePath);
        if (File.Exists(path)) File.Delete(path);
        return Task.CompletedTask;
    }

    private string GetPath(string sourcePath)
    {
        var canonical = Path.GetFullPath(sourcePath);
        var hash = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(canonical))).ToLowerInvariant();
        return Path.Combine(_paths.SessionsDirectory, hash + ".json");
    }

    private static EditingSessionState ToState(SessionFile record)
    {
        var source = new SourceIdentity(
            record.Source.CanonicalPath,
            record.Source.VolumeSerial,
            record.Source.FileId,
            ParseLong(record.Source.Size),
            ParseTimestamp(record.Source.LastWriteTime) ?? DateTimeOffset.MinValue,
            ParseTimestamp(record.Source.CapturedAt) ?? DateTimeOffset.MinValue,
            record.Source.Sha256);
        var clips = record.Clips.ToList();
        var playhead = ParseLong(record.PlayheadPts);
        return new EditingSessionState(
            source.CanonicalPath,
            source,
            clips,
            Guid.TryParse(record.TargetClipId, out var targetId) ? targetId : null,
            playhead,
            record.Zoom,
            ParseTimestamp(record.SavedAt) ?? DateTimeOffset.MinValue,
            record.SchemaVersion);
    }

    private static EditingSessionState? TryReadState(string path)
    {
        try
        {
            var record = AtomicJsonFile.Read<SessionFile>(path);
            // JSON の参照型は、非 nullable の DTO でも欠落・null になりうる。
            // 読めない1件のために正常な履歴まで失わないよう、変換前に確認する。
            if (record is null || record.SchemaVersion != CurrentSchemaVersion
                || record.Source is null || string.IsNullOrWhiteSpace(record.Source.CanonicalPath)
                || record.Clips is null || record.Clips.Any(clip => clip is null))
            {
                return null;
            }

            return ToState(record);
        }
        catch (Exception exception) when (exception is IOException or System.Text.Json.JsonException or UnauthorizedAccessException)
        {
            // ファイルは残し、復元・一覧への採用だけを見送る。
            return null;
        }
    }

    private static long ParseLong(string? text) =>
        long.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out var value) ? value : 0;

    private static DateTimeOffset? ParseTimestamp(string? text) =>
        DateTimeOffset.TryParse(text, CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind, out var value) ? value : null;

    private sealed record SessionSourceFile(
        string CanonicalPath,
        string VolumeSerial,
        string FileId,
        string Size,
        string LastWriteTime,
        string CapturedAt,
        string Sha256);

    private sealed record SessionFile(
        int SchemaVersion,
        SessionSourceFile Source,
        List<ClipRangeSnapshot> Clips,
        string? TargetClipId,
        string PlayheadPts,
        double Zoom,
        string SavedAt);
}
