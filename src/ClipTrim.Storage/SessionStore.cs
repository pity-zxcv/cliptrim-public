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

    private readonly ClipTrimPaths _paths;

    public SessionStore(ClipTrimPaths? paths = null)
    {
        _paths = paths ?? ClipTrimPaths.Default;
        Directory.CreateDirectory(_paths.SessionsDirectory);
    }

    public ClipTrimPaths Paths => _paths;

    public Task SaveAsync(EditingSessionState state, CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        SaveNow(state);
        return Task.CompletedTask;
    }

    /// <summary>
    /// 同期保存。終了時の最終 flush 用。自動保存のデバウンスで取りこぼした最後の編集を残す（ui-spec §11）。
    /// </summary>
    public void SaveNow(EditingSessionState state)
    {
        ArgumentNullException.ThrowIfNull(state);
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
