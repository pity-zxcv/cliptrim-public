using System.Globalization;
using System.Text;

namespace ClipTrim.Core.Naming;

/// <summary>
/// 保存名の規則（ui-spec §6）。<c>元の名前_clip01.mp4</c>、名前付きは <c>元の名前_名前.mp4</c>。
/// 既存名は上書きせず一意な連番を付ける。
/// </summary>
/// <remarks>
/// <para>Windows のファイル名制約に従う。</para>
/// <list type="bullet">
/// <item><description><c>&lt; &gt; : " / \ | ? *</c> と制御文字（U+0000〜U+001F、U+007F）は使えない。</description></item>
/// <item><description>予約名（CON、PRN、AUX、NUL、COM1〜COM9、LPT1〜LPT9、CONIN$、CONOUT$）は拡張子の有無に関係なく使えない。</description></item>
/// <item><description>名前の末尾に '.' や空白は置けない。</description></item>
/// <item><description>1つの名前は最大255文字（<see cref="MaxFileNameLength"/>）。クリップ名は最大100文字。</description></item>
/// <item><description>比較は大文字小文字を区別しない（Windows の既定）。</description></item>
/// </list>
/// </remarks>
public static class ClipNaming
{
    public const string DefaultExtension = ".mp4";

    /// <summary>クリップ名（保存名に足す部分）の最大文字数。</summary>
    public const int MaxClipNameLength = 100;

    /// <summary>ファイル名1つ分の最大文字数（Windows の上限）。</summary>
    public const int MaxFileNameLength = 255;

    /// <summary>連番を探す上限。これを超える衝突は異常として例外にする。</summary>
    private const int MaxUniqueAttempts = 10000;

    private static readonly char[] InvalidFileNameChars = { '<', '>', ':', '"', '/', '\\', '|', '?', '*' };

    private static readonly string[] ReservedNames =
    {
        "CON", "PRN", "AUX", "NUL",
        "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
        "CONIN$", "CONOUT$",
    };

    /// <summary>
    /// そのままでは保存名に使えない文字を <c>_</c> へ置き換え、前後の空白と末尾の '.' を落とす。
    /// 予約名は先頭に <c>_</c> を付けて回避する。長すぎる場合は切り詰める。
    /// 結果が空なら「名前なし」を意味する空文字を返す（呼び出し側は clipNN へ落とす）。
    /// </summary>
    public static string SanitizeClipName(string name)
    {
        if (string.IsNullOrEmpty(name)) return string.Empty;

        var builder = new StringBuilder(name.Length);
        foreach (var ch in name)
        {
            builder.Append(IsAllowedChar(ch) ? ch : '_');
        }

        var sanitized = builder.ToString().Trim();
        sanitized = sanitized.TrimEnd('.', ' ');
        sanitized = Truncate(sanitized, MaxClipNameLength);
        sanitized = sanitized.TrimEnd('.', ' ');

        if (sanitized.Length == 0) return string.Empty;
        if (IsReservedName(sanitized)) sanitized = "_" + sanitized;
        if (sanitized.Length > MaxClipNameLength) sanitized = Truncate(sanitized, MaxClipNameLength);
        return sanitized;
    }

    /// <summary>
    /// クリップ名として保存名に使えるかを検査する。使えない場合は <paramref name="reason"/> に
    /// 画面へ出せる日本語の理由を返す（ui-spec §6: 入力中に該当文字を示して確定させない）。
    /// </summary>
    public static bool IsValidClipName(string name, out string? reason)
    {
        if (string.IsNullOrEmpty(name))
        {
            reason = "名前を入力してください";
            return false;
        }

        var trimmed = name.Trim();
        if (trimmed.Length == 0)
        {
            reason = "名前を入力してください";
            return false;
        }

        if (trimmed.Length > MaxClipNameLength)
        {
            reason = $"名前が長すぎます（{MaxClipNameLength}文字まで）";
            return false;
        }

        foreach (var ch in name)
        {
            if (!IsAllowedChar(ch))
            {
                reason = $"使用できない文字が含まれています: {DescribeChar(ch)}";
                return false;
            }
        }

        if (name[^1] == '.' || char.IsWhiteSpace(name[^1]))
        {
            reason = "名前の末尾に '.' や空白は使えません";
            return false;
        }

        if (IsReservedName(trimmed))
        {
            reason = "Windows で予約されている名前です";
            return false;
        }

        reason = null;
        return true;
    }

    /// <summary>
    /// 保存名を組み立てる。名前付きなら <c>元_名前.mp4</c>、名前なしなら <c>元_clipNN.mp4</c>。
    /// 全体が <see cref="MaxFileNameLength"/> を超える場合は元の名前側を切り詰める（上書きはしない）。
    /// </summary>
    /// <param name="sourceFileName">元動画のファイル名（拡張子込み、または拡張子なし）。</param>
    /// <param name="ordinal">一覧の並び順の番号（1 始まり）。</param>
    /// <param name="clipName">クリップの名前。null または空なら clipNN を使う。</param>
    public static string BuildFileName(string sourceFileName, int ordinal, string? clipName)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(sourceFileName);
        if (ordinal < 1) throw new ArgumentOutOfRangeException(nameof(ordinal), ordinal, "ordinal must be 1 or greater");

        var baseName = BuildSanitizedBase(Path.GetFileNameWithoutExtension(sourceFileName));
        var sanitizedName = string.IsNullOrEmpty(clipName) ? string.Empty : SanitizeClipName(clipName);

        var suffix = sanitizedName.Length > 0
            ? "_" + sanitizedName
            : "_clip" + ordinal.ToString("D2", CultureInfo.InvariantCulture);

        var available = MaxFileNameLength - DefaultExtension.Length - suffix.Length;
        if (available < 1) available = 1;
        var truncatedBase = Truncate(baseName, available).TrimEnd('.', ' ');
        if (truncatedBase.Length == 0) truncatedBase = "clip";
        return truncatedBase + suffix + DefaultExtension;
    }

    /// <summary>
    /// 既存の名前集合と衝突しない名前を返す。衝突時は <c>_2</c>, <c>_3</c> … を付ける。
    /// 大文字小文字は区別しない（Windows の既定）。
    /// </summary>
    public static string MakeUnique(string candidateFileName, IReadOnlyCollection<string> existingFileNames)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(candidateFileName);
        ArgumentNullException.ThrowIfNull(existingFileNames);

        var existing = new HashSet<string>(existingFileNames.Where(n => !string.IsNullOrEmpty(n)), StringComparer.OrdinalIgnoreCase);
        if (!existing.Contains(candidateFileName)) return candidateFileName;

        var extension = Path.GetExtension(candidateFileName);
        var baseName = Path.GetFileNameWithoutExtension(candidateFileName);
        for (var index = 2; index <= MaxUniqueAttempts; index++)
        {
            var suffix = "_" + index.ToString(CultureInfo.InvariantCulture);
            var available = MaxFileNameLength - extension.Length - suffix.Length;
            if (available < 1) available = 1;
            var candidate = Truncate(baseName, available).TrimEnd('.', ' ') + suffix + extension;
            if (!existing.Contains(candidate)) return candidate;
        }

        throw new InvalidOperationException($"空きのある保存名を作れませんでした: {candidateFileName}");
    }

    /// <summary>
    /// 保存先フォルダー内の既存ファイル名を取得する（存在しなければ空）。
    /// 読み取れない場合も空を返し、上書きは保存側の排他 rename に任せる（technical-spec §8.6）。
    /// </summary>
    public static IReadOnlyCollection<string> ReadExistingNames(string directory)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(directory);
        try
        {
            if (!Directory.Exists(directory)) return Array.Empty<string>();
            var names = new List<string>();
            foreach (var path in Directory.EnumerateFiles(directory))
            {
                var name = Path.GetFileName(path);
                if (!string.IsNullOrEmpty(name)) names.Add(name);
            }

            names.Sort(StringComparer.OrdinalIgnoreCase);
            return names;
        }
        catch (DirectoryNotFoundException)
        {
            return Array.Empty<string>();
        }
        catch (UnauthorizedAccessException)
        {
            return Array.Empty<string>();
        }
        catch (IOException)
        {
            return Array.Empty<string>();
        }
    }

    private static string BuildSanitizedBase(string sourceBaseName)
    {
        var builder = new StringBuilder(sourceBaseName.Length);
        foreach (var ch in sourceBaseName)
        {
            builder.Append(IsAllowedChar(ch) ? ch : '_');
        }

        var sanitized = builder.ToString();
        return sanitized.Length == 0 ? "clip" : sanitized;
    }

    private static bool IsAllowedChar(char ch)
    {
        if (char.IsControl(ch)) return false;
        if (Array.IndexOf(InvalidFileNameChars, ch) >= 0) return false;
        return true;
    }

    private static bool IsReservedName(string name)
    {
        var candidate = name.Trim();
        var dot = candidate.IndexOf('.');
        if (dot >= 0) candidate = candidate[..dot];
        candidate = candidate.TrimEnd(' ');
        return Array.Exists(ReservedNames, r => string.Equals(r, candidate, StringComparison.OrdinalIgnoreCase));
    }

    private static string DescribeChar(char ch) =>
        char.IsControl(ch)
            ? $"U+{(int)ch:X4}"
            : $"'{ch}'";

    /// <summary>サロゲートペアを壊さないように切り詰める。</summary>
    private static string Truncate(string value, int maxLength)
    {
        if (value.Length <= maxLength) return value;
        var length = maxLength;
        if (length > 0 && char.IsHighSurrogate(value[length - 1])) length--;
        return value[..length];
    }
}
