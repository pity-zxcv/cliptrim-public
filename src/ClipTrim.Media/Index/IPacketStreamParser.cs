namespace ClipTrim.Media.Index;

/// <summary>
/// ffprobe のパケット出力を逐次解析する読み取り器。JSON と CSV の経路を同じループで扱うための内部契約。
/// 標準出力をためてから解析せず、受け取った分だけ解析してバッファを再利用する。
/// </summary>
internal interface IPacketStreamParser
{
    /// <summary>未解析データを残したまま書き込み可能領域を返す。</summary>
    Memory<byte> GetWriteMemory(int minimumSize);

    /// <summary>読み取ったバイト数を反映する。</summary>
    void Advance(int count);

    /// <summary>解析済みでない残りバイト数。</summary>
    int PendingBytes { get; }

    /// <summary>読めたところまで解析し、パケット1件ごとに <paramref name="onPacket"/> を呼ぶ。</summary>
    void Parse(bool isFinalBlock, Action<PacketDraft> onPacket);
}
