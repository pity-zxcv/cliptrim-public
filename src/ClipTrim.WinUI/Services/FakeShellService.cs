using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>シェル操作の Fake。開いたパスを記録するだけ。</summary>
public sealed class FakeShellService : IShellService
{
    public List<string> OpenedPaths { get; } = new();

    public string? LastOpenedPath => OpenedPaths.Count == 0 ? null : OpenedPaths[^1];

    /// <summary>例外を投げる実装を模す（開けない環境の確認）。</summary>
    public bool ThrowOnOpen { get; set; }

    public void OpenInExplorer(string path)
    {
        if (ThrowOnOpen) throw new InvalidOperationException("シェルで開けませんでした（Fake）");
        OpenedPaths.Add(path);
    }
}
