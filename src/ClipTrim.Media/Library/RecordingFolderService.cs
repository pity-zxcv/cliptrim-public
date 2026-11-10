using ClipTrim.Core.Abstractions;

namespace ClipTrim.Media.Library;

/// <summary>
/// 同じフォルダーの録画一覧（<see cref="IRecordingFolderService"/> の実装）。
/// <para>
/// ui-spec §3: 開いている動画と同じフォルダーの対応拡張子を更新日時順に並べ、前後へ移動できるようにする。
/// 書き込み中（OBS が録画中・保存中）のファイルは飛ばさず「録画中」として一覧に出す。
/// フォルダーの監視・自動巡回・コピーはしない（その場で読むだけ）。
/// </para>
/// <para>
/// 書き込み中の判定は2つを併用する。1つは共有違反の検出で、読み取り用に <see cref="FileShare.Read"/>
/// だけで開き、他プロセスが書き込み権限を持っている場合に失敗させる。もう1つは直近の更新時刻で、
/// 書き込みハンドルを共有している録画ツールでも「今まさに書いている」と分かるようにする。
/// </para>
/// </summary>
public sealed class RecordingFolderService : IRecordingFolderService
{
    /// <summary>一覧に出す拡張子。初版の受け入れ対象（MP4 系）に合わせる。</summary>
    public static readonly IReadOnlyList<string> SupportedExtensions = new[] { ".mp4", ".mov", ".m4v" };

    private readonly TimeSpan _recentWriteWindow;

    public RecordingFolderService(TimeSpan? recentWriteWindow = null)
    {
        _recentWriteWindow = recentWriteWindow ?? TimeSpan.FromSeconds(3);
    }

    public Task<IReadOnlyList<RecordingListItem>> ListAsync(string currentPath, CancellationToken cancellationToken = default)
    {
        if (string.IsNullOrWhiteSpace(currentPath)) throw new ArgumentException("パスが空です", nameof(currentPath));
        var fullPath = Path.GetFullPath(currentPath);
        var directory = Path.GetDirectoryName(fullPath);
        if (string.IsNullOrEmpty(directory)) return Task.FromResult<IReadOnlyList<RecordingListItem>>(Array.Empty<RecordingListItem>());
        if (!Directory.Exists(directory)) return Task.FromResult<IReadOnlyList<RecordingListItem>>(Array.Empty<RecordingListItem>());

        return Task.Run<IReadOnlyList<RecordingListItem>>(() =>
        {
            var items = new List<RecordingListItem>();
            var now = DateTimeOffset.UtcNow;

            IEnumerable<string> files;
            try
            {
                files = Directory.EnumerateFiles(directory);
            }
            catch (IOException)
            {
                return items;
            }
            catch (UnauthorizedAccessException)
            {
                return items;
            }

            foreach (var file in files)
            {
                cancellationToken.ThrowIfCancellationRequested();
                if (!SupportedExtensions.Contains(Path.GetExtension(file), StringComparer.OrdinalIgnoreCase)) continue;

                FileInfo info;
                try
                {
                    info = new FileInfo(file);
                    if (!info.Exists) continue;
                }
                catch (IOException)
                {
                    continue;
                }
                catch (UnauthorizedAccessException)
                {
                    continue;
                }

                var lastWrite = new DateTimeOffset(info.LastWriteTimeUtc, TimeSpan.Zero);
                items.Add(new RecordingListItem(
                    file,
                    info.Name,
                    info.Length,
                    lastWrite,
                    IsWriteInProgress(file, lastWrite, now, _recentWriteWindow)));
            }

            items.Sort(static (left, right) =>
            {
                var comparison = left.LastWriteTime.CompareTo(right.LastWriteTime);
                return comparison != 0 ? comparison : string.CompareOrdinal(left.FileName, right.FileName);
            });

            return items;
        }, cancellationToken);
    }

    /// <summary>
    /// 書き込み中かどうか。直近の更新、または他プロセスが書き込み権限を持つハンドルを開いている場合に真。
    /// 権限不足などで判定できない場合も「書き込み中」として安全側に倒す。
    /// </summary>
    internal static bool IsWriteInProgress(string path, DateTimeOffset lastWriteTime, DateTimeOffset now, TimeSpan recentWriteWindow)
    {
        if (now - lastWriteTime < recentWriteWindow) return true;

        try
        {
            // FileShare.Read は自分が読み込みしか許さない指定なので、書き込み中のハンドルがあると開けない。
            using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read, 1, FileOptions.None);
            return false;
        }
        catch (IOException)
        {
            return true;
        }
        catch (UnauthorizedAccessException)
        {
            return true;
        }
    }
}
