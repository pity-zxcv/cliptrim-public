using System.Security.Cryptography;

namespace ClipTrim.Media.Probe;

/// <summary>
/// ファイル全体の SHA-256（内容指紋）。
/// <para>
/// probe では計算しない。2 GiB を超える録画で毎回全読みすると「開く」操作が数秒待たされるため、
/// 内容同一性の確定は保存前・削除前など必要な場面だけで行う（technical-spec §8）。
/// <see cref="ClipTrim.Core.SourceIdentity.Sha256"/> が空文字のときは「未計算」を意味する。
/// </para>
/// </summary>
public static class FileFingerprint
{
    /// <summary>未計算を表す指紋の値。</summary>
    public const string NotComputed = "";

    /// <summary>ファイル全体の SHA-256 を小文字16進で返す。</summary>
    public static async Task<string> ComputeSha256Async(string path, IProgress<long>? progress = null, CancellationToken cancellationToken = default)
    {
        if (!File.Exists(path)) throw new MediaInputException($"ファイルが見つかりません: {path}");

        await using var stream = new FileStream(
            path,
            FileMode.Open,
            FileAccess.Read,
            FileShare.Read,
            bufferSize: 1024 * 1024,
            FileOptions.Asynchronous | FileOptions.SequentialScan);

        using var hasher = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);
        var buffer = new byte[1024 * 1024];
        long total = 0;
        while (true)
        {
            var read = await stream.ReadAsync(buffer, cancellationToken).ConfigureAwait(false);
            if (read <= 0) break;
            hasher.AppendData(buffer, 0, read);
            total += read;
            progress?.Report(total);
        }

        return Convert.ToHexString(hasher.GetHashAndReset()).ToLowerInvariant();
    }

    /// <summary>同期版。短いファイルやテストで使う。</summary>
    public static string ComputeSha256(string path)
    {
        using var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read, 1024 * 1024, FileOptions.SequentialScan);
        using var sha = SHA256.Create();
        return Convert.ToHexString(sha.ComputeHash(stream)).ToLowerInvariant();
    }
}
