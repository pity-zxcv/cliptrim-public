using ClipTrim.Core;
using ClipTrim.Media.Win32;

namespace ClipTrim.Media.Export;

/// <summary>保存・検証の記録を永続化する（technical-spec §8.6）。実装は ClipTrim.Storage。</summary>
public interface IOutputReceiptSink
{
    Task SaveAsync(OutputReceipt receipt, CancellationToken cancellationToken = default);
}

/// <summary>
/// 一時ファイルの作成と正式名への commit を管理する（technical-spec §8.4〜§8.6）。
/// 実装は ClipTrim.Storage の ExportTransactionFactory。
/// </summary>
public interface IExportTransactionFactory
{
    Task<IExportTransaction> BeginAsync(
        string outputDirectory,
        string planId,
        Guid rangeId,
        string desiredFileName,
        CancellationToken cancellationToken = default);
}

/// <summary>
/// 1クリップ分の保存トランザクション。partial は排他的に作り、成功時だけ上書きなし rename する。
/// 失敗・キャンセル時に成功扱いへ遷移させない。
/// </summary>
public interface IExportTransaction : IAsyncDisposable
{
    string PartialPath { get; }

    string DesiredFileName { get; }

    /// <summary>FlushFileBuffers の後に、上書きしない rename で正式名へ変更する。</summary>
    Task<CommittedOutput> CommitAsync(CancellationToken cancellationToken = default);

    /// <summary>
    /// 正式名への rename の<em>前</em>に記録（receipt）を残してから rename する。
    /// rename と記録の間でプロセスが落ちても「出力があるのに記録が無い」状態にならない
    /// （technical-spec §8.6）。
    /// </summary>
    /// <param name="persistRecord">
    /// 正式名とファイル実体を受け取って記録を残す処理。null なら記録しない。
    /// 正式名が衝突して変わるたびに呼び直される。
    /// </param>
    Task<CommittedOutput> CommitAsync(
        Func<CommittedOutput, CancellationToken, Task>? persistRecord,
        CancellationToken cancellationToken = default);

    /// <summary>未完成の partial を削除する。既に commit 済みなら何もしない。</summary>
    Task AbortAsync(CancellationToken cancellationToken = default);
}

/// <summary>commit 結果。ファイル実体も返し、receipt の file id と対応させる。</summary>
public sealed record CommittedOutput(string Path, string FileName, Win32FileIdentity Identity);
