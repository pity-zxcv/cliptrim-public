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
        ArgumentNullException.ThrowIfNull(state);
        cancellationToken.ThrowIfCancellationRequested();
        var record = new SessionFile(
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
        AtomicJsonFile.Write(GetPath(state.Source.CanonicalPath), record);
        return Task.CompletedTask;
    }

    public Task<EditingSessionState?> TryLoadAsync(string sourcePath, CancellationToken cancellationToken = default)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(sourcePath);
        cancellationToken.ThrowIfCancellationRequested();
        var record = AtomicJsonFile.Read<SessionFile>(GetPath(sourcePath));
        if (record is null || record.SchemaVersion > CurrentSchemaVersion) return Task.FromResult<EditingSessionState?>(null);
        return Task.FromResult<EditingSessionState?>(ToState(record));
    }

    public Task<IReadOnlyList<EditingSessionState>> LoadRecentAsync(int max, CancellationToken cancellationToken = default)
    {
        if (max <= 0) return Task.FromResult<IReadOnlyList<EditingSessionState>>(Array.Empty<EditingSessionState>());
        var states = new List<EditingSessionState>();
        if (!Directory.Exists(_paths.SessionsDirectory)) return Task.FromResult<IReadOnlyList<EditingSessionState>>(states);
        foreach (var path in Directory.EnumerateFiles(_paths.SessionsDirectory, "*.json"))
        {
            cancellationToken.ThrowIfCancellationRequested();
            try
            {
                var record = AtomicJsonFile.Read<SessionFile>(path);
                if (record is null || record.SchemaVersion > CurrentSchemaVersion) continue;
                states.Add(ToState(record));
            }
            catch (Exception exception) when (exception is IOException or System.Text.Json.JsonException)
            {
                // 壊れたセッションは捨てる。編集状態の破棄は自動保存の失敗としてUIが扱う。
            }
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
