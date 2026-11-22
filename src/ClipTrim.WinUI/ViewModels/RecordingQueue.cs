using System.Collections.ObjectModel;
using ClipTrim.Core.Abstractions;
using ClipTrim.WinUI.Formatting;

namespace ClipTrim.WinUI.ViewModels;

/// <summary>録画キューの1件の状態（docs/auto-cut-learning-plan.md §10 M5・ui-spec 録画キュー）。</summary>
public enum QueueItemState
{
    /// <summary>未処理。</summary>
    Unprocessed,

    /// <summary>録画中（ファイルがまだ書き込まれている）。</summary>
    Recording,

    /// <summary>先回りで索引・提案を計算中。</summary>
    Preparing,

    /// <summary>提案が出ている（開けば確認できる）。</summary>
    Suggested,

    /// <summary>いま開いている。</summary>
    Editing,

    /// <summary>保存を実行中（裏で続く）。</summary>
    Exporting,

    /// <summary>保存済み（元動画は保持）。</summary>
    Saved,

    /// <summary>元動画を削除済み。</summary>
    Deleted,

    /// <summary>保存に失敗した・一部だけ保存できた。</summary>
    Failed,
}

/// <summary>録画キューの1件。</summary>
public sealed class RecordingQueueItem : ObservableObject
{
    private QueueItemState _state = QueueItemState.Unprocessed;
    private bool _isCurrent;

    public RecordingQueueItem(string path, string fileName, string detailText, bool isWriting)
    {
        Path = path;
        FileName = fileName;
        DetailText = detailText;
        IsWriting = isWriting;
    }

    /// <summary>録画のフルパス（開くときのキー）。</summary>
    public string Path { get; }

    /// <summary>表示名。</summary>
    public string FileName { get; }

    /// <summary>サイズや長さなどの補足。</summary>
    public string DetailText { get; }

    /// <summary>書き込み中か（録画一覧の時点の判定）。</summary>
    public bool IsWriting { get; }

    /// <summary>いまの状態。</summary>
    public QueueItemState State
    {
        get => _state;
        private set => SetProperty(ref _state, value);
    }

    /// <summary>いま開いているか（カードの強調に使う）。</summary>
    public bool IsCurrent
    {
        get => _isCurrent;
        private set => SetProperty(ref _isCurrent, value);
    }

    /// <summary>状態の表示名。</summary>
    public string StateText => State switch
    {
        QueueItemState.Recording => "録画中",
        QueueItemState.Preparing => "計算中",
        QueueItemState.Suggested => "提案あり",
        QueueItemState.Editing => "編集中",
        QueueItemState.Exporting => "保存中",
        QueueItemState.Saved => "保存済み",
        QueueItemState.Deleted => "削除済み",
        QueueItemState.Failed => "要確認",
        _ => "未処理",
    };

    internal void Update(QueueItemState state, bool isCurrent)
    {
        State = state;
        IsCurrent = isCurrent;
    }
}

/// <summary>
/// 録画キュー（docs/auto-cut-learning-plan.md §10 M5）。
/// 同じフォルダーの録画一覧を、ファイル名・補足・状態つきで出す。
/// 一覧そのものは <see cref="IRecordingFolderService"/> が作るので、ここは状態の正本だけを持つ。
/// </summary>
public sealed class RecordingQueueCoordinator
{
    private readonly Dictionary<string, RecordingQueueItem> _byPath = new(StringComparer.OrdinalIgnoreCase);

    /// <summary>表示の並び（録画一覧の順序のまま）。</summary>
    public ObservableCollection<RecordingQueueItem> Items { get; } = new();

    /// <summary>一覧を新しい録画一覧へ合わせる（状態は残す）。</summary>
    public void Sync(IReadOnlyList<RecordingListItem> recordings)
    {
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        foreach (var item in recordings)
        {
            seen.Add(item.Path);
            if (!_byPath.ContainsKey(item.Path))
            {
                var detail = UiText.Bytes(item.Size);
                _byPath[item.Path] = new RecordingQueueItem(item.Path, item.FileName, detail, item.IsWriting);
            }
        }

        // 一覧から消えた録画はキューからも消す（状態の記録も捨てる）。
        foreach (var path in _byPath.Keys.Where(key => !seen.Contains(key)).ToList())
        {
            _byPath.Remove(path);
        }

        Items.Clear();
        foreach (var item in recordings)
        {
            if (_byPath.TryGetValue(item.Path, out var entry)) Items.Add(entry);
        }
    }

    /// <summary>1件を取り出す（無ければ null）。</summary>
    public RecordingQueueItem? Find(string? path) =>
        !string.IsNullOrEmpty(path) && _byPath.TryGetValue(path, out var item) ? item : null;

    /// <summary>全部を消す（録画一覧が取れなかったとき）。</summary>
    public void Clear()
    {
        _byPath.Clear();
        Items.Clear();
    }
}
