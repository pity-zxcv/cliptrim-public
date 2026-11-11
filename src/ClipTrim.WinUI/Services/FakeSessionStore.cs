using System.Collections.Concurrent;
using ClipTrim.Core.Abstractions;

namespace ClipTrim.WinUI.Services;

/// <summary>編集状態の自動保存の Fake。メモリー内に保持し、保存回数を数えられるようにする。</summary>
public sealed class FakeSessionStore : ISessionStore
{
    private readonly ConcurrentDictionary<string, EditingSessionState> _states = new(StringComparer.OrdinalIgnoreCase);

    public int SaveCount { get; private set; }

    public Task SaveAsync(EditingSessionState state, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(state);
        _states[state.SourcePath] = state;
        SaveCount++;
        return Task.CompletedTask;
    }

    public void SaveNow(EditingSessionState state)
    {
        ArgumentNullException.ThrowIfNull(state);
        _states[state.SourcePath] = state;
        SaveCount++;
    }

    public Task<EditingSessionState?> TryLoadAsync(string sourcePath, CancellationToken cancellationToken = default) =>
        Task.FromResult(_states.TryGetValue(sourcePath, out var state) ? state : null);

    public Task<IReadOnlyList<EditingSessionState>> LoadRecentAsync(int max, CancellationToken cancellationToken = default)
    {
        IReadOnlyList<EditingSessionState> recent = _states.Values
            .OrderByDescending(state => state.SavedAt)
            .Take(Math.Max(1, max))
            .ToList();
        return Task.FromResult(recent);
    }

    public Task ForgetAsync(string sourcePath, CancellationToken cancellationToken = default)
    {
        _states.TryRemove(sourcePath, out _);
        return Task.CompletedTask;
    }
}
