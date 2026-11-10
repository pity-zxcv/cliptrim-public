using Xunit;

namespace ClipTrim.Media.Tests;

/// <summary>
/// 実素材・実ツールを使う試験のコレクション。ffmpeg / mpv のプロセスとディスク I/O を奪い合うと
/// 所要時間の実測がぶれるため、同じコレクション内は xUnit の既定で直列に実行される。
/// </summary>
[CollectionDefinition(Name, DisableParallelization = true)]
public sealed class MediaIntegrationCollection
{
    public const string Name = "MediaIntegration";
}
