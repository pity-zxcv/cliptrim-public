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
    private string _detailText;
    private bool _isWriting;

    public RecordingQueueItem(string path, string fileName, string detailText, bool isWriting)
    {
        Path = path;
        FileName = fileName;
        _detailText = detailText;
        _isWriting = isWriting;
    }

    /// <summary>録画のフルパス（開くときのキー）。</summary>
    public string Path { get; }

    /// <summary>表示名。</summary>
    public string FileName { get; }

    /// <summary>サイズや長さなどの補足。</summary>
    public string DetailText
    {
        get => _detailText;
        private set => SetProperty(ref _detailText, value);
    }

    /// <summary>書き込み中か（録画一覧の時点の判定）。</summary>
    public bool IsWriting
    {
        get => _isWriting;
        private set => SetProperty(ref _isWriting, value);
    }

    /// <summary>いまの状態。</summary>
    public QueueItemState State
    {
        get => _state;
        private set
        {
            if (!SetProperty(ref _state, value)) return;
            // 状態文言のバインディング（{Binding StateText}）へも変化を伝える。
            OnPropertyChanged(nameof(StateText));
        }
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

    /// <summary>一覧の再取得で変わりうる表示項目を更新する（録画完了・サイズ増加）。</summary>
    internal void Refresh(string detailText, bool isWriting)
    {
        DetailText = detailText;
        IsWriting = isWriting;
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
            var detail = UiText.Bytes(item.Size);
            if (_byPath.TryGetValue(item.Path, out var existing))
            {
                // 録画の完了・サイズの増加を既存の行へ反映する（状態はそのまま）。
                existing.Refresh(detail, item.IsWriting);
            }
            else
            {
                _byPath[item.Path] = new RecordingQueueItem(item.Path, item.FileName, detail, item.IsWriting);
            }
        }

        // 一覧から消えた録画はキューからも消す（状態の記録も捨てる）。
        foreach (var path in _byPath.Keys.Where(key => !seen.Contains(key)).ToList())
        {
            _byPath.Remove(path);
        }

        // Items は一覧の順序と一致させる。必要な追加・削除・移動だけを行い、
        // 変化がないときは CollectionChanged を起こさない（全行の UI コンテナを作り直さない）。
        for (var i = Items.Count - 1; i >= 0; i--)
        {
            if (!_byPath.ContainsKey(Items[i].Path)) Items.RemoveAt(i);
        }
        for (var i = 0; i < recordings.Count; i++)
        {
            if (!_byPath.TryGetValue(recordings[i].Path, out var entry)) continue;
            var current = Items.IndexOf(entry);
            if (current == i) continue;
            if (current >= 0) Items.Move(current, i);
            else Items.Insert(i, entry);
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
