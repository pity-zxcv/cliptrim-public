namespace ClipTrim.Core.Learning;

/// <summary>
/// 特徴量を作ったときの録画文脈。推論時に「この録画のどのあたりか」を説明・復号へ渡すために持つ。
/// </summary>
/// <param name="Grid">安全境界で区切ったセグメント列。</param>
/// <param name="DurationSeconds">録画の総時間（秒）。</param>
/// <param name="SegmentSeconds">セグメント長の中央値（秒）。</param>
/// <param name="HasAudio">音声トラックがあったか。</param>
/// <param name="AudioTrackCount">音声トラック数（<see cref="BaseSignals.MaximumAudioTracks"/> で頭打ち）。</param>
public sealed record RecordingFeatureContext(
    SegmentGrid Grid,
    double DurationSeconds,
    double SegmentSeconds,
    bool HasAudio,
    int AudioTrackCount);
