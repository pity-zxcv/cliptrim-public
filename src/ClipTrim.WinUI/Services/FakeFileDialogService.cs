using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>
/// ファイル選択の Fake。既定では常に null（キャンセル）を返す。
/// 単体で画面を動かすときは <see cref="NextVideoPath"/> に素材パスを設定する。
/// </summary>
public sealed class FakeFileDialogService : IFileDialogService
{
    /// <summary>次の「開く」で返すパス。null ならキャンセル扱い。</summary>
    public string? NextVideoPath { get; set; } = FakeMediaProbe.SamplePath;

    /// <summary>次の「保存先 変更」で返すフォルダー。</summary>
    public string? NextOutputFolder { get; set; }

    public int PickVideoCount { get; private set; }

    public int PickOutputFolderCount { get; private set; }

    public Task<string?> PickVideoAsync(CancellationToken cancellationToken = default)
    {
        PickVideoCount++;
        return Task.FromResult(NextVideoPath);
    }

    public Task<string?> PickOutputFolderAsync(string? initialDirectory, CancellationToken cancellationToken = default)
    {
        PickOutputFolderCount++;
        return Task.FromResult(NextOutputFolder);
    }
}
