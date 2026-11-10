using System.Buffers;
using System.Security.Cryptography;
using Microsoft.Win32.SafeHandles;

namespace ClipTrim.Media.Export;

/// <summary>読み出す payload の範囲（file offset と bytes）。</summary>
internal readonly record struct PayloadRange(long Position, int Size);

/// <summary>
/// 圧縮 payload の SHA-256 をまとめて計算する。
/// <para>
/// パケットを 1 件ずつ read すると syscall とファイル位置の移動が支配的になるため、
/// 近接する範囲を 1 つの extent にまとめて大きなブロックで読み、その中を切り出して
/// パケット単位の SHA-256 を並列に計算する。戻り値の並びは入力の並びと同じで、
/// 比較は呼び出し側が ordinal で行う（順序は並列化しても崩れない）。
/// </para>
/// <para>
/// 読み出しに失敗した範囲は null を返す。null は「一致」ではなく「取得できなかった」として
/// 呼び出し側が不一致に数える（安全側）。
/// </para>
/// </summary>
internal static class PayloadHashing
{
    /// <summary>1 つの extent としてまとめて読む上限（メモリーと read 回数のバランス）。</summary>
    private const int MaxChunkBytes = 8 * 1024 * 1024;

    /// <summary>この隙間までは同じ extent に含める（MP4 の interleave の小さい隙間を埋める）。</summary>
    private const int GapToleranceBytes = 64 * 1024;

    /// <summary>連続する範囲をまとめて読む既定の並列度。</summary>
    public static int DefaultDegreeOfParallelism => Math.Clamp(Environment.ProcessorCount / 6, 2, 4);

    public static string?[] Hash(SafeFileHandle handle, IReadOnlyList<PayloadRange> ranges, int degreeOfParallelism)
    {
        var result = new string?[ranges.Count];
        if (ranges.Count == 0) return result;

        var order = new int[ranges.Count];
        for (var index = 0; index < order.Length; index++) order[index] = index;
        Array.Sort(order, (left, right) => ranges[left].Position.CompareTo(ranges[right].Position));

        var chunks = BuildChunks(ranges, order);
        if (chunks.Count == 0) return result;

        var options = new ParallelOptions { MaxDegreeOfParallelism = Math.Max(1, degreeOfParallelism) };
        Parallel.For(0, chunks.Count, options, chunkIndex => HashChunk(handle, ranges, chunks[chunkIndex], result));
        return result;
    }

    private static List<Chunk> BuildChunks(IReadOnlyList<PayloadRange> ranges, int[] order)
    {
        var chunks = new List<Chunk>();
        var members = new List<int>();
        long start = 0;
        long end = 0;
        foreach (var index in order)
        {
            var range = ranges[index];
            if (range.Size <= 0) continue;
            var rangeEnd = range.Position + range.Size;
            if (members.Count == 0)
            {
                start = range.Position;
                end = rangeEnd;
                members.Add(index);
                continue;
            }

            var grows = Math.Max(end, rangeEnd) - start;
            if (range.Position <= end + GapToleranceBytes && grows <= MaxChunkBytes)
            {
                if (rangeEnd > end) end = rangeEnd;
                members.Add(index);
                continue;
            }

            chunks.Add(new Chunk(start, checked((int)(end - start)), members.ToArray()));
            members.Clear();
            start = range.Position;
            end = rangeEnd;
            members.Add(index);
        }

        if (members.Count > 0) chunks.Add(new Chunk(start, checked((int)(end - start)), members.ToArray()));
        return chunks;
    }

    private static void HashChunk(SafeFileHandle handle, IReadOnlyList<PayloadRange> ranges, Chunk chunk, string?[] result)
    {
        var buffer = ArrayPool<byte>.Shared.Rent(chunk.Length);
        try
        {
            var filled = 0;
            while (filled < chunk.Length)
            {
                int read;
                try
                {
                    read = RandomAccess.Read(handle, buffer.AsSpan(filled, chunk.Length - filled), chunk.Start + filled);
                }
                catch (IOException)
                {
                    return;
                }

                if (read <= 0) return;
                filled += read;
            }

            foreach (var index in chunk.Members)
            {
                var range = ranges[index];
                var offset = checked((int)(range.Position - chunk.Start));
                if (offset < 0 || offset + range.Size > chunk.Length) return;
                result[index] = Convert.ToHexString(SHA256.HashData(buffer.AsSpan(offset, range.Size))).ToLowerInvariant();
            }
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(buffer);
        }
    }

    private readonly record struct Chunk(long Start, int Length, int[] Members);
}
